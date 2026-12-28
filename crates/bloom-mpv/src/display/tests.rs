use std::path::{Path, PathBuf};
use std::thread::sleep;

use super::*;

const PATIENCE: Duration = Duration::from_secs(10);

fn shell(script: &str) -> String { format!("/bin/sh -c \"{script}\"") }
fn hdr(script: &str) -> DisplaySettings { DisplaySettings { hdr_command: shell(script), ..Default::default() } }

fn options() -> DisplayOptions {
    DisplayOptions { deadline: Duration::from_millis(250), max_output_bytes: 1024, current_refresh_rate: Some(Arc::new(|| Some(60.0))) }
}

/// For tests where a command has to finish, however busy the machine is.
fn patient() -> DisplayOptions { DisplayOptions { deadline: PATIENCE, ..options() } }

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("bloom-display-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn marker(&self) -> PathBuf { self.0.join("marker.txt") }
}

impl Drop for Dir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

fn text(path: &Path) -> String { std::fs::read_to_string(path).unwrap_or_default() }

fn wait_until(check: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !check() { assert!(Instant::now() < deadline, "timed out"); sleep(Duration::from_millis(2)); }
}

#[test]
fn hdr_command_is_deadline_bounded() {
    let manager = DisplayManager::new(hdr("sleep 20"), options());
    let started = Instant::now();
    assert_eq!(manager.set_hdr(true), Err(DisplayError::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(5));
    let diagnostics = manager.diagnostics();
    assert_eq!((diagnostics.started, diagnostics.timed_out, diagnostics.succeeded, diagnostics.active), (1, 1, 0, None));
    // The command may have switched before it was killed.
    assert!(manager.needs_hdr_restore());
    manager.set_settings(hdr("true"));
    let _ = manager.set_hdr(false);
    assert_eq!(manager.diagnostics().started, 2);
}

#[test]
fn command_output_capture_is_bounded() {
    let manager = DisplayManager::new(hdr("yes output | head -c 4096; yes error | head -c 4096 >&2; exit 7"), patient());
    assert!(matches!(manager.set_hdr(true), Err(DisplayError::Failed(_))));
    let diagnostics = manager.diagnostics();
    assert_eq!((diagnostics.captured_stdout_bytes, diagnostics.captured_stderr_bytes), (1024, 1024));
    assert!(!manager.needs_hdr_restore());
}

#[test]
fn missing_hdr_command_creates_no_restore_state() {
    let manager = DisplayManager::new(DisplaySettings::default(), options());
    assert_eq!(manager.set_hdr(true), Err(DisplayError::NotConfigured));
    manager.cancel_pending();
    assert!(!manager.needs_hdr_restore());
}

#[test]
fn replacement_cancels_the_stale_operation() {
    let dir = Dir::new("replace");
    let marker = dir.marker();
    let begun = dir.0.join("begun");
    let manager = Arc::new(DisplayManager::new(hdr(&format!("touch {}; sleep 0.4; printf stale > {}", begun.display(), marker.display())), patient()));
    let first = { let manager = manager.clone(); std::thread::spawn(move || manager.set_hdr(true)) };
    wait_until(|| begun.exists());
    manager.set_settings(hdr(&format!("printf current > {}", marker.display())));
    assert_eq!(manager.set_hdr(false), Ok(()));
    assert_eq!(first.join().unwrap(), Err(DisplayError::Superseded));
    assert_eq!(text(&marker), "current");
    // Were only the shell killed, its child would go on to overwrite the marker.
    sleep(Duration::from_millis(600));
    assert_eq!(text(&marker), "current");
    let diagnostics = manager.diagnostics();
    assert_eq!((diagnostics.cancelled, diagnostics.succeeded), (1, 1));
}

#[test]
fn a_replaced_hdr_switch_still_needs_a_restore() {
    let dir = Dir::new("replaced-hdr");
    let marker = dir.marker();
    let settings = DisplaySettings { refresh_rate_command: shell("true"), ..hdr(&format!("touch {}; sleep 20", marker.display())) };
    let manager = Arc::new(DisplayManager::new(settings, patient()));
    let first = { let manager = manager.clone(); std::thread::spawn(move || manager.set_hdr(true)) };
    wait_until(|| marker.exists());
    assert!(manager.set_refresh_rate(24.0).is_ok());
    assert_eq!(first.join().unwrap(), Err(DisplayError::Superseded));
    assert!(manager.needs_hdr_restore());
    manager.set_settings(DisplaySettings::default());
}

#[test]
fn compatible_multiple_skips_the_command() {
    let dir = Dir::new("skip");
    let command = shell(&format!("printf switched > {}", dir.marker().display()));
    let settings = DisplaySettings { refresh_rate_command: command, skip_compatible_multiple: true, ..Default::default() };
    let manager = DisplayManager::new(settings, patient());
    assert_eq!(manager.set_refresh_rate(30.0), Ok(RefreshSwitch { changed: false, skipped_compatible_multiple: true, effective_rate: 60.0 }));
    assert!(!manager.needs_refresh_restore() && !manager.has_refresh_override());
    assert!(!dir.marker().exists());
    assert_eq!(manager.set_refresh_rate(60.0), Ok(RefreshSwitch { changed: false, skipped_compatible_multiple: false, effective_rate: 60.0 }));
    assert!(manager.set_refresh_rate(0.0).is_err());
}

#[test]
fn refresh_command_gets_both_rates_and_restores() {
    let dir = Dir::new("rates");
    let command = shell(&format!("printf {{RATE}}:{{RATE_INT}} > {}", dir.marker().display()));
    let settings = DisplaySettings { refresh_rate_command: command, skip_compatible_multiple: true, ..Default::default() };
    let manager = DisplayManager::new(settings.clone(), patient());
    assert_eq!(manager.set_refresh_rate(23.976).map(|switch| switch.changed), Ok(true));
    assert_eq!(text(&dir.marker()), "23.976:24");
    assert!(manager.needs_refresh_restore() && manager.has_refresh_override());

    manager.set_settings(DisplaySettings { refresh_rate_command: shell("exit 1"), ..Default::default() });
    assert!(manager.restore_refresh_rate().is_err());
    assert!(manager.needs_refresh_restore(), "a failed restore can be tried again");
    manager.set_settings(settings);
    assert_eq!(manager.restore_refresh_rate(), Ok(()));
    assert_eq!(text(&dir.marker()), "60:60");
    assert!(!manager.needs_refresh_restore());
    assert_eq!(manager.restore_refresh_rate(), Ok(()), "nothing to do is a success");
}

#[test]
fn capture_keeps_the_first_rate() {
    let rate = Arc::new(Mutex::new(120.0));
    let source = rate.clone();
    let options = DisplayOptions { current_refresh_rate: Some(Arc::new(move || Some(*source.lock().unwrap()))), ..patient() };
    let dir = Dir::new("capture");
    let command = shell(&format!("printf {{RATE}} > {}", dir.marker().display()));
    let manager = DisplayManager::new(DisplaySettings { refresh_rate_command: command, ..Default::default() }, options);
    manager.capture_original_refresh_rate();
    *rate.lock().unwrap() = 60.0;
    manager.capture_original_refresh_rate();
    assert!(manager.needs_refresh_restore() && !manager.has_refresh_override());
    manager.restore_refresh_rate().unwrap();
    assert_eq!(text(&dir.marker()), "120");
}

#[test]
fn shutdown_does_not_wait_for_the_command() {
    let dir = Dir::new("shutdown");
    let marker = dir.marker();
    let manager = Arc::new(DisplayManager::new(hdr(&format!("touch {}; sleep 20", marker.display())), patient()));
    let running = { let manager = manager.clone(); std::thread::spawn(move || manager.set_hdr(true)) };
    wait_until(|| marker.exists());
    manager.set_settings(hdr("true"));
    let started = Instant::now();
    manager.shutdown();
    assert!(started.elapsed() < Duration::from_millis(250), "shutdown blocked on a command");
    assert_eq!(running.join().unwrap(), Err(DisplayError::Superseded));
    assert_eq!(manager.set_hdr(true), Err(DisplayError::Superseded));
}

#[test]
fn shutdown_restores_refresh_after_a_failed_hdr_restore() {
    let dir = Dir::new("order");
    let marker = dir.marker();
    let settings = DisplaySettings { refresh_rate_command: shell("true"), ..hdr("true") };
    let manager = DisplayManager::new(settings, patient());
    manager.set_hdr(true).unwrap();
    manager.set_refresh_rate(23.976).unwrap();
    manager.set_settings(DisplaySettings {
        hdr_command: shell(&format!("printf hdr >> {}; exit 7", marker.display())),
        refresh_rate_command: shell(&format!("printf refresh >> {}", marker.display())),
        ..Default::default()
    });
    drop(manager);
    wait_until(|| text(&marker) == "hdrrefresh");
}
