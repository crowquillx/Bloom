//! Running requests in a saved connection's session for the crates that own no sign-in, such as
//! media requests.

use bloom_http::{CancelToken, RequestOptions, Response};
use bloom_models::provider::ProviderKind;

use crate::auth::{ApiRequest, Auth};
use crate::error::{Result, ServiceError};

/// Who a request acts for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub connection_id: String,
    pub provider_kind: ProviderKind,
    pub base_url: String,
    pub account_id: String,
    pub profile_id: String,
}

/// Sends provider requests with a connection's address and credentials, renewing its sign-in as
/// the options say. Callers never see a token.
pub trait ConnectionRequests: Send + Sync {
    /// Who uses a connection, or the active one for `None`. `None` when nobody is signed in there,
    /// or its sign-in is not loaded. Never blocks.
    fn identity(&self, connection_id: Option<&str>) -> Option<Identity>;

    /// Sends a request for `identity` and answers a successful response. Fails with
    /// [`ServiceError::SessionChanged`] once another account or profile uses the connection, so
    /// that no request reaches the wrong one. Blocks.
    fn send_as(
        &self,
        identity: &Identity,
        options: &RequestOptions,
        cancel: &CancelToken,
        request: &ApiRequest,
    ) -> Result<Response>;
}

impl ConnectionRequests for Auth {
    fn identity(&self, connection_id: Option<&str>) -> Option<Identity> {
        let session = match connection_id {
            Some(id) => self.loaded_session(id)?,
            None => self.active().ok()?,
        };
        let connection = session.connection();
        session.is_current().then(|| Identity {
            connection_id: connection.connection_id,
            provider_kind: session.adapter().provider_kind(),
            base_url: connection.base_url,
            account_id: connection.account_id,
            profile_id: connection.profile_id,
        })
    }

    fn send_as(
        &self,
        identity: &Identity,
        options: &RequestOptions,
        cancel: &CancelToken,
        request: &ApiRequest,
    ) -> Result<Response> {
        // Taken before the check: the handle itself refuses once the account changes after it.
        let session = self.session(&identity.connection_id)?;
        if self.identity(Some(&identity.connection_id)).as_ref() != Some(identity) {
            return Err(ServiceError::SessionChanged);
        }
        session.send_with(options, cancel, request)
    }
}
