//! Signing in and staying signed in.
//!
//! Every connection in use has its own [`Session`], so its requests, renewals and expiry never
//! touch another one's. The active connection is a pointer into them.

mod device_sign_in;
mod discovery;
mod profiles;
mod renewal;
mod session;
mod sign_in;
mod vault;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use bloom_config::Config;
use bloom_config::logging::category::AUTH;
use bloom_config::security::CredentialStore;
use bloom_http::{CancelToken, HttpTransport, Request, RequestOptions, Response, SessionRejected};
use bloom_models::artwork::ArtworkSources;
use bloom_models::provider::{
    ProviderAdapter, ProviderAuthSession, ProviderDetectionResult, ProviderKind, ProviderProfile, ServerConnection,
};
use bloom_rt::{Executor, Signal, Timers};

pub use device_sign_in::{DeviceSignIn, DeviceSignInMethod, DeviceSignInState};
pub use discovery::{SignInOptions, SignInOptionsState};
pub use session::{AccountFacts, ApiRequest, ConnectionSession};

use crate::DeviceInfo;
use crate::error::{Result, ServiceError};
use crate::sync::lock;
use session::{Expiry, Lifetime, Refusal, SavedSignIn, Session, SessionState};
use vault::{Credentials, Vault};

/// Makes a transport for one connection, so that ending one session cancels only its requests.
pub type TransportFactory = Arc<dyn Fn() -> HttpTransport + Send + Sync>;

/// A provider choice for signing in; `None` detects it.
pub type ProviderChoice = Option<ProviderKind>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignInStep {
    /// An address and a sign-in are needed, or being checked.
    #[default]
    Credentials,
    /// One of [`Auth::profiles`] must be chosen.
    Profile,
    /// The chosen profile needs its PIN.
    Pin,
    Authenticated,
}

/// How far a sign-in got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignIn {
    Done,
    /// Continue with [`Auth::select_profile`].
    ChooseProfile,
    /// Continue with [`Auth::verify_pin`].
    EnterPin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthEvent {
    /// Another account, profile or server, or none. Comes before the step that makes it usable.
    AccountChanged,
    StepChanged(SignInStep),
    ProfilesChanged,
    AuthSessionsChanged,
    /// What the server allows the active account changed; see [`Auth::facts`].
    FactsChanged,
    /// A connection became the active one and can be used.
    SignedIn {
        connection_id: String,
    },
    SignedOut,
    /// The server refused the active account for good. Sent once, and only by
    /// [`Auth::check_pending_expiry`] when playback was running.
    SessionExpired {
        after_playback: bool,
    },
    /// A tracked connection finished loading its saved sign-in.
    ConnectionReady {
        connection_id: String,
        signed_in: bool,
    },
    /// The server refused another connection than the active one. Its credentials stay until
    /// someone signs in again.
    ConnectionRejected {
        connection_id: String,
    },
    SignInOptionsChanged,
    DeviceSignInChanged,
}

pub struct AuthOptions {
    pub config: Config,
    pub credentials: CredentialStore,
    pub adapters: Vec<Arc<dyn ProviderAdapter>>,
    pub transports: TransportFactory,
    pub device: DeviceInfo,
    pub timers: Timers,
    /// Runs work nobody waits for: preloads, server logouts and code polls.
    pub executor: Executor,
}

/// The saved connections and their sessions. Methods that talk to a server block. Clones share
/// everything.
#[derive(Clone)]
pub struct Auth(Arc<Inner>);

struct Inner {
    config: Config,
    vault: Vault,
    adapters: Vec<Arc<dyn ProviderAdapter>>,
    transports: TransportFactory,
    device: DeviceInfo,
    timers: Timers,
    executor: Executor,
    events: Signal<AuthEvent>,
    state: Mutex<State>,
    /// Held while an account comes or goes, which changes the state, the settings and the
    /// credentials together. Taken before any other lock, and never while events are sent.
    turn: Mutex<()>,
    /// Carries token renewals: the server may have replaced the refresh token already, so ending a
    /// session must not cut its answer off.
    renewals: HttpTransport,
    /// Server logouts outlive the session they end.
    logouts: HttpTransport,
    discovery: discovery::Discovery,
    device_sign_in: device_sign_in::DeviceSignInFlow,
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, Arc<Session>>,
    active: Option<Arc<Session>>,
    step: SignInStep,
    profiles: Vec<ProviderProfile>,
    auth_sessions: Vec<ProviderAuthSession>,
    choice: ProviderChoice,
    /// Connections whose sessions stay loaded besides the active one.
    tracked: Vec<String>,
    /// The sign-in in progress. A newer one cancels it.
    attempt: Attempt,
    /// By connection, what its sessions share until someone signs in to it again or out of it. A
    /// session may be gone from `sessions` and still wait for new tokens.
    sign_ins: HashMap<String, Arc<SavedSignIn>>,
    /// Counts replaced and removed sign-ins, so that a slow read of storage cannot revive one.
    replaced: u64,
}

/// Something the user started and may abandon. Made before the work is handed to a thread, it ends
/// that work even when it has not begun by then.
#[derive(Clone, Default)]
pub struct Attempt(CancelToken);

impl Attempt {
    /// It goes no further. See [`Auth::abandon_sign_in`] for what it did already.
    pub fn cancel(&self) {
        self.0.cancel();
    }

    fn check(&self) -> Result<()> {
        if self.0.is_canceled() { Err(ServiceError::SessionChanged) } else { Ok(()) }
    }
}

/// Why the active session is left, which decides what stays saved.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leaving {
    /// To go somewhere else. A saved sign-in stays; one that was never completed is dropped.
    Suspend,
    /// For good: deletes the sign-in in use, or else the one the next start would restore.
    SignOut,
}

impl Auth {
    pub fn new(options: AuthOptions) -> Self {
        let AuthOptions { config, credentials, adapters, transports, device, timers, executor } = options;
        Self(Arc::new(Inner {
            vault: Vault::new(credentials, config.clone()),
            renewals: transports(),
            logouts: transports(),
            discovery: discovery::Discovery::new(transports()),
            device_sign_in: device_sign_in::DeviceSignInFlow::new(transports(), timers.clone(), executor.clone()),
            config,
            adapters,
            transports,
            device,
            timers,
            executor,
            events: Signal::new(),
            state: Mutex::default(),
            turn: Mutex::default(),
        }))
    }

    pub fn events(&self) -> &Signal<AuthEvent> {
        &self.0.events
    }

    pub fn config(&self) -> &Config {
        &self.0.config
    }

    pub fn device(&self) -> &DeviceInfo {
        &self.0.device
    }

    pub(crate) fn timers(&self) -> &Timers {
        &self.0.timers
    }

    /// A transport of its own, for servers other than the signed-in ones.
    pub(crate) fn new_transport(&self) -> HttpTransport {
        (self.0.transports)()
    }

    pub(crate) fn executor(&self) -> &Executor {
        &self.0.executor
    }

    pub fn step(&self) -> SignInStep {
        lock(&self.0.state).step
    }

    pub fn is_authenticated(&self) -> bool {
        self.active().is_ok()
    }

    /// The household profiles to choose from.
    pub fn profiles(&self) -> Vec<ProviderProfile> {
        lock(&self.0.state).profiles.clone()
    }

    /// The profile whose PIN is asked for.
    pub fn profile_to_enter(&self) -> Option<String> {
        let active = lock(&self.0.state).active.clone();
        active.and_then(|session| lock(&session.state).pending_profile.clone())
    }

    /// What the server says about the active account.
    pub fn facts(&self) -> AccountFacts {
        lock(&self.0.state).active.as_ref().map(|session| lock(&session.state).facts.clone()).unwrap_or_default()
    }

    /// The connection in use, or being signed in to, or the one the next start restores.
    pub fn active_connection(&self) -> Option<ServerConnection> {
        let active = lock(&self.0.state).active.clone();
        active.map(|session| session.connection()).or_else(|| self.0.config.active_connection())
    }

    /// The active connection's session, once signed in.
    pub fn active(&self) -> Result<ConnectionSession> {
        let session = {
            let state = lock(&self.0.state);
            state.active.clone().filter(|_| state.step == SignInStep::Authenticated)
        };
        session.map(|session| self.handle(&session)).ok_or(ServiceError::NotSignedIn)
    }

    /// The session of a saved connection, loading its sign-in from storage when needed.
    pub fn session(&self, connection_id: &str) -> Result<ConnectionSession> {
        if let Some(session) = self.loaded(connection_id) {
            return Ok(self.handle(&session));
        }
        let connection = self.0.config.connection(connection_id).ok_or(ServiceError::UnknownConnection)?;
        self.load(&connection)?;
        // The active one may be without its profile yet, and nobody may ask for the account alone.
        self.loaded_session(connection_id).ok_or(ServiceError::NotSignedIn)
    }

    /// The session of a connection, or the active one for `None`.
    pub fn session_or_active(&self, connection_id: Option<&str>) -> Result<ConnectionSession> {
        match connection_id {
            Some(id) => self.session(id),
            None => self.active(),
        }
    }

    /// The session of a connection if its sign-in is loaded. Never blocks.
    pub fn loaded_session(&self, connection_id: &str) -> Option<ConnectionSession> {
        self.loaded(connection_id).map(|session| self.handle(&session))
    }

    /// Whether the server refused this connection's sign-in.
    pub fn is_rejected(&self, connection_id: &str) -> bool {
        let session = lock(&self.0.state).sessions.get(connection_id).cloned();
        session.is_some_and(|session| lock(&session.state).rejected.is_some())
    }

    fn handle(&self, session: &Arc<Session>) -> ConnectionSession {
        ConnectionSession { auth: self.clone(), session: session.clone(), identity: session.identity.current() }
    }

    /// The active connection counts only once it is signed in.
    fn loaded(&self, connection_id: &str) -> Option<Arc<Session>> {
        let state = lock(&self.0.state);
        let session = state.sessions.get(connection_id)?;
        let signing_in = state.step != SignInStep::Authenticated
            && state.active.as_ref().is_some_and(|active| Arc::ptr_eq(active, session));
        (!signing_in).then(|| session.clone())
    }

    /// Keeps the sessions of these connections loaded, for reads across servers. Loading runs in
    /// the background and reports [`AuthEvent::ConnectionReady`]; other sessions are dropped.
    pub fn track(&self, connection_ids: &[String]) {
        let wanted: Vec<_> = connection_ids.iter().filter_map(|id| self.0.config.connection(id)).collect();
        let mut dropped = Vec::new();
        {
            let mut state = lock(&self.0.state);
            state.tracked = wanted.iter().map(|connection| connection.connection_id.clone()).collect();
            let State { sessions, active, .. } = &mut *state;
            sessions.retain(|id, session| {
                let is_active = active.as_ref().is_some_and(|active| Arc::ptr_eq(active, session));
                let kept = is_active
                    || wanted.iter().any(|connection| {
                        connection.connection_id == *id && same_identity(connection, &session.connection())
                    });
                if !kept {
                    dropped.push(session.clone());
                }
                kept
            });
        }
        dropped.iter().for_each(|session| session.end());
        for connection in wanted {
            if self.loaded(&connection.connection_id).is_some() {
                continue;
            }
            let weak = Arc::downgrade(&self.0);
            self.0.executor.spawn(move || {
                let Some(auth) = weak.upgrade().map(Auth) else { return };
                let signed_in = auth.session(&connection.connection_id).is_ok();
                auth.emit(AuthEvent::ConnectionReady { connection_id: connection.connection_id, signed_in });
            });
        }
    }

    fn load(&self, connection: &ServerConnection) -> Result<Arc<Session>> {
        let adapter = self
            .adapter(connection.provider_kind)
            .ok_or_else(|| ServiceError::refused("This server type is not available."))?;
        loop {
            let (replaced, sign_in, renewal) = {
                let mut state = lock(&self.0.state);
                let sign_in = state.sign_ins.entry(connection.connection_id.clone()).or_default().clone();
                let renewal = lock(&sign_in.latest).0;
                (state.replaced, sign_in, renewal)
            };
            let credentials = self.0.vault.read(connection).map_err(ServiceError::Refused)?;
            if !credentials.can_sign_in() {
                return Err(ServiceError::NotSignedIn);
            }
            let session = self.create_session(adapter.clone(), connection.clone(), credentials, sign_in);
            lock(&session.state).renewals = renewal;
            let mut state = lock(&self.0.state);
            // Signed in again or removed while storage answered.
            if state.replaced != replaced {
                continue;
            }
            return Ok(state.sessions.entry(connection.connection_id.clone()).or_insert(session).clone());
        }
    }

    fn create_session(
        &self,
        adapter: Arc<dyn ProviderAdapter>,
        connection: ServerConnection,
        credentials: Credentials,
        sign_in: Arc<SavedSignIn>,
    ) -> Arc<Session> {
        let session = Arc::new(Session {
            id: connection.connection_id.clone(),
            adapter,
            transport: (self.0.transports)(),
            device: self.0.device.clone(),
            identity: Default::default(),
            sign_in,
            state: Mutex::new(SessionState { connection, credentials, ..SessionState::default() }),
        });
        let (auth, weak) = (Arc::downgrade(&self.0), Arc::downgrade(&session));
        let upgrade = move || Some((Auth(Weak::upgrade(&auth)?), Weak::upgrade(&weak)?));
        let owner = upgrade.clone();
        session.transport.set_unauthorized_recovery(Some(Arc::new(move || match owner() {
            Some((auth, session)) => auth.renew(&session),
            None => bloom_http::TokenRenewal::Unavailable,
        })));
        let rejected = move |rejected: &SessionRejected| {
            if let Some((auth, session)) = upgrade() {
                auth.on_rejected(&session, rejected.defer);
            }
        };
        session.transport.session_rejected().subscribe(rejected).forever();
        session
    }

    fn adapter(&self, kind: ProviderKind) -> Option<Arc<dyn ProviderAdapter>> {
        self.0.adapters.iter().find(|adapter| adapter.provider_kind() == kind).cloned()
    }

    /// The signed artwork addresses the adapter of `kind` met, forgotten when a session ends.
    pub(crate) fn artwork_sources(&self, kind: ProviderKind) -> Arc<ArtworkSources> {
        self.adapter(kind).and_then(|adapter| adapter.artwork_sources().cloned()).unwrap_or_default()
    }

    fn emit(&self, event: AuthEvent) {
        self.0.events.emit(event);
    }

    /// Moves a sign-in on, unless it was abandoned.
    fn set_step(&self, attempt: &Attempt, step: SignInStep) -> Result<()> {
        let changed = {
            let mut state = lock(&self.0.state);
            attempt.check()?;
            std::mem::replace(&mut state.step, step) != step
        };
        self.step_changed(attempt, changed.then_some(step));
        Ok(())
    }

    fn step_changed(&self, attempt: &Attempt, step: Option<SignInStep>) {
        if let Some(step) = step {
            self.finish_device_sign_in(attempt);
            self.emit(AuthEvent::StepChanged(step));
        }
    }

    fn on_rejected(&self, session: &Arc<Session>, defer: bool) {
        if !session.is_live() {
            return;
        }
        let is_active = lock(&self.0.state).active.as_ref().is_some_and(|active| Arc::ptr_eq(active, session));
        let announce = {
            let mut state = lock(&session.state);
            match state.expiry {
                Expiry::Announced => false,
                _ if is_active && defer => {
                    state.expiry = Expiry::Pending;
                    false
                }
                _ => {
                    state.expiry = Expiry::Announced;
                    true
                }
            }
        };
        if !announce {
            return;
        }
        log::warn!(target: AUTH, "A server refused the saved sign-in");
        self.emit(if is_active {
            AuthEvent::SessionExpired { after_playback: false }
        } else {
            AuthEvent::ConnectionRejected { connection_id: session.id.clone() }
        });
    }

    /// Call when playback has ended: reports an expiry that was held back while it ran.
    pub fn check_pending_expiry(&self) {
        let Some(session) = lock(&self.0.state).active.clone() else { return };
        let pending = {
            let mut state = lock(&session.state);
            let pending = state.expiry == Expiry::Pending;
            if pending {
                state.expiry = Expiry::Announced;
            }
            pending
        };
        if pending {
            self.emit(AuthEvent::SessionExpired { after_playback: true });
        }
    }

    /// The server refused an administrator-only action: the account lost those rights.
    pub fn mark_not_administrator(&self, connection_id: &str) {
        let session = lock(&self.0.state).sessions.get(connection_id).cloned();
        if let Some(session) = session {
            let facts = AccountFacts { is_administrator: Some(false), ..lock(&session.state).facts.clone() };
            self.set_facts(&session, facts);
        }
    }

    fn set_facts(&self, session: &Arc<Session>, facts: AccountFacts) {
        let changed = {
            let mut state = lock(&session.state);
            let changed = state.facts != facts;
            state.facts = facts;
            changed
        };
        let is_active = lock(&self.0.state).active.as_ref().is_some_and(|active| Arc::ptr_eq(active, session));
        if changed && is_active {
            self.emit(AuthEvent::FactsChanged);
        }
    }

    /// Leaves the active session but keeps its sign-in, to add another server or account.
    pub fn suspend(&self) {
        self.leave(Leaving::Suspend);
        self.emit(AuthEvent::SignedOut);
    }

    /// The sign-in that was started last.
    pub fn latest_attempt(&self) -> Attempt {
        lock(&self.0.state).attempt.clone()
    }

    /// Whether this sign-in is complete, so that it is too late to back out of a step of it.
    pub fn has_signed_in(&self, attempt: &Attempt) -> bool {
        let state = lock(&self.0.state);
        state.attempt.0.is_same(&attempt.0) && state.active.is_some() && state.step == SignInStep::Authenticated
    }

    /// Backs out of a sign-in, also while a profile or its PIN is asked for. An account that was
    /// saved before stays signed in on its server and saved; a sign-in that was never completed is
    /// forgotten. Nothing happens when a newer sign-in has begun meanwhile, or this one never did.
    pub fn abandon_sign_in(&self, attempt: &Attempt) {
        attempt.cancel();
        let next = Attempt::default();
        let is_latest = |state: &State| state.attempt.0.is_same(&attempt.0) && state.active.is_some();
        if self.leave_if(Leaving::Suspend, &next, is_latest) {
            self.emit(AuthEvent::SignedOut);
        }
        // Until a code is approved there is no account to leave, only the code.
        self.end_abandoned_device_sign_in();
    }

    /// Deletes the active sign-in, or the one the next start would restore, without telling the
    /// server: it already ended the session. To back out of a sign-in, use
    /// [`abandon_sign_in`](Self::abandon_sign_in).
    pub fn discard(&self) {
        self.leave(Leaving::SignOut);
        self.emit(AuthEvent::SignedOut);
    }

    /// Signs out: asks the server to end this session, without waiting for it, and deletes the
    /// credentials.
    pub fn sign_out(&self) {
        let active = lock(&self.0.state).active.clone();
        // A session the server already refused has nothing left to end.
        if let Some(session) = active.filter(|session| lock(&session.state).expiry == Expiry::None) {
            self.log_out_of_server(&session);
        }
        self.discard();
    }

    /// Deletes the saved sign-in of a connection. The active one is signed out.
    pub fn remove_credentials(&self, connection: &ServerConnection) {
        let (is_active, session) = {
            let state = lock(&self.0.state);
            let id = &connection.connection_id;
            (state.active.as_ref().is_some_and(|active| active.id == *id), state.sessions.get(id).cloned())
        };
        if is_active {
            return self.sign_out();
        }
        // Only a loaded session is ended on the server; another would need a keyring read first.
        if let Some(session) = session {
            self.log_out_of_server(&session);
        }
        self.forget(connection);
    }

    fn forget(&self, connection: &ServerConnection) {
        let session = {
            let mut state = lock(&self.0.state);
            state.replaced += 1;
            self.0.vault.remove_all(connection);
            if let Some(sign_in) = state.sign_ins.remove(&connection.connection_id) {
                sign_in.ended.cancel();
            }
            state.sessions.remove(&connection.connection_id)
        };
        if let Some(session) = session {
            session.end();
        }
    }

    /// Ends the active session and any sign-in in progress. Emits what changed, but not
    /// [`AuthEvent::SignedOut`].
    fn leave(&self, leaving: Leaving) {
        self.leave_if(leaving, &Attempt::default(), |_| true);
    }

    /// [`leave`](Self::leave) for a sign-in that takes over at once. Fails when it was abandoned
    /// before it began.
    fn leave_for(&self, attempt: &Attempt) -> Result<()> {
        if self.leave_if(Leaving::Suspend, attempt, |_| attempt.check().is_ok()) {
            Ok(())
        } else {
            Err(ServiceError::SessionChanged)
        }
    }

    /// Leaves if `may`, which is asked under the same lock that puts `next` in place: whoever
    /// comes late must not end what began after it.
    fn leave_if(&self, leaving: Leaving, next: &Attempt, may: impl Fn(&State) -> bool) -> bool {
        let turn = lock(&self.0.turn);
        let (session, unfinished, had, dropped, stepped) = {
            let mut state = lock(&self.0.state);
            if !may(&state) {
                return false;
            }
            std::mem::replace(&mut state.attempt, next.clone()).cancel();
            let session = state.active.take();
            let had = (!state.profiles.is_empty(), !state.auth_sessions.is_empty());
            state.profiles.clear();
            state.auth_sessions.clear();
            let unfinished = session.as_ref().is_some_and(|session| lock(&session.state).unfinished);
            let dropped = session.clone().filter(|session| {
                leaving == Leaving::SignOut
                    || !state.tracked.contains(&session.id)
                    || state.step != SignInStep::Authenticated
            });
            if let Some(session) = &dropped {
                state.sessions.remove(&session.id);
            }
            let stepped = std::mem::replace(&mut state.step, SignInStep::Credentials) != SignInStep::Credentials;
            (session, unfinished, had, dropped, stepped)
        };
        // Signed for the account that leaves.
        self.0.adapters.iter().filter_map(|adapter| adapter.artwork_sources()).for_each(|sources| sources.clear());
        let connection = session.map(|session| session.connection());
        let forgotten = match leaving {
            Leaving::Suspend => connection.filter(|_| unfinished),
            Leaving::SignOut => connection.or_else(|| self.0.config.active_connection()),
        };
        if let Some(session) = dropped {
            session.end();
        }
        let config = &self.0.config;
        match forgotten {
            Some(connection) => {
                self.forget(&connection);
                if connection.provider_kind == ProviderKind::Jellyfin {
                    config.sign_out();
                } else {
                    config.clear_active_connection();
                }
            }
            None => config.clear_active_connection(),
        }
        drop(turn);
        self.end_abandoned_device_sign_in();
        if had.0 {
            self.emit(AuthEvent::ProfilesChanged);
        }
        if had.1 {
            self.emit(AuthEvent::AuthSessionsChanged);
        }
        self.emit(AuthEvent::AccountChanged);
        if stepped {
            self.emit(AuthEvent::StepChanged(SignInStep::Credentials));
        }
        true
    }

    /// Tries once more what the keyring did not take, and waits until every credential change is
    /// stored, but not longer than `limit`. False when something is still not stored.
    pub fn flush_credentials(&self, limit: Duration) -> bool {
        self.0.vault.flush(limit)
    }

    /// Runs one unauthenticated request for a provider at an address.
    fn send_anonymous(
        &self,
        transport: &HttpTransport,
        options: &RequestOptions,
        cancel: &CancelToken,
        adapter: &dyn ProviderAdapter,
        base_url: &str,
        request: &ApiRequest,
    ) -> Result<Response> {
        let built: Option<Request> = request.build(adapter, &self.0.device.context(base_url));
        Ok(transport.send_with(options, cancel, || built.clone())?)
    }
}

/// Whether the cached tokens of one belong to the other.
fn same_identity(a: &ServerConnection, b: &ServerConnection) -> bool {
    a.base_url == b.base_url
        && a.account_id == b.account_id
        && a.profile_id == b.profile_id
        && a.credential_reference == b.credential_reference
}

/// `items` of an envelope, or the list itself.
fn items(body: &[u8]) -> Vec<serde_json::Value> {
    match serde_json::from_slice(body) {
        Ok(serde_json::Value::Array(items)) => items,
        Ok(serde_json::Value::Object(mut body)) => match body.remove("items") {
            Some(serde_json::Value::Array(items)) => items,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}
