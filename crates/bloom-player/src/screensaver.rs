//! When the screensaver starts and ends.

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use bloom_config::config::ScreensaverMode;
use bloom_config::{Config, Setting};
use bloom_rt::{Notifier, Observable, Subscription, TimerHandle, Timers};

use crate::state::{PlaybackState, PlayerState};

const DEBUG_VARIABLE: &str = "BLOOM_SCREENSAVER_DEBUG";
const DEBUG_TIMEOUT_VARIABLE: &str = "BLOOM_SCREENSAVER_DEBUG_TIMEOUT_MS";
const DEFAULT_DEBUG_TIMEOUT: Duration = Duration::from_secs(3);

/// `BLOOM_SCREENSAVER_DEBUG=1` turns the screensaver on with a short timeout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreensaverDebug {
    pub timeout: Option<Duration>,
}

impl ScreensaverDebug {
    pub fn from_env() -> Self { Self::parse(std::env::var(DEBUG_VARIABLE).ok().as_deref(), std::env::var(DEBUG_TIMEOUT_VARIABLE).ok().as_deref()) }

    pub fn parse(enabled: Option<&str>, timeout_ms: Option<&str>) -> Self {
        let on = enabled.is_some_and(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"));
        let timeout = timeout_ms
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|&ms| ms > 0)
            .map_or(DEFAULT_DEBUG_TIMEOUT, |ms| Duration::from_millis(ms.clamp(250, 60_000)));
        Self { timeout: on.then_some(timeout) }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreensaverState {
    pub is_active: bool,
    pub is_enabled: bool,
    pub mode: ScreensaverMode,
}

/// Starts after a while without input, unless something plays.
#[derive(Clone)]
pub struct Screensaver(Arc<Shared>);

struct Shared {
    config: Config,
    timers: Timers,
    debug: ScreensaverDebug,
    state: Observable<ScreensaverState>,
    inner: Mutex<Inner>,
    settings: Mutex<Option<Subscription>>,
}

#[derive(Default)]
struct Inner {
    timer: Option<TimerHandle>,
    window_visible: bool,
    signed_in: bool,
    playback_blocks: bool,
}

impl Screensaver {
    pub fn new(config: Config, timers: Timers, notifier: Notifier, debug: ScreensaverDebug) -> Self {
        let shared = Arc::new(Shared {
            state: Observable::new(ScreensaverState::default(), notifier),
            config,
            timers,
            debug,
            inner: Mutex::new(Inner { window_visible: true, ..Inner::default() }),
            settings: Mutex::default(),
        });
        let weak = Arc::downgrade(&shared);
        let subscription = shared.config.changes().subscribe(move |setting| {
            let Some(shared) = weak.upgrade() else { return };
            match setting {
                Setting::ScreensaverEnabled => {
                    shared.read_settings();
                    if !shared.is_enabled() { shared.dismiss(); }
                }
                Setting::ScreensaverMode => { shared.read_settings(); return; }
                Setting::ScreensaverTimeout => {}
                _ => return,
            }
            shared.schedule();
        });
        *shared.settings.lock().unwrap() = Some(subscription);
        shared.read_settings();
        Self(shared)
    }

    pub fn state(&self) -> &Observable<ScreensaverState> { &self.0.state }

    /// A key, button, pointer or touch. True when it only ended the screensaver and must do nothing else.
    pub fn note_activity(&self) -> bool {
        let ended = self.0.dismiss();
        self.0.schedule();
        ended
    }

    pub fn dismiss(&self) {
        if self.0.dismiss() { self.0.schedule(); }
    }

    /// Bloom's window is on screen, not minimised or covered.
    pub fn set_window_visible(&self, visible: bool) {
        self.0.set(|inner| std::mem::replace(&mut inner.window_visible, visible) != visible, !visible);
    }

    pub fn set_signed_in(&self, signed_in: bool) {
        self.0.set(|inner| std::mem::replace(&mut inner.signed_in, signed_in) != signed_in, !signed_in);
    }

    /// Call whenever the player publishes; only a change of what matters here does anything.
    pub fn set_player(&self, player: &PlayerState) {
        let blocks = matches!(player.playback, PlaybackState::Playing | PlaybackState::Loading | PlaybackState::Buffering)
            || player.awaiting_next_episode
            || player.sleep_timer.grace_remaining_seconds.is_some();
        self.0.set(|inner| std::mem::replace(&mut inner.playback_blocks, blocks) != blocks, blocks);
    }
}

impl Shared {
    fn is_enabled(&self) -> bool { self.debug.timeout.is_some() || self.config.screensaver_enabled() }

    fn timeout(&self) -> Duration {
        self.debug.timeout.unwrap_or_else(|| {
            let seconds = u64::try_from(self.config.screensaver_timeout_seconds()).unwrap_or(0);
            Duration::from_secs(seconds.clamp(15, 86_400))
        })
    }

    fn read_settings(&self) {
        let (is_enabled, mode) = (self.is_enabled(), self.config.screensaver_mode());
        self.state.update_if(|state| {
            let changed = (state.is_enabled, state.mode) != (is_enabled, mode);
            (state.is_enabled, state.mode) = (is_enabled, mode);
            changed
        });
    }

    fn set(self: &Arc<Self>, change: impl FnOnce(&mut Inner) -> bool, dismiss: bool) {
        if !change(&mut self.inner.lock().unwrap()) { return; }
        if dismiss { self.dismiss(); }
        self.schedule();
    }

    fn dismiss(&self) -> bool { self.state.update_if(|state| std::mem::replace(&mut state.is_active, false)) }

    fn can_start(&self, inner: &Inner) -> bool { self.is_enabled() && inner.window_visible && inner.signed_in && !inner.playback_blocks }

    fn schedule(self: &Arc<Self>) {
        let mut inner = self.inner.lock().unwrap();
        inner.timer = None;
        if self.state.read(|state| state.is_active) || !self.can_start(&inner) { return; }
        let weak: Weak<Self> = Arc::downgrade(self);
        inner.timer = Some(self.timers.after(self.timeout(), move || {
            let Some(shared) = weak.upgrade() else { return };
            let can_start = shared.can_start(&shared.inner.lock().unwrap());
            if can_start { shared.state.update_if(|state| !std::mem::replace(&mut state.is_active, true)); }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bloom_config::Paths;

    struct Fixture { saver: Screensaver, timers: Timers, config: Config, _directory: tempfile::TempDir }

    fn fixture(debug: ScreensaverDebug) -> Fixture {
        let (directory, timers) = (tempfile::tempdir().unwrap(), Timers::manual());
        let config = Config::open(Paths::under(directory.path()), timers.clone());
        config.set_screensaver_enabled(true);
        config.set_screensaver_timeout_seconds(60);
        let saver = Screensaver::new(config.clone(), timers.clone(), Notifier::new(), debug);
        saver.set_signed_in(true);
        Fixture { saver, timers, config, _directory: directory }
    }

    impl Fixture {
        fn active(&self) -> bool { self.saver.state().read(|state| state.is_active) }
        fn wait(&self, seconds: u64) { self.timers.advance(Duration::from_secs(seconds)); }
    }

    #[test]
    fn starts_after_the_timeout_and_input_only_ends_it() {
        let f = fixture(ScreensaverDebug::default());
        f.wait(59);
        assert!(!f.saver.note_activity(), "input before it starts acts as usual");
        f.wait(59);
        assert!(!f.active());
        f.wait(1);
        assert!(f.active());
        assert!(f.saver.note_activity());
        assert!(!f.active());
        f.wait(60);
        assert!(f.active(), "it starts again");
    }

    #[test]
    fn stays_away_while_something_plays() {
        let f = fixture(ScreensaverDebug::default());
        let mut player = PlayerState { playback: PlaybackState::Playing, ..PlayerState::default() };
        f.saver.set_player(&player);
        f.wait(600);
        assert!(!f.active());
        player.playback = PlaybackState::Paused;
        f.saver.set_player(&player);
        f.wait(60);
        assert!(f.active(), "a paused video does not hold it back");
        player.sleep_timer.grace_remaining_seconds = Some(30);
        f.saver.set_player(&player);
        assert!(!f.active(), "the sleep timer's question must be seen");
        player.sleep_timer.grace_remaining_seconds = None;
        player.awaiting_next_episode = true;
        f.saver.set_player(&player);
        f.wait(600);
        assert!(!f.active());
    }

    #[test]
    fn needs_a_visible_window_and_a_login() {
        let f = fixture(ScreensaverDebug::default());
        f.wait(60);
        f.saver.set_window_visible(false);
        assert!(!f.active());
        f.wait(600);
        assert!(!f.active());
        f.saver.set_window_visible(true);
        f.wait(60);
        assert!(f.active());
        f.saver.set_signed_in(false);
        assert!(!f.active());
        f.wait(600);
        assert!(!f.active());
    }

    #[test]
    fn follows_its_settings() {
        let f = fixture(ScreensaverDebug::default());
        f.config.set_screensaver_mode(ScreensaverMode::Black);
        assert_eq!(f.saver.state().read(|state| state.mode), ScreensaverMode::Black);
        f.wait(60);
        f.config.set_screensaver_enabled(false);
        assert!(!f.active());
        f.wait(600);
        assert!(!f.active());
        f.config.set_screensaver_enabled(true);
        f.config.set_screensaver_timeout_seconds(120);
        f.wait(119);
        assert!(!f.active());
        f.wait(1);
        assert!(f.active());
    }

    #[test]
    fn debug_variables_force_a_short_timeout() {
        assert_eq!(ScreensaverDebug::parse(None, Some("500")).timeout, None);
        assert_eq!(ScreensaverDebug::parse(Some(" ON "), None).timeout, Some(Duration::from_secs(3)));
        assert_eq!(ScreensaverDebug::parse(Some("1"), Some("5")).timeout, Some(Duration::from_millis(250)));
        assert_eq!(ScreensaverDebug::parse(Some("yes"), Some("999999")).timeout, Some(Duration::from_secs(60)));
        assert_eq!(ScreensaverDebug::parse(Some("0"), None).timeout, None);
        let f = fixture(ScreensaverDebug { timeout: Some(Duration::from_millis(500)) });
        f.config.set_screensaver_enabled(false);
        f.timers.advance(Duration::from_millis(500));
        assert!(f.active());
    }
}
