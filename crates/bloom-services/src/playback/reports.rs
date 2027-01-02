//! Telling the server where playback is.

use std::time::{Duration, Instant};

use bloom_config::logging::category::PLAYBACK;
use bloom_http::{CancelToken, UnauthorizedPolicy};
use bloom_models::provider::{PlaybackReport, PlaybackReportEvent, PlaybackSessionLoss};

use super::{Playback, PlaybackEvent, options};
use crate::error::ServiceError;
use crate::lanes::Lanes;

pub(super) struct Report {
    playback: Playback,
    report: PlaybackReport,
}

impl Playback {
    /// Queues a report and returns at once. The reports of one playback session go out in order,
    /// so a stop never overtakes the progress before it. A stop or a newer progress replaces the
    /// progress that still waits.
    pub fn report(&self, mut report: PlaybackReport) {
        self.connection_id().clone_into(&mut report.media.connection_id);
        let session = [&report.playback_session_id, &report.media.item_id].into_iter().find(|id| !id.is_empty());
        let key = format!("{}\u{1f}{}", self.connection_id(), session.map_or("", String::as_str));
        let outdates_progress = matches!(report.event, PlaybackReportEvent::Progress | PlaybackReportEvent::Stop);
        let job = Report { playback: self.clone(), report };
        self.service
            .0
            .reports
            .push(&key, job, |waiting| outdates_progress && waiting.report.event == PlaybackReportEvent::Progress);
    }

    /// Sends a report and waits for the answer: whether the server still knows the session. For a
    /// caller that keeps its reports in order itself.
    pub fn tell(&self, mut report: PlaybackReport) -> PlaybackSessionLoss {
        self.connection_id().clone_into(&mut report.media.connection_id);
        deliver(self, &report, &CancelToken::new())
    }

    /// Whether the server forgets a playback session that was opened ahead and not played yet, so
    /// that a queued title needs a fresh start.
    pub fn queued_sessions_expire(&self) -> bool {
        self.provider().queued_sessions_expire()
    }
}

pub(super) fn send(job: Report, cancel: &CancelToken) {
    let Report { playback, report } = job;
    let loss = deliver(&playback, &report, cancel);
    if loss != PlaybackSessionLoss::None {
        playback.service.0.events.emit(PlaybackEvent::SessionLost {
            connection_id: playback.connection_id().to_owned(),
            session_id: report.playback_session_id,
            ended_by_server: loss == PlaybackSessionLoss::Ended,
        });
    }
}

fn deliver(playback: &Playback, report: &PlaybackReport, cancel: &CancelToken) -> PlaybackSessionLoss {
    let Some(described) = playback.provider().create_report_request(report) else {
        log::debug!(target: PLAYBACK, "The playback provider has nothing to send for {:?}", report.event);
        return PlaybackSessionLoss::None;
    };
    let policy = if described.defer_session_expiry {
        UnauthorizedPolicy::DeferSessionExpiry
    } else {
        UnauthorizedPolicy::ExpireSession
    };
    let error = match playback.send(&described.request, options().unauthorized(policy), cancel) {
        Ok(_) | Err(ServiceError::SessionChanged) => return PlaybackSessionLoss::None,
        Err(error) => error,
    };
    log::warn!(target: PLAYBACK, "Failed to report {:?}: {error}", report.event);
    if report.playback_session_id.is_empty() {
        return PlaybackSessionLoss::None;
    }
    playback.provider().classify_report_failure(report, error.http_status().unwrap_or(0))
}

/// See [`super::PlaybackService::finish_reports`]. A progress that hangs is given up for the stop
/// behind it, which says where playback ended.
pub(super) fn finish(reports: &Lanes<Report>, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    if reports.wait_idle(limit / 4) {
        return true;
    }
    reports.hurry();
    reports.wait_idle(end.saturating_duration_since(Instant::now()))
}
