//! One private directory per playback session. A held lock file marks it as in use.

use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A new session may not have made its lock file yet.
const MIN_STALE_AGE: Duration = Duration::from_secs(60);
const LOCK_NAME: &str = "active.lock";

/// Removes its directory when dropped.
pub(super) struct SessionCache { pub path: PathBuf, lock: Option<File> }

impl SessionCache {
    pub fn create(root: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(root)?;
        restrict(root)?;
        let path = root.join(format!("session-{}", crate::process::random_hex()));
        private_dir(&path)?;
        let mut cache = Self { path, lock: None };
        cache.lock = Some(lock(&cache.path)?);
        Ok(cache)
    }
}

impl Drop for SessionCache {
    fn drop(&mut self) {
        // Windows cannot delete an open file.
        self.lock = None;
        if let Err(error) = std::fs::remove_dir_all(&self.path) { log::warn!("could not remove a seek preview cache: {error}"); }
    }
}

fn lock(directory: &Path) -> io::Result<File> {
    let file = File::options().create(true).truncate(false).write(true).open(directory.join(LOCK_NAME))?;
    file.try_lock().map_err(|error| match error { TryLockError::Error(error) => error, TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into() })?;
    Ok(file)
}

/// Removes what crashed sessions left behind.
pub(super) fn remove_stale(root: &Path) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_str().is_some_and(|name| name.starts_with("session-"));
        // Not followed, so links are not directories here.
        let Ok(info) = entry.metadata() else { continue };
        let old = info.modified().ok().and_then(|time| time.elapsed().ok()).is_some_and(|age| age >= MIN_STALE_AGE);
        if !ours || !info.is_dir() || !old { continue; }
        if let Ok(lock) = lock(&entry.path()) {
            drop(lock);
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Creates a directory only this user can open. It must not exist yet.
pub(super) fn private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::fs::DirBuilder::create(std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700), path);
    #[cfg(not(unix))]
    std::fs::create_dir(path)
}

fn restrict(_path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    std::fs::set_permissions(_path, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::SystemTime;

    use super::*;

    #[test]
    fn only_abandoned_sessions_are_removed() {
        let root = std::env::temp_dir().join(format!("bloom-preview-cache-{}", std::process::id()));
        let live = SessionCache::create(&root).unwrap();
        let old = SystemTime::now() - Duration::from_secs(120);
        let age = |path: &Path| File::open(path).unwrap().set_modified(old).unwrap();
        for name in ["session-crashed", "session-new", "unrelated"] {
            std::fs::create_dir(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("frame-1.jpg"), "x").unwrap();
        }
        std::os::unix::fs::symlink(root.join("unrelated"), root.join("session-link")).unwrap();
        for path in [&root.join("session-crashed"), &root.join("unrelated"), &live.path] { age(path); }
        remove_stale(&root);
        assert!(!root.join("session-crashed").exists() && root.join("session-link").exists());
        assert!(live.path.exists() && root.join("session-new").exists() && root.join("unrelated/frame-1.jpg").exists());
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&live.path.metadata().unwrap().permissions()) & 0o777, 0o700);
        let path = live.path.clone();
        drop(live);
        assert!(!path.exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
