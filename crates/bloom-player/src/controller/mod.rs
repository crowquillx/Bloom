//! The playback session's state, owned by one thread.
//!
//! Everything that happens (calls from the handle, mpv events, timers, finished work) arrives as
//! a [`Job`] on one queue, so no method here needs a lock and nothing here waits. Slow work goes
//! out through [`Controller::work`] and comes back as a job. The viewer may have started something
//! else by then, so whatever is asked about the playing title goes through
//! [`Controller::ask_about`], which drops an answer that comes too late.
//!
//! Each part of the state has one owner: [`phase::Phase`] what playback does now, [`title::Play`]
//! the title, [`terminal::Terminal`] how it ends, [`mpv::Mpv`] the process.

mod audio;
mod events;
mod launch;
mod mpv;
mod next;
mod phase;
pub(crate) mod position;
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
mod title;
#[cfg(test)]
mod tests;
pub(crate) mod tracks;
mod volume;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use bloom_config::track_preferences::{TitleKind, TitlePreferences, TrackPreferences};
use bloom_config::{Config, Setting};
use bloom_models::{MediaItem, MediaRef};
use bloom_mpv::audio::AudioOutputService;
use bloom_mpv::seek_preview::LocalSeekPreview;
use bloom_mpv::trickplay::TrickplayProcessor;
use bloom_mpv::{DisplayManager, PlayerBackend};
use bloom_policy::completion::ContentKind;
use bloom_rt::{Notifier, Observable, Signal, Subscription, TimerHandle, Timers};

use crate::api::PlaybackApi;
use crate::shuffle::{ShuffleSession, ShuffleState};
use crate::state::{Overlay, PlaybackState, PlayerEvent, PlayerState};

use audio::AudioRun;
use mpv::Mpv;
use next::NextEpisode;
use phase::Phase;
use previews::Previews;
use recovery::Recovery;
use replan::Replans;
use reports::Reports;
use request::Requests;
use shuffling::Shuffling;
use sleep::SleepRun;
use subtitles::Subtitles;
use terminal::{DisplayRestore, Terminal};
use title::{Part, Play};
use tracks::TrackWrites;
use volume::Volume;

const LOADING_TIMEOUT: Duration = Duration::from_secs(30);
const REMOTE_MOUNT_TIMEOUT: Duration = Duration::from_secs(300);
const BUFFERING_TIMEOUT: Duration = Duration::from_secs(60);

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

/// What a question is about: the title that played when it was asked, or only one part of it.
#[derive(Clone, Copy)]
pub(crate) struct Subject { attempt: u64, activation: Option<u64> }

/// Whether Bloom still runs.
enum Life {
    Open,
    /// It quits, and nothing is kept for later. Runs once the rest is done.
    Closing(Box<dyn FnOnce() + Send>),
    Left,
}

pub(crate) struct Controller {
    // What it works with.
    api: Arc<dyn PlaybackApi>,
    config: Config,
    track_preferences: TrackPreferences,
    display: Arc<DisplayManager>,
    pub audio_output: Arc<AudioOutputService>,
    timers: Timers,
    spawn: Spawn,
    queue: Queue,
    _subscriptions: Vec<Subscription>,

    // What it tells.
    pub published: Observable<PlayerState>,
    pub events: Signal<PlayerEvent>,
    /// Sent after the state they belong to is published.
    outbox: RefCell<Vec<PlayerEvent>>,

    // What it is doing.
    life: Life,
    phase: Phase,
    /// Counts the titles that started.
    attempt: u64,
    play: Option<Play>,
    /// The title's name. It is there before the title, while that loads, and stays for the
    /// screen after it.
    overlay: Arc<Overlay>,
    terminal: Terminal,
    recovery: Recovery,
    requests: Requests,
    next: NextEpisode,
    pub mpv: Mpv,
    pub volume: Volume,
    audio: AudioRun,
    subtitles: Subtitles,
    track_writes: TrackWrites,
    replans: Replans,
    reports: Reports,
    restore: DisplayRestore,
    sleep: SleepRun,
    shuffle: ShuffleSession,
    shuffling: Shuffling,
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
            volume: Volume::saved_in(&options.config),
            previews: Previews::new(options.trickplay, options.seek_previews),
            mpv: Mpv::new(options.backend, options.external_backend, options.mpv, queue.clone()),
            api: options.api,
            config: options.config,
            track_preferences: options.track_preferences,
            display: options.display,
            audio_output: options.audio_output,
            timers: options.timers,
            spawn: options.spawn,
            queue,
            _subscriptions: subscriptions,
            published,
            events: Signal::new(),
            outbox: RefCell::default(),
            life: Life::Open,
            phase: Phase::default(),
            attempt: 0,
            play: None,
            overlay: Arc::default(),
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
        controller.apply_audio_settings();
        controller.prepare_audio();
        controller.publish();
        controller
    }

    /// One queued job, then the picture of the state for the UI.
    pub fn run(&mut self, job: Job) {
        job(self);
        self.publish();
        if matches!(self.life, Life::Closing(_)) { self.finish_closing(); }
        for event in self.outbox.take() { self.events.emit(event); }
    }

    fn emit(&self, event: PlayerEvent) { self.outbox.borrow_mut().push(event); }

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

    /// The playing title.
    fn title(&self) -> Subject { Subject { attempt: self.attempt, activation: None } }
    /// The part of it that plays.
    fn active_part(&self) -> Subject { Subject { attempt: self.attempt, activation: self.play.as_ref().map(|play| play.activation) } }

    fn still_plays(&self, subject: Subject) -> bool {
        self.attempt == subject.attempt && self.play.as_ref().is_some_and(|play| subject.activation.is_none_or(|activation| play.activation == activation))
    }

    /// Asks the server about what plays. An answer that comes once something else does is
    /// dropped.
    fn ask_about<T: Send + 'static>(
        &self, subject: Subject, call: impl FnOnce(&dyn PlaybackApi) -> T + Send + 'static, done: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        self.ask(call, move |c, answer| if c.still_plays(subject) { done(c, answer); });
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

    pub fn is_closing(&self) -> bool { !matches!(self.life, Life::Open) }

    pub fn state(&self) -> PlaybackState { self.phase.state() }

    /// The first picture was there and the file is still open, though mpv may wait for data now.
    fn is_watching(&self) -> bool { self.state().is_running() && self.play.as_ref().is_some_and(|play| play.has_begun) }

    fn part(&self) -> Option<&Part> { self.play.as_ref()?.part() }
    fn part_mut(&mut self) -> Option<&mut Part> { self.play.as_mut()?.part_mut() }
    fn audio_track(&self) -> Option<i32> { self.play.as_ref()?.audio() }
    fn subtitle_track(&self) -> Option<i32> { self.play.as_ref()?.subtitle() }
    fn content(&self) -> ContentKind { self.play.as_ref().map(|play| play.content).unwrap_or_default() }

    /// Playing, or waiting for the server to come back to go on.
    pub fn is_active(&self) -> bool { self.state().is_running() || (self.state() == PlaybackState::Error && self.recovery.context.is_some()) }

    pub fn is_shuffle_playback(&self) -> bool { self.shuffle.is_active() && self.play.as_ref().is_some_and(|play| play.is_shuffle) }

    pub fn media(&self, item_id: &str) -> MediaRef { MediaRef::new(self.api.connection_id(), item_id) }

    /// Whose saved track choices apply: the season's, or a movie's own.
    pub fn preference_scope(&self) -> Option<(TitleKind, String)> {
        let play = self.play.as_ref()?;
        if !play.season_id.is_empty() {
            Some((TitleKind::Season, play.season_id.clone()))
        } else if play.series_id.is_empty() {
            Some((TitleKind::Movie, play.item_id.clone()))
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
            Setting::AudioDelay if self.mpv.is_running() => self.mpv.set("audio-delay", f64::from(self.config.audio_delay()) / 1000.0),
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
        let applies = if paused { matches!(self.state(), PlaybackState::Playing | PlaybackState::Buffering) } else { self.state() == PlaybackState::Paused };
        if applies { self.mpv.command(&["set", "pause", if paused { "yes" } else { "no" }]); }
    }

    pub fn show_stats(&self, binding: &str) {
        let hidden = self.mpv.is_embedded_on_linux() && std::env::var("BLOOM_LINUX_LIBMPV_ENABLE_STATS_HOTKEYS").map_or(true, |value| value.trim() != "1");
        if self.state().is_running() && !hidden { self.mpv.command(&["script-binding", &format!("stats/{binding}")]); }
    }

    // --- Quitting ---

    /// Ends playback for good; `done` runs once everything is put back.
    pub fn close(&mut self, done: Box<dyn FnOnce() + Send>) {
        self.life = Life::Closing(done);
        self.save_volume();
        self.drop_held_picks();
        self.requests.forget();
        self.cancel_recovery();
        self.recovery.context = None;
        self.end_shuffle();
        self.clear_pending_autoplay();
        if self.mpv.runs || self.state().is_running() { self.request_ending(terminal::Ending::Stop); }
        self.restore_parked_display();
    }

    fn finish_closing(&mut self) {
        let is_done = !self.mpv.runs && !self.terminal.is_ending() && self.reports.is_idle() && !self.restore.is_under_way();
        if !is_done { return; }
        if let Life::Closing(done) = std::mem::replace(&mut self.life, Life::Left) { done(); }
    }

    /// Ends the player's thread whatever still runs.
    pub fn leave(&mut self) { self.life = Life::Left; }
    pub fn has_left(&self) -> bool { matches!(self.life, Life::Left) }

    // --- Publishing ---

    pub fn publish(&mut self) {
        let nothing = Play::default();
        let play = self.play.as_ref().unwrap_or(&nothing);
        self.previews.share(play);
        let part = play.part();
        let is_shuffle = self.is_shuffle_playback();
        let (has_navigation, previous, next) = self.episode_navigation();
        let state = PlayerState {
            playback: self.state(),
            is_active: self.is_active(),
            attempt_id: self.attempt,
            media: if play.item_id.is_empty() { MediaRef::default() } else { self.media(&play.item_id) },
            series_id: play.series_id.clone(),
            season_id: play.season_id.clone(),
            content: play.content,
            is_movie: play.is_movie,
            media_source_id: part.map(|part| part.source.id.clone()).unwrap_or_default(),
            play_session_id: play.play_session_id().to_owned(),
            position_seconds: play.position().0,
            duration_seconds: play.duration,
            cache_end_seconds: self.cache_end_in_title(),
            buffering_percent: self.phase.buffering_percent(),
            is_startup_buffering: self.state() == PlaybackState::Loading || play.waits_for_initial_cache,
            error: self.phase.error().to_owned(),
            is_recovering: self.recovery.is_waiting(),
            recovery_attempts: self.recovery.pings(),
            overlay: self.overlay.clone(),
            chapters: play.chapters.clone(),
            chapter_index: self.chapter_index(),
            volume: self.volume.level,
            is_muted: self.volume.is_muted,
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
            still_watching_prompt: self.next.asks_still_watching,
            awaiting_next_episode: self.next.is_awaited,
            shuffle_starting: self.shuffle.state() == ShuffleState::Starting,
            shuffle_active: self.shuffle.is_active(),
            is_shuffle,
            shuffle_next: self.shuffling.next.clone(),
            embedded_video: !self.mpv.has_own_window(),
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
