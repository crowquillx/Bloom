//! Ending a title: mpv first, then the state, then what comes after; and giving the display back.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bloom_mpv::DisplayClaim;
use bloom_policy::completion::{EndedPlayback, PostPlaybackScreen};

use super::events::Event;
use super::{Controller, Lane, Play, Timer};
use crate::state::{AfterMovie, PlaybackState, PlayerEvent};

/// The after-movie screen may stay up all night; the display must not.
const AFTER_MOVIE_LIMIT: Duration = Duration::from_secs(5 * 60);
/// A display needs a moment after leaving HDR before it takes another mode.
const HDR_SETTLES: Duration = Duration::from_millis(300);

/// Why playback ends. A later reason wins when it is worse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Ending { Stop, Finished, Error }

type Action = Box<dyn FnOnce(&mut Controller) + Send>;

#[derive(Default)]
pub(crate) struct Terminal {
    ending: Option<Ending>,
    /// Tells a queued finish that its ending is over.
    turn: u64,
    finish_queued: bool,
    stop_requested: bool,
    /// mpv stops only to make room for the next title.
    pub awaits_replacement_stop: bool,
    replacement: Option<Action>,
    /// The server knows that this title stopped.
    pub stop_reported: bool,
    /// To announce once the title is gone.
    after_movie: Option<PlayerEvent>,
}

impl Terminal {
    pub fn is_active(&self) -> bool { self.ending.is_some() }
}

/// What the display still has to give back.
#[derive(Clone, Copy, Default, PartialEq)]
struct Needs { hdr: bool, refresh_rate: bool }

#[derive(Default)]
pub(crate) struct DisplayRestore {
    /// Counts up whenever the display's next state changes hands; older work is dropped.
    turn: Arc<AtomicU64>,
    /// Waits for the display to settle before mpv starts.
    pub start_timer: Option<Timer>,
    /// The frame pacing options of the running playback.
    pub display_sync: Vec<String>,
    settle_timer: Option<Timer>,
    /// Putting it back takes several steps.
    under_way: bool,
    /// Kept until the viewer leaves the screen after the title, or the next title starts.
    parked: Option<Needs>,
    /// The movie whose screen holds the display, and when it must let go.
    after_movie: Option<(u64, Timer)>,
}

impl DisplayRestore {
    pub fn is_under_way(&self) -> bool { self.under_way }
}

impl Controller {
    // --- Ending ---

    /// Ends the playing title for the viewer.
    pub fn stop(&mut self) {
        if matches!(self.state, PlaybackState::Idle | PlaybackState::Error) || self.terminal.is_active() { return; }
        self.request_ending(Ending::Stop);
    }

    pub fn request_ending(&mut self, ending: Ending) {
        if ending == Ending::Error && self.state == PlaybackState::Error && !self.terminal.is_active() { return; }
        // The title that was to follow does not start any more.
        self.terminal.awaits_replacement_stop = false;
        self.terminal.replacement = None;
        self.prepare_ending(ending);
        let first = !std::mem::replace(&mut self.terminal.stop_requested, true);
        if !self.mpv_runs {
            self.finish_ending_later();
        } else if first {
            self.backend.stop();
        }
    }

    /// Reports the stop and decides what follows, while the title is still known.
    fn prepare_ending(&mut self, ending: Ending) {
        if let Some(current) = self.terminal.ending {
            if ending > current { self.worsen_ending(ending); }
            return;
        }
        self.terminal.ending = Some(ending);
        self.terminal.turn += 1;
        self.terminal.finish_queued = false;
        self.terminal.stop_requested = false;
        self.terminal.after_movie = None;
        self.clear_previews();
        self.report_stop();
        let ended_by_sleep_timer = self.sleep_timer_at_ending(ending);
        let is_shuffle = self.is_shuffle_playback();
        if ending == Ending::Error {
            self.clear_pending_autoplay();
            self.next.clear_prefetch();
            // A failed pick keeps the shuffle only while it is tried again.
            if !self.stash_recovery() && is_shuffle { self.end_shuffle(); }
            return;
        }
        let play = &self.play;
        let screen = EndedPlayback {
            content: play.content,
            failed: false,
            ended_by_sleep_timer,
            already_evaluated: false,
            item_id: &play.item_id,
            series_id: &play.series_id,
            is_movie: play.is_movie,
            is_shuffle,
            position_seconds: play.position,
            duration_seconds: play.duration,
            threshold_percent: self.config.completion_threshold(),
        }
        .next_screen();
        if screen == PostPlaybackScreen::UpNext { return self.expect_next_episode(); }
        if screen == PostPlaybackScreen::AfterMovie {
            self.terminal.after_movie = Some(PlayerEvent::AfterMovie(Box::new(AfterMovie {
                media: self.media(&play.item_id),
                name: play.overlay.title.clone(),
                backdrop: play.overlay.backdrop.clone(),
                logo: play.overlay.logo.clone(),
                attempt_id: self.attempt,
            })));
        }
        self.clear_pending_autoplay();
        self.next.clear_prefetch();
        if screen == PostPlaybackScreen::ShuffleUpNext {
            self.shuffling.up_next_pending = true;
            self.awaiting_next_episode = true;
            return;
        }
        // The timer goes on only into a next item; here its session is over.
        self.clear_sleep_timer();
        if is_shuffle { self.end_shuffle(); }
    }

    fn worsen_ending(&mut self, ending: Ending) {
        self.terminal.ending = Some(ending);
        if ending != Ending::Error { return; }
        self.terminal.after_movie = None;
        self.clear_pending_autoplay();
        self.next.clear_prefetch();
        let was_shuffle = std::mem::take(&mut self.shuffling.up_next_pending) || self.is_shuffle_playback();
        if !self.stash_recovery() && was_shuffle { self.end_shuffle(); }
    }

    /// mpv is gone; the rest runs as its own job, after everything it reported.
    pub fn finish_ending_later(&mut self) {
        if !self.terminal.is_active() || std::mem::replace(&mut self.terminal.finish_queued, true) { return; }
        let turn = self.terminal.turn;
        self.later(move |c| if c.terminal.turn == turn { c.finish_ending(); });
    }

    fn finish_ending(&mut self) {
        let Some(ending) = self.terminal.ending.take() else { return };
        self.terminal.turn += 1;
        self.process(match ending {
            Ending::Stop => Event::Stop,
            Ending::Finished => Event::PlaybackEnd,
            Ending::Error => Event::ErrorOccurred,
        });
        // Becoming idle needed to know that this screen comes.
        let after_movie = self.terminal.after_movie.take();
        if let Some(replacement) = self.terminal.replacement.take() { return replacement(self); }
        if ending == Ending::Error || self.is_closing() { return; }
        if std::mem::take(&mut self.shuffling.up_next_pending) {
            self.open_shuffle_up_next();
        } else if let Some(event) = after_movie {
            self.emit(event);
        } else {
            self.offer_next_episode();
        }
    }

    pub fn enter_idle(&mut self) {
        // First, as a switch that is called off may still have happened, and then has to go back.
        self.hold_display();
        let needs = Needs { hdr: self.display.needs_hdr_restore(), refresh_rate: self.display.needs_refresh_restore() };
        self.forget_title();
        if !self.is_closing() && (self.awaiting_next_episode || self.terminal.after_movie.is_some()) {
            // The next screen shows the same picture sizes, and may start the next title.
            self.restore.parked = (needs != Needs::default()).then_some(needs);
            let has_movie_screen = self.terminal.after_movie.is_some();
            self.restore.after_movie = has_movie_screen.then(|| (self.attempt, self.after(AFTER_MOVIE_LIMIT, Self::restore_parked_display)));
            return;
        }
        self.restore_display(needs);
    }

    /// Drops everything that belonged to the title. Its name stays for the screen after it.
    fn forget_title(&mut self) {
        self.loading_timer = None;
        self.buffering_timer = None;
        self.reports.timer = None;
        self.restore.start_timer = None;
        self.play = Play { overlay: self.play.overlay.clone(), ..Play::default() };
        self.recovery.context = None;
        self.error_is_recoverable = false;
        self.replans.forget();
        self.next.neighbours = None;
        self.drop_held_picks();
        self.end_audio_run();
        self.end_subtitles();
        self.clear_previews();
        self.buffering_percent = 0;
    }

    // --- Making room for another title ---

    /// Runs `action` once mpv has let go of the current title.
    pub fn replace_playback(&mut self, action: Action) {
        self.terminal.replacement = Some(action);
        if self.terminal.is_active() || self.terminal.awaits_replacement_stop { return; }
        if self.mpv_runs {
            self.report_stop();
            self.terminal.awaits_replacement_stop = true;
            self.backend.stop();
        } else {
            self.finish_replacement_stop();
        }
    }

    pub fn finish_replacement_stop(&mut self) {
        self.terminal.awaits_replacement_stop = false;
        if self.state != PlaybackState::Idle {
            if self.state == PlaybackState::Error {
                self.error.clear();
                self.cancel_recovery();
            }
            self.state = PlaybackState::Idle;
            // Not a real idle: the display stays as it is for the next title.
            self.forget_title();
        }
        if let Some(action) = self.terminal.replacement.take() { action(self); }
    }

    // --- The display ---

    /// Runs a display command, unless the display changed hands before its turn came.
    pub fn display_work<T: Send + 'static>(
        &self, job: impl FnOnce(&DisplayClaim) -> T + Send + 'static, done: impl FnOnce(&mut Self, T) + Send + 'static,
    ) {
        let (display, current) = (self.display.claim(), self.restore.turn.clone());
        let turn = current.load(Ordering::Acquire);
        self.work(
            Lane::Display,
            move || (current.load(Ordering::Acquire) == turn).then(|| job(&display)),
            move |c, result| {
                if let Some(result) = result.filter(|_| c.restore.turn.load(Ordering::Acquire) == turn) { done(c, result); }
            },
        );
    }

    /// Stops display work under way, and keeps what is still to be given back.
    pub fn hold_display(&mut self) {
        self.restore.turn.fetch_add(1, Ordering::AcqRel);
        self.restore.start_timer = None;
        self.restore.settle_timer = None;
        self.restore.under_way = false;
        self.display.cancel_pending();
    }

    /// The next title takes the display over.
    pub fn cancel_display_restore(&mut self) {
        self.hold_display();
        self.restore.parked = None;
        self.restore.after_movie = None;
    }

    fn restore_display(&mut self, needs: Needs) {
        self.cancel_display_restore();
        if needs == Needs::default() { return; }
        let turn = self.restore.turn.load(Ordering::Acquire);
        self.restore.under_way = true;
        // Queued, so that a title that starts right now still keeps the display.
        self.later(move |c| {
            if c.restore.turn.load(Ordering::Acquire) != turn { return; }
            if !needs.hdr { return c.restore_refresh_rate(); }
            // HDR goes first: leaving it may set another mode.
            c.display_work(|display| display.set_hdr(false), move |c, result| {
                if let Err(error) = &result { log::warn!(target: "bloom.display", "HDR was not turned off: {error:?}"); }
                if !needs.refresh_rate {
                    c.restore.under_way = false;
                    return;
                }
                if result.is_ok() {
                    c.restore.settle_timer = Some(c.after(HDR_SETTLES, |c| c.restore_refresh_rate()));
                } else {
                    c.restore_refresh_rate();
                }
            });
        });
    }

    fn restore_refresh_rate(&mut self) {
        self.display_work(DisplayClaim::restore_refresh_rate, |c, result| {
            c.restore.under_way = false;
            if let Err(error) = result { log::warn!(target: "bloom.display", "The refresh rate was not restored: {error:?}"); }
        });
    }

    pub fn restore_parked_display(&mut self) {
        self.restore.after_movie = None;
        if let Some(needs) = self.restore.parked.take() { self.restore_display(needs); }
    }

    /// The viewer left Up Next.
    pub fn release_up_next_display(&mut self) {
        // The after-movie screen lets go by itself, and a title that starts takes over.
        if self.restore.after_movie.is_some() || self.state.is_running() || self.requests.is_pending() { return; }
        if !self.is_active() { self.clear_sleep_timer(); }
        self.restore_parked_display();
    }

    /// The viewer left the after-movie screen of that playback.
    pub fn release_after_movie(&mut self, attempt: u64) {
        if self.restore.after_movie.as_ref().is_some_and(|(held, _)| *held == attempt) { self.restore_parked_display(); }
    }
}
