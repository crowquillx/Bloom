//! The sleep timer, and "Still watching?".

use std::time::Duration;

use bloom_config::config::SleepTimer as SavedSleepTimer;
use bloom_policy::sleep_timer::{GRACE_SECONDS, PlaybackEnd, PlaybackStart, SleepTimer};

use super::terminal::Ending;
use super::{Controller, Timer};
use crate::state::{PlaybackState, SleepTimerState};

const TICK: Duration = Duration::from_secs(1);
const NOTICE_MS: u32 = 2000;
const COUNTDOWN_MS: u32 = 1500;

#[derive(Default)]
pub(crate) struct SleepRun {
    choice: SleepTimer,
    remaining: u32,
    /// Playback is paused and stops when this reaches 0.
    grace: Option<u32>,
    /// The next pause mpv reports is the timer's own.
    pause_requested: bool,
    /// The stop under way is the timer's.
    stop_requested: bool,
    tick: Option<Timer>,
}

impl SleepRun {
    pub fn state(&self) -> SleepTimerState { SleepTimerState { choice: self.choice, remaining_seconds: self.remaining, grace_remaining_seconds: self.grace } }
    pub fn take_pause_request(&mut self) -> bool { std::mem::take(&mut self.pause_requested) }
}

fn countdown_text(seconds: u32) -> String { format!("Sleep timer: playback stops in {seconds} s. Resume to keep watching.") }

impl Controller {
    pub fn set_sleep_timer(&mut self, choice: SleepTimer) {
        self.arm_sleep_timer(choice);
        let text = match choice {
            SleepTimer::Off => "Sleep timer off".to_owned(),
            SleepTimer::Minutes(minutes) => format!("Sleep timer: {minutes} min"),
            SleepTimer::EndOfItem => {
                let state = crate::state::PlayerState { content: self.play.content, series_id: self.play.series_id.clone(), ..Default::default() };
                format!("Sleep timer: {}", state.end_of_item_label())
            }
        };
        self.show_osd(&text, NOTICE_MS);
    }

    pub fn cycle_sleep_timer(&mut self) {
        let position = SleepTimer::CHOICES.iter().position(|&choice| choice == self.sleep.choice).map_or(0, |position| position + 1);
        self.set_sleep_timer(SleepTimer::CHOICES[position % SleepTimer::CHOICES.len()]);
    }

    fn arm_sleep_timer(&mut self, choice: SleepTimer) {
        self.sleep = SleepRun { choice, remaining: choice.duration_seconds().unwrap_or(0), ..SleepRun::default() };
        self.update_sleep_tick();
    }

    pub fn clear_sleep_timer(&mut self) { self.arm_sleep_timer(SleepTimer::Off); }

    /// A title starts: the timer goes on between episodes and starts over otherwise.
    pub fn arm_sleep_timer_for(&mut self, start: PlaybackStart) {
        let default = match self.config.sleep_timer_default() {
            SavedSleepTimer::Off => SleepTimer::Off,
            SavedSleepTimer::Minutes(minutes) => SleepTimer::from_minutes(minutes),
            SavedSleepTimer::EndOfEpisode => SleepTimer::EndOfItem,
        };
        let choice = self.sleep.choice.for_next(default, start);
        if start == PlaybackStart::New || choice != self.sleep.choice {
            return self.arm_sleep_timer(choice);
        }
        // The same timer runs on; a question still open is answered by the new title.
        self.sleep.grace = None;
        self.sleep.pause_requested = false;
        self.sleep.stop_requested = false;
        self.update_sleep_tick();
    }

    /// A duration counts playing time only, so nothing ticks between titles.
    pub fn update_sleep_tick(&mut self) {
        let needed = self.sleep.grace.is_some() || (self.is_active() && matches!(self.sleep.choice, SleepTimer::Minutes(_)));
        if !needed {
            self.sleep.tick = None;
        } else if self.sleep.tick.is_none() {
            self.sleep.tick = Some(self.after(TICK, Self::sleep_tick));
        }
    }

    fn sleep_tick(&mut self) {
        self.sleep.tick = None;
        if let Some(grace) = self.sleep.grace {
            let left = grace.saturating_sub(1);
            self.sleep.grace = Some(left);
            if left == 0 { return self.finish_grace(); }
            self.show_osd(&countdown_text(left), COUNTDOWN_MS);
        } else if self.state == PlaybackState::Playing {
            self.sleep.remaining = self.sleep.remaining.saturating_sub(1);
            if self.sleep.remaining == 0 { self.start_grace(); }
        }
        self.update_sleep_tick();
    }

    /// Time is up: pause, and stop unless somebody is there after all.
    fn start_grace(&mut self) {
        self.sleep.grace = Some(GRACE_SECONDS);
        if matches!(self.state, PlaybackState::Playing | PlaybackState::Buffering) {
            self.sleep.pause_requested = true;
            self.command(&["set", "pause", "yes"]);
        }
        self.show_osd(&countdown_text(GRACE_SECONDS), COUNTDOWN_MS);
    }

    fn finish_grace(&mut self) {
        self.clear_sleep_timer();
        self.sleep.stop_requested = true;
        self.stop();
        if !self.terminal.is_active() { self.sleep.stop_requested = false; }
    }

    /// Whether the timer ended this playback, so nothing plays after it.
    pub fn sleep_timer_at_ending(&mut self, ending: Ending) -> bool {
        // It may have run out while the title reached its end by itself.
        let stopped_by_timer = std::mem::take(&mut self.sleep.stop_requested) || self.sleep.grace.is_some();
        let end = match ending {
            _ if stopped_by_timer => PlaybackEnd::Stopped,
            Ending::Stop => PlaybackEnd::Stopped,
            Ending::Finished => PlaybackEnd::Finished,
            Ending::Error => PlaybackEnd::Failed,
        };
        let fires = self.sleep.choice.fires_at(end);
        if stopped_by_timer || !self.sleep.choice.survives(end) { self.clear_sleep_timer(); }
        stopped_by_timer || fires
    }

    /// The viewer pressed or moved something while a video is up.
    pub fn note_input(&mut self) {
        self.autoplay_chain = self.autoplay_chain.after_input();
        if self.sleep.grace.is_some() {
            self.clear_sleep_timer();
            self.show_osd("Sleep timer cancelled", NOTICE_MS);
        }
    }

    pub fn asks_still_watching(&self) -> bool { self.autoplay_chain.should_ask(self.config.still_watching_episodes()) }
}
