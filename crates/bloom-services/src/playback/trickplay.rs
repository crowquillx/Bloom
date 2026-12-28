//! Seek preview images from the server.

use bloom_config::logging::category::TRICKPLAY;
use bloom_http::CancelToken;
use bloom_jellyfin::requests;
use bloom_models::TrickplayInfo;
use bloom_models::provider::ProviderKind;
use url::Url;

use super::{Playback, json};
use crate::error::Result;

impl Playback {
    /// The preview sheets of a file by width. Empty without any: playback goes on without them.
    pub fn trickplay(&self, item_id: &str, file_id: &str) -> TrickplayInfo {
        let read = match self.kind() {
            ProviderKind::Jellyfin => self.jellyfin_trickplay(item_id),
            ProviderKind::Silo => self.provider_trickplay(item_id, file_id),
        };
        read.unwrap_or_else(|error| {
            log::debug!(target: TRICKPLAY, "No seek previews from the server: {error}");
            TrickplayInfo::new()
        })
    }

    fn jellyfin_trickplay(&self, item_id: &str) -> Result<TrickplayInfo> {
        let answer = json(&self.read(requests::trickplay(item_id, &self.account_id()))?);
        Ok(self.session.adapter().map_trickplay_info(requests::first_item(&answer)))
    }

    fn provider_trickplay(&self, item_id: &str, file_id: &str) -> Result<TrickplayInfo> {
        let provider = self.provider();
        let (context, media) = (self.context()?, self.media(item_id));
        if !self.may_play(&context, &CancelToken::new())? {
            return Ok(TrickplayInfo::new());
        }
        let Some(watch) = provider.create_playback_info_request(&context, &media, None) else {
            return Ok(TrickplayInfo::new());
        };
        let answer = json(&self.read(watch)?);
        // The provider keeps what it needs from this for the next request; the info itself is not
        // of interest here.
        let _ = provider.parse_playback_info_response(&context, &media, &answer, None);
        let Some(request) = provider.create_trickplay_info_request(&context, &media, file_id) else {
            return Ok(TrickplayInfo::new());
        };
        let answer = json(&self.read(request)?);
        Ok(provider.parse_trickplay_info_response(&context, &media, &answer, file_id))
    }

    /// Where one sheet is. Carries a credential, so never log it. Does not block.
    pub fn trickplay_tile_url(&self, item_id: &str, width: i32, tile_index: i32) -> Option<Url> {
        self.provider().create_trickplay_tile_url(&self.context().ok()?, item_id, width, tile_index)
    }
}
