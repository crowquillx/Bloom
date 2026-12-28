use bloom_models::artwork::{ArtworkKind, ArtworkRef};
use bloom_models::http::ProviderHttpRequest;
use bloom_models::provider::{ArtworkProvider, ProviderRequestContext, ProviderRequestFactory};

use crate::JellyfinRequestFactory;
use crate::query::{Query, pct};

type Context = dyn Fn(&str) -> Option<ProviderRequestContext> + Send + Sync;

/// Resolves artwork with the credentials of the connection that owns it, which in a merged space
/// need not be the live session.
pub struct JellyfinArtwork(Box<Context>);

impl JellyfinArtwork {
    /// `context` gives a connection's own request context, and `None` for a connection that is
    /// unknown or not a Jellyfin server.
    pub fn new(
        context: impl Fn(&str) -> Option<ProviderRequestContext> + Send + Sync + 'static,
    ) -> Self {
        Self(Box::new(context))
    }
}

impl ArtworkProvider for JellyfinArtwork {
    fn resolve_artwork(&self, artwork: &ArtworkRef) -> Option<ProviderHttpRequest> {
        let endpoint = artwork_endpoint(artwork)?;
        JellyfinRequestFactory.create_request(&(self.0)(&artwork.connection_id)?, &endpoint)
    }
}

pub(crate) fn artwork_endpoint(artwork: &ArtworkRef) -> Option<String> {
    if !artwork.is_valid() {
        return None;
    }
    let image = match artwork.kind {
        ArtworkKind::Primary | ArtworkKind::Person => "Primary",
        ArtworkKind::Thumb => "Thumb",
        ArtworkKind::Backdrop => "Backdrop",
        ArtworkKind::Logo => "Logo",
        ArtworkKind::Chapter => "Chapter",
        ArtworkKind::Banner => "Banner",
        ArtworkKind::ClearArt => "Art",
        ArtworkKind::Disc => "Disc",
        ArtworkKind::Unknown => return None,
    };
    let chapter = artwork.kind == ArtworkKind::Chapter;
    let mut path = format!("/Items/{}/Images/{image}", pct(&artwork.item_id));
    if chapter || (artwork.kind == ArtworkKind::Backdrop && artwork.index > 0) {
        path.push_str(&format!("/{}", artwork.index));
    }
    let mut query = Query::default();
    if artwork.requested_width > 0 {
        query = query.number(
            if chapter { "maxWidth" } else { "fillWidth" },
            artwork.requested_width,
        );
    }
    query.add("quality", "95");
    if !artwork.tag.is_empty() {
        query.add("tag", &artwork.tag);
    }
    Some(query.on(&path))
}
