//! The playback session's state, owned by one thread.
//!
//! Everything that happens (calls from the handle, mpv events, timers, finished work) arrives as
//! a [`Job`] on one queue, so no method here needs a lock and nothing here waits. Slow work goes
//! out through [`Controller::work`] and comes back as a job; whoever starts it checks on return
//! that it still matters, because the viewer may have started something else.

mod audio;
mod events;
mod launch;
mod next;
pub(crate) mod previews;
mod recovery;
mod replan;
mod reports;
pub(crate) mod request;
mod segments;
mod shuffling;
mod sleep;
pub(crate) mod subtitles;
mod terminal;
#[cfg(test)]
mod tests;
pub(crate) mod tracks;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use bloom_config::track_preferences::{TitleKind, TitlePreferences, TrackPreferences};
use bloom_config::{Config, Setting};
use bloom_models::{MediaItem, MediaRef, MediaSource, PlaybackDescriptor};
use bloom_mpv::audio::AudioOutputService;
use bloom_mpv::seek_preview::LocalSeekPreview;
use bloom_mpv::trickplay::TrickplayProcessor;
use bloom_mpv::{DisplayManager, LINUX_LIBMPV, PlayerBackend, VideoOutput};
use bloom_policy::completion::ContentKind;
use bloom_policy::segments::{AutoSkip, SkipTracker};
use bloom_policy::still_watching::AutoplayChain;
use bloom_policy::versions::{VersionAffinity, VersionOption};
use bloom_rt::{Notifier, Observable, Signal, Subscription, TimerHandle, Timers};
use serde_json::{Value, json};

use crate::api::PlaybackApi;
use crate::shuffle::{ShuffleSession, ShuffleState};
use crate::state::{Overlay, PlaybackChapter, PlaybackState, PlayerEvent, PlayerState, TrackOption};

pub(crate) use audio::AudioRun;
pub(crate) use next::NextEpisode;
pub(crate) use previews::Previews;
pub(crate) use recovery::Recovery;
pub(crate) use replan::Replans;
pub(crate) use reports::Reports;
pub(crate) use request::Requests;
pub(crate) use shuffling::Shuffling;
pub(crate) use sleep::SleepRun;
pub(crate) use subtitles::Subtitles;
pub(crate) use terminal::{DisplayRestore, Terminal};
pub(crate) use tracks::TrackWrites;

const LOADING_TIMEOUT: Duration = Duration::from_secs(30);
const REMOTE_MOUNT_TIMEOUT: Duration = Duration::from_secs(300);
const BUFFERING_TIMEOUT: Duration = Duration::from_secs(60);
const VOLUME_SAVE_DELAY: Duration = Duration::from_millis(250);
pub(crate) const MAX_VOLUME: i32 = 200;

pub(crate) type Job = Box<dyn FnOnce(&mut Controller) + Send>;

/// Where slow work runs. Work of one lane may overlap, except on [`Lane::Display`], which must
/// run in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lane {
    Server,
    /// Display commands take seconds and must not overtake each other.
    Display,
    /// Trickplay tiles and frames.
    Previews,
}

pub type Spawn = Arc<dyn Fn(Lane, Box<dyn FnOnce() + Send>) + Send + Sync>;

/// What the player is made of.
pub struct PlayerOptions {
    pub api: Arc<dyn PlaybackApi>,
    pub config: Config,
    pub track_preferences: TrackPreferences,
    pub backend: Arc<dyn PlayerBackend>,
    /// Makes the external mpv backend, used when the embedded one on Linux cannot draw.
    pub external_backend: Box<dyn Fn() -> Arc<dyn PlayerBackend> + Send>,
    pub display: Arc<DisplayManager>,
    pub audio_output: Arc<AudioOutputService>,
    pub trickplay: Arc<TrickplayProcessor>,
    pub seek_previews: Arc<LocalSeekPreview>,
    pub timers: Timers,
    pub notifier: Notifier,
    /// The mpv program: a name to find on `PATH` or a path.
    pub mpv: String,
    pub spawn: Spawn,
}

#[derive(Clone)]
pub(crate) struct Queue(mpsc::Sender<Job>);

impl Queue {
    pub fn new() -> (Self, mpsc::Receiver<Job>) {
        let (sender, receiver) = mpsc::channel();
        (Self(sender), receiver)
    }

    /// False when the player is gone.
    pub fn post(&self, job: impl FnOnce(&mut Controller) + Send + 'static) -> bool { self.0.send(Box::new(job)).is_ok() }
}

/// A timer whose job never runs once it is dropped, even when it had already fired and waits in
/// the queue.
pub(crate) struct Timer { alive: Arc<AtomicBool>, _handle: TimerHandle }

impl Drop for Timer {
    fn drop(&mut self) { self.alive.store(false, Ordering::Release); }
}

/// One file of the playing title. Most titles have one.
#[derive(Clone, Default)]
pub(crate) struct Part {
    pub item_id: String,
    pub source: MediaSource,
    pub descriptor: PlaybackDescriptor,
    /// The session is opened only shortly before this part plays.
    pub is_deferred: bool,
    pub audio: Option<i32>,
    pub subtitle: Option<i32>,
    pub audio_tracks: Arc<Vec<TrackOption>>,
    pub subtitle_tracks: Arc<Vec<TrackOption>>,
    pub downloads: Vec<TrackOption>,
    pub duration_ms: i64,
    /// Where it starts within the title.
    pub offset_ms: i64,
}

impl Part {
    pub fn carries_source_tracks(&self) -> bool { self.descriptor.stream.carries_source_tracks }

    /// Seconds the stream's clock starts after the file's.
    pub fn timeline_offset(&self) -> f64 { self.descriptor.stream.timeline_offset_ms as f64 / 1000.0 }

    pub fn subtitle_track(&self, index: i32) -> Option<&TrackOption> { self.subtitle_tracks.iter().find(|track| track.index == index) }

    /// The number a source track has in mpv.
    pub fn mpv_track(&self, kind: bloom_policy::tracks::TrackKind, index: Option<i32>) -> Option<i64> {
        let index = index.filter(|&index| index >= 0)?;
        self.tracks_in_stream(kind).iter().position(|&track| track == index).map(|position| position as i64 + 1)
    }

    pub fn source_track(&self, kind: bloom_policy::tracks::TrackKind, mpv: i64) -> Option<i32> {
        self.tracks_in_stream(kind).get(usize::try_from(mpv).ok()?.checked_sub(1)?).copied()
    }

    fn tracks_in_stream(&self, kind: bloom_policy::tracks::TrackKind) -> Vec<i32> {
        let audio = kind == bloom_policy::tracks::TrackKind::Audio;
        let stream = &self.descriptor.stream;
        if !stream.carries_source_tracks {
            // A packaged stream numbers only the tracks it carries.
            return if audio { stream.delivered_audio_tracks.clone() } else { stream.delivered_subtitle_tracks.clone() };
        }
        // mpv numbers a file's own subtitles; external ones get theirs when they are added.
        if audio {
            self.source.audio_streams().map(|stream| stream.index).filter(|&index| index >= 0).collect()
        } else {
            self.source.subtitle_streams().filter(|stream| !stream.is_external).map(|stream| stream.index).filter(|&index| index >= 0).collect()
        }
    }
}

/// The title that plays, or is about to. Gone when playback ends.
#[derive(Default)]
pub(crate) struct Play {
    pub item_id: String,
    pub series_id: String,
    pub season_id: String,
    pub library_id: String,
    pub is_movie: bool,
    pub content: ContentKind,
    pub is_shuffle: bool,
    pub overlay: Arc<Overlay>,
    pub parts: Vec<Part>,
    pub active: usize,
    /// mpv's playlist starts at this part after the stream was replaced.
    pub playlist_offset: usize,
    pub url: String,
    pub start_ms: i64,
    pub versions: Arc<Vec<VersionOption>>,
    /// Track choices of this season apply until the new season has its own.
    pub carry_season_id: String,

    /// Seconds into the title, over all parts.
    pub position: f64,
    /// Seconds into the active part.
    pub part_position: f64,
    pub duration: f64,
    pub cache_end: f64,
    /// Where to go once mpv can seek.
    pub queued_seek: Option<f64>,
    pub waits_for_position: bool,
    /// mpv's own track choice is not the viewer's until playback runs.
    pub applying_initial_tracks: bool,
    pub waits_for_initial_cache: bool,

    pub chapters: Arc<Vec<PlaybackChapter>>,
    pub segments: Arc<Vec<bloom_models::MediaSegment>>,
    pub skip: SkipTracker,

    pub reported_start: bool,
    pub report_on_next_position: bool,
    /// A shuffle pick plays from 0; until it passes its old resume point, that is what is reported.
    pub resume_floor_ms: i64,

    pub subtitle_delay_ms: i32,
    pub delay_overrides: HashMap<String, i32>,
    /// Later parts still to be added to mpv's playlist once it runs.
    pub append_urls: Vec<String>,
}

impl Play {
    pub fn part(&self) -> Option<&Part> { self.parts.get(self.active) }
    pub fn part_mut(&mut self) -> Option<&mut Part> { self.parts.get_mut(self.active) }
    pub fn part_offset(&self) -> f64 { self.part().map_or(0.0, |part| part.offset_ms as f64 / 1000.0) }
    pub fn audio(&self) -> Option<i32> { self.part().and_then(|part| part.audio) }
    pub fn subtitle(&self) -> Option<i32> { self.part().and_then(|part| part.subtitle) }
    pub fn position_ms(&self) -> i64 { (self.position * 1000.0).round() as i64 }
    pub fn play_session_id(&self) -> &str { self.part().map_or("", |part| &part.descriptor.playback_session_id) }
    /// The item whose file plays; a part may be an item of its own.
    pub fn part_item_id(&self) -> &str { self.part().map_or(&self.item_id, |part| &part.item_id) }
}

pub(crate) struct Controller {
    pub api: Arc<dyn PlaybackApi>,
    pub config: Config,
    pub track_preferences: TrackPreferences,
    pub backend: Arc<dyn PlayerBackend>,
    external_backend: Box<dyn Fn() -> Arc<dyn PlayerBackend> + Send>,
    /// The embedded backend could not draw and is being replaced once it stopped.
    pub replacing_backend: bool,
    tried_replacing_backend: bool,
    pub display: Arc<DisplayManager>,
    pub audio_output: Arc<AudioOutputService>,
    pub timers: Timers,
    pub mpv: String,
    spawn: Spawn,
    queue: Queue,
    backend_events: Option<Subscription>,
    _subscriptions: Vec<Subscription>,

    pub published: Observable<PlayerState>,
    pub events: Signal<PlayerEvent>,
    /// Sent after the state they belong to is published.
    outbox: RefCell<Vec<PlayerEvent>>,
    /// The backend as the handle's callers see it.
    pub shared_backend: Arc<Mutex<Arc<dyn PlayerBackend>>>,
    /// From starting mpv until it reported its end, whatever it still reports before that.
    pub mpv_runs: bool,
    /// Bloom quits: nothing is kept for later. Runs once the rest is done.
    closing: Option<Box<dyn FnOnce() + Send>>,
    left: bool,

    pub state: PlaybackState,
    pub attempt: u64,
    pub error: String,
    pub error_is_recoverable: bool,
    pub play: Play,
    pub volume: i32,
    pub muted: bool,
    pub buffering_percent: u8,
    pub loading_timer: Option<Timer>,
    pub buffering_timer: Option<Timer>,
    pub buffering_since: Duration,
    pub volume_timer: Option<Timer>,
    /// Which version the viewer picks among, remembered for the next episode.
    pub affinity: Option<VersionAffinity>,
    pub autoplay_chain: AutoplayChain,
    pub still_watching_prompt: bool,
    pub awaiting_next_episode: bool,

    pub audio: AudioRun,
    pub subtitles: Subtitles,
    pub track_writes: TrackWrites,
    pub replans: Replans,
    pub reports: Reports,
    pub requests: Requests,
    pub terminal: Terminal,
    pub restore: DisplayRestore,
    pub next: NextEpisode,
    pub recovery: Recovery,
    pub sleep: SleepRun,
    pub shuffle: ShuffleSession,
    pub shuffling: Shuffling,
    pub previews: Previews,
}

impl Controller {
    pub fn new(options: PlayerOptions, queue: Queue) -> Self {
        let published = Observable::new(PlayerState::default(), options.notifier);
        let mut subscriptions = Vec::new();
        let q = queue.clone();
        subscriptions.push(options.config.changes().subscribe(move |setting| {
            let setting = setting.clone();
            if matches!(
                setting,
                Setting::SubtitleAppearance | Setting::AudioDelay | Setting::AudioOutputDevice | Setting::AudioExclusiveMode
                    | Setting::AudioPassthrough | Setting::UseServerTrackPreferences | Setting::Connections | Setting::LinuxHdrCommand
                    | Setting::LinuxRefreshRateCommand | Setting::WindowsCustomHdrCommand | Setting::SkipRefreshRateOnCompatibleMultiple
            ) {
                q.post(move |c| c.setting_changed(&setting));
            }
        }));
        let q = queue.clone();
        subscriptions.push(options.audio_output.events().subscribe(move |event| {
            let event = *event;
            q.post(move |c| c.audio_output_event(event));
        }));
        let q = queue.clone();
        subscriptions.push(options.seek_previews.events().subscribe(move |event| {
            let event = *event;
            q.post(move |c| c.seek_preview_event(event));
        }));
        let mut controller = Self {
            volume: options.config.playback_volume(),
            muted: options.config.playback_muted(),
            previews: Previews::new(options.trickplay, options.seek_previews),
            api: options.api,
            config: options.config,
            track_preferences: options.track_preferences,
            shared_backend: Arc::new(Mutex::new(options.backend.clone())),
            backend: options.backend,
            external_backend: options.external_backend,
            replacing_backend: false,
            tried_replacing_backend: false,
            display: options.display,
            audio_output: options.audio_output,
            timers: options.timers,
            mpv: options.mpv,
            spawn: options.spawn,
            queue,
            backend_events: None,
            _subscriptions: subscriptions,
            published,
            events: Signal::new(),
            outbox: RefCell::default(),
            mpv_runs: false,
            closing: None,
            left: false,
            state: PlaybackState::Idle,
            attempt: 0,
            error: String::new(),
            error_is_recoverable: false,
            play: Play::default(),
            buffering_percent: 0,
            loading_timer: None,
            buffering_timer: None,
            buffering_since: Duration::ZERO,
            volume_timer: None,
            affinity: None,
            autoplay_chain: AutoplayChain::default(),
            still_watching_prompt: false,
            awaiting_next_episode: false,
            audio: AudioRun::default(),
            subtitles: Subtitles::default(),
            track_writes: TrackWrites::default(),
            replans: Replans::default(),
            reports: Reports::default(),
            requests: Requests::default(),
            terminal: Terminal::default(),
            restore: DisplayRestore::default(),
            next: NextEpisode::default(),
            recovery: Recovery::default(),
            sleep: SleepRun::default(),
            shuffle: ShuffleSession::new(),
            shuffling: Shuffling::default(),
        };
        controller.apply_display_settings();
        controller.connect_backend();
        controller.apply_audio_settings();
        controller.prepare_audio();
        controller.publish();
        controller
    }

    /// One queued job, then the picture of the state for the UI.
    pub fn run(&mut self, job: Job) {
        job(self);
        self.publish();
        if self.closing.is_some() { self.finish_closing(); }
        for event in self.outbox.take() { self.events.emit(event); }
    }

    pub fn emit(&self, event: PlayerEvent) { self.outbox.borrow_mut().push(event); }

    fn connect_backend(&mut self) {
        let queue = self.queue.clone();
        self.backend_events = Some(self.backend.events().subscribe(move |event| {
            let event = event.clone();
            queue.post(move |c| c.backend_event(event));
        }));
        // Probes mpv, and lists audio devices, so the first playback plans for real ones.
        self.backend.prepare_runtime(&self.mpv);
        if !self.backend.is_running() { self.backend.refresh_audio_devices(); }
    }

    // --- Helpers ---

    /// Runs `job` elsewhere and `done` here with its result.
    pub fn work<T: Send + 'static>(
        &self, lane: Lane, job: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        let queue = self.queue.clone();
        (self.spawn)(lane, Box::new(move || {
            let result = job();
            queue.post(move |c| done(c, result));
        }));
    }

    /// Asks the server and continues here with the answer.
    pub fn ask<T: Send + 'static>(
        &self, call: impl FnOnce(&dyn PlaybackApi) -> T + Send + 'static, done: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        let api = self.api.clone();
        self.work(Lane::Server, move || call(&*api), done);
    }

    pub fn after(&self, delay: Duration, job: impl FnOnce(&mut Self) + Send + 'static) -> Timer {
        let (alive, queue) = (Arc::new(AtomicBool::new(true)), self.queue.clone());
        let still = alive.clone();
        let handle = self.timers.after(delay, move || {
            queue.post(move |c| if still.load(Ordering::Acquire) { job(c); });
        });
        Timer { alive, _handle: handle }
    }

    /// Runs `job` after what is queued already.
    pub fn later(&self, job: impl FnOnce(&mut Self) + Send + 'static) { self.queue.post(job); }

    pub fn set_mpv(&self, property: &str, value: impl Into<Value>) { self.backend.send(vec![json!("set_property"), json!(property), value.into()]); }

    pub fn command(&self, words: &[&str]) { self.backend.send(words.iter().map(|word| json!(word)).collect()); }

    /// Text on mpv's own screen. An embedded video has Bloom's overlay for that.
    pub fn show_osd(&self, text: &str, milliseconds: u32) {
        if self.has_own_window() && self.backend.is_running() {
            self.backend.send(vec![json!("show-text"), json!(text), json!(milliseconds)]);
        }
    }

    pub fn has_own_window(&self) -> bool { self.backend.video_output() == VideoOutput::OwnWindow }

    pub fn is_closing(&self) -> bool { self.closing.is_some() || self.left }

    /// Playing, or waiting for the server to come back to go on.
    pub fn is_active(&self) -> bool { self.state.is_running() || (self.state == PlaybackState::Error && self.recovery.context.is_some()) }

    pub fn is_shuffle_playback(&self) -> bool { self.play.is_shuffle && self.shuffle.is_active() }

    pub fn media(&self, item_id: &str) -> MediaRef { MediaRef::new(self.api.connection_id(), item_id) }

    pub fn auto_skip(&self) -> AutoSkip {
        // Only while it plays: a paused seek into an intro stays there.
        let allowed = !matches!(self.state, PlaybackState::Paused | PlaybackState::Idle | PlaybackState::Error);
        AutoSkip { intro: allowed && self.config.auto_skip_intro(), outro: allowed && self.config.auto_skip_outro() }
    }

    /// Whose saved track choices apply: the season's, or a movie's own.
    pub fn preference_scope(&self) -> Option<(TitleKind, String)> {
        if !self.play.season_id.is_empty() {
            Some((TitleKind::Season, self.play.season_id.clone()))
        } else if self.play.series_id.is_empty() && !self.play.item_id.is_empty() {
            Some((TitleKind::Movie, self.play.item_id.clone()))
        } else {
            None
        }
    }

    pub fn edit_preferences(&self, change: impl FnOnce(&mut TitlePreferences)) {
        let Some((kind, id)) = self.preference_scope() else { return };
        let mut preferences = self.track_preferences.get(kind, &id);
        change(&mut preferences);
        self.track_preferences.set(kind, &id, preferences);
    }

    fn setting_changed(&mut self, setting: &Setting) {
        match setting {
            Setting::SubtitleAppearance => self.apply_subtitle_appearance(),
            Setting::AudioDelay if self.backend.is_running() => self.set_mpv("audio-delay", f64::from(self.config.audio_delay()) / 1000.0),
            Setting::AudioOutputDevice | Setting::AudioExclusiveMode | Setting::AudioPassthrough => self.audio_setting_changed(setting),
            Setting::UseServerTrackPreferences | Setting::Connections => self.drop_stale_track_writes(),
            Setting::LinuxHdrCommand | Setting::LinuxRefreshRateCommand | Setting::WindowsCustomHdrCommand | Setting::SkipRefreshRateOnCompatibleMultiple => {
                self.apply_display_settings();
            }
            _ => {}
        }
    }

    // --- Small commands ---

    pub fn set_paused(&self, paused: bool) {
        let applies = if paused { matches!(self.state, PlaybackState::Playing | PlaybackState::Buffering) } else { self.state == PlaybackState::Paused };
        if applies { self.command(&["set", "pause", if paused { "yes" } else { "no" }]); }
    }

    pub fn show_stats(&self, binding: &str) {
        let hidden = self.backend.name() == LINUX_LIBMPV && std::env::var("BLOOM_LINUX_LIBMPV_ENABLE_STATS_HOTKEYS").map_or(true, |value| value.trim() != "1");
        if self.state.is_running() && !hidden { self.command(&["script-binding", &format!("stats/{binding}")]); }
    }

    // --- Quitting ---

    /// Ends playback for good; `done` runs once everything is put back.
    pub fn close(&mut self, done: Box<dyn FnOnce() + Send>) {
        self.closing = Some(done);
        self.save_volume();
        self.drop_held_picks();
        self.requests.forget();
        self.cancel_recovery();
        self.recovery.context = None;
        self.end_shuffle();
        self.clear_pending_autoplay();
        if self.mpv_runs || self.state.is_running() { self.request_ending(terminal::Ending::Stop); }
        self.restore_parked_display();
    }

    fn finish_closing(&mut self) {
        let is_done = !self.mpv_runs && !self.terminal.is_active() && self.reports.is_idle() && !self.restore.is_under_way();
        if !is_done { return; }
        if let Some(done) = self.closing.take() {
            self.left = true;
            done();
        }
    }

    /// Ends the player's thread whatever still runs.
    pub fn leave(&mut self) { self.left = true; }
    pub fn has_left(&self) -> bool { self.left }

    // --- Volume ---

    pub fn set_volume(&mut self, volume: i32) {
        self.volume = volume.clamp(0, MAX_VOLUME);
        // Turning it up is wanting to hear something.
        if self.volume > 0 { self.muted = false; }
        if self.state.is_running() {
            self.set_mpv("volume", self.volume);
            if self.volume > 0 { self.set_mpv("mute", false); }
        }
        self.save_volume_soon();
    }

    pub fn set_muted(&mut self, muted: bool) {
        if self.state.is_running() { self.set_mpv("mute", muted); }
        if std::mem::replace(&mut self.muted, muted) != muted { self.save_volume_soon(); }
    }

    pub fn save_volume_soon(&mut self) { self.volume_timer = Some(self.after(VOLUME_SAVE_DELAY, Self::save_volume)); }

    pub fn save_volume(&mut self) {
        if self.volume_timer.take().is_none() { return; }
        self.config.set_playback_volume(self.volume);
        self.config.set_playback_muted(self.muted);
    }

    // --- Publishing ---

    pub fn publish(&mut self) {
        self.previews.share(&self.play);
        let play = &self.play;
        let part = play.part();
        let is_shuffle = self.is_shuffle_playback();
        let (has_navigation, previous, next) = self.episode_navigation();
        let state = PlayerState {
            playback: self.state,
            is_active: self.is_active(),
            attempt_id: self.attempt,
            media: if play.item_id.is_empty() { MediaRef::default() } else { self.media(&play.item_id) },
            series_id: play.series_id.clone(),
            season_id: play.season_id.clone(),
            content: play.content,
            is_movie: play.is_movie,
            media_source_id: part.map(|part| part.source.id.clone()).unwrap_or_default(),
            play_session_id: play.play_session_id().to_owned(),
            position_seconds: play.position,
            duration_seconds: play.duration,
            cache_end_seconds: self.cache_end_in_title(),
            buffering_percent: self.buffering_percent,
            is_startup_buffering: self.state == PlaybackState::Loading || play.waits_for_initial_cache,
            error: self.error.clone(),
            is_recovering: self.recovery.is_waiting,
            recovery_attempts: self.recovery.attempts,
            overlay: play.overlay.clone(),
            chapters: play.chapters.clone(),
            chapter_index: self.chapter_index(),
            volume: self.volume,
            is_muted: self.muted,
            audio_delay_ms: self.config.audio_delay(),
            audio_tracks: part.map(|part| part.audio_tracks.clone()).unwrap_or_default(),
            subtitle_tracks: part.map(|part| part.subtitle_tracks.clone()).unwrap_or_default(),
            audio_track: play.audio(),
            subtitle_track: play.subtitle(),
            subtitle_delay_ms: self.subtitle_delay(),
            subtitle_size_percent: self.config.subtitle_appearance().size_percent,
            subtitle_is_burned_in: part.is_some_and(|part| part.descriptor.stream.subtitle_burned_in),
            versions: play.versions.clone(),
            segments: play.segments.clone(),
            in_intro: play.skip.is_in_intro(),
            in_outro: play.skip.is_in_outro(),
            has_episode_navigation: has_navigation,
            can_skip_next: if is_shuffle { self.shuffle.state() == ShuffleState::Ready } else { next.is_some() },
            previous_episode: previous,
            next_episode: next,
            has_previews: self.previews.are_available(),
            preview_interval_ms: self.previews.interval_ms(),
            preview_revision: self.previews.revision(),
            audio_output: self.audio.status.clone(),
            audio_outputs: self.audio.options.clone(),
            sleep_timer: self.sleep.state(),
            still_watching_prompt: self.still_watching_prompt,
            awaiting_next_episode: self.awaiting_next_episode,
            shuffle_starting: self.shuffle.state() == ShuffleState::Starting,
            shuffle_active: self.shuffle.is_active(),
            is_shuffle,
            shuffle_next: self.shuffling.next.clone(),
            embedded_video: !self.has_own_window(),
        };
        self.published.update_if(|current| {
            let changed = *current != state;
            if changed { *current = state; }
            changed
        });
    }
}

/// What two threads share must stay usable after a panic in one of them.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> { mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) }

pub(crate) type Seasons = BTreeMap<i32, String>;

/// The resume point an item starts from.
pub(crate) fn resume_ms(item: &MediaItem) -> i64 { item.user_state.position_ms.max(0) }
