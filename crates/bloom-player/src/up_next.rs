//! The countdown on the Up Next screen.

use std::time::Duration;

/// Counts down to the next episode. The screen ticks it once a second and starts the episode when
/// [`UpNextCountdown::tick`] says so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpNextCountdown {
    total: u32,
    remaining: u32,
    running: bool,
    /// The viewer or the countdown chose; the screen ignores input until it is replaced.
    starting: bool,
}

impl UpNextCountdown {
    pub const TICK: Duration = Duration::from_secs(1);

    /// It runs only with a next item, autoplay on, and no "Still watching?" question.
    pub fn new(seconds: u32, has_next: bool, autoplay: bool, still_watching_prompt: bool) -> Self {
        Self { total: seconds, remaining: seconds, running: has_next && autoplay && !still_watching_prompt, starting: false }
    }

    pub fn remaining(&self) -> u32 { self.remaining }
    pub fn is_running(&self) -> bool { self.running }
    pub fn is_starting(&self) -> bool { self.starting }

    /// How much of the countdown is over, from 0 to 1.
    pub fn progress(&self) -> f64 {
        if self.total == 0 { 1.0 } else { 1.0 - f64::from(self.remaining) / f64::from(self.total) }
    }

    /// One second passed. True exactly once, when the next item must start by itself.
    pub fn tick(&mut self) -> bool {
        if !self.running { return false; }
        self.remaining = self.remaining.saturating_sub(1);
        if self.remaining > 0 { return false; }
        self.running = false;
        self.starting = true;
        true
    }

    /// The viewer moved or opened something else: nothing starts by itself any more.
    pub fn cancel(&mut self) { self.running = false; }

    /// The viewer chose what plays or left. False when something already starts.
    pub fn choose(&mut self) -> bool {
        self.running = false;
        !std::mem::replace(&mut self.starting, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_down_and_starts_once() {
        let mut countdown = UpNextCountdown::new(2, true, true, false);
        assert!(!countdown.tick());
        assert_eq!((countdown.remaining(), countdown.progress()), (1, 0.5));
        assert!(countdown.tick());
        assert!(countdown.is_starting());
        assert!(!countdown.tick());
        assert!(!countdown.choose(), "the episode starts already");
    }

    #[test]
    fn runs_only_when_the_next_item_may_start_by_itself() {
        for (next, autoplay, asks) in [(false, true, false), (true, false, false), (true, true, true)] {
            assert!(!UpNextCountdown::new(5, next, autoplay, asks).is_running());
        }
    }

    #[test]
    fn a_choice_ends_it() {
        let mut countdown = UpNextCountdown::new(1, true, true, false);
        assert!(countdown.choose());
        assert!(!countdown.tick());
        let mut countdown = UpNextCountdown::new(1, true, true, false);
        countdown.cancel();
        assert!(!countdown.tick() && countdown.choose());
    }
}
