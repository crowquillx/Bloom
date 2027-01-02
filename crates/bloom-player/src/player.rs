//! The handle to the player.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use bloom_config::Config;
use bloom_config::track_preferences::{TitleKind, TrackPreferences};
use bloom_models::{DownloadedSubtitle, MediaItem, MediaSource, MediaStream, ShuffleScope, SubtitleAppearance};
use bloom_mpv::{Frames, PlayerBackend, VideoOutput, Viewport};
use bloom_policy::sleep_timer::SleepTimer;
use bloom_policy::subtitle_style::{self, MpvProperty};
use bloom_policy::tracks::{ResolvedTracks, TrackKind};
use bloom_rt::{Executor, Observable, Signal};
use url::Url;

use crate::api::PlaybackApi;
use crate::controller::position::TitlePosition;
use crate::controller::previews::{Missing, SharedPreviews};
use crate::controller::{Controller, Job, Queue, lock, tracks};
pub use crate::controller::{Lane, PlayerOptions, Spawn};
pub use crate::controller::previews::PreviewFrame;
pub use crate::controller::request::PlaybackRequest;
pub use crate::controller::subtitles::SubtitleReload;
pub use crate::controller::tracks::TrackOverrides;
use crate::state::{PlayerEvent, PlayerState};

/// Plays titles. Cheap to clone; every method returns at once and the work happens on the
/// player's own thread. What came of it shows in [`Player::state`] and [`Player::events`].
#[derive(Clone)]
pub struct Player(Arc<Shared>);

struct Shared {
    queue: Queue,
    state: Observable<PlayerState>,
    events: Signal<PlayerEvent>,
    previews: SharedPreviews,
    backend: Arc<Mutex<Arc<dyn PlayerBackend>>>,
    api: Arc<dyn PlaybackApi>,
    config: Config,
    track_preferences: TrackPreferences,
    closed: AtomicBool,
}

impl Drop for Shared {
    // Without a handle nobody can stop the thread any more.
    fn drop(&mut self) { self.queue.post(Controller::leave); }
}

/// Worker threads for the player's slow work, for [`PlayerOptions::spawn`].
pub fn worker_threads() -> Spawn {
    let (server, display, previews) = (Executor::new("player-server", 8), Executor::new("player-display", 1), Executor::new("player-previews", 2));
    Arc::new(move |lane, job| match lane {
        Lane::Server => server.spawn(job),
        Lane::Display => display.spawn(job),
        Lane::Previews => previews.spawn(job),
    })
}

impl Player {
    /// What one press changes the subtitle delay by. The size goes in steps of
    /// `SubtitleAppearance::SIZE_PERCENT`.
    pub const SUBTITLE_DELAY_STEP_MS: i32 = 1;

    /// Starts the player's thread.
    pub fn new(options: PlayerOptions) -> std::io::Result<Self> {
        let (player, mut controller, jobs) = Self::build(options);
        thread::Builder::new().name("player".into()).spawn(move || {
            while !controller.has_left() {
                let Ok(job) = jobs.recv() else { return };
                controller.run(job);
            }
        })?;
        Ok(player)
    }

    pub(crate) fn build(options: PlayerOptions) -> (Self, Controller, mpsc::Receiver<Job>) {
        let (queue, jobs) = Queue::new();
        let (api, config, track_preferences) = (options.api.clone(), options.config.clone(), options.track_preferences.clone());
        let controller = Controller::new(options, queue.clone());
        let shared = Shared {
            queue,
            state: controller.published.clone(),
            events: controller.events.clone(),
            previews: controller.previews.shared.clone(),
            backend: controller.mpv.shared.clone(),
            api,
            config,
            track_preferences,
            closed: AtomicBool::new(false),
        };
        (Self(Arc::new(shared)), controller, jobs)
    }

    fn post(&self, job: impl FnOnce(&mut Controller) + Send + 'static) { self.0.queue.post(job); }

    /// Everything the overlay draws. It changes several times a second while playing.
    pub fn state(&self) -> &Observable<PlayerState> { &self.0.state }
    /// What happens once. Subscribers run on the player's thread and must not wait.
    pub fn events(&self) -> &Signal<PlayerEvent> { &self.0.events }

    /// Quits: tells the server, ends mpv, puts the display back and saves the volume. Waits for
    /// that at most `timeout` and says whether it got done. A second call does nothing.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        if self.0.closed.swap(true, Ordering::AcqRel) { return true; }
        let (done, finished) = mpsc::channel();
        self.post(move |c| c.close(Box::new(move || { let _ = done.send(()); })));
        let in_time = finished.recv_timeout(timeout).is_ok();
        if !in_time {
            log::warn!(target: "bloom.playback", "The player did not finish within {timeout:?}");
            self.post(Controller::leave);
        }
        in_time
    }

    // --- Starting ---

    pub fn play(&self, request: PlaybackRequest) { self.post(|c| c.request_playback(request)); }

    /// Answers [`PlayerEvent::ChooseVersion`].
    pub fn confirm_version(&self, request_id: u64, source_id: impl Into<String>) {
        let source = source_id.into();
        self.post(move |c| c.confirm_version(request_id, source));
    }
    pub fn cancel_request(&self, request_id: u64) { self.post(move |c| c.cancel_request(request_id)); }

    /// Plays the episode Up Next offers; `by_autoplay` when the countdown started it.
    pub fn play_next_episode(&self, episode: MediaItem, series_id: impl Into<String>, by_autoplay: bool) {
        let series = series_id.into();
        self.post(move |c| c.play_next_episode(&episode, &series, by_autoplay));
    }
    /// Up Next was dismissed: nothing follows any more.
    pub fn clear_pending_autoplay(&self) { self.post(Controller::clear_pending_autoplay); }
    /// Up Next was left without starting anything; the display may go back.
    pub fn release_up_next_display(&self) { self.post(Controller::release_up_next_display); }
    /// The after-movie screen of that playback was left.
    pub fn release_after_movie(&self, attempt_id: u64) { self.post(move |c| c.release_after_movie(attempt_id)); }

    pub fn skip_to_previous_episode(&self) { self.post(Controller::skip_to_previous_episode); }
    pub fn skip_to_next_episode(&self) { self.post(Controller::skip_to_next_episode); }
    pub fn switch_version(&self, source_id: impl Into<String>) {
        let source = source_id.into();
        self.post(move |c| c.switch_version(&source));
    }

    /// Whether Shuffle can be offered for this scope.
    pub fn can_shuffle(&self, scope: &ShuffleScope) -> bool {
        let is_here = scope.connection_id.is_empty() || scope.connection_id == self.0.api.connection_id();
        is_here && !scope.id.is_empty() && self.0.api.can_shuffle(scope)
    }
    /// Nothing happens unless [`Self::can_shuffle`].
    pub fn start_shuffle(&self, scope: ShuffleScope) { self.post(move |c| { c.start_shuffle(scope); }); }
    pub fn play_shuffle_next(&self, by_autoplay: bool) { self.post(move |c| c.play_shuffle_next(by_autoplay)); }
    /// Another next item, while Up Next shows one.
    pub fn skip_shuffle_next(&self) { self.post(Controller::skip_shuffle_next); }
    pub fn stop_shuffle(&self) { self.post(Controller::end_shuffle); }

    // --- Transport ---

    pub fn stop(&self) { self.post(Controller::stop); }
    pub fn pause(&self) { self.post(|c| c.set_paused(true)); }
    pub fn resume(&self) { self.post(|c| c.set_paused(false)); }
    pub fn toggle_pause(&self) { self.post(|c| c.mpv.command(&["cycle", "pause"])); }
    /// To a position of the title, in seconds.
    pub fn seek(&self, seconds: f64) { self.post(move |c| c.seek(TitlePosition(seconds))); }
    pub fn seek_relative(&self, seconds: f64) { self.post(move |c| c.seek_relative(seconds)); }
    pub fn seek_to_chapter(&self, index: usize) { self.post(move |c| c.seek_to_chapter(index)); }
    pub fn previous_chapter(&self) { self.post(|c| c.change_chapter(-1)); }
    pub fn next_chapter(&self) { self.post(|c| c.change_chapter(1)); }
    pub fn skip_intro(&self) { self.post(Controller::skip_intro); }
    pub fn skip_outro(&self) { self.post(Controller::skip_outro); }
    pub fn skip_active_segment(&self) { self.post(Controller::skip_active_segment); }
    /// Starts a failed title again.
    pub fn retry(&self) { self.post(Controller::retry); }
    /// Leaves the error screen.
    pub fn clear_error(&self) { self.post(Controller::clear_error); }

    // --- Sound ---

    /// 0 to 200 percent.
    pub fn set_volume(&self, volume: i32) { self.post(move |c| c.set_volume(volume)); }
    pub fn adjust_volume(&self, change: i32) { self.post(move |c| c.set_volume(c.volume.level + change)); }
    pub fn set_muted(&self, muted: bool) { self.post(move |c| c.set_muted(muted)); }
    pub fn toggle_mute(&self) { self.post(|c| c.set_muted(!c.volume.is_muted)); }
    pub fn set_audio_delay(&self, milliseconds: i32) { self.0.config.set_audio_delay(milliseconds); }
    /// `None` lets mpv choose.
    pub fn set_audio_track(&self, index: Option<i32>) { self.post(move |c| c.set_audio_track(index)); }
    pub fn cycle_audio_track(&self) { self.post(Controller::cycle_audio_track); }
    /// An mpv device name, or `auto`.
    pub fn select_audio_output(&self, device: impl Into<String>) {
        let device = device.into();
        self.post(move |c| c.select_audio_output(&device));
    }
    pub fn refresh_audio_outputs(&self) { self.post(|c| c.refresh_audio_outputs()); }

    // --- Subtitles ---

    /// Keeps subtitles above controls that cover this much of the picture's height, in percent.
    pub fn lift_subtitles(&self, percent: i32) { self.post(move |c| c.lift_subtitles(percent)); }
    /// `None` turns them off.
    pub fn set_subtitle_track(&self, index: Option<i32>) { self.post(move |c| c.set_subtitle_track(index)); }
    pub fn cycle_subtitle_track(&self) { self.post(Controller::cycle_subtitle_track); }
    pub fn add_external_subtitle(&self, url: Url, title: impl Into<String>, language: impl Into<String>) {
        let (title, language) = (title.into(), language.into());
        self.post(move |c| c.add_external_subtitle(url, &title, &language));
    }
    /// Adds a subtitle downloaded during playback; `DownloadedSubtitle…` events tell the rest.
    pub fn add_downloaded_subtitle(&self, subtitle: DownloadedSubtitle, select: bool) { self.post(move |c| c.add_downloaded_subtitle(subtitle, select)); }
    /// Loads the selected subtitle file again after the server changed its timing. `answer` runs
    /// on the player's thread.
    pub fn reload_selected_subtitle(&self, answer: impl FnOnce(SubtitleReload) + Send + 'static) { self.post(move |c| answer(c.reload_selected_subtitle())); }
    /// The playing file's subtitle streams, as the server lists them. `answer` runs on the
    /// player's thread.
    pub fn subtitle_streams(&self, answer: impl FnOnce(Vec<MediaStream>) + Send + 'static) { self.post(move |c| answer(c.subtitle_streams())); }
    pub fn set_subtitle_delay(&self, milliseconds: i32) { self.post(move |c| c.set_subtitle_delay(milliseconds)); }
    pub fn adjust_subtitle_delay(&self, change: i32) { self.post(move |c| c.set_subtitle_delay(c.subtitle_delay().saturating_add(change))); }
    pub fn reset_subtitle_delay(&self) { self.set_subtitle_delay(0); }
    /// The delay of one re-timed subtitle; `None` gives it the title's delay again.
    pub fn set_subtitle_delay_override(&self, sync_key: impl Into<String>, milliseconds: Option<i32>) {
        let key = sync_key.into();
        self.post(move |c| c.set_delay_override(&key, milliseconds));
    }
    /// One step larger or smaller per `steps`.
    pub fn adjust_subtitle_size(&self, steps: i32) { self.post(move |c| c.adjust_subtitle_size(steps)); }
    pub fn reset_subtitle_size(&self) { self.post(Controller::reset_subtitle_size); }
    pub fn toggle_ass_override(&self) { self.post(|c| c.mpv.command(&["cycle-values", "sub-ass-override", "no", "yes"])); }

    /// How mpv would draw subtitles with `appearance`, and the profile whose options apply below.
    pub fn subtitle_preview(&self, appearance: &SubtitleAppearance) -> (Vec<MpvProperty>, String) {
        let profile = self.0.config.default_mpv_profile();
        let args = self.0.config.mpv_args_for_profile(&profile, false, false);
        (subtitle_style::preview_properties(appearance, &args), profile)
    }

    // --- Tracks on a detail page ---

    /// The tracks a file would start with. `id` is the season or the movie; `carry_season_id`
    /// the season whose choices apply where it has none, or empty.
    pub fn resolve_tracks(&self, source: &MediaSource, title: TitleKind, id: &str, carry_season_id: &str, overrides: TrackOverrides) -> ResolvedTracks {
        let preferences = tracks::preferences_with_carry(&self.0.track_preferences, title, id, carry_season_id);
        tracks::resolve(&self.0.config, source, &preferences, overrides)
    }
    /// Remembers a choice made before playback, here and on the server. `series_id` is empty for
    /// a movie; `None` turns subtitles off.
    pub fn choose_track(&self, title: TitleKind, id: impl Into<String>, series_id: impl Into<String>, kind: TrackKind, source: MediaSource, index: Option<i32>) {
        let (id, series) = (id.into(), series_id.into());
        self.post(move |c| c.choose_track(title, &id, &series, kind, source, index));
    }

    // --- Picture and mpv ---

    pub fn toggle_deband(&self) { self.post(|c| c.mpv.command(&["cycle-values", "deband", "no", "yes"])); }
    pub fn show_stats(&self) { self.post(|c| c.show_stats("display-stats")); }
    pub fn toggle_stats(&self) { self.post(|c| c.show_stats("display-stats-toggle")); }
    /// Page 0 to 9, as on the number keys, where 0 is the tenth.
    pub fn show_stats_page(&self, page: u32) {
        if page > 9 { return; }
        let page = if page == 0 { 10 } else { page };
        self.post(move |c| c.show_stats(&format!("display-page-{page}")));
    }
    /// A key for mpv, by mpv's name for it.
    pub fn send_key(&self, key: impl Into<String>) {
        let key = key.into();
        self.post(move |c| if c.state().is_running() && !key.is_empty() { c.mpv.command(&["keypress", &key]); });
    }

    /// Where the picture goes.
    pub fn video_output(&self) -> VideoOutput { self.backend().video_output() }
    /// Gives embedded mpv a native window to draw in.
    pub fn attach_window(&self, window: isize) -> bool { self.backend().attach_window(window) }
    pub fn detach_window(&self) { self.backend().detach_window(); }
    /// Keeps the window with the controls over the picture.
    pub fn follow_with(&self, controls: Option<isize>) { self.backend().follow_with(controls); }
    pub fn set_viewport(&self, viewport: Viewport) { self.backend().set_viewport(viewport); }
    /// Reads what embedded mpv rendered, when the UI draws it itself.
    pub fn with_frames<T>(&self, read: impl FnOnce(&Frames) -> T) -> Option<T> { self.backend().frames().map(read) }
    fn backend(&self) -> Arc<dyn PlayerBackend> { lock(&self.0.backend).clone() }

    /// The picture above the scrubber for a position of the title. `None` while there is none;
    /// `PlayerState::preview_revision` changes when one asked for may have arrived.
    pub fn preview_at(&self, seconds: f64) -> Option<PreviewFrame> {
        match self.0.previews.frame(seconds) {
            Ok(frame) => Some(frame),
            Err(Missing::Nothing) => None,
            Err(Missing::Read(frames, index)) => {
                self.post(move |c| c.read_preview(frames, index));
                None
            }
        }
    }

    // --- Sleep timer and presence ---

    pub fn set_sleep_timer(&self, choice: SleepTimer) { self.post(move |c| c.set_sleep_timer(choice)); }
    pub fn cycle_sleep_timer(&self) { self.post(Controller::cycle_sleep_timer); }
    /// Any key, button or pointer movement while a video or the screen after it is up. Ends the
    /// sleep timer's grace period and "Still watching?" counting. See [`crate::pointer`].
    pub fn note_input(&self) { self.post(Controller::note_input); }
}
