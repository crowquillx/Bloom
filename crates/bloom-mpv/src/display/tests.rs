use std::path::{Path, PathBuf};
use std::thread::sleep;

use super::*;

const PATIENCE: Duration = Duration::from_secs(10);

fn shell(script: &str) -> String { format!("/bin/sh -c \"{script}\"") }
fn hdr(script: &str) -> DisplaySettings { DisplaySettings { hdr_command: shell(script), ..Default::default() } }

fn options() -> DisplayOptions {
    DisplayOptions { desktop: None, deadline: Duration::from_millis(250), max_output_bytes: 1024, current_refresh_rate: Some(Arc::new(|| Some(60.0))) }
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

// --- Through a desktop ---

/// A desktop with settings that a test can look at and break.
#[derive(Default)]
struct FakeDesktop { screens: Mutex<Vec<Screen>>, told: Mutex<Vec<String>>, ignores: Mutex<bool>, slow: Mutex<Duration>, silent: bool, goes_blind: bool }

/// These tests share the one display thread, and some keep it busy.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn mode(refresh: u32) -> Mode { Mode { width: 3840, height: 2160, refresh, id: String::new() } }
fn screen(name: &str, hdr: Hdr) -> Screen {
    Screen { name: name.into(), modes: [60_000, 24_000, 23_976, 50_000].map(mode).into(), mode: Some(mode(60_000)), hdr, ..Screen::default() }
}

impl FakeDesktop {
    fn with(screens: Vec<Screen>) -> Arc<Self> { Arc::new(Self { screens: Mutex::new(screens), ..Self::default() }) }
    fn manager(self: &Arc<Self>) -> DisplayManager {
        DisplayManager::new(DisplaySettings::default(), DisplayOptions { deadline: Duration::from_secs(2), desktop: Some(self.clone()), ..options() })
    }
    fn told(&self) -> Vec<String> { std::mem::take(&mut self.told.lock().unwrap()) }
    fn change(&self, name: &str, note: String, apply: impl FnOnce(&mut Screen)) -> Result<(), String> {
        self.told.lock().unwrap().push(note);
        sleep(*self.slow.lock().unwrap());
        if *self.ignores.lock().unwrap() { return Ok(()); }
        apply(self.screens.lock().unwrap().iter_mut().find(|screen| screen.name == name).ok_or("gone")?);
        Ok(())
    }
}

impl Desktop for FakeDesktop {
    fn name(&self) -> String { "fake".into() }
    fn announces_hdr(&self) -> bool { !self.silent }
    fn screens(&self) -> Result<Vec<Screen>, String> {
        if self.goes_blind && !self.told.lock().unwrap().is_empty() { return Err("no answer".into()); }
        Ok(self.screens.lock().unwrap().clone())
    }
    fn set_hdr(&self, name: &str, on: bool) -> Result<(), String> { self.change(name, format!("{name} hdr {on}"), |screen| screen.hdr = if on { Hdr::On } else { Hdr::Off }) }
    fn set_mode(&self, name: &str, mode: &Mode) -> Result<(), String> { self.change(name, format!("{name} {}", mode.refresh), |screen| screen.mode = Some(mode.clone())) }
}

#[test]
fn a_desktop_switches_its_focused_screen_and_back() {
    let _turn = turn();
    let desktop = FakeDesktop::with(vec![Screen { primary: true, ..screen("DP-1", Hdr::Off) }, Screen { focused: true, ..screen("HDMI-A-1", Hdr::Off) }]);
    let before = desktop.screens().unwrap();
    let manager = desktop.manager();
    assert_eq!(manager.player_screen(), None);
    manager.capture_original_refresh_rate();
    assert_eq!(manager.set_hdr(true), Ok(()));
    // The focus wanders to the player's window, or to nothing while the mode changes.
    for screen in desktop.screens.lock().unwrap().iter_mut() { screen.focused = screen.name == "DP-1"; }
    assert_eq!(manager.set_refresh_rate(23.976), Ok(RefreshSwitch { changed: true, skipped_compatible_multiple: false, effective_rate: 23.976 }));
    assert_eq!(manager.player_screen().as_deref(), Some("HDMI-A-1"));
    assert!(!manager.player_must_send_hdr());
    assert_eq!((manager.set_hdr(false), manager.restore_refresh_rate()), (Ok(()), Ok(())));
    assert_eq!(desktop.told(), ["HDMI-A-1 hdr true", "HDMI-A-1 23976", "HDMI-A-1 hdr false", "HDMI-A-1 60000"]);
    assert_eq!(desktop.screens().unwrap()[1].mode, before[1].mode);
    assert!(!manager.needs_hdr_restore() && !manager.needs_refresh_restore() && manager.player_screen().is_none());
}

#[test]
fn hdr_the_user_keeps_on_stays_on() {
    let _turn = turn();
    let desktop = FakeDesktop::with(vec![screen("DP-1", Hdr::On)]);
    let manager = desktop.manager();
    assert_eq!(manager.set_hdr(true), Ok(()));
    assert!(!manager.needs_hdr_restore() && desktop.told().is_empty());
    assert_eq!(manager.set_hdr(false), Ok(()));
    assert!(!manager.needs_hdr_restore());
    drop(manager);
    assert!(desktop.told().is_empty());
}

#[test]
fn a_desktop_that_switches_by_itself_is_left_to_it() {
    let _turn = turn();
    let desktop = FakeDesktop::with(vec![screen("DP-1", Hdr::Automatic)]);
    let manager = desktop.manager();
    assert_eq!(manager.set_hdr(true), Ok(()));
    assert!(manager.player_must_send_hdr() && !manager.needs_hdr_restore() && desktop.told().is_empty());
    assert_eq!(manager.set_hdr(false), Ok(()));
    assert!(!manager.player_must_send_hdr() && !manager.needs_hdr_restore());
    drop(manager);
    assert!(desktop.told().is_empty());
}

#[test]
fn the_player_must_know_what_the_desktop_keeps_silent_about() {
    let _turn = turn();
    for before in [Hdr::Off, Hdr::On] {
        let desktop = Arc::new(FakeDesktop { screens: Mutex::new(vec![screen("DP-1", before)]), silent: true, ..FakeDesktop::default() });
        let manager = desktop.manager();
        manager.set_hdr(true).unwrap();
        assert!(manager.player_must_send_hdr());
        manager.set_hdr(false).unwrap();
        assert!(!manager.player_must_send_hdr());
        assert_eq!(desktop.screens().unwrap()[0].hdr, before);
    }
}

#[test]
fn a_screen_without_hdr_or_a_matching_mode_is_not_touched() {
    let _turn = turn();
    let desktop = FakeDesktop::with(vec![Screen { modes: vec![mode(60_000)], ..screen("DP-1", Hdr::Unsupported) }]);
    let manager = desktop.manager();
    assert!(matches!(manager.set_hdr(true), Err(DisplayError::Failed(_))));
    assert!(matches!(manager.set_refresh_rate(24.0), Err(DisplayError::Failed(_))));
    assert!(desktop.told().is_empty() && !manager.needs_hdr_restore() && !manager.needs_refresh_restore());
    // 60 Hz is a whole multiple of 30, and the best there is.
    assert_eq!(manager.set_refresh_rate(30.0), Ok(RefreshSwitch { changed: false, skipped_compatible_multiple: true, effective_rate: 60.0 }));
}

#[test]
fn a_switch_the_desktop_only_promised_is_a_failure() {
    let _turn = turn();
    let desktop = FakeDesktop::with(vec![screen("DP-1", Hdr::Off)]);
    *desktop.ignores.lock().unwrap() = true;
    let options = DisplayOptions { deadline: Duration::from_millis(500), desktop: Some(desktop.clone()), ..options() };
    let manager = DisplayManager::new(DisplaySettings::default(), options);
    assert_eq!(manager.set_hdr(true), Err(DisplayError::Failed("DP-1 did not switch".into())));
    assert!(!manager.needs_hdr_restore());
}

#[test]
fn a_switch_that_cannot_be_checked_still_goes_back() {
    let _turn = turn();
    let desktop = Arc::new(FakeDesktop { screens: Mutex::new(vec![screen("DP-1", Hdr::Off)]), goes_blind: true, ..FakeDesktop::default() });
    let options = DisplayOptions { deadline: Duration::from_millis(500), desktop: Some(desktop.clone()), ..options() };
    let manager = DisplayManager::new(DisplaySettings::default(), options);
    assert_eq!(manager.set_hdr(true), Err(DisplayError::Failed("DP-1 did not switch: no answer".into())));
    assert!(manager.needs_hdr_restore());
    // A restore that cannot be checked is tried again on quitting.
    assert!(manager.set_hdr(false).is_err() && manager.needs_hdr_restore());
    drop(manager);
    assert_eq!(desktop.told(), ["DP-1 hdr true", "DP-1 hdr false"]);
    assert_eq!(desktop.screens().unwrap()[0].hdr, Hdr::Off);
}

#[test]
fn a_restore_that_is_called_off_is_still_due() {
    let _turn = turn();
    let desktop = FakeDesktop::with(vec![screen("DP-1", Hdr::Off)]);
    let manager = Arc::new(desktop.manager());
    manager.set_hdr(true).unwrap();
    desktop.told();
    *desktop.slow.lock().unwrap() = Duration::from_millis(200);
    let restore = { let manager = manager.clone(); std::thread::spawn(move || manager.set_hdr(false)) };
    wait_until(|| !desktop.told.lock().unwrap().is_empty());
    manager.cancel_pending();
    assert_eq!(restore.join().unwrap(), Err(DisplayError::Superseded));
    assert!(manager.needs_hdr_restore());
}

#[test]
fn a_claim_ends_with_a_cancel() {
    let _turn = turn();
    let desktop = FakeDesktop::with(vec![screen("DP-1", Hdr::Off)]);
    let manager = Arc::new(desktop.manager());
    let old = manager.claim();
    manager.cancel_pending();
    old.capture_original_refresh_rate();
    assert_eq!(old.set_hdr(true), Err(DisplayError::Superseded));
    assert_eq!(old.set_refresh_rate(24.0), Err(DisplayError::Superseded));
    assert!(desktop.told().is_empty() && !manager.needs_hdr_restore() && !manager.needs_refresh_restore());
    assert_eq!(manager.claim().set_hdr(true), Ok(()));
}

#[test]
fn a_desktop_that_hangs_is_given_up_and_restored() {
    let _turn = turn();
    let desktop = FakeDesktop::with(vec![screen("DP-1", Hdr::Off)]);
    *desktop.slow.lock().unwrap() = Duration::from_millis(400);
    let options = DisplayOptions { deadline: Duration::from_millis(100), desktop: Some(desktop.clone()), ..options() };
    let manager = DisplayManager::new(DisplaySettings::default(), options);
    assert_eq!(manager.set_hdr(true), Err(DisplayError::TimedOut));
    assert!(manager.needs_hdr_restore(), "it may still have switched");
    *desktop.slow.lock().unwrap() = Duration::ZERO;
    drop(manager);
    assert_eq!(desktop.told(), ["DP-1 hdr true", "DP-1 hdr false"]);
    assert_eq!(desktop.screens().unwrap()[0].hdr, Hdr::Off);
}

#[test]
fn an_unplugged_screen_takes_its_settings_along() {
    let _turn = turn();
    let desktop = FakeDesktop::with(vec![Screen { focused: true, ..screen("HDMI-A-1", Hdr::Off) }, screen("DP-1", Hdr::Off)]);
    let manager = desktop.manager();
    manager.capture_original_refresh_rate();
    manager.set_hdr(true).unwrap();
    manager.set_refresh_rate(24.0).unwrap();
    desktop.told();
    desktop.screens.lock().unwrap().remove(0);
    assert_eq!((manager.set_hdr(false), manager.restore_refresh_rate()), (Err(DisplayError::ScreenAway), Err(DisplayError::ScreenAway)));
    assert!(desktop.told().is_empty(), "the other screen was never switched");
    // The next film goes on the other one, and only that goes back.
    manager.set_refresh_rate(24.0).unwrap();
    assert!(!manager.needs_hdr_restore() && manager.needs_refresh_restore());
    manager.restore_refresh_rate().unwrap();
    assert_eq!(desktop.told(), ["DP-1 24000", "DP-1 60000"]);
}

#[test]
fn a_screen_that_was_off_for_a_while_is_still_restored() {
    let _turn = turn();
    let desktop = FakeDesktop::with(vec![screen("HDMI-A-1", Hdr::Off)]);
    let manager = desktop.manager();
    manager.capture_original_refresh_rate();
    manager.set_hdr(true).unwrap();
    manager.set_refresh_rate(24.0).unwrap();
    let screen = desktop.screens.lock().unwrap().remove(0);
    assert_eq!((manager.set_hdr(false), manager.restore_refresh_rate()), (Err(DisplayError::ScreenAway), Err(DisplayError::ScreenAway)));
    desktop.screens.lock().unwrap().push(screen);
    assert_eq!((manager.set_hdr(false), manager.restore_refresh_rate()), (Ok(()), Ok(())));
    let now = desktop.screens().unwrap().remove(0);
    assert_eq!((now.hdr, now.mode.unwrap().refresh), (Hdr::Off, 60_000));
}

#[test]
fn a_command_goes_before_the_desktop() {
    let _turn = turn();
    let dir = Dir::new("mixed");
    let desktop = FakeDesktop::with(vec![screen("DP-1", Hdr::Off)]);
    let manager = desktop.manager();
    manager.set_settings(hdr(&format!("printf {{STATE}} >> {}", dir.marker().display())));
    manager.capture_original_refresh_rate();
    manager.set_hdr(true).unwrap();
    manager.set_refresh_rate(24.0).unwrap();
    assert_eq!((text(&dir.marker()).as_str(), desktop.told()), ("on", vec!["DP-1 24000".to_owned()]));
    // Quitting restores both, and waits for the desktop.
    manager.shutdown();
    assert_eq!((text(&dir.marker()).as_str(), desktop.told()), ("onoff", vec!["DP-1 60000".to_owned()]));
}
