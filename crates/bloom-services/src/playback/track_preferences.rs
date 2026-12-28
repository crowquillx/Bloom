//! Saving the viewer's track choices on the server.

use bloom_config::logging::category::PLAYBACK;
use bloom_http::CancelToken;
use bloom_models::provider::{PlaybackRequest, TrackPreferenceWrite};

use super::{Playback, options};
use crate::error::ServiceError;

pub(super) struct Write {
    playback: Playback,
    request: PlaybackRequest,
}

impl Playback {
    /// Queues the write and returns at once. One runs at a time for each title and kind; of the
    /// choices made meanwhile only the last is sent. A choice made under another account or
    /// profile (`request_identity`, see [`Self::identity`]) is dropped.
    pub fn save_track_preference(&self, write: &TrackPreferenceWrite) {
        let identity = self.identity();
        if !write.request_identity.is_empty() && write.request_identity != identity {
            log::info!(target: PLAYBACK, "Dropping a track preference picked under another account or profile");
            return;
        }
        if let Some(request) = self.provider().create_track_preference_write_request(write) {
            let key = format!("{identity}\u{1f}{:?}\u{1f}{}", write.kind, write.content_id);
            self.service.0.track_preferences.push(&key, Write { playback: self.clone(), request }, |_| true);
        }
    }
}

pub(super) fn send(job: Write, cancel: &CancelToken) {
    match job.playback.send(&job.request, options(), cancel) {
        Ok(_) | Err(ServiceError::SessionChanged) => {}
        Err(error) => log::warn!(target: PLAYBACK, "Could not save a track preference on the server: {error}"),
    }
}
