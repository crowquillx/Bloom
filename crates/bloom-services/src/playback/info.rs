//! What can be played: versions, tracks, further parts.

use bloom_config::logging::category::PLAYBACK;
use bloom_http::{CancelToken, UnauthorizedPolicy};
use bloom_jellyfin::requests;
use bloom_models::RetryPolicy;
use bloom_models::provider::{
    PlaybackProviderContext, PlaybackRequest, ProviderCatalogOperation, ProviderCatalogQuery, ProviderKind, StoredTrackPreference,
};
use bloom_models::{MediaItem, MediaRef, PlaybackInfo};

use super::{Playback, json, options, text_or};
use crate::error::{Result, ServiceError};
use crate::library::api_request;

const UNAVAILABLE: &str = "Playback information is unavailable.";

impl Playback {
    /// The versions of an item with their tracks, and which tracks the server would pick.
    pub fn info(&self, item_id: &str) -> Result<PlaybackInfo> {
        let info = self.read_info(&self.context()?, &self.media(item_id))?;
        let mut info = self.with_stored_tracks(info);
        if let Some(defaults) = self.session.facts().playback_defaults.filter(|defaults| !defaults.is_empty()) {
            for source in &mut info.media_sources {
                if source.server_track_preferences.is_empty() {
                    source.server_track_preferences = defaults.clone();
                }
            }
        }
        Ok(info)
    }

    /// The versions as the server lists them.
    pub(super) fn read_info(&self, context: &PlaybackProviderContext, media: &MediaRef) -> Result<PlaybackInfo> {
        let provider = self.provider();
        let request = provider
            .create_playback_info_request(context, media, None)
            .ok_or_else(|| ServiceError::Unsupported(UNAVAILABLE.into()))?;
        let answer = json(&self.read(request)?);
        provider
            .parse_playback_info_response(context, media, &answer, None)
            .map_err(|error| ServiceError::refused(text_or(error.0, UNAVAILABLE)))
    }

    /// Adds the track choice the server stores for this title. Playback waits for this read, so a
    /// failure leaves the info as it is instead of being reported.
    fn with_stored_tracks(&self, mut info: PlaybackInfo) -> PlaybackInfo {
        if !self.config().use_server_track_preferences() {
            return info;
        }
        let provider = self.provider();
        let Some(request) = provider.create_track_preference_read_request(&info) else { return info };
        let options = options();
        let options = options.retry(RetryPolicy { max_attempts: 2, ..options.retry });
        let request = PlaybackRequest { replay_safe: true, ..request };
        match self.send(&request, options, &CancelToken::new()) {
            Ok(response) => {
                provider.apply_track_preference_read(&mut info, StoredTrackPreference::Stored(&response.body))
            }
            Err(error) if error.http_status() == Some(404) => {
                provider.apply_track_preference_read(&mut info, StoredTrackPreference::Missing);
            }
            Err(error) => log::debug!(target: PLAYBACK, "Could not read the stored track preference: {error}"),
        }
        info
    }

    /// The further files of a title split into parts, in order. Silo plays such a title as one.
    pub fn additional_parts(&self, item_id: &str) -> Result<Vec<MediaItem>> {
        if self.kind() != ProviderKind::Jellyfin {
            return Ok(Vec::new());
        }
        let response = self.read(requests::additional_parts(item_id, &self.account_id()))?;
        let adapter = self.session.adapter();
        Ok(adapter
            .parse_items_response(&response.body)
            .map(|parts| adapter.map_media_items(&parts.items, self.connection_id()))
            .unwrap_or_default())
    }

    /// Marks a finished title as played.
    pub fn mark_played(&self, item_id: &str) -> Result<()> {
        let sent = match self.kind() {
            ProviderKind::Jellyfin => {
                let options = options().unauthorized(UnauthorizedPolicy::ExpireSession);
                self.send(&requests::mark_played(item_id, &self.account_id()), options, &CancelToken::new())
            }
            ProviderKind::Silo => {
                let query = ProviderCatalogQuery {
                    user_id: self.account_id(),
                    item_id: item_id.to_owned(),
                    state_value: true,
                    ..ProviderCatalogQuery::default()
                };
                let request = self
                    .session
                    .adapter()
                    .catalog_provider()
                    .create_request(ProviderCatalogOperation::SetWatched, &query)
                    .map_err(|unsupported| ServiceError::Unsupported(unsupported.0))?;
                let options = options().unauthorized(UnauthorizedPolicy::ExpireSession);
                self.session.send(&options, &api_request(request))
            }
        };
        sent.map(drop).inspect_err(|error| log::warn!(target: PLAYBACK, "Failed to mark an item as played: {error}"))
    }
}
