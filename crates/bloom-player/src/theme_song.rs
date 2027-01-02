//! The theme song on a series page.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bloom_config::{Config, Setting};
use bloom_mpv::audio::AudioOutputService;
use bloom_mpv::{BackendEvent, EndFileReason, Launch, PlayerBackend};
use bloom_rt::{Executor, Notifier, Observable, Signal, Subscription, TimerHandle, Timers};
use serde_json::json;
use url::Url;

use crate::api::{ThemeSongApi, ThemeSongs};
use crate::state::PlayerState;

const FADE: Duration = Duration::from_millis(450);
const FADE_STEPS: u32 = 15;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(45);
/// Linear loudness of the setting's levels.
const LEVELS: [f64; 5] = [0.0, 0.15, 0.35, 0.55, 0.75];

#[derive(Clone, PartialEq, Eq)]
pub enum ThemeSource {
    Url(Url),
    Bytes(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeAudioEvent {
    /// The song ran to its end.
    Ended,
    /// It stopped for another reason.
    Stopped,
}

/// Plays one song. Calls return at once; events come from another thread than the caller's.
pub trait ThemeAudio: Send + Sync {
    fn play(&self, source: ThemeSource, volume: f64, repeat: bool);
    fn set_volume(&self, volume: f64);
    fn set_repeat(&self, repeat: bool);
    fn stop(&self);
    fn events(&self) -> &Signal<ThemeAudioEvent>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThemeSongState {
    pub series_id: String,
    pub is_playing: bool,
    pub repeats: bool,
}

#[derive(Clone)]
pub struct ThemeSongPlayer(Arc<Shared>);

struct Shared {
    api: Arc<dyn ThemeSongApi>,
    audio: Arc<dyn ThemeAudio>,
    config: Config,
    timers: Timers,
    executor: Executor,
    state: Observable<ThemeSongState>,
    inner: Mutex<Inner>,
    subscriptions: Mutex<Vec<Subscription>>,
}

#[derive(Default)]
struct Inner {
    /// Changes with every song and stop, so late answers are recognised.
    generation: u64,
    pending: Option<String>,
    single_use: bool,
    fade: Option<TimerHandle>,
    level: usize,
    video_active: bool,
}

impl ThemeSongPlayer {
    pub fn new(api: Arc<dyn ThemeSongApi>, audio: Arc<dyn ThemeAudio>, config: Config, timers: Timers, executor: Executor, notifier: Notifier) -> Self {
        let state = ThemeSongState { repeats: config.theme_song_loop(), ..ThemeSongState::default() };
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner { level: level(&config), ..Inner::default() }),
            state: Observable::new(state, notifier),
            api,
            audio,
            config,
            timers,
            executor,
            subscriptions: Mutex::default(),
        });
        let weak = Arc::downgrade(&shared);
        let audio_events = shared.audio.events().subscribe(move |event| {
            if let Some(shared) = weak.upgrade() { shared.audio_event(*event); }
        });
        let weak = Arc::downgrade(&shared);
        let settings = shared.config.changes().subscribe(move |setting| {
            let Some(shared) = weak.upgrade() else { return };
            match setting {
                Setting::ThemeSongVolume => shared.apply_volume(),
                Setting::ThemeSongLoop => shared.set_repeat(shared.config.theme_song_loop()),
                _ => {}
            }
        });
        *shared.subscriptions.lock().unwrap() = vec![audio_events, settings];
        Self(shared)
    }

    pub fn state(&self) -> &Observable<ThemeSongState> { &self.0.state }

    /// Plays the theme of a series. The one already playing goes on.
    pub fn play(&self, series_id: &str) {
        let shared = &self.0;
        if series_id.is_empty() || shared.config.theme_song_volume() <= 0 { return self.fade_out_and_stop(); }
        shared.set_repeat(shared.config.theme_song_loop());
        shared.apply_volume();
        let inner = shared.lock();
        if inner.video_active { return; }
        if inner.fade.is_none() && shared.state.read(|state| state.is_playing && state.series_id == series_id) { return; }
        shared.look_up(inner, series_id.to_owned());
    }

    pub fn stop(&self) { self.0.reset(&mut self.0.lock(), true); }

    pub fn fade_out_and_stop(&self) {
        let mut inner = self.0.lock();
        // A song still being looked up must not start later.
        inner.pending = None;
        if self.0.state.read(|state| state.is_playing) {
            let from = LEVELS[inner.level];
            self.0.fade(&mut inner, from, 0);
        } else {
            self.0.reset(&mut inner, true);
        }
    }

    pub fn set_repeat(&self, repeat: bool) { self.0.set_repeat(repeat); }

    /// Call whenever the player publishes: a video silences the theme at once.
    pub fn set_player(&self, player: &PlayerState) {
        let mut inner = self.0.lock();
        let was_active = std::mem::replace(&mut inner.video_active, player.is_active);
        let started = player.is_active && !was_active;
        if started { self.0.reset(&mut inner, true); }
    }
}

fn level(config: &Config) -> usize { usize::try_from(config.theme_song_volume()).unwrap_or(0).min(LEVELS.len() - 1) }

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> { self.inner.lock().unwrap() }

    fn set_state(&self, change: impl FnOnce(&mut ThemeSongState)) {
        self.state.update_if(|state| {
            let before = state.clone();
            change(state);
            *state != before
        });
    }

    fn look_up(self: &Arc<Self>, mut inner: MutexGuard<'_, Inner>, series: String) {
        inner.pending = Some(series.clone());
        // The answer needs the lock, and may come before `spawn` returns.
        drop(inner);
        let shared = self.clone();
        self.executor.spawn(move || {
            let songs = shared.api.theme_songs(&series).unwrap_or_default();
            shared.found(&series, songs);
        });
    }

    fn found(self: &Arc<Self>, series: &str, songs: ThemeSongs) {
        let mut inner = self.lock();
        if inner.pending.as_deref() != Some(series) { return; }
        self.reset(&mut inner, false);
        let Some(url) = songs.urls.into_iter().next().filter(|_| inner.level > 0) else { return self.reset(&mut inner, true) };
        inner.single_use = songs.single_use;
        self.set_state(|state| state.series_id = series.to_owned());
        if !songs.single_use { return self.start(&inner, ThemeSource::Url(url)); }
        let (shared, generation) = (self.clone(), inner.generation);
        drop(inner);
        self.executor.spawn(move || {
            let song = shared.api.download_theme(&url, MAX_BYTES, DOWNLOAD_DEADLINE);
            let mut inner = shared.lock();
            if inner.generation != generation { return; }
            match song {
                Ok(bytes) if !bytes.is_empty() && bytes.len() <= MAX_BYTES => shared.start(&inner, ThemeSource::Bytes(bytes)),
                _ => shared.reset(&mut inner, true),
            }
        });
    }

    fn start(&self, inner: &Inner, source: ThemeSource) {
        let repeat = self.state.read(|state| state.repeats) && !inner.single_use;
        self.audio.play(source, LEVELS[inner.level], repeat);
        self.set_state(|state| state.is_playing = true);
    }

    /// Silence. `forget` also forgets whose song it was.
    fn reset(&self, inner: &mut Inner, forget: bool) {
        inner.generation += 1;
        inner.fade = None;
        inner.pending = None;
        inner.single_use = false;
        if self.state.read(|state| state.is_playing) { self.audio.stop(); }
        self.set_state(|state| {
            state.is_playing = false;
            if forget { state.series_id.clear(); }
        });
    }

    fn fade(self: &Arc<Self>, inner: &mut Inner, from: f64, step: u32) {
        let (weak, generation) = (Arc::downgrade(self), inner.generation);
        inner.fade = Some(self.timers.after(FADE / FADE_STEPS, move || {
            let Some(shared) = weak.upgrade() else { return };
            let mut inner = shared.lock();
            if inner.generation != generation || inner.fade.is_none() { return; }
            let step = step + 1;
            if step == FADE_STEPS { return shared.reset(&mut inner, true); }
            // Falls fast, then settles.
            shared.audio.set_volume(from * (1.0 - f64::from(step) / f64::from(FADE_STEPS)).powi(3));
            shared.fade(&mut inner, from, step);
        }));
    }

    fn apply_volume(self: &Arc<Self>) {
        let mut inner = self.lock();
        let before = std::mem::replace(&mut inner.level, level(&self.config));
        // Fading back in counts as a change.
        if inner.fade.take().is_none() && inner.level == before { return; }
        if !self.state.read(|state| state.is_playing) { return; }
        if inner.level == 0 { self.reset(&mut inner, true); } else { self.audio.set_volume(LEVELS[inner.level]); }
    }

    fn set_repeat(&self, repeat: bool) {
        let inner = self.lock();
        if self.state.read(|state| state.repeats) == repeat { return; }
        self.set_state(|state| state.repeats = repeat);
        if self.state.read(|state| state.is_playing) { self.audio.set_repeat(repeat && !inner.single_use); }
    }

    fn audio_event(self: &Arc<Self>, event: ThemeAudioEvent) {
        let mut inner = self.lock();
        let (series, repeats) = self.state.read(|state| (if state.is_playing { state.series_id.clone() } else { String::new() }, state.repeats));
        if series.is_empty() { return; }
        if event == ThemeAudioEvent::Ended && inner.single_use && repeats && inner.fade.is_none() {
            // A new grant is needed to hear it again.
            self.look_up(inner, series);
        } else {
            self.reset(&mut inner, false);
        }
    }
}

/// Plays themes through a second, picture-less player.
pub struct MpvThemeAudio {
    backend: Arc<dyn PlayerBackend>,
    executable: String,
    output: Arc<AudioOutputService>,
    events: Signal<ThemeAudioEvent>,
    /// The downloaded song; mpv reads it while it plays.
    file: Mutex<Option<tempfile::NamedTempFile>>,
    /// The output it plays on.
    device: Arc<Mutex<String>>,
    _subscriptions: [Subscription; 2],
}

impl MpvThemeAudio {
    /// `backend` must be one of its own, not the video player's.
    pub fn new(backend: Arc<dyn PlayerBackend>, executable: String, output: Arc<AudioOutputService>) -> Self {
        let events = Signal::new();
        let sender = events.clone();
        let subscription = backend.events().subscribe(move |event| match event {
            BackendEvent::PlaybackEnded { reason: EndFileReason::Eof, .. } => sender.emit(ThemeAudioEvent::Ended),
            BackendEvent::PlaybackEnded { reason: EndFileReason::Error, .. } | BackendEvent::Error { .. } => sender.emit(ThemeAudioEvent::Stopped),
            _ => {}
        });
        let device = Arc::new(Mutex::new(String::new()));
        // Its output changes with the player's. The output holds this, so it must not be held in turn.
        let (player, known, place) = (backend.clone(), Arc::downgrade(&output), device.clone());
        let output_events = output.events().subscribe(move |_| {
            let Some(output) = known.upgrade().filter(|_| player.is_running()) else { return };
            let now = output.device_resolution().device;
            let mut device = place.lock().unwrap();
            if *device == now { return; }
            player.send(vec![json!("set_property"), json!("audio-device"), json!(now)]);
            *device = now;
        });
        Self { backend, executable, output, events, file: Mutex::default(), device, _subscriptions: [subscription, output_events] }
    }
}

/// mpv's volume is cubic; the levels are linear.
pub(crate) fn mpv_volume(volume: f64) -> f64 { (volume.clamp(0.0, 1.0).cbrt() * 1000.0).round() / 10.0 }

impl ThemeAudio for MpvThemeAudio {
    fn play(&self, source: ThemeSource, volume: f64, repeat: bool) {
        let mut file = self.file.lock().unwrap();
        *file = None;
        let url = match source {
            ThemeSource::Url(url) => url.to_string(),
            ThemeSource::Bytes(bytes) => {
                let saved = tempfile::Builder::new().prefix("bloom-theme-").tempfile().and_then(|saved| {
                    std::fs::write(saved.path(), &bytes)?;
                    Ok(saved)
                });
                let Ok(saved) = saved else {
                    log::warn!(target: "bloom.playback", "Cannot store the theme song");
                    return;
                };
                let path = saved.path().to_string_lossy().into_owned();
                *file = Some(saved);
                path
            }
        };
        let device = self.output.device_resolution().device;
        self.device.lock().unwrap().clone_from(&device);
        let args = vec![
            "--no-config".into(),
            "--no-video".into(),
            "--force-window=no".into(),
            "--no-terminal".into(),
            "--idle=no".into(),
            format!("--volume={}", mpv_volume(volume)),
            format!("--loop-file={}", if repeat { "inf" } else { "no" }),
            format!("--audio-device={device}"),
        ];
        self.backend.start(Launch { executable: self.executable.clone(), args, url });
    }

    fn set_volume(&self, volume: f64) { self.backend.send(vec![json!("set_property"), json!("volume"), json!(mpv_volume(volume))]); }

    fn set_repeat(&self, repeat: bool) {
        self.backend.send(vec![json!("set_property"), json!("loop-file"), json!(if repeat { "inf" } else { "no" })]);
    }

    fn stop(&self) { self.backend.stop(); }

    fn events(&self) -> &Signal<ThemeAudioEvent> { &self.events }
}

#[cfg(test)]
mod tests;
