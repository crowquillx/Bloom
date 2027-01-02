//! One running Bloom for each user: two would write over each other's settings, and spend each
//! other's Silo sign-in. Another launch brings the window of the first one forward and ends.
//!
//! Rune hands the launch over. A lock beside the settings covers what that cannot: a first Bloom
//! that is too busy to answer, and Flatpak, where no launch sees the socket of another.

use bloom_config::Paths;
use std::fs::{File, TryLockError};
use std::io;
use std::thread;
use std::time::{Duration, Instant};

pub const APP_ID: &str = "com.github.crowquillx.Bloom";

/// A Bloom that quits still stops playback and reports to its servers, which takes this long at most.
const QUITS: Duration = Duration::from_secs(15);

/// As long as this is kept, no other Bloom starts.
pub struct Alone { _lock: Option<File> }

impl Drop for Alone {
    fn drop(&mut self) { rune::release_instance(); }
}

/// Nothing if Bloom runs already, whose window comes forward instead.
pub fn claim(paths: Option<&Paths>) -> Option<Alone> {
    // Bloom opens no links, so every launch is one that asks for the window.
    rune::url_schemes([""; 0]);
    if !rune::single_instance(APP_ID) { return None; }
    let mut alone = Alone { _lock: None };
    let Some(paths) = paths else { return Some(alone) };
    let until = Instant::now() + QUITS;
    loop {
        match lock(paths) {
            Ok(file) => { alone._lock = Some(file); return Some(alone); }
            Err(TryLockError::WouldBlock) => {}
            // Some file systems have no locks, and that is no reason not to start.
            Err(TryLockError::Error(error)) => { eprintln!("Bloom could not check whether it runs already: {error}"); return Some(alone); }
        }
        if bring_forward() { return None; }
        if Instant::now() >= until { eprintln!("Bloom is already running, but does not answer."); return None; }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Kept by the system until the file is closed, also when Bloom crashes.
fn lock(paths: &Paths) -> Result<File, TryLockError> {
    let open = || -> io::Result<File> {
        std::fs::create_dir_all(paths.config_dir())?;
        File::options().create(true).truncate(false).write(true).open(paths.config_dir().join("bloom.lock"))
    };
    let file = open().map_err(TryLockError::Error)?;
    file.try_lock()?;
    Ok(file)
}

/// Asks the first Bloom over the session bus, where Rune answers for it.
#[cfg(target_os = "linux")]
fn bring_forward() -> bool {
    use std::collections::HashMap;
    use zbus::zvariant::Value;
    let ask = || -> zbus::Result<()> {
        let bus = zbus::blocking::connection::Builder::session()?.method_timeout(Duration::from_secs(2)).build()?;
        // The desktop only lets a window come forward for a launch that someone just made.
        let token = std::env::var("XDG_ACTIVATION_TOKEN").or_else(|_| std::env::var("DESKTOP_STARTUP_ID")).unwrap_or_default();
        let mut about = HashMap::new();
        if !token.is_empty() { about.insert("activation-token", Value::from(token)); }
        let path = format!("/{}", APP_ID.replace('.', "/"));
        bus.call_method(Some(APP_ID), path, Some("org.freedesktop.Application"), "Activate", &(about,)).map(drop)
    };
    ask().is_ok()
}

#[cfg(not(target_os = "linux"))]
fn bring_forward() -> bool { false }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_belong_to_one_bloom_until_it_ends() {
        let root = std::env::temp_dir().join(format!("bloom-alone-{}", std::process::id()));
        let paths = Paths::under(&root);
        let first = lock(&paths).expect("nobody else has it");
        assert!(matches!(lock(&paths), Err(TryLockError::WouldBlock)));
        drop(first);
        assert!(lock(&paths).is_ok(), "the file that stays behind means nothing");
        std::fs::remove_dir_all(root).expect("its own folder");
    }
}
