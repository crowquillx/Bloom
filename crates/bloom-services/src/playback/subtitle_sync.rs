//! The server's own timing correction for external subtitles.

use std::time::Duration;

use bloom_config::logging::category::PLAYBACK;
use bloom_http::{CancelToken, Response};
use bloom_models::provider::PlaybackRequest;
use bloom_models::subtitle_sync::{SubtitleSyncCapability, SubtitleSyncState};

use super::{Playback, options, or_message};
use crate::error::{Result, ServiceError};

const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq)]
pub struct SubtitleSyncAnswer {
    pub state: SubtitleSyncState,
    /// Guards [`Playback::reset_subtitle_timing`] against a change made meanwhile.
    pub etag: Option<String>,
}

impl Playback {
    pub fn supports_subtitle_sync(&self) -> bool {
        self.provider().supports_subtitle_sync()
    }

    /// What the server offers this profile. Nothing on a server without subtitle sync.
    pub fn subtitle_sync_status(&self, cancel: &CancelToken) -> Result<SubtitleSyncCapability> {
        let provider = self.provider();
        let request = provider.create_subtitle_sync_status_request().filter(|_| provider.supports_subtitle_sync());
        let Some(request) = request else { return Ok(SubtitleSyncCapability::default()) };
        Ok(provider.parse_subtitle_sync_status(&self.sync_request(&request, cancel)?.body))
    }

    pub fn subtitle_sync(&self, file_id: &str, sync_key: &str, cancel: &CancelToken) -> Result<SubtitleSyncAnswer> {
        self.sync_state(self.provider().create_subtitle_sync_read_request(file_id, sync_key), cancel)
    }

    /// Starts a sync, or joins the one that runs.
    pub fn start_subtitle_sync(
        &self,
        file_id: &str,
        sync_key: &str,
        cancel: &CancelToken,
    ) -> Result<SubtitleSyncAnswer> {
        self.sync_state(self.provider().create_subtitle_sync_start_request(file_id, sync_key), cancel)
    }

    /// Brings the subtitle's own timing back. The server refuses with 412 when the timing is no
    /// longer the one `etag` came with.
    pub fn reset_subtitle_timing(
        &self,
        file_id: &str,
        sync_key: &str,
        etag: &str,
        cancel: &CancelToken,
    ) -> Result<SubtitleSyncAnswer> {
        self.sync_state(self.provider().create_subtitle_timing_reset_request(file_id, sync_key, etag), cancel)
    }

    fn sync_state(&self, request: Option<PlaybackRequest>, cancel: &CancelToken) -> Result<SubtitleSyncAnswer> {
        if !self.supports_subtitle_sync() {
            return Err(ServiceError::Unsupported("Subtitle sync is not available on this server.".into()));
        }
        let request = request.ok_or_else(|| ServiceError::refused("This subtitle cannot be synced."))?;
        let response = self.sync_request(&request, cancel)?;
        let state = self
            .provider()
            .parse_subtitle_sync_state(&response.body)
            .ok_or_else(|| ServiceError::InvalidResponse("The server sent an unreadable subtitle state.".into()))?;
        Ok(SubtitleSyncAnswer { state, etag: response.header("ETag").map(str::to_owned) })
    }

    fn sync_request(&self, request: &PlaybackRequest, cancel: &CancelToken) -> Result<Response> {
        self.send(request, options().attempt_timeout(ATTEMPT_TIMEOUT), cancel).map_err(|error| {
            log::warn!(target: PLAYBACK, "Subtitle sync request failed: {error}");
            or_message(error, "Subtitle sync failed.")
        })
    }
}
