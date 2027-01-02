//! Password sign-in, and going back to a saved connection.

use std::sync::Arc;

use bloom_config::logging::category::AUTH;
use bloom_http::{CancelToken, HttpTransport, RequestOptions, TokenRenewal};
use bloom_models::Secret;
use bloom_models::provider::{
    ProviderAuthenticationResult, ProviderCapabilities, ProviderCapability, ProviderRoute, ProviderRouteContext,
};
use serde_json::{Map, Value};

use super::renewal::{BLOCKED, UNREACHABLE, Validity};
use super::*;

const NO_CONNECTION: &str = "Could not connect to server. Please check the URL and your network connection.";
const INCOMPLETE: &str = "Authentication response was incomplete.";

/// A typed address: what to try, and the HTTP form when no scheme was typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ServerAddress {
    pub url: String,
    pub fallback: Option<String>,
}

impl ServerAddress {
    /// A bare host tries HTTPS, and HTTP only when HTTPS gives no HTTP answer at all. A typed
    /// scheme is never downgraded.
    pub fn parse(typed: &str) -> Option<Self> {
        let address = ServerConnection::normalize_base_url(typed);
        if address.is_empty() {
            return None;
        }
        let has_scheme = address.split_once("://").is_some_and(|(scheme, _)| {
            scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        });
        Some(if has_scheme {
            Self { url: address, fallback: None }
        } else {
            Self { url: format!("https://{address}"), fallback: Some(format!("http://{address}")) }
        })
    }
}

/// Where a login goes.
struct LoginTarget {
    adapter: Arc<dyn ProviderAdapter>,
    detected: Option<ProviderDetectionResult>,
}

/// A failed login attempt at one address.
struct LoginFailure {
    error: ServiceError,
    /// The server gave no HTTP answer, so another scheme may.
    silent: bool,
}

impl From<ServiceError> for LoginFailure {
    fn from(error: ServiceError) -> Self {
        Self { silent: gave_no_answer(&error), error }
    }
}

pub(super) fn gave_no_answer(error: &ServiceError) -> bool {
    matches!(error, ServiceError::Request(error) if error.http_status.is_none())
}

impl Auth {
    pub fn provider_choice(&self) -> ProviderChoice {
        lock(&self.0.state).choice
    }

    /// Chooses the kind of server to sign in to. Another choice leaves the current sign-in, which
    /// stays saved unless it was never completed.
    pub fn set_provider_choice(&self, choice: ProviderChoice) {
        if self.provider_choice() == choice {
            return;
        }
        let was_authenticated = self.is_authenticated();
        self.leave(Leaving::Suspend);
        lock(&self.0.state).choice = choice;
        self.forget_sign_in_options();
        if was_authenticated {
            self.emit(AuthEvent::SignedOut);
        }
    }

    /// Signs in with a password and makes the connection the active one. Any session before it is
    /// left, but keeps its credentials.
    pub fn sign_in(&self, address: &str, username: &str, password: &Secret) -> Result<SignIn> {
        self.sign_in_as(&Attempt::default(), address, username, password)
    }

    /// [`sign_in`](Self::sign_in) that can be abandoned from the moment it is asked for.
    pub fn sign_in_as(&self, attempt: &Attempt, address: &str, username: &str, password: &Secret) -> Result<SignIn> {
        self.leave_for(attempt)?;
        let address = ServerAddress::parse(address).ok_or_else(|| ServiceError::refused("Server URL is required."))?;
        let transport = (self.0.transports)();
        let login = |url: &str, last: bool| self.log_in(&transport, attempt, url, username, password, last);
        let (url, outcome) = match (login(&address.url, address.fallback.is_none()), address.fallback) {
            (Err(failure), Some(fallback)) if failure.silent && attempt.check().is_ok() => {
                log::info!(target: AUTH, "HTTPS is unreachable and no scheme was typed; trying HTTP");
                let outcome = login(&fallback, true);
                (fallback, outcome)
            }
            (outcome, _) => (address.url, outcome),
        };
        let (target, result) = outcome.map_err(|failure| failure.error)?;
        self.accept_login(attempt, target.adapter, &url, target.detected, result)
    }

    pub(super) fn begin_attempt(&self) -> Attempt {
        let attempt = Attempt::default();
        let _turn = lock(&self.0.turn);
        let old = std::mem::replace(&mut lock(&self.0.state).attempt, attempt.clone());
        old.cancel();
        attempt
    }

    /// Makes `attempt` the one in progress, unless it was abandoned before it began.
    pub(super) fn begin(&self, attempt: &Attempt) -> Result<()> {
        let _turn = lock(&self.0.turn);
        let mut state = lock(&self.0.state);
        attempt.check()?;
        // A sign-in with only one profile goes on into it.
        if !state.attempt.0.is_same(&attempt.0) {
            std::mem::replace(&mut state.attempt, attempt.clone()).cancel();
        }
        Ok(())
    }

    fn log_in(
        &self,
        transport: &HttpTransport,
        attempt: &Attempt,
        url: &str,
        username: &str,
        password: &Secret,
        last: bool,
    ) -> Result<(LoginTarget, ProviderAuthenticationResult), LoginFailure> {
        let target = self.login_target(transport, &attempt.0, url, last)?;
        let authenticator = target.adapter.authenticator();
        let request = authenticator.create_login_request(username, password.expose(), "");
        if request.endpoint.is_empty() {
            return Err(ServiceError::refused("The provider cannot create a login request.").into());
        }
        let options = RequestOptions::default();
        let answer = self
            .send_anonymous(transport, &options, &attempt.0, &*target.adapter, url, &request.into())
            .map_err(|error| LoginFailure { silent: gave_no_answer(&error), error: login_error(error) })?;
        attempt.check()?;
        match authenticator.parse_login_response(&answer.body).filter(ProviderAuthenticationResult::is_valid) {
            Some(result) => Ok((target, result)),
            None => Err(ServiceError::refused(INCOMPLETE).into()),
        }
    }

    /// The chosen provider, or the one that answers at the address.
    fn login_target(
        &self,
        transport: &HttpTransport,
        cancel: &CancelToken,
        url: &str,
        last: bool,
    ) -> Result<LoginTarget, LoginFailure> {
        if let Some(kind) = self.provider_choice() {
            let adapter = self.adapter(kind);
            let adapter = adapter.ok_or_else(|| ServiceError::refused("The selected provider is not available."))?;
            return Ok(LoginTarget { adapter, detected: None });
        }
        if let Some(silo) = self.adapter(ProviderKind::Silo) {
            match self.detect_silo(transport, cancel, url, &*silo) {
                Ok(Some(detected)) => return Ok(LoginTarget { adapter: silo, detected: Some(detected) }),
                Ok(None) => {}
                // With another scheme left, a silent address is not worth a login.
                Err(error) if !last && gave_no_answer(&error) => return Err(error.into()),
                Err(ServiceError::SessionChanged) => return Err(ServiceError::SessionChanged.into()),
                Err(_) => {}
            }
        }
        let adapter = self.adapter(ProviderKind::Jellyfin);
        let adapter =
            adapter.ok_or_else(|| ServiceError::refused("No compatible authentication provider is available."))?;
        Ok(LoginTarget { adapter, detected: None })
    }

    fn detect_silo(
        &self,
        transport: &HttpTransport,
        cancel: &CancelToken,
        url: &str,
        silo: &dyn ProviderAdapter,
    ) -> Result<Option<ProviderDetectionResult>> {
        let mut body = Vec::new();
        for route in [ProviderRoute::Health, ProviderRoute::Ready, ProviderRoute::SystemInfo] {
            let Some(endpoint) = silo.endpoint_for(route, ProviderRouteContext::default()) else { return Ok(None) };
            let options = RequestOptions::default();
            body = self.send_anonymous(transport, &options, cancel, silo, url, &ApiRequest::get(endpoint))?.body;
        }
        Ok(serde_json::from_slice(&body).ok().and_then(|wire| silo.map_detection_result(&wire)))
    }

    /// Everything after the server accepted a sign-in, by password or by code: saves the
    /// connection and its credentials, then goes on to the profiles.
    pub(super) fn accept_login(
        &self,
        attempt: &Attempt,
        adapter: Arc<dyn ProviderAdapter>,
        base_url: &str,
        detected: Option<ProviderDetectionResult>,
        result: ProviderAuthenticationResult,
    ) -> Result<SignIn> {
        attempt.check()?;
        let config = &self.0.config;
        let kind = adapter.provider_kind();
        let base_url = ServerConnection::normalize_base_url(base_url);
        let known = config.connections().into_iter().find(|connection| {
            connection.provider_kind == kind
                && connection.base_url == base_url
                && connection.account_id == result.account_id
        });
        let mut connection = known.unwrap_or_default();
        connection.provider_kind = kind;
        connection.protocol_mode = adapter.protocol_mode();
        connection.base_url = base_url;
        connection.account_id = result.account_id.clone();
        connection.profile_id = result.profile_id.clone();
        if kind == ProviderKind::Jellyfin && connection.profile_id.is_empty() {
            connection.profile_id = result.account_id.clone();
        }
        connection.username = result.username.clone();
        connection.display_name = result.username.clone();
        if let Some(detected) = detected.filter(|detected| detected.provider_kind == kind) {
            connection.server_id = detected.server_id;
            connection.server_name = detected.server_name;
            connection.capabilities = capabilities_json(detected.capabilities);
        }
        if connection.connection_id.is_empty() {
            connection.connection_id = ServerConnection::create_deterministic_connection_id(
                kind,
                &connection.base_url,
                &connection.account_id,
            );
        }
        if connection.credential_reference.is_empty() {
            connection.credential_reference = ServerConnection::create_credential_reference(&connection.connection_id);
        }
        let credentials = Credentials {
            access: result.access_token.clone(),
            refresh: result.refresh_token.clone(),
            profile: result.profile_token.clone(),
        };
        // The rest may be abandoned. Read before the new tokens replace it; when in
        // doubt there was one, so that nothing saved is lost. The keyring may keep this waiting, so
        // nothing is changed before.
        let unfinished = self.0.vault.read(&connection).is_ok_and(|saved| !saved.can_sign_in());

        let turn = lock(&self.0.turn);
        attempt.check()?;
        let connection = config.upsert_connection(connection, true).ok_or_else(|| ServiceError::refused(INCOMPLETE))?;
        let session = self.create_session(adapter, connection.clone(), credentials.clone(), Arc::default());
        {
            let mut state = lock(&session.state);
            state.facts = (&result).into();
            state.lifetime = Lifetime::starting_now(result.expires_in_seconds);
            state.unfinished = unfinished;
        }
        let replaced = {
            // Abandoned from here on, it is all undone by whoever does that, once they have the turn.
            let mut state = lock(&self.0.state);
            state.replaced += 1;
            state.active = Some(session.clone());
            self.0.vault.save(&connection, &credentials);
            if let Some(earlier) = state.sign_ins.insert(connection.connection_id.clone(), session.sign_in.clone()) {
                earlier.ended.cancel();
            }
            state.sessions.insert(connection.connection_id, session.clone())
        };
        if let Some(replaced) = replaced {
            replaced.end();
        }
        drop(turn);
        self.continue_sign_in(&session, attempt)
    }

    /// Goes on to the profiles where the provider has them, else finishes.
    fn continue_sign_in(&self, session: &Arc<Session>, attempt: &Attempt) -> Result<SignIn> {
        if session.adapter.supports_capability(ProviderCapability::Profiles) {
            let profiles = self.fetch_profiles(session, attempt);
            self.offer_profiles(session, attempt, profiles, SignInStep::Credentials)
        } else {
            self.finish_sign_in(session, attempt)
        }
    }

    pub(super) fn finish_sign_in(&self, session: &Arc<Session>, attempt: &Attempt) -> Result<SignIn> {
        let changed = {
            let mut shared = lock(&self.0.state);
            attempt.check()?;
            Self::complete(&mut shared, &mut lock(&session.state))
        };
        Ok(self.announce_sign_in(session, attempt, changed))
    }

    /// Signed in from here on. True when it was not before.
    pub(super) fn complete(shared: &mut State, session: &mut SessionState) -> bool {
        (session.expiry, session.unfinished) = (Expiry::None, false);
        std::mem::replace(&mut shared.step, SignInStep::Authenticated) != SignInStep::Authenticated
    }

    /// Publishes the account before the step: views navigate on the step and may start reading at
    /// once.
    pub(super) fn announce_sign_in(&self, session: &Arc<Session>, attempt: &Attempt, changed: bool) -> SignIn {
        self.emit(AuthEvent::AccountChanged);
        self.step_changed(attempt, changed.then_some(SignInStep::Authenticated));
        self.emit(AuthEvent::SignedIn { connection_id: session.id.clone() });
        SignIn::Done
    }

    /// Signs in to the connection that was active last. `None` when there is none, or it has no
    /// saved sign-in. Only one that the server itself refuses, with a 401, is deleted; anything else
    /// that goes wrong keeps it, with an error to show, and this can be called again.
    pub fn restore(&self) -> Result<Option<SignIn>> {
        let Some(connection) = self.0.config.active_connection() else { return Ok(None) };
        let attempt = self.begin_attempt();
        let refused = |error: &ServiceError| *error == ServiceError::NotSignedIn;
        match self.connect(&connection, &attempt) {
            Ok(sign_in) => Ok(Some(sign_in)),
            Err(ConnectFailure::NoSignIn(error)) => {
                if !refused(&error) {
                    log::warn!(target: AUTH, "Could not restore the last session: {error}");
                }
                Ok(None)
            }
            Err(ConnectFailure::Refused) => {
                log::warn!(target: AUTH, "The saved session is invalid or expired");
                if !self.leave_if(Leaving::SignOut, &Attempt::default(), |_| attempt.check().is_ok()) {
                    return Err(ServiceError::SessionChanged);
                }
                self.emit(AuthEvent::SignedOut);
                Err(ServiceError::NotSignedIn)
            }
            Err(ConnectFailure::Failed(error)) => Err(error),
        }
    }

    /// Makes a saved connection the active one. The session before it stays active until this one
    /// is signed in, and no credentials are deleted whatever happens.
    pub fn activate(&self, connection_id: &str) -> Result<SignIn> {
        let id = connection_id.trim();
        let connection = self.0.config.connection(id).ok_or(ServiceError::UnknownConnection)?;
        // Going back to the active connection also gives up a switch away from it.
        let attempt = self.begin_attempt();
        if self.active().is_ok_and(|active| active.id() == id) {
            self.emit(AuthEvent::SignedIn { connection_id: id.to_owned() });
            return Ok(SignIn::Done);
        }
        self.connect(&connection, &attempt).map_err(|failure| match failure {
            ConnectFailure::NoSignIn(ServiceError::NotSignedIn) => {
                ServiceError::refused("This account has no saved sign-in. Sign in again.")
            }
            ConnectFailure::Refused => ServiceError::refused("Could not sign in to this server."),
            ConnectFailure::NoSignIn(error) | ConnectFailure::Failed(error) => error,
        })
    }

    fn connect(&self, connection: &ServerConnection, attempt: &Attempt) -> Result<SignIn, ConnectFailure> {
        let id = &connection.connection_id;
        // A refused session may have been signed in to again elsewhere: read storage anew.
        let stale = {
            let mut state = lock(&self.0.state);
            let refused = state.sessions.get(id).is_some_and(|session| lock(&session.state).rejected.is_some());
            refused.then(|| state.sessions.remove(id)).flatten()
        };
        if let Some(stale) = stale {
            stale.end();
        }
        let loaded = lock(&self.0.state).sessions.get(id).cloned();
        let session = match loaded {
            Some(session) => session,
            None => self.load(connection).map_err(ConnectFailure::NoSignIn)?,
        };
        match self.check_sign_in(&session, attempt) {
            Validity::Valid => {}
            _ if attempt.check().is_err() => return Err(ConnectFailure::Failed(ServiceError::SessionChanged)),
            Validity::Invalid => return Err(ConnectFailure::Refused),
            Validity::Unproven(why) => return Err(ConnectFailure::Failed(ServiceError::refused(why))),
        }
        attempt.check().map_err(ConnectFailure::Failed)?;

        let needs_profile = session.adapter.supports_capability(ProviderCapability::Profiles) && {
            let mut state = lock(&session.state);
            let missing = state.connection.profile_id.is_empty() || state.credentials.profile.is_empty();
            if missing {
                state.connection.profile_id.clear();
                state.credentials.profile = Secret::default();
            }
            missing
        };
        // Read before the switch, so that a server failing here does not cost the session before.
        let profiles = needs_profile.then(|| self.fetch_profiles(&session, attempt));
        let profiles = profiles.transpose().map_err(ConnectFailure::Failed)?;
        self.switch_to(&session, attempt).map_err(ConnectFailure::Failed)?;
        match profiles {
            Some(profiles) => self.offer_profiles(&session, attempt, Ok(profiles), SignInStep::Credentials),
            None => self.finish_sign_in(&session, attempt),
        }
        .map_err(ConnectFailure::Failed)
    }

    /// Validates the token, once more after renewing a refused one.
    fn check_sign_in(&self, session: &Arc<Session>, attempt: &Attempt) -> Validity {
        match self.validate(session, attempt) {
            Validity::Invalid => match self.renew(session) {
                TokenRenewal::Renewed => self.validate(session, attempt),
                TokenRenewal::Rejected => match lock(&session.state).rejected {
                    Some(Refusal::Status(_)) => Validity::Unproven(BLOCKED),
                    _ => Validity::Invalid,
                },
                TokenRenewal::Unavailable => Validity::Unproven(UNREACHABLE),
            },
            validity => validity,
        }
    }

    /// Moves the active pointer.
    fn switch_to(&self, session: &Arc<Session>, attempt: &Attempt) -> Result<()> {
        let turn = lock(&self.0.turn);
        let (previous, had_profiles, had_sessions) = {
            let mut state = lock(&self.0.state);
            attempt.check()?;
            let previous = state.active.replace(session.clone()).filter(|previous| !Arc::ptr_eq(previous, session));
            let dropped = previous.filter(|previous| !state.tracked.contains(&previous.id));
            if let Some(dropped) = &dropped {
                state.sessions.remove(&dropped.id);
            }
            state.sessions.insert(session.id.clone(), session.clone());
            let profiles = !std::mem::take(&mut state.profiles).is_empty();
            (dropped, profiles, !std::mem::take(&mut state.auth_sessions).is_empty())
        };
        if let Some(previous) = previous {
            previous.end();
        }
        self.0.config.set_active_connection(&session.id);
        drop(turn);
        if had_profiles {
            self.emit(AuthEvent::ProfilesChanged);
        }
        if had_sessions {
            self.emit(AuthEvent::AuthSessionsChanged);
        }
        Ok(())
    }
}

enum ConnectFailure {
    /// Nothing to sign in with.
    NoSignIn(ServiceError),
    /// The server refused the saved sign-in.
    Refused,
    Failed(ServiceError),
}

fn login_error(error: ServiceError) -> ServiceError {
    match error.http_status() {
        Some(401) => error.with_message(|_| "Invalid username or password".into()),
        _ => error.with_message(|detail| {
            format!("Authentication failed: {}", if detail.is_empty() { NO_CONNECTION } else { detail })
        }),
    }
}

/// The saved form of what a server advertised.
fn capabilities_json(capabilities: ProviderCapabilities) -> Map<String, Value> {
    use ProviderCapability::*;
    [
        (RefreshAuthentication, "refresh_authentication"),
        (Profiles, "profiles"),
        (ProfilePin, "profile_pin"),
        (AuthSessions, "auth_sessions"),
        (ThemeSongs, "theme_songs"),
        (Trickplay, "trickplay"),
        (Catalog, "catalog"),
        (NativeState, "native_state"),
        (MediaSegments, "media_segments"),
        (Playback, "playback"),
        (PlaybackReporting, "playback_reporting"),
        (Watchlist, "watchlist"),
        (HomeSections, "home_sections"),
        (MediaRequests, "media_requests"),
        (NextUpOptions, "next_up_options"),
        (ResumeItems, "resume_items"),
        (NotInterested, "not_interested"),
        (AiringCalendar, "airing_calendar"),
        (MovieRecommendations, "movie_recommendations"),
        (StarRatings, "star_ratings"),
        (LikeRatings, "like_ratings"),
        (ServerShuffle, "server_shuffle"),
        (LocalShuffle, "local_shuffle"),
        (Collections, "collections"),
    ]
    .into_iter()
    .map(|(capability, name)| (name.to_owned(), Value::Bool(capabilities.contains(capability))))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_scheme_is_kept_and_a_bare_host_tries_both() {
        let parsed = |typed| ServerAddress::parse(typed).map(|address| (address.url, address.fallback));
        assert_eq!(parsed(" http://host:8096/ "), Some(("http://host:8096".into(), None)));
        assert_eq!(parsed("host:8096"), Some(("https://host:8096".into(), Some("http://host:8096".into()))));
        assert_eq!(
            parsed("host/jellyfin//"),
            Some(("https://host/jellyfin".into(), Some("http://host/jellyfin".into())))
        );
        assert_eq!(parsed("  / "), None);
    }
}
