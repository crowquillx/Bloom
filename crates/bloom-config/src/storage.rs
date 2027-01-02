//! Checked reads, recovery backups and atomic replacement for one file. No schema knowledge.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Whether a file may be written over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum OnDisk {
    /// What is in memory came from the file, or there was nothing to lose.
    #[default]
    Known,
    /// The file could not be read, or not moved aside, so it may hold what this run does not
    /// know. Nothing replaces it until a load succeeds. Says why, for the user.
    Protected(String),
}

impl OnDisk {
    pub fn protected(error: &str) -> Self { Self::Protected(format!("{error}. Changes last only until Bloom closes, so that the file is not lost.")) }
}

#[derive(Clone, Debug)]
pub struct ConfigStorage { path: PathBuf }

impl ConfigStorage {
    pub fn new(path: impl Into<PathBuf>) -> Self { Self { path: path.into() } }
    pub fn path(&self) -> &Path { &self.path }

    /// `None` when there is no file. Errors are sentences for the settings screen, not just the OS text.
    pub fn read(&self) -> Result<Option<Vec<u8>>, String> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("Could not open {} for reading: {error}", self.path.display())),
        }
    }

    pub fn write_atomically(&self, data: &[u8]) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|_| format!("Could not create configuration directory {}", dir.display()))?;
        }
        write_atomically(&self.path, data).map_err(|error| {
            format!("Could not commit the atomic configuration write to {}: {error}", self.path.display())
        })
    }

    /// Moves the file aside as `<name>.<reason>-<UTC time>`, a name Windows accepts too.
    pub fn backup(&self, reason: &str) -> Result<PathBuf, String> {
        if !self.path.exists() { return Err(format!("Configuration file {} does not exist", self.path.display())); }
        let reason = match reason.trim() { "" => "backup", reason => reason };
        let stamp = bloom_models::jiff::Timestamp::now().strftime("%Y%m%dT%H%M%S%3fZ");
        let base = format!("{}.{reason}-{stamp}", self.path.display());
        let mut candidate = PathBuf::from(&base);
        for suffix in 1.. {
            if !candidate.exists() { break; }
            candidate = PathBuf::from(format!("{base}-{suffix}"));
        }
        fs::rename(&self.path, &candidate)
            .map_err(|_| format!("Could not move {} to recovery backup {}", self.path.display(), candidate.display()))?;
        Ok(candidate)
    }
}

/// Writes beside the target, syncs, then renames over it, so a crash leaves the old file or the
/// new one. The parent directory must exist.
pub fn write_atomically(path: &Path, data: &[u8]) -> std::io::Result<()> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // Write through a symlink, as QSaveFile did: dotfile managers link app.json elsewhere.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let temp = target.with_file_name(format!(".{name}.{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let result = (|| {
        let mut file = create_private(&temp)?;
        if let Ok(existing) = fs::metadata(&target) && existing.is_file() { file.set_permissions(existing.permissions())?; }
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &target)
    })();
    if result.is_err() { let _ = fs::remove_file(&temp); }
    result
}

/// app.json holds third-party API keys, so a new file is for its owner alone.
fn create_private(path: &Path) -> std::io::Result<File> {
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backups_never_overwrite_each_other_and_keep_the_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let storage = ConfigStorage::new(dir.path().join("app.json"));
        assert!(storage.backup("corrupt").unwrap_err().contains("does not exist"));
        let mut backups = Vec::new();
        for n in 0..5u8 {
            storage.write_atomically(&[n]).unwrap();
            backups.push(storage.backup(" corrupt ").unwrap());
        }
        for (n, backup) in backups.iter().enumerate() { assert_eq!(fs::read(backup).unwrap(), [n as u8]); }
        assert!(!storage.path().exists());
    }

    #[cfg(unix)]
    #[test]
    fn writes_through_a_symlink_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("real.json"), dir.path().join("app.json"));
        fs::write(&real, "old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        ConfigStorage::new(&link).write_atomically(b"new").unwrap();
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
