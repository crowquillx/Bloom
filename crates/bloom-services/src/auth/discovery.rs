//! Which ways to sign in a typed server offers, asked before anyone signs in.

use std::time::Duration;

use bloom_http::{CancelToken, HttpTransport, RequestOptions, RetryPolicy, UnauthorizedPolicy};
use bloom_models::provider::{ProviderDetectionResult, ProviderRoute, ProviderRouteContext};
use bloom_rt::{Generation, Token};

use super::sign_in::{ServerAddress, gave_no_answer};
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignInOptionsState {
    #[default]
    Idle,
    Checking,
    Ready,
    Unreachable,
}

/// The sign-in form for one typed address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInOptions {
    /// The address as typed.
    pub server: String,
    pub state: SignInOptionsState,
    pub silo: bool,
    pub password: bool,
    /// Signing in with a code, a Silo one or Quick Connect.
    pub device: bool,
    /// The code option is Jellyfin Quick Connect.
    pub quick_connect: bool,
}

impl Default for SignInOptions {
    fn default() -> Self {
        Self {
            server: String::new(),
            state: SignInOptionsState::Idle,
            silo: false,
            password: true,
            device: false,
            quick_connect: false,
        }
    }
}

/// Has its own transport: a session change must not drop it.
pub(super) struct Discovery {
    transport: HttpTransport,
    generation: Generation,
    found: Mutex<Found>,
}

#[derive(Clone, Default)]
pub(super) struct Found {
    pub options: SignInOptions,
    /// The address that answered.
    pub base_url: String,
    pub detected: Option<ProviderDetectionResult>,
    pub can_withdraw: bool,
}

impl Discovery {
    pub fn new(transport: HttpTransport) -> Self {
        Self { transport, generation: Generation::new(), found: Mutex::default() }
    }
}

/// Public reads: safe to repeat, with short deadlines so that the form never waits long.
fn options(attempts: u32) -> RequestOptions {
    RequestOptions::idempotent()
        .retry(RetryPolicy { max_attempts: attempts, base_delay: Duration::from_millis(500), ..RetryPolicy::default() })
        .attempt_timeout(Duration::from_secs(10))
        .unauthorized(UnauthorizedPolicy::Ignore)
}

/// What one address says.
enum Probe {
    Answered(Found),
    Silent,
}

impl Auth {
    pub fn sign_in_options(&self) -> SignInOptions {
        lock(&self.0.discovery.found).options.clone()
    }

    pub(super) fn found_server(&self) -> Found {
        lock(&self.0.discovery.found).clone()
    }

    pub(super) fn forget_sign_in_options(&self) {
        self.0.discovery.generation.cancel();
        self.0.discovery.transport.cancel_all();
        *lock(&self.0.discovery.found) = Found::default();
        self.emit(AuthEvent::SignInOptionsChanged);
    }

    /// Reads which ways to sign in a server offers; watch [`Auth::sign_in_options`]. Asking again
    /// for the same address does nothing while the answer is current.
    pub fn check_sign_in_options(&self, address: &str) {
        let address = address.trim();
        let discovery = &self.0.discovery;
        let silo = self.adapter(ProviderKind::Silo).filter(|_| self.provider_choice() != Some(ProviderKind::Jellyfin));
        let jellyfin =
            self.adapter(ProviderKind::Jellyfin).filter(|_| self.provider_choice() != Some(ProviderKind::Silo));
        let asks = silo.is_some() || jellyfin.is_some();
        let current = {
            let mut found = lock(&discovery.found);
            let settled = matches!(found.options.state, SignInOptionsState::Checking | SignInOptionsState::Ready);
            if found.options.server == address && settled {
                return;
            }
            let state = match (address.is_empty(), asks) {
                (true, _) => SignInOptionsState::Idle,
                (_, true) => SignInOptionsState::Checking,
                // Only Silo and Quick Connect add to the password form.
                _ => SignInOptionsState::Ready,
            };
            let options = SignInOptions { server: address.to_owned(), state, ..SignInOptions::default() };
            *found = Found { options, ..Found::default() };
            discovery.generation.begin()
        };
        discovery.transport.cancel_all();
        self.emit(AuthEvent::SignInOptionsChanged);
        let Some(target) = ServerAddress::parse(address).filter(|_| asks) else { return };

        let probe = |url: &str, last: bool| self.probe(&current, silo.as_deref(), jellyfin.as_deref(), url, last);
        let found = match (probe(&target.url, target.fallback.is_none()), &target.fallback) {
            (Probe::Silent, Some(fallback)) if current.is_current() => probe(fallback, true),
            (probe, _) => probe,
        };
        let state =
            if matches!(found, Probe::Silent) { SignInOptionsState::Unreachable } else { SignInOptionsState::Ready };
        let mut found = match found {
            Probe::Answered(found) => found,
            Probe::Silent => Found::default(),
        };
        found.options.server = address.to_owned();
        found.options.state = state;
        // A server without passwords must still offer some way in.
        found.options.password |= !found.options.device;
        {
            let mut shown = lock(&discovery.found);
            if !current.is_current() {
                return;
            }
            *shown = found;
        }
        self.emit(AuthEvent::SignInOptionsChanged);
    }

    fn probe(
        &self,
        current: &Token,
        silo: Option<&dyn ProviderAdapter>,
        jellyfin: Option<&dyn ProviderAdapter>,
        url: &str,
        last: bool,
    ) -> Probe {
        let found = Found { base_url: url.to_owned(), ..Found::default() };
        let mut answered = false;
        if let Some(silo) = silo {
            let Some(endpoint) = silo.endpoint_for(ProviderRoute::SystemInfo, ProviderRouteContext::default()) else {
                return Probe::Answered(found);
            };
            match self.discover(silo, url, endpoint, 1) {
                Ok(body) => {
                    let wire = serde_json::from_slice(&body).ok();
                    if let Some(detected) = wire.and_then(|wire| silo.map_detection_result(&wire)) {
                        return Probe::Answered(self.silo_options(
                            current,
                            silo,
                            Found { detected: Some(detected), ..found },
                        ));
                    }
                }
                Err(error) if gave_no_answer(&error) => return Probe::Silent,
                Err(_) => {}
            }
            answered = true;
        }
        let Some(jellyfin) = jellyfin.filter(|_| current.is_current()) else { return Probe::Answered(found) };
        self.quick_connect_options(jellyfin, found, if answered || last { 2 } else { 1 })
    }

    fn silo_options(&self, current: &Token, silo: &dyn ProviderAdapter, mut found: Found) -> Found {
        let authenticator = silo.authenticator();
        found.options.silo = true;
        if let Some(endpoint) = authenticator.device_authorization_capability_endpoint() {
            let body = self.discover(silo, &found.base_url, endpoint, 2).ok();
            let capability = body.and_then(|body| authenticator.parse_device_authorization_capability(&body));
            found.options.device = capability.is_some_and(|capability| capability.available);
            found.can_withdraw = capability.is_some_and(|capability| capability.cancel);
        }
        if let Some(endpoint) = authenticator.sign_in_methods_endpoint().filter(|_| current.is_current()) {
            let body = self.discover(silo, &found.base_url, endpoint, 2).ok();
            let methods = body.and_then(|body| authenticator.parse_sign_in_methods(&body));
            // Without an answer, keep the password form.
            found.options.password = methods.and_then(|methods| methods.password_sign_in).unwrap_or(true);
        }
        found
    }

    fn quick_connect_options(&self, jellyfin: &dyn ProviderAdapter, mut found: Found, attempts: u32) -> Probe {
        let authenticator = jellyfin.authenticator();
        let Some(endpoint) = authenticator.device_authorization_capability_endpoint() else {
            return Probe::Answered(found);
        };
        match self.discover(jellyfin, &found.base_url, endpoint, attempts) {
            Ok(body) => {
                let capability = authenticator.parse_device_authorization_capability(&body);
                // It never replaces the password form.
                found.options.quick_connect = capability.is_some_and(|capability| capability.available);
                found.options.device = found.options.quick_connect;
                Probe::Answered(found)
            }
            Err(error) if gave_no_answer(&error) => Probe::Silent,
            // Not Jellyfin, or it does not know Quick Connect.
            Err(_) => Probe::Answered(found),
        }
    }

    fn discover(&self, adapter: &dyn ProviderAdapter, url: &str, endpoint: String, attempts: u32) -> Result<Vec<u8>> {
        let transport = &self.0.discovery.transport;
        let request = ApiRequest::get(endpoint);
        let answer = self.send_anonymous(transport, &options(attempts), &CancelToken::new(), adapter, url, &request)?;
        Ok(answer.body)
    }
}
