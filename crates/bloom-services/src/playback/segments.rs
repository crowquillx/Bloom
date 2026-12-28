//! Intro, recap, credits and preview ranges of a title.

use bloom_config::logging::category::MEDIA_SEGMENTS;
use bloom_http::CancelToken;
use bloom_jellyfin::requests;
use bloom_models::provider::{PlaybackRequest, ProviderCapability, ProviderKind, ProviderRoute, ProviderRouteContext};
use bloom_models::{MediaItem, MediaSegment, MediaType};

use super::{Playback, json, options};
use crate::error::Result;
use crate::segments::{Lookup, is_complete};

impl Playback {
    /// The segments the server knows, completed by the external services the viewer enabled.
    /// Asking those takes longer, so `early` gets the server's own ones first when there are any.
    /// Empty when nothing is known.
    pub fn media_segments(
        &self,
        item_id: &str,
        file_id: &str,
        early: impl FnOnce(&[MediaSegment]),
    ) -> Vec<MediaSegment> {
        let Some(own) = self.server_segments(item_id, file_id) else { return Vec::new() };
        if !self.config().external_segment_providers_enabled() || is_complete(&own) {
            return own;
        }
        if !own.is_empty() {
            early(&own);
        }
        match self.segment_lookup(item_id) {
            Ok(Some(lookup)) => self.service.0.external_segments.complete(&lookup, own),
            Ok(None) => own,
            Err(error) => {
                log::debug!(target: MEDIA_SEGMENTS, "Could not look the item up for external segments: {error}");
                own
            }
        }
    }

    /// `None` when the sign-in is over; other failures leave everything to the external services.
    fn server_segments(&self, item_id: &str, file_id: &str) -> Option<Vec<MediaSegment>> {
        let request = match self.kind() {
            ProviderKind::Jellyfin => requests::media_segments(item_id),
            ProviderKind::Silo => {
                let context = ProviderRouteContext { item_id, file_id, ..Default::default() };
                let endpoint = self.session.endpoint(ProviderRoute::MediaSegments, context);
                let supported = self.session.supports(ProviderCapability::MediaSegments);
                let Some(endpoint) = endpoint.filter(|_| supported) else { return Some(Vec::new()) };
                PlaybackRequest::get(endpoint)
            }
        };
        match self.send(&request, options(), &CancelToken::new()) {
            Ok(response) => {
                Some(self.session.adapter().map_media_segments(item_id, &json(&response)).unwrap_or_default())
            }
            Err(error) if error.http_status() == Some(401) || !self.session.is_current() => None,
            Err(error) => {
                log::debug!(target: MEDIA_SEGMENTS, "The server has no segments for this item: {error}");
                Some(Vec::new())
            }
        }
    }

    /// What the external services find a title by. An episode is listed under its series.
    fn segment_lookup(&self, item_id: &str) -> Result<Option<Lookup>> {
        let Some(item) = self.catalog_item(item_id, requests::segment_lookup)? else { return Ok(None) };
        let is_episode = item.media_type == MediaType::Episode;
        let mut lookup = Lookup {
            item_id: item_id.to_owned(),
            media_type: item.media_type,
            season: item.parent_index_number,
            episode: item.index_number,
            duration_ms: item.duration_ms,
            episode_order: item.episode_order,
            provider_ids: if is_episode { Default::default() } else { item.provider_ids },
        };
        if is_episode && !item.series_id.is_empty() {
            match self.catalog_item(&item.series_id, requests::segment_series_lookup) {
                Ok(Some(series)) => {
                    lookup.provider_ids = series.provider_ids;
                    if !series.episode_order.trim().is_empty() {
                        lookup.episode_order = series.episode_order;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    log::debug!(target: MEDIA_SEGMENTS, "Could not read the provider IDs of the series: {error}");
                }
            }
        }
        Ok(Some(lookup))
    }

    fn catalog_item(&self, item_id: &str, jellyfin: fn(&str, &str) -> PlaybackRequest) -> Result<Option<MediaItem>> {
        let request = match self.kind() {
            ProviderKind::Jellyfin => jellyfin(item_id, &self.account_id()),
            ProviderKind::Silo => {
                let context = ProviderRouteContext { item_id, ..Default::default() };
                match self.session.endpoint(ProviderRoute::CatalogItem, context) {
                    Some(endpoint) => PlaybackRequest::get(endpoint),
                    None => return Ok(None),
                }
            }
        };
        let answer = json(&self.send(&request, options(), &CancelToken::new())?);
        Ok(self.session.adapter().map_media_item(requests::first_item(&answer), self.connection_id()))
    }
}
