//! Going on after the connection broke.
//!
//! A server that is away is asked for as long as it takes. One that answers gets the title started
//! again: at once when it played well before, and otherwise with a pause, and only so many times,
//! as the file itself may be what breaks.

use std::time::Duration;

use super::phase::{Event, Failure};
use super::request::PlaybackRequest;
use super::{Controller, Timer};
use crate::api::Reachability;
use crate::state::PlaybackState;

const PING_INTERVAL: Duration = Duration::from_secs(5);
const RESTART_DELAY: Duration = Duration::from_secs(5);
/// Restarts in a row without playback going well in between.
const MAX_RESTARTS: u32 = 5;
/// So many seconds of moving pictures are playback going well.
const GOES_WELL_AFTER: f64 = 30.0;
/// A longer step of the clock is a seek.
const LONGEST_STEP: f64 = 5.0;

const RECONNECTING: &str = "Connection lost. Attempting to reconnect...";
const SESSION_EXPIRED: &str = "Session expired. Please log in again.";
pub(crate) const KEEPS_FAILING: &str = "The stream keeps breaking off. Please try again later.";

#[derive(Default)]
pub(crate) struct Recovery {
    /// How to go on once the server answers.
    pub context: Option<Box<PlaybackRequest>>,
    wait: Option<Wait>,
    /// Counts waits, so an answer for an earlier one is ignored.
    waits: u64,
    restarts: u32,
    /// Seconds played since the last restart.
    played: f64,
}

struct Wait { id: u64, pings: u32, next_ping: Option<Timer> }

impl Recovery {
    pub fn is_waiting(&self) -> bool { self.wait.is_some() }
    /// How often the server was asked since it went away.
    pub fn pings(&self) -> u32 { self.wait.as_ref().map_or(0, |wait| wait.pings) }

    /// Starting again did not help often enough.
    pub fn gave_up(&self) -> bool { self.restarts >= MAX_RESTARTS }

    /// The clock moved while pictures did.
    pub fn played(&mut self, seconds: f64) {
        if self.restarts == 0 || !(0.0..LONGEST_STEP).contains(&seconds) { return; }
        self.played += seconds;
        if self.played >= GOES_WELL_AFTER { self.start_over(); }
    }

    /// The viewer started something, or the title plays well again.
    pub fn start_over(&mut self) { (self.restarts, self.played) = (0, 0.0); }
}

impl Controller {
    /// Remembers the title when it makes sense to try again. False when it does not.
    pub fn stash_recovery(&mut self, failure: &Failure) -> bool {
        let wanted = self.config.auto_recover_playback() && failure.is_recoverable && !self.recovery.gave_up();
        self.recovery.context = if wanted { self.continuing_request().map(Box::new) } else { None };
        self.recovery.context.is_some()
    }

    pub fn begin_recovery(&mut self) {
        if self.recovery.is_waiting() { return; }
        self.phase.set_error(RECONNECTING);
        self.announce_error();
        self.recovery.waits += 1;
        let timer = (self.recovery.restarts > 0).then(|| self.after(RESTART_DELAY, Self::ping_server));
        let is_due = timer.is_none();
        self.recovery.wait = Some(Wait { id: self.recovery.waits, pings: 0, next_ping: timer });
        if is_due { self.ping_server(); }
    }

    pub fn cancel_recovery(&mut self) { self.recovery.wait = None; }

    fn ping_server(&mut self) {
        let Some(wait) = &mut self.recovery.wait else { return };
        wait.pings += 1;
        let id = wait.id;
        self.ask(|api| api.ping(), move |c, answer| {
            if c.recovery.wait.as_ref().is_none_or(|wait| wait.id != id) { return; }
            match answer {
                Reachability::Reachable => {
                    c.cancel_recovery();
                    if c.state() != PlaybackState::Error { return; }
                    c.recovery.restarts += 1;
                    c.recovery.played = 0.0;
                    c.resume_stashed();
                }
                Reachability::Unreachable => {
                    let timer = c.after(PING_INTERVAL, Self::ping_server);
                    if let Some(wait) = &mut c.recovery.wait { wait.next_ping = Some(timer); }
                }
                Reachability::SessionExpired => {
                    c.cancel_recovery();
                    c.recovery.context = None;
                    c.phase.set_error(SESSION_EXPIRED);
                    c.announce_error();
                }
            }
        });
    }

    fn resume_stashed(&mut self) {
        if let Some(request) = self.recovery.context.take() { self.request_playback(*request); }
    }

    /// Whether [`Self::retry`] has something to start.
    pub fn can_retry(&self) -> bool { self.recovery.context.is_some() || self.play.is_some() || self.requests.failed.is_some() }

    /// Starts the failed title again where it stopped.
    pub fn retry(&mut self) {
        if self.state() != PlaybackState::Error { return; }
        self.cancel_recovery();
        self.recovery.start_over();
        if self.recovery.context.is_some() { return self.resume_stashed(); }
        let request = self.continuing_request().or_else(|| self.requests.failed.take());
        if let Some(request) = request { self.request_playback(request); }
    }

    /// Leaves the error, and with it a shuffle whose pick failed.
    pub fn clear_error(&mut self) {
        if self.state() != PlaybackState::Error { return; }
        self.requests.failed = None;
        self.end_shuffle();
        self.process(Event::Recover);
    }
}
