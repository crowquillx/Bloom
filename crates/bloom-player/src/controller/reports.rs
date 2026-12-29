//! Telling the server about playback.

use std::collections::VecDeque;
use std::time::Duration;

use bloom_models::MediaRef;
use bloom_models::provider::{PlaybackReport, PlaybackReportEvent as Event, PlaybackSessionLoss};
use bloom_policy::shuffle::report_position_ms;

use super::phase::Phase;
use super::position::TitlePosition;
use super::{Controller, Timer};
use crate::state::PlaybackState;

const INTERVAL: Duration = Duration::from_secs(10);
/// Servers drop sessions that go silent, so a paused player reports once a minute.
const PAUSED_EVERY: u32 = 6;

#[derive(Default)]
pub(crate) struct Reports {
    /// They go out one at a time: a stop must not overtake the progress before it.
    queue: VecDeque<PlaybackReport>,
    in_flight: bool,
}

impl Reports {
    pub fn is_idle(&self) -> bool { !self.in_flight && self.queue.is_empty() }
}

fn track_id(index: Option<i32>) -> String { index.filter(|&index| index >= 0).map(|index| index.to_string()).unwrap_or_default() }

impl Controller {
    /// The next regular report, for the phase that waits for it.
    pub fn next_report(&self) -> Timer { self.after(INTERVAL, Self::report_regularly) }

    fn report_regularly(&mut self) {
        let next = self.next_report();
        match &mut self.phase {
            Phase::Playing { reports } => *reports = next,
            Phase::Paused { reports, silent_ticks } => {
                *reports = next;
                *silent_ticks += 1;
                if *silent_ticks < PAUSED_EVERY { return; }
                *silent_ticks = 0;
            }
            _ => return,
        }
        self.report_progress_now();
    }

    /// Where playback is, or where it is going to begin while it did not get there yet.
    pub fn place(&self) -> TitlePosition {
        let Some(play) = &self.play else { return TitlePosition::default() };
        if let Phase::Loading { queued_seek: Some(target), .. } = &self.phase { return *target; }
        play.approach.as_ref().map_or_else(|| play.position(), |approach| approach.target)
    }

    /// Where the server is told playback is, within the active part.
    fn reported_position(&self) -> i64 {
        let Some(play) = &self.play else { return 0 };
        let (place, length) = (self.place(), play.part().map_or(0, |part| part.duration_ms));
        let within = place.moved(-play.part_offset()).ms();
        // On the way to another part, this one is left at its nearer end.
        let within = if length > 0 && place != play.position() { within.min(length) } else { within };
        report_position_ms(within, play.resume_floor_ms)
    }

    fn report(&mut self, event: Event, position_ms: Option<i64>) {
        let Some((play, part)) = self.play.as_ref().and_then(|play| Some((play, play.part()?))) else { return };
        let report = PlaybackReport {
            event,
            media: MediaRef::new(self.api.connection_id(), &part.item_id),
            position_ms,
            media_version_id: part.version_id().to_owned(),
            audio_track_id: track_id(part.audio),
            subtitle_track_id: track_id(part.subtitle),
            playback_session_id: part.descriptor.playback_session_id.clone(),
            can_seek: play.duration > 0.0,
            is_paused: event == Event::Pause || (event != Event::Resume && self.state() == PlaybackState::Paused),
            is_muted: self.volume.is_muted,
            playback_method: part.descriptor.stream.method.as_str().to_owned(),
            repeat_mode: "RepeatNone".to_owned(),
            playback_order: "Default".to_owned(),
        };
        // A slow server gets the latest position rather than all of them.
        if event == Event::Progress && let Some(waiting) = self.reports.queue.back_mut()
            && waiting.event == Event::Progress && waiting.playback_session_id == report.playback_session_id && waiting.media == report.media
        {
            *waiting = report;
        } else {
            self.reports.queue.push_back(report);
        }
        self.send_reports();
    }

    fn send_reports(&mut self) {
        if self.reports.in_flight { return; }
        let Some(report) = self.reports.queue.pop_front() else { return };
        self.reports.in_flight = true;
        let session = report.playback_session_id.clone();
        self.ask(move |api| api.report(&report), move |c, loss| {
            c.reports.in_flight = false;
            c.session_lost(&session, loss);
            c.send_reports();
        });
    }

    pub fn report_start(&mut self) { self.report(Event::Start, None); }
    pub fn report_paused(&mut self) { self.report(Event::Pause, Some(self.reported_position())); }
    pub fn report_resumed(&mut self) { self.report(Event::Resume, Some(self.reported_position())); }
    pub fn report_progress_now(&mut self) {
        if self.state().has_started() { self.report(Event::Progress, Some(self.reported_position())); }
    }

    /// The last progress and the stop, once per title.
    pub fn report_stop(&mut self) {
        if self.play.as_mut().is_none_or(|play| std::mem::replace(&mut play.stop_reported, true)) { return; }
        let position = Some(self.reported_position());
        self.report(Event::Progress, position);
        self.report(Event::Stop, position);
    }

    /// mpv went on to the next part: this one played to its end.
    pub fn report_part_end(&mut self) {
        let duration = self.play.as_ref().and_then(|play| play.part()).map_or(0, |part| part.duration_ms);
        let position = if duration > 0 { duration } else { self.reported_position() };
        self.report(Event::Stop, Some(position));
    }

    /// The viewer jumped to another part.
    pub fn report_part_left(&mut self) { self.report(Event::Stop, Some(self.reported_position())); }

    fn session_lost(&mut self, session: &str, loss: PlaybackSessionLoss) {
        if loss == PlaybackSessionLoss::None || session.is_empty() || !self.state().has_started() || self.play.as_ref().is_none_or(|play| play.play_session_id() != session) { return; }
        if loss == PlaybackSessionLoss::Ended {
            self.fail_playback("The server ended this playback.".to_owned(), false);
        } else {
            // Recovers like a broken stream: with a new session at the same position.
            self.fail_playback("The server playback session expired. Reconnecting...".to_owned(), true);
        }
    }
}
