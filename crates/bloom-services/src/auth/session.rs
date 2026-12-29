//! One signed-in connection: its transport, tokens and account facts.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use bloom_http::{CancelToken, HttpTransport, Request, RequestOptions, Response};
use bloom_models::HttpMethod;
use bloom_models::provider::{
    PlaybackProviderContext, ProviderAdapter, ProviderAuthenticationResult, ProviderCapability, ProviderRequestContext,
    ProviderRoute, ProviderRouteContext, ServerConnection,
};
use bloom_models::server_tracks::ServerTrackPreferences;
use bloom_rt::{Generation, Token};
use url::Url;
use uuid::Uuid;

use super::vault::Credentials;
use super::{Auth, DeviceInfo};
use crate::error::{Result, ServiceError};
use crate::sync::lock;

/// What the server said about the signed-in account. `None` where it does not say, or was not
/// asked: connections besides the active one are not validated.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountFacts {
    pub is_administrator: Option<bool>,
    /// Whether the account may search and download subtitles through the server.
    pub can_manage_subtitles: Option<bool>,
    /// The account's own track defaults (Jellyfin).
    pub playback_defaults: Option<ServerTrackPreferences>,
}

impl From<&ProviderAuthenticationResult> for AccountFacts {
    fn from(result: &ProviderAuthenticationResult) -> Self {
        Self {
            is_administrator: result.is_administrator,
            can_manage_subtitles: result.can_manage_subtitles,
            playback_defaults: result.playback_defaults.clone(),
        }
    }
}

/// How far a refused sign-in was reported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Expiry {
    #[default]
    None,
    /// Waits for playback to end.
    Pending,
    Announced,
}

/// Who said that a sign-in is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The server, with a 401.
    Proven,
    /// This other status. A proxy or firewall in front of the server gives such answers too, so the
    /// saved sign-in must survive it.
    Status(u16),
}

/// What the sessions of one saved sign-in share. One that was dropped may still be renewing while
/// another is loaded, and a refresh token must not be spent twice.
#[derive(Default)]
pub(super) struct SavedSignIn {
    /// Canceled once someone signed in again or out: a late renewal must not be stored then.
    pub ended: CancelToken,
    /// Held during a renewal, so that a caller renewing ahead of time and a request that met a 401
    /// never spend the same refresh token.
    pub renewing: Mutex<()>,
    /// The tokens of the last renewal, and how many there were.
    pub latest: Mutex<(u64, Option<ProviderAuthenticationResult>)>,
}

pub(super) struct Session {
    pub id: String,
    pub adapter: Arc<dyn ProviderAdapter>,
    pub transport: HttpTransport,
    pub device: DeviceInfo,
    /// Changes with the profile and when the session ends, never with a renewed token.
    pub identity: Generation,
    pub sign_in: Arc<SavedSignIn>,
    pub state: Mutex<SessionState>,
}

#[derive(Default)]
pub(super) struct SessionState {
    pub connection: ServerConnection,
    pub credentials: Credentials,
    pub lifetime: Option<Lifetime>,
    /// The profile being chosen, before its token exists.
    pub pending_profile: Option<String>,
    pub facts: AccountFacts,
    /// The token cannot be renewed, so only a new sign-in helps.
    pub rejected: Option<Refusal>,
    /// A new sign-in that has not reached its profile yet, for an account that had none saved.
    /// Leaving it leaves nothing behind.
    pub unfinished: bool,
    pub expiry: Expiry,
    pub ended: bool,
    /// The renewal of the [`SavedSignIn`] these tokens come from.
    pub renewals: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Lifetime {
    total: Duration,
    /// By the wall clock, because a token also ages while the machine sleeps.
    ends: SystemTime,
}

impl Lifetime {
    pub fn starting_now(seconds: Option<i64>) -> Option<Self> {
        let total = Duration::from_secs(u64::try_from(seconds?).ok().filter(|seconds| *seconds > 0)?);
        Some(Self { total, ends: SystemTime::now().checked_add(total)? })
    }

    fn lasts(&self, wanted: Duration) -> bool {
        // Half the lifetime at most, or a short-lived token would be renewed for every call.
        let left = self.ends.duration_since(SystemTime::now()).unwrap_or_default();
        left >= wanted.min(self.total / 2)
    }
}

impl SessionState {
    /// Takes over renewed tokens. The server may keep the old refresh token valid.
    pub fn adopt(&mut self, renewed: &ProviderAuthenticationResult, renewal: u64) {
        self.credentials.access = renewed.access_token.clone();
        if !renewed.refresh_token.is_empty() {
            self.credentials.refresh = renewed.refresh_token.clone();
        }
        self.lifetime = Lifetime::starting_now(renewed.expires_in_seconds);
        self.rejected = None;
        self.renewals = renewal;
    }
}

impl Session {
    pub fn connection(&self) -> ServerConnection {
        lock(&self.state).connection.clone()
    }

    pub fn context(&self) -> ProviderRequestContext {
        let state = lock(&self.state);
        let profile_id = state.pending_profile.clone().unwrap_or_else(|| state.connection.profile_id.clone());
        let mut context = self.device.context(&state.connection.base_url);
        context.access_token = state.credentials.access.clone();
        if !profile_id.is_empty() {
            context.profile_token = state.credentials.profile.clone();
        }
        context.profile_id = profile_id;
        context
    }

    /// Makes every handle given out so far stale and cancels their requests.
    pub fn change_identity(&self) {
        self.identity.cancel();
        self.transport.cancel_all();
    }

    pub fn end(&self) {
        lock(&self.state).ended = true;
        self.change_identity();
    }

    pub fn is_live(&self) -> bool {
        !lock(&self.state).ended
    }

    /// Whether the token should be renewed before something that runs for `wanted`. A token
    /// restored from storage has no known lifetime.
    pub fn should_renew_for(&self, wanted: Duration) -> bool {
        let state = lock(&self.state);
        !state.credentials.refresh.is_empty() && state.lifetime.is_none_or(|lifetime| !lifetime.lasts(wanted))
    }
}

/// One request a provider described, to run in a connection's session.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ApiRequest {
    pub method: HttpMethod,
    /// Relative to the server, or an absolute URL the provider may be sent credentials at.
    pub endpoint: String,
    pub body: Option<Vec<u8>>,
    pub headers: Vec<(String, String)>,
}

/// Bodies and headers may carry a password, a code or a token, so only their presence shows.
impl std::fmt::Debug for ApiRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiRequest")
            .field("method", &self.method)
            .field("endpoint", &bloom_http::redact_url(&self.endpoint))
            .field("has_body", &self.body.is_some())
            .field("headers", &self.headers.len())
            .finish()
    }
}

impl ApiRequest {
    pub fn get(endpoint: impl Into<String>) -> Self {
        Self { endpoint: endpoint.into(), ..Self::default() }
    }

    pub fn delete(endpoint: impl Into<String>) -> Self {
        Self { method: HttpMethod::Delete, ..Self::get(endpoint) }
    }

    pub fn post(endpoint: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self { method: HttpMethod::Post, body: Some(body.into()), ..Self::get(endpoint) }
    }

    pub fn put(endpoint: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self { method: HttpMethod::Put, ..Self::post(endpoint, body) }
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Builds the request with the context's current credentials.
    pub(super) fn build(&self, adapter: &dyn ProviderAdapter, context: &ProviderRequestContext) -> Option<Request> {
        let mut request = Request::from(adapter.request_factory().create_request(context, &self.endpoint)?);
        request.method = self.method.into();
        request.body.clone_from(&self.body);
        for (name, value) in &self.headers {
            request.headers.set(name.as_str(), value.as_str());
        }
        Some(request)
    }
}

/// A signed-in connection as it was when this was taken: one server, account and profile. Once
/// any of them changes, every call answers [`ServiceError::SessionChanged`].
#[derive(Clone)]
pub struct ConnectionSession {
    pub(super) auth: Auth,
    pub(super) session: Arc<Session>,
    pub(super) identity: Token,
}

impl ConnectionSession {
    pub fn id(&self) -> &str {
        &self.session.id
    }

    pub fn connection(&self) -> ServerConnection {
        self.session.connection()
    }

    pub fn adapter(&self) -> &dyn ProviderAdapter {
        &*self.session.adapter
    }

    pub fn supports(&self, capability: ProviderCapability) -> bool {
        self.adapter().supports_capability(capability)
    }

    /// Everything a request needs, the current tokens included.
    pub fn context(&self) -> ProviderRequestContext {
        self.session.context()
    }

    /// [`Self::context`] for the playback provider, as one playback attempt.
    pub(crate) fn playback_context(&self) -> Option<PlaybackProviderContext> {
        let connection = self.connection();
        let context = self.context();
        Some(PlaybackProviderContext {
            server_url: Url::parse(&connection.base_url).ok()?,
            access_token: context.access_token,
            // Jellyfin has no profiles.
            profile_id: if context.profile_id.is_empty() { connection.account_id.clone() } else { context.profile_id },
            account_id: connection.account_id,
            profile_token: context.profile_token,
            client_name: context.client_name,
            client_version: context.client_version,
            device_id: context.device_id,
            device_name: context.device_name,
            device_platform: context.device_platform,
            playback_attempt_id: Uuid::new_v4().to_string(),
        })
    }

    pub fn facts(&self) -> AccountFacts {
        lock(&self.session.state).facts.clone()
    }

    pub fn is_current(&self) -> bool {
        self.identity.is_current()
    }

    /// A fixed route for this account and profile; the caller adds item, file or session.
    pub fn endpoint(&self, route: ProviderRoute, context: ProviderRouteContext<'_>) -> Option<String> {
        let connection = self.connection();
        let context =
            ProviderRouteContext { account_id: &connection.account_id, profile_id: &connection.profile_id, ..context };
        self.adapter().endpoint_for(route, context)
    }

    /// Runs a request in this session, renewing the sign-in where `options` say so. The answer is
    /// dropped when the identity changed meanwhile.
    pub fn send(&self, options: &RequestOptions, request: &ApiRequest) -> Result<Response> {
        self.send_with(options, &CancelToken::new(), request)
    }

    pub fn send_with(&self, options: &RequestOptions, cancel: &CancelToken, request: &ApiRequest) -> Result<Response> {
        let build = || request.build(self.adapter(), &self.context()).filter(|_| self.is_current());
        let answer = if self.is_current() {
            self.session.transport.send_with(options, cancel, build)
        } else {
            return Err(ServiceError::SessionChanged);
        };
        if !self.is_current() {
            return Err(ServiceError::SessionChanged);
        }
        Ok(answer?)
    }

    /// Renews the access token first when it may not last for `wanted`, or when its lifetime is
    /// unknown. Without a refresh token (Jellyfin) this does nothing, and a failure is left for
    /// the request that follows to report.
    pub fn ensure_token_valid_for(&self, wanted: Duration) {
        if self.is_current() && self.session.should_renew_for(wanted) {
            self.auth.renew(&self.session);
        }
    }
}

impl std::fmt::Debug for ConnectionSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionSession").field("id", &self.session.id).finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_of_a_request_has_no_secrets() {
        let request = ApiRequest::post("/login?api_key=in-the-url", *b"in-the-body").header("X-Token", "in-a-header");
        let shown = format!("{request:?}");
        assert!(shown.contains("/login"));
        for secret in ["in-the-url", "in-the-body", "in-a-header"] {
            assert!(!shown.contains(secret), "{shown}");
        }
    }
}
