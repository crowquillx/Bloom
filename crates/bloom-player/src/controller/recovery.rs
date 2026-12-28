//! Going on after the connection broke.

use std::time::Duration;

use super::request::PlaybackRequest;
use super::{Controller, Timer};
use crate::api::Reachability;
use crate::controller::events::Event;
use crate::state::PlaybackState;

const PING_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Recovery {
    /// How to go on once the server answers.
    pub context: Option<Box<PlaybackRequest>>,
    pub is_waiting: bool,
    pub attempts: u32,
    timer: Option<Timer>,
    /// Counts waits, so an answer for an earlier one is ignored.
    turn: u64,
}

impl Controller {
    /// Remembers the title when it makes sense to try again. False when it does not.
    pub fn stash_recovery(&mut self) -> bool {
        let wanted = self.config.auto_recover_playback() && self.error_is_recoverable && !self.play.url.is_empty();
        self.recovery.context = if wanted { self.continuing_request().map(Box::new) } else { None };
        self.recovery.context.is_some()
    }

    pub fn begin_recovery(&mut self) {
        if std::mem::replace(&mut self.recovery.is_waiting, true) { return; }
        self.recovery.attempts = 0;
        self.recovery.turn += 1;
        self.error = "Connection lost. Attempting to reconnect...".to_owned();
        self.announce_error();
        self.ping_server();
    }

    pub fn cancel_recovery(&mut self) {
        self.recovery.turn += 1;
        self.recovery.timer = None;
        self.recovery.is_waiting = false;
        self.recovery.attempts = 0;
    }

    fn ping_server(&mut self) {
        self.recovery.attempts += 1;
        let turn = self.recovery.turn;
        self.ask(|api| api.ping(), move |c, answer| {
            if c.recovery.turn != turn || !c.recovery.is_waiting { return; }
            match answer {
                Reachability::Reachable => {
                    c.cancel_recovery();
                    if c.state == PlaybackState::Error && !c.terminal.is_active() { c.resume_stashed(); }
                }
                Reachability::Unreachable => c.recovery.timer = Some(c.after(PING_INTERVAL, Self::ping_server)),
                Reachability::SessionExpired => {
                    c.cancel_recovery();
                    c.recovery.context = None;
                    c.error = "Session expired. Please log in again.".to_owned();
                    c.announce_error();
                }
            }
        });
    }

    fn resume_stashed(&mut self) {
        if let Some(request) = self.recovery.context.take() { self.request_playback(*request); }
    }

    /// Whether [`Self::retry`] has something to start.
    pub fn can_retry(&self) -> bool { self.recovery.context.is_some() || !self.play.item_id.is_empty() || self.requests.failed.is_some() }

    /// Starts the failed title again where it stopped.
    pub fn retry(&mut self) {
        if self.state != PlaybackState::Error { return; }
        self.play.report_on_next_position = false;
        self.cancel_recovery();
        if self.recovery.context.is_some() { return self.resume_stashed(); }
        let request = self.continuing_request().or_else(|| self.requests.failed.take());
        if let Some(request) = request { self.request_playback(request); }
    }

    /// Leaves the error, and with it a shuffle whose pick failed.
    pub fn clear_error(&mut self) {
        if self.state != PlaybackState::Error { return; }
        self.requests.failed = None;
        self.end_shuffle();
        self.process(Event::Recover);
    }
}
