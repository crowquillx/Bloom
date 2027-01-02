//! Household profiles of the account, and the devices signed in to it.

use bloom_http::{RequestOptions, UnauthorizedPolicy};
use bloom_models::Secret;
use bloom_models::provider::{
    ProviderCapability, ProviderProfileAuthenticationResult, ProviderRoute, ProviderRouteContext,
};

use super::*;

const WRONG_PIN: &str = "Invalid profile PIN";

fn options() -> RequestOptions {
    RequestOptions::default().unauthorized(UnauthorizedPolicy::ExpireSession)
}

impl Auth {
    /// Sends in a session that may still be signing in.
    fn send_in(&self, session: &Arc<Session>, attempt: &Attempt, request: &ApiRequest) -> Result<Vec<u8>> {
        let build = || request.build(&*session.adapter, &session.context());
        let answer = session.transport.send_with(&options(), &attempt.0, build);
        attempt.check()?;
        Ok(answer?.body)
    }

    pub(super) fn fetch_profiles(&self, session: &Arc<Session>, attempt: &Attempt) -> Result<Vec<ProviderProfile>> {
        let route = ProviderRouteContext::default();
        let endpoint =
            session.adapter.endpoint_for(ProviderRoute::Profiles, route).ok_or(ServiceError::unsupported())?;
        let body = self
            .send_in(session, attempt, &ApiRequest::get(endpoint))
            .map_err(|error| error.with_message(|detail| format!("Unable to load profiles: {detail}")))?;
        let profiles = session.adapter.map_profiles(&items(&body));
        profiles.ok_or_else(|| ServiceError::refused("The provider returned an invalid profile list."))
    }

    /// Chooses the only profile, or asks. `without_any` is the step an account without profiles
    /// ends at.
    pub(super) fn offer_profiles(
        &self,
        session: &Arc<Session>,
        attempt: &Attempt,
        profiles: Result<Vec<ProviderProfile>>,
        without_any: SignInStep,
    ) -> Result<SignIn> {
        let (profiles, failure) = match profiles {
            Ok(profiles) => (profiles, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        {
            let mut state = lock(&self.0.state);
            attempt.check()?;
            state.profiles.clone_from(&profiles);
        }
        self.emit(AuthEvent::ProfilesChanged);
        if let Some(failure) = failure {
            return Err(failure);
        }
        match &profiles[..] {
            [] => {
                if without_any == SignInStep::Authenticated {
                    self.set_step(attempt, without_any)?;
                }
                Err(ServiceError::refused("No profiles are available for this account."))
            }
            [only] => self.choose_profile(session, attempt, only),
            _ => {
                self.set_step(attempt, SignInStep::Profile)?;
                Ok(SignIn::ChooseProfile)
            }
        }
    }

    fn signing_in(&self) -> Result<Arc<Session>> {
        lock(&self.0.state).active.clone().ok_or_else(|| ServiceError::refused("A profile must be selected."))
    }

    fn profile(&self, id: &str) -> Result<ProviderProfile> {
        let state = lock(&self.0.state);
        let profile = state.profiles.iter().find(|profile| profile.id == id).cloned();
        profile.ok_or_else(|| ServiceError::refused("Unknown profile."))
    }

    /// Chooses one of [`Auth::profiles`]. A profile without a PIN signs in at once.
    pub fn select_profile(&self, profile_id: &str) -> Result<SignIn> {
        self.select_profile_as(&Attempt::default(), profile_id)
    }

    /// [`select_profile`](Self::select_profile) that can be abandoned from the moment it is asked
    /// for.
    pub fn select_profile_as(&self, attempt: &Attempt, profile_id: &str) -> Result<SignIn> {
        let session = self.signing_in()?;
        self.choose_profile(&session, attempt, &self.profile(profile_id)?)
    }

    fn choose_profile(&self, session: &Arc<Session>, attempt: &Attempt, profile: &ProviderProfile) -> Result<SignIn> {
        if !profile.has_pin {
            return self.verify(session, attempt, profile, &Secret::default());
        }
        self.begin_profile(session, attempt, &profile.id)?;
        self.set_step(attempt, SignInStep::Pin)?;
        Ok(SignIn::EnterPin)
    }

    pub fn verify_pin(&self, profile_id: &str, pin: &Secret) -> Result<SignIn> {
        self.verify_pin_as(&Attempt::default(), profile_id, pin)
    }

    /// [`verify_pin`](Self::verify_pin) that can be abandoned from the moment it is asked for.
    pub fn verify_pin_as(&self, attempt: &Attempt, profile_id: &str, pin: &Secret) -> Result<SignIn> {
        let session = self.signing_in()?;
        self.verify(&session, attempt, &self.profile(profile_id)?, pin)
    }

    /// Drops the old profile's token first, so that no request carries it with the new profile.
    fn begin_profile(&self, session: &Arc<Session>, attempt: &Attempt, profile_id: &str) -> Result<()> {
        self.begin(attempt)?;
        session.change_identity();
        let mut state = lock(&session.state);
        if !std::mem::take(&mut state.credentials.profile).is_empty() {
            self.0.vault.remove_profile_token(&state.connection);
        }
        state.pending_profile = Some(profile_id.to_owned());
        Ok(())
    }

    fn verify(
        &self,
        session: &Arc<Session>,
        attempt: &Attempt,
        profile: &ProviderProfile,
        pin: &Secret,
    ) -> Result<SignIn> {
        self.begin_profile(session, attempt, &profile.id)?;
        let authenticator = session.adapter.authenticator();
        let token = match authenticator.create_profile_login_request(&profile.id, pin) {
            None if !profile.has_pin && pin.is_empty() => Secret::default(),
            None => {
                return Err(ServiceError::refused("The provider does not support profile PIN verification."));
            }
            Some(request) => {
                let body =
                    self.send_in(session, attempt, &request.into()).map_err(|error| match error.http_status() {
                        Some(401) => error.with_message(|_| WRONG_PIN.into()),
                        _ => error.with_message(|detail| format!("Profile verification failed: {detail}")),
                    })?;
                match authenticator.parse_profile_login_response(&body) {
                    Some(ProviderProfileAuthenticationResult::IncorrectPin) => {
                        self.set_step(attempt, SignInStep::Pin)?;
                        return Err(ServiceError::refused(WRONG_PIN));
                    }
                    Some(ProviderProfileAuthenticationResult::Accepted { profile_token })
                        if !profile_token.is_empty() =>
                    {
                        profile_token
                    }
                    _ => return Err(ServiceError::refused("Profile verification response was incomplete.")),
                }
            }
        };
        self.enter_profile(session, attempt, &profile.id, token)
    }

    /// Saves the profile and completes the sign-in as one step: a PIN that was backed out of must
    /// not be in effect after the next start.
    fn enter_profile(&self, session: &Arc<Session>, attempt: &Attempt, profile_id: &str, token: Secret) -> Result<SignIn> {
        let turn = lock(&self.0.turn);
        let (connection, changed) = {
            let mut shared = lock(&self.0.state);
            attempt.check()?;
            // Before anyone can ask as the new profile.
            session.change_identity();
            let mut state = lock(&session.state);
            state.credentials.profile = token;
            state.pending_profile = None;
            state.connection.profile_id = profile_id.to_owned();
            self.0.vault.save(&state.connection, &state.credentials);
            (state.connection.clone(), Self::complete(&mut shared, &mut state))
        };
        self.0.config.upsert_connection(connection, true);
        drop(turn);
        Ok(self.announce_sign_in(session, attempt, changed))
    }

    /// Leaves the active profile and offers the household's profiles again.
    pub fn switch_profile(&self) -> Result<SignIn> {
        let session = self.signing_in()?;
        if !session.adapter.supports_capability(ProviderCapability::Profiles) {
            return Err(ServiceError::unsupported());
        }
        let attempt = self.begin_attempt();
        self.leave_profile(&session, &attempt)?;
        let profiles = self.fetch_profiles(&session, &attempt);
        self.offer_profiles(&session, &attempt, profiles, SignInStep::Authenticated)
    }

    fn leave_profile(&self, session: &Arc<Session>, attempt: &Attempt) -> Result<()> {
        let turn = lock(&self.0.turn);
        // In one step: nobody may take the account without a profile for signed in.
        let (connection, changed) = {
            let mut shared = lock(&self.0.state);
            attempt.check()?;
            shared.profiles.clear();
            shared.auth_sessions.clear();
            let changed = std::mem::replace(&mut shared.step, SignInStep::Profile) != SignInStep::Profile;
            session.change_identity();
            let mut state = lock(&session.state);
            state.pending_profile = None;
            state.credentials.profile = Secret::default();
            state.connection.profile_id.clear();
            self.0.vault.remove_profile_token(&state.connection);
            (state.connection.clone(), changed)
        };
        self.0.config.upsert_connection(connection, true);
        drop(turn);
        self.emit(AuthEvent::ProfilesChanged);
        self.emit(AuthEvent::AuthSessionsChanged);
        self.emit(AuthEvent::AccountChanged);
        self.step_changed(attempt, changed.then_some(SignInStep::Profile));
        Ok(())
    }

    /// The devices signed in to the active account, as last read.
    pub fn auth_sessions(&self) -> Vec<ProviderAuthSession> {
        lock(&self.0.state).auth_sessions.clone()
    }

    /// Reads the devices signed in to the active account. A failure keeps the known list.
    pub fn load_auth_sessions(&self) -> Result<Vec<ProviderAuthSession>> {
        self.read_auth_sessions(&self.active()?)
    }

    pub(crate) fn read_auth_sessions(&self, session: &ConnectionSession) -> Result<Vec<ProviderAuthSession>> {
        let endpoint = session.endpoint(ProviderRoute::AuthSessions, ProviderRouteContext::default());
        let endpoint = endpoint.filter(|_| session.supports(ProviderCapability::AuthSessions));
        let Some(endpoint) = endpoint else {
            self.replace_auth_sessions(session, Vec::new());
            return Ok(Vec::new());
        };
        let answer = session.send(&options(), &ApiRequest::get(endpoint)).map_err(|error| {
            error.with_message(|detail| format!("Unable to load authentication sessions: {detail}"))
        })?;
        let sessions = session.adapter().map_auth_sessions(&items(&answer.body));
        let sessions =
            sessions.ok_or_else(|| ServiceError::refused("The provider returned an invalid session list."))?;
        self.replace_auth_sessions(session, sessions.clone());
        Ok(sessions)
    }

    /// Keeps the list of the active account for [`Self::auth_sessions`].
    fn replace_auth_sessions(&self, session: &ConnectionSession, sessions: Vec<ProviderAuthSession>) {
        if session.is_current() && self.is_active(session) {
            lock(&self.0.state).auth_sessions = sessions;
            self.emit(AuthEvent::AuthSessionsChanged);
        }
    }

    fn is_active(&self, session: &ConnectionSession) -> bool {
        lock(&self.0.state).active.as_ref().is_some_and(|active| Arc::ptr_eq(active, &session.session))
    }

    /// Signs one device out of the active account. Ending this device's own session signs out.
    pub fn revoke_auth_session(&self, id: &str) -> Result<()> {
        self.end_auth_session(&self.active()?, &self.auth_sessions(), id).map(drop)
    }

    /// Answers the sessions that are left of `known`.
    pub(crate) fn end_auth_session(
        &self,
        session: &ConnectionSession,
        known: &[ProviderAuthSession],
        id: &str,
    ) -> Result<Vec<ProviderAuthSession>> {
        let route = ProviderRouteContext { session_id: id, ..ProviderRouteContext::default() };
        let endpoint = session.endpoint(ProviderRoute::RevokeAuthSession, route);
        let endpoint =
            endpoint.ok_or_else(|| ServiceError::refused("The provider does not support session revocation."))?;
        session.send(&options(), &ApiRequest::delete(endpoint)).map_err(|error| {
            error.with_message(|detail| format!("Unable to revoke authentication session: {detail}"))
        })?;
        if known.iter().any(|session| session.id == id && session.is_current) {
            if self.is_active(session) {
                self.discard();
            } else {
                self.forget(&session.connection());
            }
            return Ok(Vec::new());
        }
        let left: Vec<_> = known.iter().filter(|session| session.id != id).cloned().collect();
        self.replace_auth_sessions(session, left.clone());
        // The session is gone whether or not the list can be read again.
        Ok(self.read_auth_sessions(session).unwrap_or(left))
    }
}
