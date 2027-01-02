//! Names of the private IPC endpoints: one per launch, per app instance and per user.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Longest socket path every supported Unix accepts, with some margin.
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 100;

/// Hands out endpoint paths for one player.
#[derive(Debug)]
pub(crate) struct Endpoints { token: String }

impl Endpoints {
    pub fn new() -> Self { Self { token: format!("{}-{}-{}", user_token(), std::process::id(), random_hex()) } }

    /// The path for launch number `sequence`. `None` when no private directory can be made.
    pub fn path(&self, sequence: u64) -> Option<PathBuf> {
        let name = format!("mpv-{}-{sequence}", self.token);
        #[cfg(windows)]
        return Some(PathBuf::from(format!(r"\\.\pipe\bloom-{name}")));
        #[cfg(unix)]
        return private_directory(&self.token).map(|dir| dir.join(name + ".sock"));
    }
}

/// Removes a socket file. Windows pipes vanish with their server.
pub(crate) fn remove(path: &Path) {
    if cfg!(unix) { let _ = std::fs::remove_file(path); }
}

fn hex(bytes: &[u8]) -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() }

fn user_token() -> String {
    #[cfg(unix)]
    let identity = effective_user().to_string();
    #[cfg(windows)]
    let identity = ["USERNAME", "USER", "USERPROFILE"].iter()
        .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty())).unwrap_or_default();
    hex(&Sha256::digest(identity.as_bytes()))[..10].to_owned()
}

/// Unpredictable part of the name, so another local user cannot create the endpoint first.
pub(crate) fn random_hex() -> String {
    let mut bytes = [0; 6];
    if !cfg!(unix) || os_random(&mut bytes).is_err() {
        // `RandomState` is seeded by the operating system.
        use std::hash::{BuildHasher, Hasher};
        let value = std::collections::hash_map::RandomState::new().build_hasher().finish();
        bytes.copy_from_slice(&value.to_le_bytes()[..6]);
    }
    hex(&bytes)
}

fn os_random(bytes: &mut [u8]) -> io::Result<()> { std::fs::File::open("/dev/urandom")?.read_exact(bytes) }

#[cfg(unix)]
fn effective_user() -> u32 {
    // SAFETY: always succeeds and has no preconditions.
    unsafe { libc::geteuid() }
}

#[cfg(unix)]
fn private_directory(token: &str) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|dir| dir.is_dir());
    let candidates = [
        runtime.map(|dir| dir.join("bloom")),
        crate::paths::cache_dir().map(|dir| dir.join("runtime")),
        Some(std::env::temp_dir().join(format!("bloom-{}-{token}", effective_user()))),
    ];
    candidates.into_iter().flatten().find(|dir| {
        let longest = dir.join(format!("mpv-{token}-{}.sock", u64::MAX));
        longest.as_os_str().len() <= MAX_SOCKET_PATH && make_private(dir).is_ok()
    })
}

/// Creates a directory only this user can enter, refusing one somebody else owns.
#[cfg(unix)]
fn make_private(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != effective_user() { return Err(io::ErrorKind::PermissionDenied.into()); }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn endpoints_are_unique_and_private() {
        let (first, second) = (Endpoints::new(), Endpoints::new());
        let path = first.path(0).unwrap();
        assert_ne!(path, second.path(0).unwrap());
        assert_ne!(path, first.path(1).unwrap());
        let meta = path.parent().unwrap().metadata().unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.uid(), effective_user());
        assert_eq!(meta.permissions().mode() & 0o077, 0);
    }
}
