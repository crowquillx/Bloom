//! The mpv shaders and fonts the built-in profiles use, copied where mpv looks for them.

use crate::Paths;
use crate::logging::category;
use std::fs;
use std::path::Path;

macro_rules! bundled {
    ($($path:literal),+ $(,)?) => { &[$(($path, include_bytes!(concat!("../../assets/mpv-", $path)))),+] };
}

const FILES: &[(&str, &[u8])] = bundled![
    "shaders/FSRCNNX_x2_8-0-4-1.glsl", "shaders/KrigBilateral.glsl", "shaders/SSimDownscaler.glsl",
    "shaders/ArtCNN_C4F16.glsl", "shaders/nnedi3-nns32-win8x6.hook",
    "fonts/GandhiSans-Regular.otf", "fonts/GandhiSans-Bold.otf", "fonts/GandhiSans-Italic.otf",
    "fonts/GandhiSans-BoldItalic.otf", "fonts/LICENSE-GandhiSans.txt",
];

/// Makes the config and mpv directories. Failures are logged; the settings then stay in memory.
pub(super) fn prepare_dirs(paths: &Paths) {
    if let Some(legacy) = &paths.legacy_config_dir { move_legacy(legacy, &paths.config_dir()); }
    let mpv = paths.mpv_dir();
    for (name, bytes) in FILES {
        if let Err(error) = write_if_different(&mpv.join(name), bytes) {
            log::warn!(target: category::CONFIG, "Could not write {name} for mpv: {error}");
        }
    }
}

fn write_if_different(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if fs::read(path).is_ok_and(|existing| existing == bytes) { return Ok(()); }
    if let Some(dir) = path.parent() { fs::create_dir_all(dir)?; }
    fs::write(path, bytes)
}

/// Old Windows versions kept everything one directory deeper. Files already here win.
fn move_legacy(from: &Path, to: &Path) {
    if from == to || !from.is_dir() { return; }
    if let Err(error) = fs::create_dir_all(to) {
        log::warn!(target: category::CONFIG, "Could not create {}: {error}", to.display());
        return;
    }
    for entry in fs::read_dir(from).into_iter().flatten().flatten() {
        let target = to.join(entry.file_name());
        if target.exists() {
            log::warn!(target: category::CONFIG, "Leaving {} where it is: {} exists", entry.path().display(), target.display());
        } else if let Err(error) = fs::rename(entry.path(), &target) {
            log::warn!(target: category::CONFIG, "Could not move {}: {error}", entry.path().display());
        }
    }
    // Fails, as it should, while anything is left.
    let _ = fs::remove_dir(from);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_files_move_up_without_replacing_newer_ones() {
        let dir = tempfile::tempdir().unwrap();
        let (new, old) = (dir.path().join("Bloom"), dir.path().join("Bloom/Bloom"));
        fs::create_dir_all(old.join("mpv")).unwrap();
        for (path, content) in [(new.join("app.json"), "new"), (old.join("app.json"), "old"), (old.join("mpv/mpv.conf"), "a=b")] { fs::write(path, content).unwrap(); }
        move_legacy(&old, &new);
        assert_eq!(fs::read_to_string(new.join("app.json")).unwrap(), "new");
        assert_eq!(fs::read_to_string(new.join("mpv/mpv.conf")).unwrap(), "a=b");
        assert_eq!(fs::read_to_string(old.join("app.json")).unwrap(), "old");
        fs::remove_file(old.join("app.json")).unwrap();
        move_legacy(&old, &new);
        assert!(!old.exists());
    }
}
