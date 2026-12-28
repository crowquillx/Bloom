use std::fmt;

use jiff::Timestamp;

use crate::http::HttpMethod;
use crate::secret::Secret;
use crate::server_tracks::ServerTrackPreferences;

/// A sign-in request. The body may hold a password, so `Debug` shows only its length.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProviderAuthenticationRequest {
    pub endpoint: String,
    pub body: Vec<u8>,
    pub refresh_token: Secret,
    pub profile_id: String,
    pub profile_token: Secret,
    /// POST, except for device authorization polls that are reads (Quick Connect).
    pub method: HttpMethod,
}

impl ProviderAuthenticationRequest {
    pub fn post(endpoint: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            endpoint: endpoint.into(),
            body,
            method: HttpMethod::Post,
            ..Self::default()
        }
    }

    pub fn get(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            ..Self::default()
        }
    }
}

impl fmt::Debug for ProviderAuthenticationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A poll's endpoint may carry the device code in its query.
        f.debug_struct("ProviderAuthenticationRequest")
            .field("method", &self.method)
            .field(
                "endpoint",
                &self.endpoint.split('?').next().unwrap_or_default(),
            )
            .field("body_len", &self.body.len())
            .field("profile_id", &self.profile_id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProviderAuthenticationResult {
    pub access_token: Secret,
    pub refresh_token: Secret,
    pub account_id: String,
    pub profile_id: String,
    pub profile_token: Secret,
    pub username: String,
    /// Whether the account administers the server. `None` when the provider does not say; callers
    /// then keep server-enforced actions available.
    pub is_administrator: Option<bool>,
    /// Whether the account may search and download subtitles through the server.
    pub can_manage_subtitles: Option<bool>,
    /// The account's own track defaults (Jellyfin).
    pub playback_defaults: Option<ServerTrackPreferences>,
    pub expires_in_seconds: Option<i64>,
}

impl ProviderAuthenticationResult {
    /// A full login binds the token to an account.
    pub fn is_valid(&self) -> bool {
        !self.access_token.is_empty() && !self.account_id.is_empty()
    }

    /// A refresh may leave out the refresh token when the old one stays valid.
    pub fn is_valid_refresh(&self) -> bool {
        !self.access_token.is_empty()
    }
}

/// What a profile PIN check answered. A malformed answer is no result at all, so a wrong PIN is
/// never confused with one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderProfileAuthenticationResult {
    Accepted { profile_token: Secret },
    IncorrectPin,
}

/// Which sign-in methods a server offers before anyone signs in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProviderSignInMethods {
    /// `None` when the server does not say; callers then keep the password form.
    pub password_sign_in: Option<bool>,
}

/// Whether a server offers "sign in with a code".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProviderDeviceAuthorizationCapability {
    pub available: bool,
    /// The device may withdraw its own pending request.
    pub cancel: bool,
}

/// A started device authorization: the code a person approves elsewhere.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderDeviceAuthorization {
    /// What the device polls with. Never shown, logged or saved.
    pub device_code: Secret,
    pub user_code: String,
    /// Empty when the code is typed into an app rather than a page (Quick Connect).
    pub verification_uri: String,
    /// The page with the code filled in, when the provider has one.
    pub verification_uri_complete: String,
    pub expires_in_seconds: i64,
    pub interval_seconds: i64,
    /// On the server's clock; only used with `expires_in_seconds` to correct for skew.
    pub expires_at: Option<Timestamp>,
}

impl ProviderDeviceAuthorization {
    pub fn is_valid(&self) -> bool {
        !self.device_code.is_empty()
            && !self.user_code.is_empty()
            && self.expires_in_seconds > 0
            && self.interval_seconds > 0
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum ProviderDeviceAuthorizationStatus {
    #[default]
    Invalid,
    Pending,
    /// Approved, with the tokens; validated like a password login.
    Approved(Box<ProviderAuthenticationResult>),
    /// Approved, but the tokens come from a separate one-shot exchange.
    Authorized,
    Denied,
    Expired,
    Canceled,
    /// The tokens were already collected, for example by a lost response.
    Consumed,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProviderDeviceAuthorizationPoll {
    pub status: ProviderDeviceAuthorizationStatus,
    /// Someone has looked the request up and is deciding.
    pub opened: bool,
    pub poll_after_seconds: Option<i64>,
    /// On the server's clock: a pending request's expiry, when the provider moves it.
    pub expires_at: Option<Timestamp>,
}

/// The authentication wire contract: routes, payloads and response parsing. An operation a
/// provider lacks answers `None`; an empty request never means success.
pub trait ProviderAuthenticator: Send + Sync {
    /// `provider` names the server's sign-in provider, empty for its default.
    fn create_login_request(
        &self,
        username: &str,
        password: &str,
        provider: &str,
    ) -> ProviderAuthenticationRequest;
    fn parse_login_response(&self, response: &[u8]) -> Option<ProviderAuthenticationResult>;

    fn session_validation_endpoint(&self, account_id: &str) -> String;
    /// Account facts a validation read adds; it carries no tokens.
    fn parse_session_validation_response(
        &self,
        _response: &[u8],
    ) -> Option<ProviderAuthenticationResult> {
        None
    }

    fn create_refresh_request(
        &self,
        _refresh_token: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        None
    }
    fn parse_refresh_response(&self, _response: &[u8]) -> Option<ProviderAuthenticationResult> {
        None
    }

    fn create_profile_login_request(
        &self,
        _profile_id: &str,
        _pin: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        None
    }
    fn parse_profile_login_response(
        &self,
        _response: &[u8],
    ) -> Option<ProviderProfileAuthenticationResult> {
        None
    }

    /// Public sign-in discovery, read before anyone signs in (GET, no bearer).
    fn sign_in_methods_endpoint(&self) -> Option<String> {
        None
    }
    fn parse_sign_in_methods(&self, _response: &[u8]) -> Option<ProviderSignInMethods> {
        None
    }

    // Device authorization. Requests are unauthenticated. A poll either carries the tokens or
    // reports `Authorized`, after which the device code is exchanged once for a login response.
    fn device_authorization_capability_endpoint(&self) -> Option<String> {
        None
    }
    fn parse_device_authorization_capability(
        &self,
        _response: &[u8],
    ) -> Option<ProviderDeviceAuthorizationCapability> {
        None
    }
    fn create_device_authorization_request(
        &self,
        _device_name: &str,
        _device_platform: &str,
    ) -> Option<ProviderAuthenticationRequest> {
        None
    }
    fn parse_device_authorization_response(
        &self,
        _response: &[u8],
    ) -> Option<ProviderDeviceAuthorization> {
        None
    }
    fn create_device_authorization_poll_request(
        &self,
        _device_code: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        None
    }
    fn parse_device_authorization_poll_response(
        &self,
        _response: &[u8],
    ) -> ProviderDeviceAuthorizationPoll {
        ProviderDeviceAuthorizationPoll::default()
    }
    fn create_device_authorization_cancel_request(
        &self,
        _device_code: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        None
    }
    /// The answer is read with [`Self::parse_login_response`].
    fn create_device_authorization_exchange_request(
        &self,
        _device_code: &Secret,
    ) -> Option<ProviderAuthenticationRequest> {
        None
    }
}
