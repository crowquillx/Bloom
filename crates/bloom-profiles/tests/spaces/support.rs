//! Servers without a network, an in-memory keyring, and everything built on them, as in
//! `tests/WorkspaceRoutingTest.cpp`.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bloom_config::security::{CredentialKind, CredentialStore, SecretStore};
use bloom_config::{Config, Paths};
use bloom_http::Request;
use bloom_http::testing::{FakeHttp, Reply};
use bloom_models::provider::{ProviderKind, ServerConnection};
use bloom_models::{MediaItem, Secret};
use bloom_profiles::{MergedCatalog, Repository, SourceState, SpaceMode, Workspace, WorkspaceEvent};
use bloom_rt::{Executor, Notifier, Timers};
use bloom_services::auth::SignIn;
use bloom_services::{Auth, AuthEvent, AuthOptions, DeviceInfo, LibraryService, adapters};
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Waits for something another thread does.
#[track_caller]
pub fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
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
        let (open, wait) = self.0.1.wait_timeout_while(lock(&self.0.0), Duration::from_secs(5), |open| !*open).unwrap();
        drop(open);
        assert!(!wait.timed_out(), "nobody opened the gate");
    }
}

#[derive(Default)]
pub struct Keyring(Mutex<BTreeMap<(String, String), Secret>>);

impl SecretStore for Keyring {
    fn set(&self, service: &str, account: &str, secret: &Secret) -> Result<(), String> {
        lock(&self.0).insert((service.into(), account.into()), secret.clone());
        Ok(())
    }

    fn get(&self, service: &str, account: &str) -> Result<Option<Secret>, String> {
        Ok(lock(&self.0).get(&(service.into(), account.into())).cloned())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        lock(&self.0).remove(&(service.into(), account.into()));
        Ok(())
    }

    fn accounts(&self, service: &str) -> Result<Vec<String>, String> {
        Ok(lock(&self.0).keys().filter(|(other, _)| other == service).map(|(_, account)| account.clone()).collect())
    }
}

/// What a server holds for one account.
#[derive(Clone, Default)]
pub struct Account {
    pub user_id: String,
    pub host: String,
    pub offline: bool,
    pub views: Vec<Value>,
    /// Titles by library. A search without a library sees them all.
    pub items: BTreeMap<String, Vec<Value>>,
    /// Libraries whose lists fail from this index on.
    pub broken: BTreeMap<String, usize>,
    pub next_up: Vec<Value>,
    pub resume: Vec<Value>,
    pub resume_status: Option<u16>,
    pub people: Vec<Value>,
    pub search_capabilities: Option<(u16, String)>,
    /// More than one household profile to choose from.
    pub household: bool,
}

#[derive(Clone, Debug)]
pub struct Sent {
    pub host: String,
    pub path: String,
    pub token: String,
    pub query: BTreeMap<String, String>,
}

impl Sent {
    pub fn query(&self, name: &str) -> &str {
        self.query.get(name).map_or("", String::as_str)
    }
}

type Hook = Arc<dyn Fn(&Sent) -> Option<Reply> + Send + Sync>;

/// Answers a request only when it carries the credentials of its own account and server.
#[derive(Clone)]
pub struct Servers {
    pub http: FakeHttp,
    accounts: Arc<Mutex<BTreeMap<String, Account>>>,
    hook: Arc<Mutex<Option<Hook>>>,
}

impl Servers {
    fn new() -> Self {
        let servers = Self { http: FakeHttp::new(), accounts: Arc::default(), hook: Arc::default() };
        let (accounts, hook) = (servers.accounts.clone(), servers.hook.clone());
        servers.http.handle(move |request| {
            let sent = describe(request);
            let hook = lock(&hook).clone();
            Some(hook.and_then(|hook| hook(&sent)).unwrap_or_else(|| respond(&accounts, &sent)))
        });
        servers
    }

    pub fn account(&self, token: &str, change: impl FnOnce(&mut Account)) {
        change(lock(&self.accounts).get_mut(token).expect("an account"));
    }

    pub fn knows(&self, token: &str) -> bool {
        lock(&self.accounts).contains_key(token)
    }

    /// Runs before each answer, and may give another one.
    pub fn hook(&self, hook: impl Fn(&Sent) -> Option<Reply> + Send + Sync + 'static) {
        *lock(&self.hook) = Some(Arc::new(hook));
    }

    pub fn requests(&self) -> Vec<Sent> {
        self.http.requests().iter().map(describe).collect()
    }

    pub fn to(&self, path: &str) -> Vec<Sent> {
        self.requests().into_iter().filter(|request| request.path == path).collect()
    }

    pub fn clear(&self) {
        self.http.clear_requests();
    }

    pub fn logouts(&self) -> Vec<Sent> {
        self.requests().into_iter().filter(is_logout).collect()
    }
}

fn is_logout(request: &Sent) -> bool {
    matches!(request.path.as_str(), "/Sessions/Logout" | "/api/v2/auth/logout")
}

fn describe(request: &Request) -> Sent {
    let url = Url::parse(&request.url).expect("a valid URL");
    let authorization = request.headers.get("Authorization").unwrap_or_default();
    let jellyfin = || authorization.split_once("Token=\"")?.1.split_once('"').map(|(token, _)| token);
    Sent {
        host: url.host_str().unwrap_or_default().to_owned(),
        path: url.path().to_owned(),
        token: authorization.strip_prefix("Bearer ").or_else(jellyfin).unwrap_or_default().to_owned(),
        query: url.query_pairs().into_owned().collect(),
    }
}

fn items(items: &[Value]) -> Reply {
    Reply::json(200, json!({"Items": items, "TotalRecordCount": items.len(), "StartIndex": 0}).to_string())
}

fn respond(accounts: &Mutex<BTreeMap<String, Account>>, request: &Sent) -> Reply {
    let found = lock(accounts).get(&request.token).cloned();
    let Some(account) = found.filter(|account| account.host == request.host) else { return Reply::json(401, "") };
    if account.offline {
        return Reply::json(503, "");
    }
    if is_logout(request) {
        lock(accounts).remove(&request.token);
        return Reply::json(204, "");
    }
    let user = &account.user_id;
    match request.path.as_str() {
        "/UserViews" => items(&account.views),
        "/Items" => list(&account, request),
        "/Shows/NextUp" => items(&account.next_up),
        "/UserItems/Resume" => match account.resume_status {
            Some(status) => Reply::json(status, ""),
            None => items(&account.resume),
        },
        "/Persons" => items(&account.people),
        "/api/v2/account/me" => {
            let me =
                json!({"id": user, "username": user, "role": "user", "permissions": [], "download_allowed": false});
            Reply::json(200, me.to_string())
        }
        "/api/v2/profiles" => {
            let profile = |id: &str| json!({"id": id, "name": id, "has_pin": false, "is_child": false, "is_primary": id == "p-1"});
            let ids: &[&str] = if account.household { &["p-1", "p-2"] } else { &["p-1"] };
            let profiles: Vec<Value> = ids.iter().map(|id| profile(id)).collect();
            Reply::json(200, json!({ "items": profiles }).to_string())
        }
        "/api/v2/user/libraries" => {
            let library = |view: &Value| json!({"id": view["Id"], "name": view["Name"], "type": "movies"});
            Reply::json(200, Value::Array(account.views.iter().map(library).collect()).to_string())
        }
        "/api/v2/catalog/search/capabilities" => match account.search_capabilities {
            Some((status, body)) => Reply::json(status, body),
            None => Reply::json(404, ""),
        },
        "/api/v2/catalog/people" => Reply::json(200, json!({ "items": account.people }).to_string()),
        path if path == format!("/Users/{user}") => Reply::json(200, json!({"Id": user, "Name": user}).to_string()),
        _ => Reply::json(404, ""),
    }
}

/// A search, or a page of a library.
fn list(account: &Account, request: &Sent) -> Reply {
    let library = request.query("ParentId");
    if !request.query("SearchTerm").is_empty() {
        let found = account.items.iter().filter(|(id, _)| library.is_empty() || *id == library);
        return items(&found.flat_map(|(_, items)| items.clone()).collect::<Vec<_>>());
    }
    let number = |name: &str| request.query(name).parse::<usize>().unwrap_or(0);
    let (start, limit) = (number("StartIndex"), number("Limit"));
    if account.broken.get(library).is_some_and(|from| start >= *from) {
        return Reply::json(500, "");
    }
    let all = account.items.get(library).cloned().unwrap_or_default();
    let page: Vec<&Value> = all.iter().skip(start).take(limit).collect();
    Reply::json(200, json!({"Items": page, "TotalRecordCount": all.len(), "StartIndex": start}).to_string())
}

pub fn view(id: &str, name: &str) -> Value {
    json!({"Id": id, "Name": name, "Type": "CollectionFolder", "CollectionType": "movies"})
}

pub fn movie(id: &str, name: &str) -> Value {
    json!({"Id": id, "Name": name, "SortName": name, "Type": "Movie"})
}

pub fn series(id: &str, name: &str) -> Value {
    json!({"Id": id, "Name": name, "SortName": name, "Type": "Series"})
}

/// A card with its watch state.
pub fn playable(id: &str, kind: &str, position: i64, played: &str) -> Value {
    let mut item = json!({"Id": id, "Name": id, "Type": kind, "UserData": {"PlaybackPositionTicks": position}});
    if !played.is_empty() {
        item["UserData"]["LastPlayedDate"] = played.into();
    }
    item
}

pub fn connection(kind: ProviderKind, id: &str, host: &str, user: &str) -> ServerConnection {
    ServerConnection {
        connection_id: id.into(),
        provider_kind: kind,
        base_url: format!("https://{host}"),
        server_name: host.into(),
        account_id: user.into(),
        profile_id: if kind == ProviderKind::Jellyfin { user.into() } else { String::new() },
        username: user.into(),
        display_name: user.into(),
        credential_reference: ServerConnection::create_credential_reference(id),
        ..ServerConnection::default()
    }
}

/// `connection/item`, in order.
pub fn refs(items: &[MediaItem]) -> Vec<String> {
    items.iter().map(|item| format!("{}/{}", item.media.connection_id, item.item_id())).collect()
}

pub struct App {
    pub servers: Servers,
    pub config: Config,
    pub auth: Auth,
    pub spaces: Repository,
    pub library: LibraryService,
    pub workspace: Workspace,
    pub catalog: MergedCatalog,
    pub timers: Timers,
    keyring: Arc<Keyring>,
    pub events: Arc<Mutex<Vec<WorkspaceEvent>>>,
    pub auth_events: Arc<Mutex<Vec<AuthEvent>>>,
    _dir: TempDir,
}

/// Two users on one server and two more servers. Alice is signed in, in a space of her own.
pub fn app() -> App {
    let mut app = started(&[]);
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
    assert_eq!(app.live(), "alice");
    app.servers.clear();
    app.clear_events();
    app
}

/// Signed out, with these spaces in the settings.
pub fn started(spaces: &[(&str, &[&str])]) -> App {
    let dir = tempfile::tempdir().unwrap();
    let timers = Timers::manual();
    let config = Config::open(Paths::under(dir.path()), timers.clone());
    let servers = Servers::new();
    let keyring = Arc::<Keyring>::default();
    let store = CredentialStore::new(Some(keyring.clone()));
    let accounts = [
        ("alice", "media.test", vec![view("lib-movies", "Movies")]),
        ("bob", "media.test", vec![view("lib-movies", "Movies")]),
        ("carol", "other.test", vec![view("lib-shows", "Shows")]),
        ("dave", "third.test", vec![]),
    ];
    for (id, host, views) in accounts {
        let user_id = format!("u-{id}");
        let saved = connection(ProviderKind::Jellyfin, id, host, &user_id);
        config.upsert_connection(saved.clone(), id == "alice").unwrap();
        let token = format!("token-{id}");
        store.write(&saved, CredentialKind::AccessToken, &token.as_str().into()).unwrap();
        lock(&servers.accounts).insert(token, Account { user_id, host: host.into(), views, ..Account::default() });
    }
    let repository = Repository::new(config.clone());
    for (name, connections) in spaces {
        repository.create(name, SpaceMode::Merged, connections).unwrap();
    }
    drop(repository);
    build(dir, timers, config, servers, keyring)
}

fn build(dir: TempDir, timers: Timers, config: Config, servers: Servers, keyring: Arc<Keyring>) -> App {
    let transports = servers.http.clone();
    let auth = Auth::new(AuthOptions {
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
        executor: Executor::inline(),
    });
    let spaces = Repository::new(config.clone());
    let workspace = Workspace::new(auth.clone(), spaces.clone(), Executor::inline(), Notifier::new());
    let library = LibraryService::new(auth.clone());
    let sources = Executor::new("sources", 16);
    let catalog = MergedCatalog::new(auth.clone(), library.clone(), spaces.clone(), sources, Notifier::new());
    let events = Arc::<Mutex<Vec<_>>>::default();
    let seen = events.clone();
    workspace.events().subscribe(move |event| lock(&seen).push(event.clone())).forever();
    let auth_events = Arc::<Mutex<Vec<_>>>::default();
    let seen = auth_events.clone();
    auth.events().subscribe(move |event| lock(&seen).push(event.clone())).forever();
    App { servers, config, auth, spaces, library, workspace, catalog, timers, keyring, events, auth_events, _dir: dir }
}

impl App {
    /// The app closed and started again. Nothing is signed in yet.
    pub fn restart(self) -> Self {
        assert!(self.auth.flush_credentials(Duration::from_secs(5)));
        let Self { servers, config, timers, keyring, _dir: dir, .. } = self;
        build(dir, timers, config, servers, keyring)
    }

    /// The signed-in connection.
    pub fn live(&self) -> String {
        self.auth.active().map(|session| session.id().to_owned()).unwrap_or_default()
    }

    pub fn clear_events(&mut self) {
        lock(&self.events).clear();
        lock(&self.auth_events).clear();
    }

    pub fn signed_out(&self) -> usize {
        lock(&self.auth_events).iter().filter(|event| **event == AuthEvent::SignedOut).count()
    }

    /// How often a switch finished.
    pub fn switched(&self) -> usize {
        lock(&self.events).iter().filter(|event| matches!(event, WorkspaceEvent::Switched { .. })).count()
    }

    pub fn failures(&self) -> usize {
        lock(&self.events).iter().filter(|event| matches!(event, WorkspaceEvent::SwitchFailed(_))).count()
    }

    pub fn token(&self, connection: &ServerConnection) -> String {
        assert!(self.auth.flush_credentials(Duration::from_secs(5)));
        let store = CredentialStore::new(Some(self.keyring.clone()));
        let token = store.read(connection, CredentialKind::AccessToken).unwrap();
        token.map(|token| token.expose().to_owned()).unwrap_or_default()
    }

    pub fn token_of(&self, connection_id: &str) -> String {
        self.token(&self.config.connection(connection_id).expect("a saved connection"))
    }

    pub fn member_id(&self, space_id: &str, connection_id: &str) -> String {
        self.spaces.space(space_id).unwrap().member_of(connection_id).expect("a member").id.clone()
    }

    /// Alice, Bob and Carol together, selected.
    pub fn household(&self) -> String {
        self.merged("Household", &["alice", "bob", "carol"])
    }

    pub fn merged(&self, name: &str, connections: &[&str]) -> String {
        let id = self.spaces.create(name, SpaceMode::Merged, connections).unwrap();
        assert_eq!(self.workspace.switch(&id), Ok(SignIn::Done));
        id
    }

    /// A saved Silo account with a sign-in.
    pub fn add_erin(&self) {
        let erin = connection(ProviderKind::Silo, "erin", "silo.test", "u-erin");
        self.config.upsert_connection(erin.clone(), false).unwrap();
        let store = CredentialStore::new(Some(self.keyring.clone()));
        store.write(&erin, CredentialKind::AccessToken, &"erin-a1".into()).unwrap();
        store.write(&erin, CredentialKind::RefreshToken, &"erin-r1".into()).unwrap();
        let account = Account {
            user_id: "u-erin".into(),
            host: "silo.test".into(),
            views: vec![view("s1", "Shows")],
            ..Account::default()
        };
        lock(&self.servers.accounts).insert("erin-a1".into(), account);
    }

    pub fn source_state(&self, connection_id: &str) -> SourceState {
        let sources = self.catalog.sources().get();
        sources.into_iter().find(|source| source.connection_id == connection_id).expect("a source").state
    }
}
