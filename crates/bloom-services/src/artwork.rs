//! Fetching images with the credentials of the connection that owns them.

use std::sync::Arc;
use std::time::Duration;

use bloom_http::{RequestOptions, UnauthorizedPolicy};
use bloom_jellyfin::JellyfinArtwork;
use bloom_models::http::ProviderHttpRequest;
use bloom_models::provider::{ActiveArtworkProvider, ProviderKind, ProviderRequestContext};
use bloom_silo::{SiloArtworkProvider, SiloArtworkSessions};

use crate::auth::{ApiRequest, Auth, ConnectionSession};

const REFRESH_DEADLINE: Duration = Duration::from_secs(30);

/// Artwork of every connection in use, for the image cache. A merged space shows several at once.
pub fn artwork_provider(auth: &Auth) -> ActiveArtworkProvider {
    let sessions = Sessions(auth.clone());
    let jellyfin = {
        let sessions = sessions.clone();
        JellyfinArtwork::new(move |id| sessions.owner(id, ProviderKind::Jellyfin).map(|session| session.context()))
    };
    let kind_of = {
        let auth = auth.clone();
        move |id: &str| {
            let owner = auth.config().connection(id).or_else(|| Some(auth.active().ok()?.connection()));
            owner.map(|connection| connection.provider_kind)
        }
    };
    let silo = SiloArtworkProvider::new(sessions, auth.artwork_sources(ProviderKind::Silo));
    ActiveArtworkProvider::new(Arc::new(jellyfin), Arc::new(silo), Box::new(kind_of))
}

#[derive(Clone)]
struct Sessions(Auth);

impl Sessions {
    /// The session of a connection in use. An image can outlive the settings of its connection, and
    /// the token must not reach another server.
    fn owner(&self, connection_id: &str, kind: ProviderKind) -> Option<ConnectionSession> {
        let session = self.0.loaded_session(connection_id)?;
        let saved = self.0.config().connection(connection_id)?;
        let opened = session.connection();
        (saved.provider_kind == kind && opened.provider_kind == kind && saved.base_url == opened.base_url)
            .then_some(session)
    }
}

impl SiloArtworkSessions for Sessions {
    fn context(&self, connection_id: &str) -> Option<ProviderRequestContext> {
        Some(self.owner(connection_id, ProviderKind::Silo)?.context())
    }

    fn read(&self, connection_id: &str, request: ProviderHttpRequest) -> Option<Vec<u8>> {
        let options = RequestOptions::idempotent()
            .unauthorized(UnauthorizedPolicy::ExpireSession)
            .attempt_timeout(REFRESH_DEADLINE);
        // Built again from the address, so that a renewed sign-in can repeat it.
        let read = ApiRequest::get(String::from(request.url));
        let answer = self.owner(connection_id, ProviderKind::Silo)?.send(&options, &read);
        Some(answer.ok()?.body)
    }
}
