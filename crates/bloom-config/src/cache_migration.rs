//! Bloom was once called Reef; its image cache moves over instead of downloading again.

use crate::{Paths, logging::category};
use std::path::PathBuf;

/// Renames the old cache directory when no new one exists yet. Failing is harmless.
pub fn migrate(paths: &Paths) {
    let new = &paths.app_cache_dir;
    let Some(old) = old_cache_dir(paths) else { return };
    if !old.is_dir() || new.exists() { return; }
    log::info!(target: category::CACHE, "Migrating cache from Reef to Bloom: {} -> {}", old.display(), new.display());
    let moved = new.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::rename(&old, new));
    match moved {
        Ok(()) => log::info!(target: category::CACHE, "Cache migration successful"),
        Err(error) => log::warn!(target: category::CACHE, "Cache migration failed, will use new cache location: {error}"),
    }
}

fn old_cache_dir(paths: &Paths) -> Option<PathBuf> {
    let base = paths.app_cache_dir.strip_prefix(paths.cache_home.parent()?).ok()?;
    let renamed: PathBuf = base.iter().map(|part| if part == "Bloom" { "Reef".as_ref() } else { part }).collect();
    Some(paths.cache_home.parent()?.join(renamed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn moves_the_old_cache_once() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        migrate(&paths);
        assert!(!paths.app_cache_dir.exists());

        let old = paths.cache_home.join("Reef/Reef");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("images.db"), "x").unwrap();
        migrate(&paths);
        assert_eq!(fs::read(paths.app_cache_dir.join("images.db")).unwrap(), b"x");
        assert!(!old.exists());

        fs::create_dir_all(&old).unwrap();
        migrate(&paths);
        assert!(old.exists(), "an existing Bloom cache is never replaced");
    }
}
