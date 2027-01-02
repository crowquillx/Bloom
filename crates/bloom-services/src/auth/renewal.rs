//! Renewing access tokens, checking them, and ending a session on its server.

use std::sync::Arc;
use std::time::Duration;

use bloom_config::logging::category::AUTH;
use bloom_http::{CancelToken, RequestOptions, TokenRenewal, UnauthorizedPolicy};
use bloom_models::Secret;
use bloom_models::provider::{
    ProviderAdapter, ProviderAuthenticationRequest, ProviderAuthenticationResult, ProviderRequestContext,
    ProviderRoute, ProviderRouteContext,
};

use super::*;

const RENEWAL_TIMEOUT: Duration = Duration::from_secs(15);
/// Ending the server's session is a courtesy: a dead server must not keep it going for long.
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(5);
const PING_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Validity {
    Valid,
    /// The server itself refused the token, with a 401.
    Invalid,
    /// No answer that says so either way. The sign-in stays saved.
    Unproven(&'static str),
}

pub(super) const UNREACHABLE: &str = "Could not reach the server. Your sign-in is saved, so try again later.";
pub(super) const BLOCKED: &str = "The server, or a proxy in front of it, refused access. Your sign-in is saved. Check the proxy and the account's rights, then try again.";
const NOT_THE_SERVER: &str = "Something other than your media server answered, such as a network's login page. Your sign-in is saved. Check your connection and the server, then try again.";
const OTHER_ACCOUNT: &str = "The server answered for another account. Your sign-in is saved. Try again, or sign in to this server again.";

/// Why a token was not renewed.
enum RenewalFailure {
    Refused(Refusal),
    /// May succeed later.
    Unavailable,
}

impl From<ProviderAuthenticationRequest> for ApiRequest {
    fn from(request: ProviderAuthenticationRequest) -> Self {
        let body = (request.method != bloom_models::HttpMethod::Get).then_some(request.body);
        Self { method: request.method, endpoint: request.endpoint, body, headers: Vec::new() }
    }
}

impl Auth {
    /// Renews a session's access token. Calls that overlap share one attempt.
    pub(super) fn renew(&self, session: &Arc<Session>) -> TokenRenewal {
        let before = lock(&session.state).renewals;
        let _turn = lock(&session.sign_in.renewing);
        let (refresh, connection) = {
            let latest = lock(&session.sign_in.latest);
            let mut state = lock(&session.state);
            if state.renewals != before {
                return TokenRenewal::Renewed;
            }
            if state.ended {
                return TokenRenewal::Unavailable;
            }
            if state.rejected.is_some() {
                return TokenRenewal::Rejected;
            }
            // Loaded while another session of the same sign-in renewed.
            if let (renewal, Some(renewed)) = &*latest && *renewal > state.renewals {
                state.adopt(renewed, *renewal);
                return TokenRenewal::Renewed;
            }
            (state.credentials.refresh.clone(), state.connection.clone())
        };
        let outcome = match self.request_renewal(&*session.adapter, &connection.base_url, &refresh, RENEWAL_TIMEOUT) {
            Ok(renewed) => renewed,
            Err(RenewalFailure::Refused(refusal)) => {
                let mut state = lock(&session.state);
                // Refers to a sign-in that was replaced meanwhile.
                if session.sign_in.ended.is_canceled() {
                    return TokenRenewal::Unavailable;
                }
                state.rejected = Some(refusal);
                return TokenRenewal::Rejected;
            }
            Err(RenewalFailure::Unavailable) => return TokenRenewal::Unavailable,
        };
        // The state stays locked while the change is queued: signing out or in again meanwhile must
        // not be overtaken by these tokens.
        let shared = lock(&self.0.state);
        if session.sign_in.ended.is_canceled() || self.0.config.connection(&session.id).is_none() {
            return TokenRenewal::Unavailable;
        }
        let renewal = {
            let mut latest = lock(&session.sign_in.latest);
            *latest = (latest.0 + 1, Some(outcome.clone()));
            latest.0
        };
        let mut state = lock(&session.state);
        state.adopt(&outcome, renewal);
        // Stored even when the session was dropped meanwhile: the server may have retired the old
        // refresh token.
        self.0.vault.save_renewed(&state.connection, &state.credentials);
        drop(state);
        if let Some(reloaded) = shared.sessions.get(&session.id).filter(|other| !Arc::ptr_eq(other, session)) {
            lock(&reloaded.state).adopt(&outcome, renewal);
        }
        TokenRenewal::Renewed
    }

    /// Spends a refresh token. Only an explicit refusal means that the sign-in is gone; anything
    /// else may succeed later.
    fn request_renewal(
        &self,
        adapter: &dyn ProviderAdapter,
        base_url: &str,
        refresh: &Secret,
        timeout: Duration,
    ) -> Result<ProviderAuthenticationResult, RenewalFailure> {
        let authenticator = adapter.authenticator();
        // Without a refresh token (Jellyfin) a refused access token cannot be renewed. Only a 401
        // for that one leads here.
        let request = Some(refresh).filter(|refresh| !refresh.is_empty());
        let request = request.and_then(|refresh| authenticator.create_refresh_request(refresh));
        let request = request.ok_or(RenewalFailure::Refused(Refusal::Proven))?;
        let options = RequestOptions::default().attempt_timeout(timeout);
        let answer =
            self.send_anonymous(&self.0.renewals, &options, &CancelToken::new(), adapter, base_url, &request.into());
        match answer {
            Ok(answer) => {
                let renewed = authenticator.parse_refresh_response(&answer.body);
                renewed.filter(ProviderAuthenticationResult::is_valid_refresh).ok_or_else(|| {
                    log::warn!(target: AUTH, "Token refresh returned an unreadable response");
                    RenewalFailure::Unavailable
                })
            }
            Err(error) => Err(match error.http_status() {
                Some(401) => RenewalFailure::Refused(Refusal::Proven),
                Some(status @ (400 | 403)) => RenewalFailure::Refused(Refusal::Status(status)),
                _ => RenewalFailure::Unavailable,
            }),
        }
    }

    /// Asks the server whether the access token still belongs to the account.
    pub(super) fn validate(&self, session: &Arc<Session>, attempt: &Attempt) -> Validity {
        let connection = session.connection();
        let authenticator = session.adapter.authenticator();
        let endpoint = authenticator.session_validation_endpoint(&connection.account_id);
        // A saved refresh token alone needs a renewal first.
        if lock(&session.state).credentials.access.is_empty() || endpoint.is_empty() {
            return Validity::Invalid;
        }
        let request = ApiRequest::get(endpoint);
        let build = || request.build(&*session.adapter, &session.context());
        match session.transport.send_with(&RequestOptions::default(), &attempt.0, build) {
            Ok(answer) => match authenticator.parse_session_validation_response(&answer.body) {
                Some(identity) if identity.account_id == connection.account_id => {
                    self.set_facts(session, (&identity).into());
                    Validity::Valid
                }
                Some(_) => Validity::Unproven(OTHER_ACCOUNT),
                None => Validity::Unproven(NOT_THE_SERVER),
            },
            Err(error) => match error.status {
                Some(401) => Validity::Invalid,
                Some(403) => Validity::Unproven(BLOCKED),
                _ => Validity::Unproven(UNREACHABLE),
            },
        }
    }

    /// Whether a server, or the active one for `None`, answers and still accepts the sign-in. A
    /// refusal while playback may be running is reported once it ends.
    pub fn ping(&self, connection_id: Option<&str>) -> Result<()> {
        let session = self.session_or_active(connection_id)?;
        let endpoint = session.adapter().authenticator().session_validation_endpoint(&session.connection().account_id);
        let options = RequestOptions::default()
            .attempt_timeout(PING_TIMEOUT)
            .unauthorized(UnauthorizedPolicy::DeferSessionExpiry);
        session.send(&options, &ApiRequest::get(endpoint)).map(|_| ())
    }

    pub(super) fn log_out_of_server(&self, session: &Arc<Session>) {
        let (context, refresh) = (session.context(), lock(&session.state).credentials.refresh.clone());
        if context.access_token.is_empty() {
            return;
        }
        let route = ProviderRouteContext::default();
        let Some(endpoint) = session.adapter.endpoint_for(ProviderRoute::CallerLogout, route) else { return };
        // Dropping the last handle right after signing out must not lose the logout.
        let (auth, adapter) = (self.clone(), session.adapter.clone());
        self.0.executor.spawn(move || auth.post_logout(&*adapter, context, &endpoint, &refresh));
    }

    fn post_logout(
        &self,
        adapter: &dyn ProviderAdapter,
        context: ProviderRequestContext,
        endpoint: &str,
        refresh: &Secret,
    ) {
        // Never repeated, and a 401 must not renew a session that is being given up.
        let options = RequestOptions::default().attempt_timeout(LOGOUT_TIMEOUT);
        let send = |context: &ProviderRequestContext| {
            let request = ApiRequest::post(endpoint, Vec::new()).build(adapter, context);
            self.0
                .logouts
                .send_with(&options, &CancelToken::new(), || request.clone())
                .map(|_| ())
                .map_err(|error| error.status)
        };
        let mut outcome = send(&context);
        if outcome == Err(Some(401)) && !refresh.is_empty() {
            // The access token expired while idle. The renewed one is used once and never stored.
            if let Ok(renewed) = self.request_renewal(adapter, &context.base_url, refresh, LOGOUT_TIMEOUT) {
                outcome = send(&ProviderRequestContext { access_token: renewed.access_token, ..context });
            }
        }
        if let Err(status) = outcome {
            log::info!(target: AUTH, "Server logout failed; the local sign-out stands (HTTP {status:?})");
        }
    }
}
