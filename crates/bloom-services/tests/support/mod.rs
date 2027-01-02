//! Shared fakes: an in-memory keyring, servers without a network, and an [`Auth`] over them.
#![allow(dead_code, reason = "each test file uses its own part")]

pub mod servers;

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bloom_config::security::{CredentialKind, CredentialStore, SecretStore};
use bloom_config::{Config, Paths};
use bloom_http::testing::{FakeHttp, Reply};
use bloom_http::{NetworkFailure, Request};
use bloom_models::provider::{ProviderKind, ServerConnection};
use bloom_models::{MediaItem, Secret};
use bloom_rt::{Executor, Timers};
use bloom_services::auth::SignIn;
use bloom_services::{
    Auth, AuthEvent, AuthOptions, DeviceInfo, LibraryEvent, LibraryService, PlaybackEvent, PlaybackService, adapters,
};
use serde_json::Value;
use tempfile::TempDir;
use url::Url;

pub const SILO: &str = "https://silo.example.test";
pub const JELLYFIN: &str = "https://jellyfin.example.test";

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Waits for something another thread does. Panics after five seconds.
#[track_caller]
pub fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[derive(Default)]
pub struct Keyring(Mutex<BTreeMap<(String, String), Secret>>, AtomicUsize, Mutex<Option<Hook>>);

type Hook = Box<dyn FnOnce() + Send>;

impl Keyring {
    /// Takes none of the next `count` changes.
    pub fn refuse(&self, count: usize) {
        self.1.store(count, Ordering::SeqCst);
    }

    pub fn is_empty(&self) -> bool {
        lock(&self.0).is_empty()
    }

    /// Runs `hook` while the next read waits.
    pub fn during_read(&self, hook: impl FnOnce() + Send + 'static) {
        *lock(&self.2) = Some(Box::new(hook));
    }

    fn check(&self) -> Result<(), String> {
        let refused = self.1.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).is_ok();
        if refused { Err("the keyring is locked".into()) } else { Ok(()) }
    }
}

impl SecretStore for Keyring {
    fn set(&self, service: &str, account: &str, secret: &Secret) -> Result<(), String> {
        self.check()?;
        lock(&self.0).insert((service.into(), account.into()), secret.clone());
        Ok(())
    }

    fn get(&self, service: &str, account: &str) -> Result<Option<Secret>, String> {
        let hook = lock(&self.2).take();
        if let Some(hook) = hook {
            hook();
        }
        Ok(lock(&self.0).get(&(service.into(), account.into())).cloned())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        self.check()?;
        lock(&self.0).remove(&(service.into(), account.into()));
        Ok(())
    }

    fn accounts(&self, service: &str) -> Result<Vec<String>, String> {
        Ok(lock(&self.0).keys().filter(|(other, _)| other == service).map(|(_, account)| account.clone()).collect())
    }
}

type Queued = Box<dyn FnOnce() -> Reply + Send>;

/// Answers each request with the next queued reply, whatever it asks for, unless its path has a
/// reply of its own.
#[derive(Clone)]
pub struct Queue {
    pub http: FakeHttp,
    replies: Arc<Mutex<VecDeque<Queued>>>,
    routes: Arc<Mutex<BTreeMap<String, Route>>>,
}

type Route = Arc<dyn Fn() -> Reply + Send + Sync>;

impl Queue {
    pub fn new() -> Self {
        let http = FakeHttp::new();
        let new = Self { http, replies: Arc::default(), routes: Arc::default() };
        let (replies, routes) = (new.replies.clone(), new.routes.clone());
        new.http.handle(move |request| {
            let route = lock(&routes).get(&path_of(request)).cloned();
            if let Some(route) = route {
                return Some(route());
            }
            let queued = lock(&replies).pop_front();
            Some(queued.map_or_else(|| Reply::new(500, "No response queued"), |reply| reply()))
        });
        new
    }

    pub fn reply(&self, status: u16, body: impl Into<Vec<u8>>) -> &Self {
        self.push(answer(status, body))
    }

    pub fn push(&self, reply: Reply) -> &Self {
        self.during(|| (), reply)
    }

    /// Runs `hook` while the request waits for this reply.
    pub fn during(&self, hook: impl FnOnce() + Send + 'static, reply: Reply) -> &Self {
        lock(&self.replies).push_back(Box::new(move || {
            hook();
            reply
        }));
        self
    }

    /// Answers every request for a path, for those that run side by side.
    pub fn route(&self, path: &str, status: u16, body: impl Into<Vec<u8>>) -> &Self {
        let reply = answer(status, body);
        self.route_with(path, move || reply.clone())
    }

    pub fn route_with(&self, path: &str, route: impl Fn() -> Reply + Send + Sync + 'static) -> &Self {
        lock(&self.routes).insert(path.into(), Arc::new(route));
        self
    }

    /// The paths asked for since the first `skip` requests.
    pub fn paths(&self, skip: usize) -> Vec<String> {
        self.requests().iter().skip(skip).map(path_of).collect()
    }

    pub fn left(&self) -> usize {
        lock(&self.replies).len()
    }

    pub fn clear(&self) {
        lock(&self.replies).clear();
    }

    pub fn requests(&self) -> Vec<Request> {
        self.http.requests()
    }

    pub fn count(&self, path: &str) -> usize {
        self.requests().iter().filter(|request| path_of(request) == path).count()
    }

    pub fn last(&self) -> Request {
        self.requests().pop().expect("a request")
    }
}

/// Silo answers errors as problem documents.
pub fn answer(status: u16, body: impl Into<Vec<u8>>) -> Reply {
    let body = body.into();
    let problem = status >= 400 && body.starts_with(br#"{"type":"#);
    let reply = Reply::new(status, body);
    reply.header("Content-Type", if problem { "application/problem+json" } else { "application/json" })
}

pub fn unreachable() -> Reply {
    Reply::fail(NetworkFailure::Unreachable)
}

pub fn problem(status: u16, code: &str) -> String {
    format!(
        r#"{{"type":"https://siloserver.org/docs/api/v2/problems/{code}","title":"{code}","status":{status},"detail":"Detail of {code}","instance":"urn:silo:request:test"}}"#
    )
}

pub fn url_of(request: &Request) -> Url {
    Url::parse(&request.url).expect("a valid URL")
}

pub fn path_of(request: &Request) -> String {
    url_of(request).path().to_owned()
}

pub fn query_of(request: &Request, name: &str) -> Option<String> {
    url_of(request).query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned())
}

pub fn body_of(request: &Request) -> Value {
    serde_json::from_slice(request.body.as_deref().unwrap_or_default()).unwrap_or(Value::Null)
}

pub fn header_of<'a>(request: &'a Request, name: &str) -> &'a str {
    request.headers.get(name).unwrap_or_default()
}

/// The token a request carries, of either provider.
pub fn token_of(request: &Request) -> String {
    let authorization = header_of(request, "Authorization");
    match authorization.strip_prefix("Bearer ") {
        Some(token) => token.to_owned(),
        None => authorization
            .split_once("Token=\"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(token, _)| token.to_owned())
            .unwrap_or_default(),
    }
}

pub struct App {
    pub auth: Auth,
    pub config: Config,
    pub timers: Timers,
    pub keyring: Arc<Keyring>,
    pub http: FakeHttp,
    events: Arc<Mutex<Vec<AuthEvent>>>,
    _dir: TempDir,
}

impl App {
    pub fn new(http: &FakeHttp) -> Self {
        Self::with(http, Executor::inline())
    }

    /// An executor with threads, for tests where work must overlap.
    pub fn threaded(http: &FakeHttp) -> Self {
        Self::with(http, Executor::new("test", 4))
    }

    pub fn with(http: &FakeHttp, executor: Executor) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let timers = Timers::manual();
        let config = Config::open(Paths::under(dir.path()), timers.clone());
        let keyring = Arc::new(Keyring::default());
        let auth = auth(http, &config, &keyring, &timers, executor);
        let events = record(&auth);
        Self { auth, config, timers, keyring, http: http.clone(), events, _dir: dir }
    }

    /// A second start over the same settings and keyring.
    pub fn restart(&mut self) {
        self.auth.flush_credentials(Duration::from_secs(5));
        self.auth = auth(&self.http, &self.config, &self.keyring, &self.timers, Executor::inline());
        self.events = record(&self.auth);
    }

    pub fn events(&self) -> Vec<AuthEvent> {
        lock(&self.events).clone()
    }

    pub fn clear_events(&self) {
        lock(&self.events).clear();
    }

    pub fn count(&self, event: &AuthEvent) -> usize {
        self.events().iter().filter(|seen| *seen == event).count()
    }

    pub fn credentials(&self) -> CredentialStore {
        CredentialStore::new(Some(self.keyring.clone()))
    }

    /// What storage holds once every change is written.
    pub fn stored(&self, connection_id: &str, kind: CredentialKind) -> String {
        assert!(self.auth.flush_credentials(Duration::from_secs(5)));
        let connection = self.config.connection(connection_id).expect("a saved connection");
        self.credentials().read(&connection, kind).unwrap().map(|secret| secret.expose().to_owned()).unwrap_or_default()
    }

    pub fn save(&self, connection: &ServerConnection, access: &str, refresh: &str, active: bool) {
        self.config.upsert_connection(connection.clone(), active).unwrap();
        let store = self.credentials();
        store.write(connection, CredentialKind::AccessToken, &access.into()).unwrap();
        if !refresh.is_empty() {
            store.write(connection, CredentialKind::RefreshToken, &refresh.into()).unwrap();
        }
        if connection.provider_kind == ProviderKind::Silo && !connection.profile_id.is_empty() {
            store.write(connection, CredentialKind::ProfileToken, &"profile-token".into()).unwrap();
        }
    }
}

fn auth(http: &FakeHttp, config: &Config, keyring: &Arc<Keyring>, timers: &Timers, executor: Executor) -> Auth {
    let transports = http.clone();
    Auth::new(AuthOptions {
        config: config.clone(),
        credentials: CredentialStore::new(Some(keyring.clone())),
        adapters: adapters(),
        transports: Arc::new(move || transports.transport()),
        device: DeviceInfo {
            client_version: "1.2.3".into(),
            device_id: config.device_id(),
            name: "Test Device".into(),
            platform: "linux".into(),
        },
        timers: timers.clone(),
        executor,
    })
}

fn record(auth: &Auth) -> Arc<Mutex<Vec<AuthEvent>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    auth.events().subscribe(move |event| lock(&seen).push(event.clone())).forever();
    events
}

pub fn connection(kind: ProviderKind, id: &str, host: &str, account: &str) -> ServerConnection {
    ServerConnection {
        connection_id: id.into(),
        provider_kind: kind,
        base_url: format!("https://{host}"),
        account_id: account.into(),
        profile_id: if kind == ProviderKind::Jellyfin { account.into() } else { "p-1".into() },
        username: account.into(),
        display_name: account.into(),
        credential_reference: ServerConnection::create_credential_reference(id),
        ..ServerConnection::default()
    }
}

pub const SILO_LOGIN: &str =
    r#"{"access_token":"access-1","refresh_token":"refresh-1","expires_in":900,"user":{"id":"42","username":"Alice"}}"#;
pub const ONE_PROFILE: &str =
    r#"{"items":[{"id":"profile-1","name":"Alice","has_pin":false,"is_child":false,"is_primary":true}]}"#;

/// Signed in to Silo with a password, and no recorded requests or events left over.
pub fn silo_app() -> (Queue, App) {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    sign_in_to_silo(&queue, &app);
    (queue, app)
}

pub fn sign_in_to_silo(queue: &Queue, app: &App) {
    queue.reply(200, SILO_LOGIN).reply(200, ONE_PROFILE);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    app.auth.sign_in(SILO, "Alice", &"password".into()).unwrap();
    queue.http.clear_requests();
    app.clear_events();
}

/// Signed in to a Jellyfin server as `user-1` on `connection-jellyfin`.
pub fn jellyfin_app() -> (Queue, App) {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    app.save(
        &connection(ProviderKind::Jellyfin, "connection-jellyfin", "jellyfin.example.test", "user-1"),
        "token-1",
        "",
        true,
    );
    queue.reply(200, r#"{"Id":"user-1","Name":"Alice"}"#);
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
    queue.http.clear_requests();
    app.clear_events();
    (queue, app)
}

/// Signs in to the same Silo server with another account, as `replaceAccount` in the C++ tests.
pub fn replace_silo_account(queue: &Queue, app: &App) {
    let login =
        SILO_LOGIN.replace("access-1", "access-2").replace("refresh-1", "refresh-2").replace("\"42\"", "\"43\"");
    queue.reply(200, login).reply(200, ONE_PROFILE);
    app.auth.sign_in(SILO, "Bob", &"password".into()).unwrap();
}

pub fn ids(items: &[MediaItem]) -> Vec<&str> {
    items.iter().map(MediaItem::item_id).collect()
}

/// A Jellyfin item list.
pub fn jellyfin_items(items: &str, total: usize, start: usize) -> String {
    format!(r#"{{"Items":[{items}],"TotalRecordCount":{total},"StartIndex":{start}}}"#)
}

pub const NOT_FOUND: &str = r#"{"type":"about:blank","title":"Not Found","status":404}"#;

/// What a library service told its listeners.
pub fn library_events(library: &LibraryService) -> Arc<Mutex<Vec<LibraryEvent>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    library.events().subscribe(move |event: &LibraryEvent| lock(&seen).push(event.clone())).forever();
    events
}

/// Keeps an answer back until it is opened.
#[derive(Clone, Default)]
pub struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    pub fn open(&self) {
        *lock(&self.0.0) = true;
        self.0.1.notify_all();
    }

    pub fn pass(&self) {
        let _open = self.0.1.wait_timeout_while(lock(&self.0.0), Duration::from_secs(5), |open| !*open).unwrap();
    }
}

/// A movie with Silo's extended item artwork.
pub fn extended_movie(signature: &str) -> Value {
    let url = |name: &str| format!("https://silo.example.test/api/v2/artwork/{name}.webp?sig={signature}");
    serde_json::json!({
        "content_id": "movie-1", "type": "movie", "title": "Heat",
        "poster_url": url("poster"),
        "backdrop_url": url("backdrop-0"), "backdrop_thumbhash": "backdrop-hash",
        "backdrop_urls": [url("backdrop-0"), url("backdrop-1"), url("backdrop-2")],
        "thumb_url": url("thumb"), "thumb_thumbhash": "thumb-hash",
        "banner_url": url("banner"), "banner_thumbhash": "banner-hash",
        "clearart_url": url("clearart"), "disc_url": url("disc"),
    })
}

/// What a playback service told its listeners.
pub fn playback_events(playback: &PlaybackService) -> Arc<Mutex<Vec<PlaybackEvent>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    playback.events().subscribe(move |event: &PlaybackEvent| lock(&seen).push(event.clone())).forever();
    events
}

pub const SILO_CAPABILITIES: &str = r#"{"state":"available","allowed":true,"installation_id":"installation-1","protocol_versions":[3],"features":["playback_plan_v3","trickplay_v1"],"deliveries":["original_http"]}"#;

/// Silo's answer to a start of `file-1`.
pub fn silo_decision(session: &str) -> Value {
    serde_json::json!({
        "protocol_version": 3, "outcome": "playable", "session_id": session,
        "playback_plan": {
            "protocol_version": 3, "plan_id": "plan:00000001", "plan_attempt_key": "v3:00000001",
            "session_id": session, "delivery": "original_http",
            "effective_media_file_id": "file-1", "requested_media_file_id": "file-1",
            "stream": {
                "url": format!("/api/v2/stream/{session}?st=opaque%2Bvalue"),
                "protocol": "http_progressive", "header_refresh": "none", "headers": {},
            },
            "timeline": { "timeline_offset_seconds": 0, "can_seek_anywhere": true, "player_start_seconds": 0 },
            "subtitle": { "mode": "off", "inventory": [] },
        },
    })
}
