//! Default locations. They match the ones Bloom has always used so caches carry over.

use std::path::PathBuf;

/// Bloom's cache directory for this user.
pub fn cache_dir() -> Option<PathBuf> {
    let absolute = |key: &str| std::env::var_os(key).map(PathBuf::from).filter(|dir| dir.is_absolute());
    if cfg!(windows) { return absolute("LOCALAPPDATA").map(|dir| dir.join("Bloom").join("Bloom").join("cache")); }
    let base = absolute("XDG_CACHE_HOME").or_else(|| absolute("HOME").map(|home| home.join(".cache")))?;
    Some(base.join("Bloom").join("Bloom"))
}
