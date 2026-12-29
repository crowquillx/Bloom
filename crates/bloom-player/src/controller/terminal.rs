//! Ending a title: mpv first, then the state, then what comes after; and giving the display back.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bloom_mpv::{DisplayClaim, DisplayError};
use bloom_policy::completion::{EndedPlayback, PostPlaybackScreen};

use super::phase::{Event, Failure};
use super::{Controller, Lane, Timer};
use crate::state::{AfterMovie, PlaybackState, PlayerEvent};

/// The after-movie screen may stay up all night; the display must not.
const AFTER_MOVIE_LIMIT: Duration = Duration::from_secs(5 * 60);
/// A display needs a moment after leaving HDR before it takes another mode.
const HDR_SETTLES: Duration = Duration::from_millis(300);
/// When a display that did not go back is asked again. After the last one only the next title or
/// quitting does.
const RESTORE_AGAIN: [Duration; 3] = [Duration::from_secs(5), Duration::from_secs(30), Duration::from_secs(120)];
/// How often to look for a screen that was off. It may be off all night, and looking costs nothing.
const LOOK_AGAIN: Duration = Duration::from_secs(30);

/// Why playback ends. A later reason wins when it is worse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ending { Stop, Finished, Error(Failure) }

impl Ending {
    fn is_worse_than(&self, other: &Self) -> bool {
        let rank = |ending: &Self| match ending { Self::Stop => 0, Self::Finished => 1, Self::Error(_) => 2 };
        rank(self) > rank(other)
    }
}

/// What runs once mpv let go of the title.
pub(crate) type Action = Box<dyn FnOnce(&mut Controller) + Send>;

/// How far the end of the title got.
#[derive(Default)]
pub(crate) enum Terminal {
    /// It plays on, or there is none.
    #[default]
    None,
    /// mpv stops only to make room for the next title.
    MakingRoom(Action),
    /// It was reported, and what follows is decided. The state changes once mpv is gone.
    Ending(Ended),
}

pub(crate) struct Ended {
    ending: Ending,
    /// mpv is gone, and the rest is queued behind what it reported.
    finish_queued: bool,
    /// Asked for meanwhile: it runs instead of what would follow.
    replacement: Option<Action>,
    /// To announce once the title is gone.
    after_movie: Option<Box<AfterMovie>>,
}

impl Terminal {
    pub fn is_ending(&self) -> bool { matches!(self, Self::Ending(_)) }
    fn leads_to_movie_screen(&self) -> bool { matches!(self, Self::Ending(Ended { after_movie: Some(_), .. })) }
}

/// What the display still has to give back.
#[derive(Clone, Copy, Default, PartialEq)]
struct Needs { hdr: bool, refresh_rate: bool }

/// Whether something did not go back, and may the next time.
#[derive(Clone, Copy, PartialEq)]
enum Left { Nothing, Failed, ScreenAway }

impl Left {
    fn of(result: &Result<(), DisplayError>) -> Self {
        match result {
            Err(DisplayError::TimedOut | DisplayError::Failed(_)) => Self::Failed,
            Err(DisplayError::ScreenAway) => Self::ScreenAway,
            _ => Self::Nothing,
        }
    }
}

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
        if matches!(self.state(), PlaybackState::Idle | PlaybackState::Error) || self.terminal.is_ending() { return; }
        self.request_ending(Ending::Stop);
    }

    pub fn request_ending(&mut self, ending: Ending) {
        if let Terminal::Ending(ended) = &mut self.terminal {
            // The title that was to follow does not start any more.
            ended.replacement = None;
            if ending.is_worse_than(&ended.ending) { self.worsen_ending(ending); }
        } else {
            // It failed already.
            if matches!(ending, Ending::Error(_)) && self.state() == PlaybackState::Error { return; }
            let stops_already = matches!(self.terminal, Terminal::MakingRoom(_));
            self.begin_ending(ending);
            if self.mpv.runs && !stops_already { self.mpv.stop(); }
        }
        if !self.mpv.runs { self.finish_ending_later(); }
    }

    /// Reports the stop and decides what follows, while the title is still known.
    fn begin_ending(&mut self, ending: Ending) {
        self.terminal = Terminal::Ending(Ended { ending: ending.clone(), finish_queued: false, replacement: None, after_movie: None });
        self.clear_previews();
        self.report_stop();
        let ended_by_sleep_timer = self.sleep_timer_at_ending(&ending);
        let is_shuffle = self.is_shuffle_playback();
        if let Ending::Error(failure) = ending {
            self.clear_pending_autoplay();
            self.next.clear_prefetch();
            // A failed pick keeps the shuffle only while it is tried again.
            if !self.stash_recovery(&failure) && is_shuffle { self.end_shuffle(); }
            return;
        }
        let screen = self.play.as_ref().map_or(PostPlaybackScreen::None, |play| {
            EndedPlayback {
                content: play.content,
                ended_by_sleep_timer,
                item_id: &play.item_id,
                series_id: &play.series_id,
                is_movie: play.is_movie,
                is_shuffle,
                position_seconds: play.position().0,
                duration_seconds: play.duration,
                threshold_percent: self.config.completion_threshold(),
            }
            .next_screen()
        });
        if screen == PostPlaybackScreen::UpNext { return self.expect_next_episode(); }
        if screen == PostPlaybackScreen::AfterMovie {
            let movie = self.play.as_ref().map(|play| Box::new(AfterMovie {
                media: self.media(&play.item_id),
                name: self.overlay.title.clone(),
                backdrop: self.overlay.backdrop.clone(),
                logo: self.overlay.logo.clone(),
                attempt_id: self.attempt,
            }));
            if let Terminal::Ending(ended) = &mut self.terminal { ended.after_movie = movie; }
        }
        self.clear_pending_autoplay();
        self.next.clear_prefetch();
        if screen == PostPlaybackScreen::ShuffleUpNext {
            self.shuffling.up_next_pending = true;
            self.next.is_awaited = true;
            return;
        }
        // The timer goes on only into a next item; here its session is over.
        self.clear_sleep_timer();
        if is_shuffle { self.end_shuffle(); }
    }

    fn worsen_ending(&mut self, ending: Ending) {
        let Terminal::Ending(ended) = &mut self.terminal else { return };
        ended.ending = ending.clone();
        let Ending::Error(failure) = ending else { return };
        ended.after_movie = None;
        self.clear_pending_autoplay();
        self.next.clear_prefetch();
        let was_shuffle = std::mem::take(&mut self.shuffling.up_next_pending) || self.is_shuffle_playback();
        if !self.stash_recovery(&failure) && was_shuffle { self.end_shuffle(); }
    }

    /// mpv is gone; the rest runs as its own job, after everything it reported.
    pub fn finish_ending_later(&mut self) {
        let Terminal::Ending(ended) = &mut self.terminal else { return };
        if !std::mem::replace(&mut ended.finish_queued, true) { self.later(Self::finish_ending); }
    }

    fn finish_ending(&mut self) {
        let Terminal::Ending(ended) = &self.terminal else { return };
        let failed = matches!(ended.ending, Ending::Error(_));
        match ended.ending.clone() {
            Ending::Stop => self.process(Event::Stop),
            Ending::Finished => self.process(Event::PlaybackEnd),
            Ending::Error(failure) => self.process_with(Event::ErrorOccurred, failure),
        };
        // Only now, as becoming idle needed to know which screen comes.
        let Terminal::Ending(ended) = std::mem::take(&mut self.terminal) else { return };
        if let Some(replacement) = ended.replacement { return replacement(self); }
        if failed || self.is_closing() { return; }
        if std::mem::take(&mut self.shuffling.up_next_pending) {
            self.open_shuffle_up_next();
        } else if let Some(movie) = ended.after_movie {
            self.emit(PlayerEvent::AfterMovie(movie));
        } else {
            self.offer_next_episode();
        }
    }

    pub fn enter_idle(&mut self) {
        // First, as a switch that is called off may still have happened, and then has to go back.
        self.hold_display();
        let needs = Needs { hdr: self.display.needs_hdr_restore(), refresh_rate: self.display.needs_refresh_restore() };
        self.forget_title();
        if !self.is_closing() && (self.next.is_awaited || self.terminal.leads_to_movie_screen()) {
            // The next screen shows the same picture sizes, and may start the next title.
            self.restore.parked = (needs != Needs::default()).then_some(needs);
            let has_movie_screen = self.terminal.leads_to_movie_screen();
            self.restore.after_movie = has_movie_screen.then(|| (self.attempt, self.after(AFTER_MOVIE_LIMIT, Self::restore_parked_display)));
            return;
        }
        self.restore_display(needs);
    }

    /// Drops everything that belonged to the title.
    pub fn forget_title(&mut self) {
        self.restore.start_timer = None;
        self.play = None;
        self.recovery.context = None;
        self.replans.forget();
        self.next.neighbours = None;
        self.drop_held_picks();
        self.end_audio_run();
        self.end_subtitles();
        self.clear_previews();
    }

    // --- Making room for another title ---

    /// Runs `action` once mpv has let go of the current title.
    pub fn replace_playback(&mut self, action: Action) {
        match &mut self.terminal {
            Terminal::Ending(ended) => ended.replacement = Some(action),
            Terminal::MakingRoom(next) => *next = action,
            Terminal::None if self.mpv.runs => {
                self.report_stop();
                self.terminal = Terminal::MakingRoom(action);
                self.mpv.stop();
            }
            Terminal::None => self.make_room_for(action),
        }
    }

    /// mpv let go.
    pub fn make_room_for(&mut self, next: Action) {
        if self.state() != PlaybackState::Idle { self.process(Event::Replace); }
        next(self);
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
        self.give_display_back(needs, 0);
    }

    /// `tried` counts the earlier tries.
    fn give_display_back(&mut self, needs: Needs, tried: usize) {
        if needs == Needs::default() { return; }
        let turn = self.restore.turn.load(Ordering::Acquire);
        self.restore.under_way = true;
        // Queued, so that a title that starts right now still keeps the display.
        self.later(move |c| {
            if c.restore.turn.load(Ordering::Acquire) != turn { return; }
            if !needs.hdr { return c.restore_refresh_rate(Left::Nothing, tried); }
            // HDR goes first: leaving it may set another mode.
            c.display_work(|display| display.set_hdr(false), move |c, result| {
                if let Err(error) = &result { log::warn!(target: "bloom.display", "HDR was not turned off: {error:?}"); }
                let hdr = Left::of(&result);
                if !needs.refresh_rate {
                    c.display_given_back(hdr, Left::Nothing, tried);
                } else if result.is_ok() {
                    c.restore.settle_timer = Some(c.after(HDR_SETTLES, move |c| c.restore_refresh_rate(Left::Nothing, tried)));
                } else {
                    c.restore_refresh_rate(hdr, tried);
                }
            });
        });
    }

    fn restore_refresh_rate(&mut self, hdr: Left, tried: usize) {
        self.display_work(DisplayClaim::restore_refresh_rate, move |c, result| {
            c.display_given_back(hdr, Left::of(&result), tried);
            if let Err(error) = result { log::warn!(target: "bloom.display", "The refresh rate was not restored: {error:?}"); }
        });
    }

    /// One round is over. Quitting has a way of its own for what did not go back.
    fn display_given_back(&mut self, hdr: Left, refresh_rate: Left, tried: usize) {
        self.restore.under_way = false;
        let left = Needs { hdr: hdr != Left::Nothing, refresh_rate: refresh_rate != Left::Nothing };
        if left == Needs::default() || self.is_closing() { return; }
        // Nothing was tried with a screen that is off.
        let is_away = [hdr, refresh_rate].contains(&Left::ScreenAway);
        let (pause, tried) = if is_away { (LOOK_AGAIN, tried) } else {
            let Some(&pause) = RESTORE_AGAIN.get(tried) else { return };
            (pause, tried + 1)
        };
        self.restore.settle_timer = Some(self.after(pause, move |c| c.give_display_back(left, tried)));
    }

    pub fn restore_parked_display(&mut self) {
        self.restore.after_movie = None;
        if let Some(needs) = self.restore.parked.take() { self.restore_display(needs); }
    }

    /// The viewer left Up Next.
    pub fn release_up_next_display(&mut self) {
        // The after-movie screen lets go by itself, and a title that starts takes over.
        if self.restore.after_movie.is_some() || self.state().is_running() || self.requests.is_pending() { return; }
        if !self.is_active() { self.clear_sleep_timer(); }
        self.restore_parked_display();
    }

    /// The viewer left the after-movie screen of that playback.
    pub fn release_after_movie(&mut self, attempt: u64) {
        if self.restore.after_movie.as_ref().is_some_and(|(held, _)| *held == attempt) { self.restore_parked_display(); }
    }
}
