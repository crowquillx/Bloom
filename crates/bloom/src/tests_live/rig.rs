//! Bloom with everything it talks to made up: servers that answer when the test lets them, a
//! keyring in memory and an mpv that only remembers. The rest is what the app runs.

use crate::app::{Bloom, Page};
use crate::id::Id;
use crate::library::Title;
use crate::live::{self, Live, World};
use crate::tests::{TV, focus, press};
use crate::{App, fresh, scratch_config, spec};
use bloom_config::config::LayoutMode;
use bloom_config::security::{CredentialKind, CredentialStore, SecretStore};
use bloom_http::Request;
use bloom_http::testing::{FakeHttp, Reply};
use bloom_models::Secret;
use bloom_models::provider::{ProviderKind, ServerConnection};
use bloom_mpv::{BackendEvent, Launch, MpvRuntimeInfo, PlayerBackend};
use bloom_rt::{Signal, Timers};
use rune::{Env, Key, Runtime};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use url::Url;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> { mutex.lock().unwrap_or_else(PoisonError::into_inner) }

const PATIENCE: Duration = Duration::from_secs(10);

// The servers

/// Keeps back the answers to some requests. They go on in the order the test releases them, or
/// when this is dropped.
pub struct Held(Arc<Gate>);

struct Gate { words: Vec<String>, open: Mutex<bool>, opened: Condvar, waiting: AtomicUsize, came: AtomicUsize }

impl Held {
    pub fn release(&self) { *lock(&self.0.open) = true; self.0.opened.notify_all(); }
    /// How many requests were kept back so far.
    pub fn came(&self) -> usize { self.0.came.load(Ordering::Acquire) }
}

impl Drop for Held { fn drop(&mut self) { self.release(); } }

impl Gate {
    fn pass(&self) {
        self.came.fetch_add(1, Ordering::AcqRel);
        self.waiting.fetch_add(1, Ordering::AcqRel);
        drop(self.opened.wait_timeout_while(lock(&self.open), PATIENCE, |open| !*open));
        self.waiting.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Default)]
struct State {
    gates: Vec<Arc<Gate>>,
    /// Requests that fail, and what they answer.
    broken: Vec<(Vec<String>, u16)>,
    favorites: BTreeSet<String>,
    /// Home's cards and the history of the Silo account.
    dismissed: BTreeSet<String>,
    removed: BTreeSet<String>,
    /// The Silo account's only profile has a PIN.
    has_pin: bool,
    /// The Silo account's lists come in parts, some of which hold nothing that Bloom shows.
    in_parts: bool,
}

/// Two accounts of a Jellyfin server, "alice" and "bob", and "erin" on a Silo server.
#[derive(Clone)]
pub struct Servers { http: FakeHttp, state: Arc<Mutex<State>> }

/// "GET /Items?ParentId=films", by which tests name a request. Every word has to be in it.
fn line(request: &Request) -> String {
    let url = Url::parse(&request.url).expect("a valid URL");
    let query: Vec<String> = url.query_pairs().map(|(name, value)| format!("{name}={value}")).collect();
    format!("{} {}?{}&", request.method.as_str(), url.path(), query.join("&"))
}

fn words(of: &str) -> Vec<String> { of.split(' ').map(str::to_owned).collect() }
fn is(line: &str, words: &[String]) -> bool { words.iter().all(|word| line.contains(word.as_str())) }

impl Servers {
    fn new() -> Self {
        let servers = Self { http: FakeHttp::new(), state: Arc::default() };
        let state = servers.state.clone();
        servers.http.handle(move |request| {
            let line = line(request);
            // Bound first, so that nobody waits with the lock.
            let gate = lock(&state).gates.iter().find(|gate| !*lock(&gate.open) && is(&line, &gate.words)).cloned();
            if let Some(gate) = gate { gate.pass(); }
            let mut state = lock(&state);
            if let Some((_, status)) = state.broken.iter().find(|(words, _)| is(&line, words)) { return Some(Reply::json(*status, r#"{"type":"about:blank","title":"Refused"}"#)); }
            Some(respond(&mut state, request))
        });
        servers
    }

    /// Keeps back what matches all of these words until [`Held::release`].
    pub fn hold(&self, of: &str) -> Held {
        let gate = Arc::new(Gate { words: words(of), open: Mutex::default(), opened: Condvar::new(), waiting: AtomicUsize::new(0), came: AtomicUsize::new(0) });
        lock(&self.state).gates.push(gate.clone());
        Held(gate)
    }

    pub fn fail(&self, of: &str, status: u16) { lock(&self.state).broken.push((words(of), status)); }
    /// Nothing fails any more.
    pub fn ask_for_a_pin(&self) { lock(&self.state).has_pin = true; }
    pub fn answer_in_parts(&self) { lock(&self.state).in_parts = true; }
    pub fn recover(&self) { lock(&self.state).broken.clear(); }

    /// The requests that match all of these words, in order.
    pub fn asked(&self, of: &str) -> Vec<String> { let words = words(of); self.http.requests().iter().map(line).filter(|line| is(line, &words)).collect() }

    fn waiting(&self) -> usize { lock(&self.state).gates.iter().map(|gate| gate.waiting.load(Ordering::Acquire)).sum() }

    pub fn likes(&self, id: &str) -> bool { lock(&self.state).favorites.contains(id) }
}

fn list(items: Vec<Value>, start: usize, limit: usize) -> Reply {
    let total = items.len();
    let page: Vec<Value> = items.into_iter().skip(start).take(limit).collect();
    Reply::json(200, json!({ "Items": page, "TotalRecordCount": total, "StartIndex": start }).to_string())
}

const HOUR: i64 = 36_000_000_000;

fn item(kind: &str, id: &str, name: &str, more: Value) -> Value {
    let mut item = json!({ "Id": id, "Name": name, "SortName": name, "Type": kind, "RunTimeTicks": HOUR, "UserData": { "PlaybackPositionTicks": 0, "Played": false, "IsFavorite": false } });
    for (key, value) in more.as_object().into_iter().flatten() { item[key] = value.clone(); }
    item
}

/// Films of a library: "Film 007" is `films-007`. A library of another account has others.
fn films(library: &str, count: usize) -> Vec<Value> { (0..count).map(|at| item("Movie", &format!("{library}-{at:03}"), &format!("Film {at:03}"), json!({}))).collect() }

/// What of a library was watched, the newest first. The films and the extras took turns, except
/// that the last twenty of the films are older than all else.
fn watched(library: &str) -> Vec<Value> {
    let (count, offset) = match library { "films" => (70, 0), "extras" => (50, 1), _ => return Vec::new() };
    (0..count).map(|at| {
        let minutes = 1000 - (at * 2 + offset);
        item("Movie", &format!("{library}-{at:03}"), &format!("Film {at:03}"), json!({ "UserData": { "Played": true, "LastPlayedDate": format!("2026-10-30T{:02}:{:02}:00.0000000Z", minutes / 60, minutes % 60) } }))
    }).collect()
}

/// The show "Harbor" is `show-0`, with two seasons of three episodes.
fn shows() -> Vec<Value> { ["Harbor", "Lantern", "Quarry"].iter().enumerate().map(|(at, name)| item("Series", &format!("show-{at}"), name, json!({ "UserData": { "UnplayedItemCount": 6 } }))).collect() }

fn season(show: &str, at: i64) -> Value { item("Season", &format!("{show}-s{at}"), &format!("Season {at}"), json!({ "SeriesId": show, "IndexNumber": at, "UserData": { "UnplayedItemCount": 3 } })) }

fn episode(show: &str, season: i64, at: i64) -> Value {
    item("Episode", &format!("{show}-s{season}e{at}"), &format!("Part {at}"), json!({ "SeriesId": show, "SeriesName": show, "SeasonId": format!("{show}-s{season}"), "ParentIndexNumber": season, "IndexNumber": at }))
}

fn respond(state: &mut State, request: &Request) -> Reply {
    let url = Url::parse(&request.url).expect("a valid URL");
    let query: BTreeMap<String, String> = url.query_pairs().map(|(name, value)| (name.to_ascii_lowercase(), value.into_owned())).collect();
    let authorization = request.headers.get("Authorization").unwrap_or_default().to_owned();
    if url.host_str() == Some("silo.test") { return silo(state, request, url.path()); }
    let Some(user) = ["alice", "bob"].into_iter().find(|name| authorization.contains(&format!("token-{name}"))) else {
        return match url.path() {
            "/System/Info/Public" => Reply::json(200, json!({ "Id": "server-1", "ServerName": "Media", "Version": "10.11.0", "ProductName": "Jellyfin Server", "StartupWizardCompleted": true }).to_string()),
            "/QuickConnect/Enabled" => Reply::json(200, "false"),
            "/Users/AuthenticateByName" => Reply::json(200, json!({ "AccessToken": "token-alice", "ServerId": "server-1", "User": { "Id": "u-alice", "Name": "alice", "Policy": {} } }).to_string()),
            _ => Reply::json(401, "{}"),
        };
    };
    let ask = |name: &str| query.get(name).map_or("", String::as_str);
    let number = |name: &str, or: usize| ask(name).parse().unwrap_or(or);
    let page = |items: Vec<Value>| list(items, number("startindex", 0), number("limit", usize::MAX));
    let path = url.path();
    if let Some(id) = path.strip_prefix("/UserFavoriteItems/") {
        if request.method.as_str() == "DELETE" { state.favorites.remove(id); } else { state.favorites.insert(id.to_owned()); }
        return Reply::json(200, "{}");
    }
    if request.method.as_str() != "GET" { return Reply::json(204, ""); }
    let films_of = |library: &str| {
        let mut films = if user == "alice" { films(library, 250) } else { films("bobs", 30) };
        for film in films.iter_mut().filter(|film| film["Id"].as_str().is_some_and(|id| state.favorites.contains(id))) { film["UserData"]["IsFavorite"] = true.into(); }
        films
    };
    let mut known = films_of("films");
    known.extend(films_of("extras"));
    known.extend(shows());
    for show in ["show-0", "show-1", "show-2"] { for at in 1..3 { known.push(season(show, at)); known.extend((1..4).map(|part| episode(show, at, part))); } }
    let of = |id: &str| known.iter().find(|item| item["Id"] == id).cloned();
    match path {
        "/UserViews" => {
            let view = |id: &str, name: &str, kind: &str| json!({ "Id": id, "Name": name, "Type": "CollectionFolder", "CollectionType": kind });
            page(if user == "alice" { vec![view("films", "Films", "movies"), view("extras", "Extras", "movies"), view("shows", "Shows", "tvshows")] } else { vec![view("bobs", "Bob's films", "movies")] })
        }
        "/Shows/NextUp" => page(if user == "alice" { vec![episode("show-0", 1, 2)] } else { Vec::new() }),
        "/Items/Latest" => Reply::json(200, Value::from(if ask("parentid") == "shows" { shows() } else { films_of(ask("parentid")).into_iter().take(12).collect() }).to_string()),
        "/Items" if !ask("ids").is_empty() => page(ask("ids").split(',').filter_map(of).collect()),
        "/Items" if ask("isplayed") == "true" => page(watched(ask("parentid"))),
        "/Items" if ask("parentid").starts_with("show-") => {
            let parent = ask("parentid");
            let (show, wants) = (&parent[..6], ask("includeitemtypes"));
            page(known.iter().filter(|item| item["SeriesId"] == show && item["Type"] == wants && (parent == show || item["SeasonId"] == parent)).cloned().collect())
        }
        "/Items" if ask("parentid") == "shows" => page(shows()),
        "/Items" if matches!(ask("parentid"), "films" | "extras" | "bobs") && !ask("includeitemtypes").contains("BoxSet") => page(films_of(ask("parentid"))),
        path if path == format!("/Users/u-{user}") || path == "/Users/Me" => Reply::json(200, json!({ "Id": format!("u-{user}"), "Name": user, "Policy": {} }).to_string()),
        path if path.strip_prefix("/Items/").is_some_and(|id| of(id).is_some()) => Reply::json(200, of(&path[7..]).unwrap_or_default().to_string()),
        "/Items/films-000/SpecialFeatures" => Reply::json(200, json!([item("Video", "scene", "A scene", json!({ "ExtraType": "Scene" }))]).to_string()),
        path if path.ends_with("/Seasons") => page(known.iter().filter(|item| item["Type"] == "Season" && item["SeriesId"] == path[7..13]).cloned().collect()),
        path if path.ends_with("/Episodes") => page(known.iter().filter(|item| item["Type"] == "Episode" && item["SeriesId"] == path[7..13] && (ask("seasonid").is_empty() || item["SeasonId"] == ask("seasonid"))).cloned().collect()),
        path if path.ends_with("/Images/Primary") => Reply::json(404, ""),
        _ => page(Vec::new()),
    }
}

/// Three films that are half watched, a history of four, and a library with a shelf that has more.
fn silo(state: &mut State, request: &Request, path: &str) -> Reply {
    let film = |id: &str| json!({ "content_id": id, "type": "movie", "title": id, "genres": [], "keywords": [], "status": "matched" });
    let answer = |value: Value| Reply::json(200, value.to_string());
    if let Some(card) = path.strip_prefix("/api/v2/home/dismissals/continue_watching/") {
        if request.method.as_str() == "PUT" { state.dismissed.insert(card.to_owned()); } else { state.dismissed.remove(card); }
        return Reply::json(204, "");
    }
    let shelf = |all: bool| { let items: Vec<Value> = (0..if all { 30 } else { 20 }).map(|at| film(&format!("crime-{at:02}"))).collect(); json!({ "id": "crime", "section_type": "genre", "title": "Crime", "featured": false, "item_limit": 20, "total_count": 30, "is_custom": false, "customized": false, "items": items }) };
    let url = Url::parse(&request.url).expect("a valid URL");
    let cursor = url.query_pairs().find(|(name, _)| name == "cursor").map(|(_, value)| value.into_owned()).unwrap_or_default();
    let part = |items: Vec<Value>, next: &str| answer(json!({ "items": items, "page": { "has_more": !next.is_empty(), "next_cursor": next } }));
    match path {
        "/api/v2/history" if state.in_parts => {
            let seen = |kind: &str, id: &str| { let mut card = film(id); (card["type"], card["watch"]) = (kind.into(), json!({ "media_item_id": id, "watched_at": "2026-10-30T19:00:00.000Z", "duration_seconds": 6000, "completed": true })); card };
            match cursor.as_str() { "" => part(vec![seen("audiobook", "read")], "b"), "b" => part(vec![seen("movie", "one")], "c"), _ => part(vec![seen("movie", "two")], "") }
        }
        "/api/v2/recommendations/taste-seed/items" if state.in_parts => {
            let picks = |from: usize| (from..from + 6).map(|at| film(&format!("pick-{at}"))).collect();
            if cursor.is_empty() { part(picks(0), "b") } else { part(picks(6), "") }
        }
        "/api/v2/auth/login" => answer(json!({ "access_token": "token-erin", "refresh_token": "refresh", "expires_in": 900, "user": { "id": "u-erin", "username": "erin" } })),
        "/api/v2/account/me" => answer(json!({ "id": "u-erin", "username": "erin", "role": "user", "permissions": [], "download_allowed": false })),
        "/api/v2/profiles" => answer(json!({ "items": [{ "id": "p-1", "name": "Erin", "has_pin": state.has_pin, "is_child": false, "is_primary": true }] })),
        "/api/v2/user/libraries" => answer(json!([{ "id": "vault", "name": "Vault", "type": "movies" }])),
        "/api/v2/home/capabilities" => answer(json!({ "revision": "r1", "state": "available", "allowed": true, "section_item_limit_max": 20 })),
        "/api/v2/home/sections" => {
            let items: Vec<Value> = ["alpha", "bravo", "charlie"].into_iter().filter(|id| !state.dismissed.contains(*id)).map(|id| {
                let mut card = film(id);
                (card["progress_updated_at"], card["runtime"]) = ("2026-10-30T19:00:00.000Z".into(), 100.into());
                card["user_state"] = json!({ "played": false, "is_favorite": false, "position_seconds": 600.0, "duration_seconds": 6000.0 });
                card
            }).collect();
            answer(json!({ "sections": [{ "id": "go-on", "section_type": "continue_watching", "title": "Continue Watching", "items": items }] }))
        }
        "/api/v2/library/vault/sections" => answer(json!({ "sections": [shelf(false)] })),
        "/api/v2/library/vault/sections/crime/items" => answer(shelf(true)),
        "/api/v2/history" => {
            let items: Vec<Value> = ["one", "two", "three", "four"].into_iter().filter(|id| !state.removed.contains(*id)).map(|id| { let mut card = film(id); card["watch"] = json!({ "media_item_id": id, "watched_at": "2026-10-30T19:00:00.000Z", "duration_seconds": 6000, "completed": true }); card }).collect();
            answer(json!({ "items": items, "page": { "has_more": false, "next_cursor": "" } }))
        }
        "/api/v2/history/remove" => {
            let sent: Value = request.body.as_ref().and_then(|body| serde_json::from_slice(body).ok()).unwrap_or_default();
            state.removed.extend(sent["targets"][0]["content_id"].as_str().map(str::to_owned));
            Reply::json(204, "")
        }
        "/api/v2/recommendations/taste-seed/items" => answer(json!({ "items": (0..6).map(|at| film(&format!("pick-{at}"))).collect::<Vec<_>>(), "page": { "has_more": false, "next_cursor": "" } })),
        "/api/v2/recommendations/taste-seed" => answer(json!({ "added": 3 })),
        "/api/v2/favorites" => answer(json!({ "items": [], "page": { "has_more": false, "next_cursor": "" } })),
        "/api/v2/catalog" | "/api/v2/catalog/query" => answer(json!({ "items": (0..30).map(|at| film(&format!("crime-{at:02}"))).collect::<Vec<_>>(), "total": 30, "page": { "has_more": false, "next_cursor": "" } })),
        _ => Reply::json(404, r#"{"type":"about:blank","title":"Not Found","status":404}"#),
    }
}

// The computer

#[derive(Default)]
struct Keyring(Mutex<BTreeMap<(String, String), Secret>>);

impl SecretStore for Keyring {
    fn set(&self, service: &str, account: &str, secret: &Secret) -> Result<(), String> { lock(&self.0).insert((service.into(), account.into()), secret.clone()); Ok(()) }
    fn get(&self, service: &str, account: &str) -> Result<Option<Secret>, String> { Ok(lock(&self.0).get(&(service.into(), account.into())).cloned()) }
    fn delete(&self, service: &str, account: &str) -> Result<(), String> { lock(&self.0).remove(&(service.into(), account.into())); Ok(()) }
    fn accounts(&self, service: &str) -> Result<Vec<String>, String> { Ok(lock(&self.0).keys().filter(|(of, _)| of == service).map(|(_, account)| account.clone()).collect()) }
}

/// Plays nothing and says that it does.
#[derive(Default)]
pub struct Mpv { events: Signal<BackendEvent>, running: AtomicBool}

impl PlayerBackend for Mpv {
    fn name(&self) -> &'static str { "external-mpv-ipc" }
    fn events(&self) -> &Signal<BackendEvent> { &self.events }
    fn start(&self, _: Launch) { self.running.store(true, Ordering::Release); self.events.emit(BackendEvent::Running(true)); }
    fn append(&self, _: &[String]) {}
    fn stop(&self) { if self.running.swap(false, Ordering::AcqRel) { self.events.emit(BackendEvent::Running(false)); } }
    fn is_running(&self) -> bool { self.running.load(Ordering::Acquire) }
    fn send(&self, _: Vec<Value>) {}
    fn request_audio_diagnostics(&self, _: u64) {}
    fn refresh_audio_devices(&self) {}
    fn prepare_runtime(&self, _: &str) {}
    fn runtime_info(&self) -> MpvRuntimeInfo { MpvRuntimeInfo::default() }
}

// Together

pub struct Rig { pub rt: Runtime<Bloom>, pub servers: Servers, players: Arc<Mutex<Vec<Arc<Mpv>>>>, dir: PathBuf }

impl Drop for Rig { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

fn connection(kind: ProviderKind, id: &str, host: &str) -> ServerConnection {
    let user = format!("u-{id}");
    ServerConnection {
        connection_id: id.into(), provider_kind: kind, base_url: format!("https://{host}"), server_name: host.into(), account_id: user.clone(), profile_id: if kind == ProviderKind::Jellyfin { user } else { "p-1".into() },
        username: id.into(), display_name: id.into(), credential_reference: ServerConnection::create_credential_reference(id), ..ServerConnection::default()
    }
}

/// Bloom on a TV with this account signed in, or on its first page of setup without one.
pub fn start(account: &str) -> Rig { let mut rig = opening(account, |_| {}); rig.quiet(); rig }

/// The same before anything was answered. `before` sees the servers first.
pub fn opening(account: &str, before: impl FnOnce(&Servers)) -> Rig {
    let config = scratch_config();
    config.set_layout_mode(LayoutMode::TenFoot);
    config.set_onboarding_completed(!account.is_empty());
    config.set_local_seek_previews_enabled(false);
    let dir = config.paths().config_dir().ancestors().find(|dir| dir.file_name().is_some_and(|name| name.to_string_lossy().starts_with("bloom-scratch-"))).expect("a scratch directory").to_owned();
    let credentials = CredentialStore::new(Some(Arc::<Keyring>::default()));
    for (kind, id, host) in [(ProviderKind::Jellyfin, "alice", "media.test"), (ProviderKind::Jellyfin, "bob", "media.test"), (ProviderKind::Silo, "erin", "silo.test")] {
        if account.is_empty() { continue; }
        let saved = connection(kind, id, host);
        config.upsert_connection(saved.clone(), id == account).unwrap();
        credentials.write(&saved, CredentialKind::AccessToken, &format!("token-{id}").as_str().into()).unwrap();
        if kind == ProviderKind::Silo { credentials.write(&saved, CredentialKind::RefreshToken, &"refresh".into()).unwrap(); }
    }
    let (servers, players) = (Servers::new(), Arc::<Mutex<Vec<Arc<Mpv>>>>::default());
    before(&servers);
    let (http, made) = (servers.http.clone(), players.clone());
    let world = World {
        credentials, transport: Arc::new(move || http.transport()), timers: Arc::new(Timers::manual),
        mpv: Some(Arc::new(move || { let mpv = Arc::new(Mpv::default()); lock(&made).push(mpv.clone()); mpv })),
    };
    let config = fresh(config);
    let mut rt = App::new(spec()).headless_runtime(TV, Env::default());
    rt.state = Bloom::new(config.clone(), Some(Live::start(&config, world)));
    if !account.is_empty() { live::account::restore(&mut rt.state); }
    rt.update(|s, tx| s.enter_page(tx));
    Rig { rt, servers, players, dir }
}

impl Rig {
    pub fn frame(&mut self) { self.rt.frame(1.0 / 60.0); self.rt.settle_all(); }

    /// Waits for something the servers' answers lead to.
    #[track_caller]
    pub fn until(&mut self, what: &str, done: impl Fn(&Bloom) -> bool) {
        let end = Instant::now() + PATIENCE;
        loop {
            self.frame();
            if done(&self.rt.state) { return self.frame(); }
            assert!(Instant::now() < end, "timed out waiting for {what}: page {:?}, reading {:?}", self.rt.state.page, self.rt.state.reading.keys());
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Waits until everything that is not kept back was answered and is on screen.
    #[track_caller]
    pub fn quiet(&mut self) {
        let (end, mut calm, mut sent) = (Instant::now() + PATIENCE, 0, usize::MAX);
        while calm < 4 {
            self.frame();
            let (now, held) = (self.servers.http.requests().len(), self.servers.waiting());
            let still = now == std::mem::replace(&mut sent, now) && (live::is_settled(&self.rt.state) || held > 0);
            calm = if still { calm + 1 } else { 0 };
            assert!(Instant::now() < end, "still busy: {:?}", self.servers.asked("").last());
            // Something beside what is held may still be under way.
            std::thread::sleep(Duration::from_millis(if held > 0 { 15 } else { 1 }));
        }
        self.frame();
    }

    pub fn press(&mut self, keys: &[Key]) { press(&mut self.rt, keys); }
    pub fn focus(&mut self) -> String { focus(&mut self.rt) }
    pub fn go(&mut self, page: Page) { self.rt.update(|s, tx| s.open(page, tx)); self.frame(); }
    pub fn put_focus(&mut self, key: &str) { let key = key.to_owned(); self.rt.update(|s, tx| s.focus(key, tx)); self.frame(); }

    /// The title with this id, which the pages have shown.
    #[track_caller]
    pub fn title(&self, id: &str) -> Id<Title> { self.rt.state.library.titles.ids().find(|title| title.id() == id).unwrap_or_else(|| panic!("{id} is not known")) }

    /// Exactly one element has focus, it is on screen, and Bloom and the window agree on it.
    #[track_caller]
    pub fn one_focus(&mut self) -> String {
        self.frame();
        let key = self.focus();
        assert!(!key.is_empty(), "nothing has focus");
        assert_eq!(key, self.rt.state.focused, "Bloom thinks that something else has focus");
        assert!(self.rt.find(&key).is_some(), "{key} is not on screen");
        key
    }

    pub fn is_playing(&self) -> bool { lock(&self.players).iter().any(|mpv| mpv.is_running()) }
}
