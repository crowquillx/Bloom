//! Addresses of images and streams.

use bloom_models::provider::PlaybackSelection;
use bloom_models::{ArtworkKind, ArtworkRef, MediaSource, Secret};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use super::Library;

/// Percent-encodes all but what RFC 3986 leaves unreserved.
const ENCODED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
const DEFAULT_WIDTH: i32 = 1920;

/// Where the image loader finds an image, in this width or in full HD for 0.
pub fn artwork_url(artwork: &ArtworkRef, width: i32) -> Option<String> {
    let sized = artwork.clone().with_width(if width > 0 { width } else { DEFAULT_WIDTH });
    sized.is_valid().then(|| format!("image://cached/{}", utf8_percent_encode(&sized.cache_key(), ENCODED)))
}

/// [`artwork_url`] of an image known only by its item, as in lists kept across restarts.
pub fn artwork_url_for(
    connection_id: &str,
    item_id: &str,
    kind: ArtworkKind,
    index: i32,
    tag: &str,
    width: i32,
) -> Option<String> {
    let artwork = ArtworkRef::new(connection_id.trim(), item_id, kind, tag.trim()).with_index(index.max(0));
    artwork_url(&artwork, width)
}

impl Library {
    /// The plain stream of an item, for playing it without a session (theme songs, extras). It
    /// carries credentials. `None` where the provider needs a session.
    pub fn stream_url(&self, item_id: &str) -> Option<Secret> {
        if item_id.is_empty() {
            return None;
        }
        let provider = self.session.adapter().playback_provider();
        let media = self.media(item_id);
        let source = MediaSource::default();
        let descriptor = provider.create_descriptor(
            &self.session.playback_context()?,
            &media,
            &source,
            PlaybackSelection::default(),
            "",
        )?;
        Some(Secret::from(String::from(descriptor.stream.url?)))
    }
}
