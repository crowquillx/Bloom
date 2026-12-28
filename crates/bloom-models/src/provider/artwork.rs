use std::sync::Arc;

use super::ProviderKind;
use crate::artwork::ArtworkRef;
use crate::http::ProviderHttpRequest;

/// Turns artwork identity, and its transient source, into a fetch. Neither the source URL nor the
/// resolved one may become a cache key.
pub trait ArtworkProvider: Send + Sync {
    /// The request with what is known now. Does no I/O.
    fn resolve_artwork(&self, artwork: &ArtworkRef) -> Option<ProviderHttpRequest>;

    /// The request after a failed fetch. May block on a read that renews a signed URL.
    fn refresh_artwork(&self, artwork: &ArtworkRef) -> Option<ProviderHttpRequest> {
        self.resolve_artwork(artwork)
    }
}

/// The provider of a connection, falling back to the live session's for an unknown one; `None`
/// without a session.
pub type ConnectionProviderKind = dyn Fn(&str) -> Option<ProviderKind> + Send + Sync;

/// Picks the provider by the connection that owns the artwork, not the live session: a merged
/// space shows artwork from several connections at once.
pub struct ActiveArtworkProvider {
    jellyfin: Arc<dyn ArtworkProvider>,
    silo: Arc<dyn ArtworkProvider>,
    kind_of: Box<ConnectionProviderKind>,
}

impl ActiveArtworkProvider {
    pub fn new(
        jellyfin: Arc<dyn ArtworkProvider>,
        silo: Arc<dyn ArtworkProvider>,
        kind_of: Box<ConnectionProviderKind>,
    ) -> Self {
        Self {
            jellyfin,
            silo,
            kind_of,
        }
    }

    fn provider_for(&self, artwork: &ArtworkRef) -> Option<&dyn ArtworkProvider> {
        Some(match (self.kind_of)(&artwork.connection_id)? {
            ProviderKind::Jellyfin => &*self.jellyfin,
            ProviderKind::Silo => &*self.silo,
        })
    }
}

impl ArtworkProvider for ActiveArtworkProvider {
    fn resolve_artwork(&self, artwork: &ArtworkRef) -> Option<ProviderHttpRequest> {
        self.provider_for(artwork)?.resolve_artwork(artwork)
    }

    fn refresh_artwork(&self, artwork: &ArtworkRef) -> Option<ProviderHttpRequest> {
        self.provider_for(artwork)?.refresh_artwork(artwork)
    }
}
