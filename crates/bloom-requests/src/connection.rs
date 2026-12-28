use std::fmt;
use std::sync::Arc;

use bloom_http::CancelToken;
use bloom_models::provider::{CatalogProvider, ProviderCatalogRequest};
use bloom_models::{Headers, NetworkError};

/// The signed-in profile of a server that has media requests of its own.
#[derive(Clone)]
pub struct Viewer {
    pub connection_id: String,
    pub user_id: String,
    /// Request permissions and limits are per profile.
    pub profile_id: String,
    pub server_name: String,
    pub catalog: Arc<dyn CatalogProvider>,
}

impl Viewer {
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        (&self.connection_id, &self.user_id, &self.profile_id) == (&other.connection_id, &other.user_id, &other.profile_id)
    }
}

impl fmt::Debug for Viewer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Viewer").field("connection_id", &self.connection_id).field("user_id", &self.user_id)
            .field("profile_id", &self.profile_id).finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderAnswer { pub headers: Headers, pub body: Vec<u8> }

/// Runs provider requests for the active connection. The one thing this crate needs from whoever
/// owns sign-in.
pub trait ActiveConnection: Send + Sync {
    /// Who is signed in; `None` when nobody is, or when the provider has no media requests. Must
    /// not block, and must not call back into [`crate::MediaRequests`].
    fn viewer(&self) -> Option<Viewer>;

    /// Sends `request` with the viewer's address and credentials and returns the successful answer.
    /// Fails when `viewer` is no longer the active one, so no request reaches another account.
    /// Retries only what `request.retry_safety` allows. Gives up soon after `cancel` fires.
    fn send(&self, viewer: &Viewer, request: &ProviderCatalogRequest, cancel: &CancelToken) -> Result<ProviderAnswer, Box<NetworkError>>;
}
