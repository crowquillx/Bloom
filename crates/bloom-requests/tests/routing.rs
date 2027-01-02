//! Which backend answers, and what happens to work when that changes. Silo's side runs the real
//! provider over scripted wire answers.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use bloom_config::{Config, Paths};
use bloom_http::testing::{FakeHttp, Reply};
use bloom_http::{CancelToken, NetworkFailure};
use bloom_models::provider::{ProtocolMode, ProviderCatalogRequest, ProviderCatalogRetrySafety, ProviderKind, ServerConnection};
use bloom_models::requests::{BrowseKind, BrowseSort, LayoutRow, RequestBackend, RequestMediaType, RequestStatus};
use bloom_models::{HttpMethod, NetworkError, NetworkErrorKind};
use bloom_requests::{ActiveConnection, MediaRequests, NewRequest, Preparation, ProviderAnswer, RequestError, Seasons, SeerrChoice, SiloOptions, Viewer};
use bloom_rt::{Executor, Timers};
use bloom_silo::SiloCatalogProvider;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

use RequestMediaType::{Movie, Tv};

const SOON: Duration = Duration::from_secs(10);
const STATUS: &str = "/api/v2/requests/status";
const SEARCH: &str = "/api/v2/requests/search";
const DISCOVER: &str = "/api/v2/requests/discover";

type Answer = Result<Value, Box<NetworkError>>;

#[derive(Default)]
struct Script {
    viewer: Option<Viewer>,
    /// By path, without the query. The first that fits answers.
    answers: Vec<(String, Answer)>,
    /// Paths that wait until released.
    held: Vec<String>,
    /// Answers even though its caller gave up, as a late reply does.
    stubborn: bool,
    sent: Vec<ProviderCatalogRequest>,
}

#[derive(Default)]
struct Silo { script: Mutex<Script>, moved: Condvar }

impl Silo {
    fn answer(&self, path: &str, answer: Answer) {
        let mut script = self.script.lock().unwrap();
        script.answers.retain(|(known, _)| known != path);
        script.answers.push((path.into(), answer));
    }
    fn hold(&self, path: &str) { self.script.lock().unwrap().held.push(path.into()); }
    fn release(&self, path: &str) { self.script.lock().unwrap().held.retain(|held| held != path); self.moved.notify_all(); }
    fn sent(&self) -> Vec<ProviderCatalogRequest> { self.script.lock().unwrap().sent.clone() }
    fn endpoints(&self) -> Vec<String> { self.sent().into_iter().map(|request| request.relative_endpoint).collect() }
    fn count(&self, path: &str) -> usize { self.sent().iter().filter(|request| path_of(request) == path).count() }
    fn wait_for(&self, path: &str, count: usize) {
        let (_script, wait) = self.moved.wait_timeout_while(self.script.lock().unwrap(), SOON,
            |script| script.sent.iter().filter(|request| path_of(request) == path).count() < count).unwrap();
        assert!(!wait.timed_out(), "no request to {path}");
    }
    fn sign_in(&self, connection: &str, profile: &str) {
        self.script.lock().unwrap().viewer = Some(Viewer {
            connection_id: connection.into(), user_id: "user".into(), profile_id: profile.into(), server_name: String::new(),
            catalog: Arc::new(SiloCatalogProvider::new()),
        });
    }
    fn sign_out(&self) { self.script.lock().unwrap().viewer = None; }
}

fn path_of(request: &ProviderCatalogRequest) -> &str { request.relative_endpoint.split('?').next().unwrap() }

impl ActiveConnection for Silo {
    fn viewer(&self) -> Option<Viewer> { self.script.lock().unwrap().viewer.clone() }

    fn send(&self, _: &Viewer, request: &ProviderCatalogRequest, cancel: &CancelToken) -> Result<ProviderAnswer, Box<NetworkError>> {
        let path = path_of(request).to_owned();
        let mut script = self.script.lock().unwrap();
        script.sent.push(request.clone());
        self.moved.notify_all();
        while script.held.contains(&path) {
            if cancel.is_canceled() && !script.stubborn { return Err(Box::new(NetworkError::transport(NetworkErrorKind::Canceled, path))); }
            script = self.moved.wait_timeout(script, Duration::from_millis(5)).unwrap().0;
        }
        let answer = script.answers.iter().find(|(known, _)| *known == path).map(|(_, answer)| answer.clone());
        answer.unwrap_or_else(|| Err(Box::new(NetworkError::http(404, path, None, b"")))).map(|body| ProviderAnswer { body: body.to_string().into_bytes(), ..Default::default() })
    }
}

struct Setup { silo: Arc<Silo>, seerr: FakeHttp, config: Config, requests: Arc<MediaRequests>, changes: Arc<AtomicUsize>, _home: TempDir }

impl Setup {
    fn changes(&self) -> usize { self.changes.load(Ordering::SeqCst) }
    fn backend(&self) -> Option<RequestBackend> { self.requests.availability().backend }
    fn configure_seerr(&self) {
        self.config.set_seerr_base_url("http://seerr.test");
        self.config.set_seerr_api_key("key");
    }
}

/// Signed in to a Silo that allows requests with `extras`.
fn setup(extras: Value) -> Setup { setup_with(status(extras), Executor::inline()) }

fn setup_with(status: Value, executor: Executor) -> Setup {
    let (home, silo, seerr) = (tempdir().unwrap(), Arc::new(Silo::default()), FakeHttp::new());
    silo.sign_in("silo-1", "parent");
    silo.answer(STATUS, Ok(status));
    let config = Config::new(Paths::under(home.path()), Timers::manual());
    let requests = Arc::new(MediaRequests::new(config.clone(), silo.clone(), seerr.transport(), executor));
    let changes = Arc::new(AtomicUsize::new(0));
    let count = changes.clone();
    requests.changed().subscribe(move |()| { count.fetch_add(1, Ordering::SeqCst); }).forever();
    Setup { silo, seerr, config, requests, changes, _home: home }
}

fn status(extras: Value) -> Value {
    let mut status = json!({ "requests_enabled": true, "allowed": true, "state": "available", "season_requests_supported": true });
    status.as_object_mut().unwrap().extend(extras.as_object().unwrap().clone());
    status
}

fn wire(media_type: &str, tmdb_id: i64, in_library: bool) -> Value {
    json!({
        "media_type": media_type, "tmdb_id": tmdb_id, "title": format!("Title {tmdb_id}"),
        "availability": if in_library { "available" } else { "missing" }, "library_content_id": if in_library { "content-9" } else { "" },
        "poster_path": "/poster.jpg", "release_date": "2021-03-04",
        "request": { "requestable": !in_library, "following": false, "requested_by_viewer": false, "state": "" },
    })
}

fn section(key: &str, title: &str, count: i64, page: i64, total_pages: i64, total_results: i64) -> Value {
    json!({ "key": key, "title": title, "page": page, "total_pages": total_pages, "total_results": total_results,
        "results": (1..=count).map(|at| wire("movie", page * 100 + at, false)).collect::<Vec<_>>() })
}

/// Runs a blocking call aside, so the test can change things under it.
fn aside<T: Send + 'static>(requests: &Arc<MediaRequests>, call: impl FnOnce(&MediaRequests) -> T + Send + 'static) -> std::thread::JoinHandle<T> {
    let requests = requests.clone();
    std::thread::spawn(move || call(&requests))
}

fn keys(rows: &[LayoutRow]) -> Vec<&str> {
    rows.iter().map(|row| match row { LayoutRow::Titles(row) => row.key.as_str(), LayoutRow::Brands { key, .. } => key.as_str() }).collect()
}

#[test]
fn silo_serves_requests_without_seerr() {
    let pool = Executor::new("test", 2);
    let (silo, home) = (Arc::new(Silo::default()), tempdir().unwrap());
    silo.sign_in("silo-1", "parent");
    silo.answer(STATUS, Ok(status(json!({}))));
    silo.hold(STATUS);
    let config = Config::new(Paths::under(home.path()), Timers::manual());
    let requests = MediaRequests::new(config, silo.clone(), FakeHttp::new().transport(), pool);
    silo.wait_for(STATUS, 1);
    assert_eq!(requests.availability(), Default::default());
    assert_eq!(requests.discover(), Err(RequestError::Unavailable));

    let (sent, heard) = std::sync::mpsc::channel();
    requests.changed().subscribe(move |()| { let _ = sent.send(()); }).forever();
    silo.release(STATUS);
    heard.recv_timeout(SOON).unwrap();
    let now = requests.availability();
    assert_eq!((now.backend, now.name.as_str()), (Some(RequestBackend::Silo), "Silo"));

    silo.answer(DISCOVER, Ok(json!({ "items": [section("trending_movies", "Trending Movies", 2, 1, 5, 100)] })));
    // The title row, then the three browse rows.
    assert_eq!(keys(&requests.discover().unwrap()), ["trending_movies", "browse:genre", "browse:studio", "browse:network"]);
    assert!(heard.try_recv().is_err());
}

#[test]
fn the_backend_has_the_servers_name() {
    let s = setup(json!({}));
    s.silo.script.lock().unwrap().viewer.as_mut().unwrap().server_name = " Living Room ".into();
    // The same viewer, so nothing is asked again.
    s.requests.viewer_changed();
    assert_eq!((s.requests.availability().name.as_str(), s.silo.count(STATUS)), ("Living Room", 1));
}

#[test]
fn seerr_takes_priority_over_silo() {
    let s = setup(json!({ "follow_supported": true, "watchlist_titles_supported": true }));
    assert_eq!(s.backend(), Some(RequestBackend::Silo));
    let asked = s.silo.sent().len();

    s.config.set_seerr_base_url("http://seerr.test");
    // An address alone is not a configured Seerr.
    assert_eq!(s.changes(), 0);
    s.config.set_seerr_api_key("key");
    assert_eq!(s.changes(), 1);
    let now = s.requests.availability();
    assert_eq!((now.backend, now.name.as_str()), (Some(RequestBackend::Seerr), "Seerr"));
    // Silo-only actions disappear.
    assert_eq!(now.features, Default::default());

    s.seerr.handle(|_| Some(Reply::fail(NetworkFailure::ConnectionRefused)));
    assert!(matches!(s.requests.discover(), Err(RequestError::Failed(_))));
    assert_eq!(s.requests.browse(BrowseKind::Studio, "a24", Movie, BrowseSort::Popularity, 1), Err(RequestError::GenresOnly));
    assert_eq!(s.requests.set_following(Tv, 3, true), Err(RequestError::FollowUnsupported));
    assert_eq!(s.requests.set_watchlisted(Tv, 3, true), Err(RequestError::WatchlistUnsupported));
    assert!(s.requests.search("dune").is_err());
    assert!(s.requests.similar(Tv, 3).is_err());
    assert!(s.requests.prepare(Movie, 4, "Dune").is_err());
    assert!(s.requests.my_requests().is_err());
    assert!(s.requests.browse_categories().is_err());
    assert_eq!(s.silo.sent().len(), asked);

    // Removing the key hands requests back to Silo without another read.
    s.config.set_seerr_api_key("");
    assert_eq!((s.changes(), s.backend(), s.silo.sent().len()), (2, Some(RequestBackend::Silo), asked));
}

#[test]
fn a_bad_seerr_address_is_named() {
    let s = setup(json!({}));
    s.config.set_seerr_base_url("seerr.local:5055");
    s.config.set_seerr_api_key("key");
    assert!(matches!(s.requests.search("dune"), Err(RequestError::InvalidAddress(_))));
    assert!(matches!(s.requests.seerr(), Some(Err(RequestError::InvalidAddress(_)))));
    assert!(s.seerr.requests().is_empty());
}

#[test]
fn silo_stays_hidden_when_the_viewer_may_not_request() {
    let s = setup(json!({ "allowed": false }));
    assert_eq!((s.changes(), s.requests.availability()), (0, Default::default()));
    assert_eq!(s.requests.search("dune"), Ok(Vec::new()));
    assert_eq!(s.silo.count(SEARCH), 0);
}

#[test]
fn silo_search_and_similar_leave_out_library_titles() {
    let s = setup(json!({}));
    s.silo.answer(SEARCH, Ok(json!({ "results": [wire("movie", 1, true), wire("movie", 2, false)] })));
    let found = s.requests.search(" dune ").unwrap();
    assert_eq!(found.iter().map(|item| item.tmdb_id).collect::<Vec<_>>(), [2]);
    assert_eq!(s.silo.endpoints().last().unwrap(), "/api/v2/requests/search?q=dune");

    let mut detail = wire("series", 10, false);
    detail["recommendations"] = json!([wire("series", 11, true), wire("series", 12, false)]);
    s.silo.answer("/api/v2/requests/detail/series/10", Ok(detail));
    let similar = s.requests.similar(Tv, 10).unwrap();
    assert_eq!(similar.iter().map(|item| item.tmdb_id).collect::<Vec<_>>(), [12]);
    assert_eq!(s.requests.similar(Tv, 0), Err(RequestError::InvalidTarget));
    let asked = s.silo.sent().len();
    assert_eq!(s.requests.search("  "), Ok(Vec::new()));
    assert_eq!(s.silo.sent().len(), asked);
}

#[test]
fn a_silo_request_uses_the_prepared_title() {
    let s = setup(json!({}));
    let all = NewRequest::new(Tv, 20);
    // Without a prepared title there is none for the request body.
    assert_eq!(s.requests.create(&all), Err(RequestError::NotPrepared));

    let mut detail = wire("series", 20, false);
    detail["recommendations"] = json!([wire("series", 21, false)]);
    s.silo.answer("/api/v2/requests/detail/series/20", Ok(detail));
    let Preparation::Silo(options) = s.requests.prepare(Tv, 20, "Fallback").unwrap() else { panic!("Silo prepares") };
    assert!(options.features.season_requests_supported && options.detail.recommendations.is_empty());
    assert_eq!(options.detail.item.name, "Title 20");

    s.silo.answer("/api/v2/requests", Ok(json!({ "id": "req-1", "state": "pending" })));
    // Choosing seasons sends them; Seerr's choices are ignored.
    let chosen = NewRequest {
        seasons: Seasons::Chosen(vec![1, 3, 0]),
        seerr: SeerrChoice { server_id: Some(4), profile_id: Some(5), root_folder: Some("/tv".into()), ..Default::default() }, ..all.clone()
    };
    let created = s.requests.create(&chosen).unwrap();
    assert_eq!((created.backend, created.request_id.as_str(), created.state.as_str()), (RequestBackend::Silo, "req-1", "pending"));
    let sent = s.silo.sent().pop().unwrap();
    assert_eq!((sent.method, sent.retry_safety), (HttpMethod::Post, ProviderCatalogRetrySafety::Never));
    let body: Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!((&body["title"], &body["seasons"], &body["year"]), (&json!("Title 20"), &json!([1, 3]), &json!(2021)));
    assert!(!String::from_utf8(sent.body).unwrap().contains("/tv"));

    // The title's request state changed, so it must be prepared again.
    assert_eq!(s.requests.create(&all), Err(RequestError::NotPrepared));
    s.requests.prepare(Tv, 20, "").unwrap();
    assert_eq!(s.requests.create(&NewRequest { seasons: Seasons::Chosen(vec![]), ..all.clone() }), Err(RequestError::NoSeasonsChosen));
    // All missing seasons sends none and lets Silo choose.
    s.requests.create(&all).unwrap();
    let body: Value = serde_json::from_slice(&s.silo.sent().pop().unwrap().body).unwrap();
    assert!(body.get("seasons").is_none());
}

#[test]
fn a_failed_request_is_sent_once_and_may_be_tried_again() {
    let s = setup(json!({}));
    s.silo.answer("/api/v2/requests/detail/movie/5", Ok(wire("movie", 5, false)));
    s.requests.prepare(Movie, 5, "").unwrap();
    s.silo.answer("/api/v2/requests", Err(Box::new(NetworkError::http(503, "requests", None, b""))));
    let request = NewRequest::new(Movie, 5);
    assert!(matches!(s.requests.create(&request), Err(RequestError::Failed(error)) if error.http_status == Some(503)));
    assert_eq!(s.silo.count("/api/v2/requests"), 1);
    // The title stays prepared after a failure.
    s.silo.answer("/api/v2/requests", Ok(json!({ "id": "req-2", "state": "approved" })));
    assert_eq!(s.requests.create(&request).unwrap().state, "approved");
}

#[test]
fn a_change_of_viewer_abandons_pending_silo_work() {
    let s = setup(json!({}));
    for path in [SEARCH, "/api/v2/requests/detail/series/5", DISCOVER] { s.silo.hold(path); }
    let search = aside(&s.requests, |requests| requests.search("dune"));
    let similar = aside(&s.requests, |requests| requests.similar(Tv, 5));
    let discover = aside(&s.requests, |requests| requests.discover());
    for path in [SEARCH, "/api/v2/requests/detail/series/5", DISCOVER] { s.silo.wait_for(path, 1); }

    // The session leaves Silo: no viewer, no requests.
    s.silo.sign_out();
    s.requests.refresh_availability();
    assert_eq!((s.changes(), s.backend()), (1, None));
    // Nobody waits for the server that is gone: the paths are still held.
    assert_eq!(search.join().unwrap(), Err(RequestError::Abandoned));
    assert_eq!(similar.join().unwrap(), Err(RequestError::Abandoned));
    assert_eq!(discover.join().unwrap(), Err(RequestError::Abandoned));
}

#[test]
fn a_late_answer_for_the_old_viewer_is_dropped() {
    let s = setup(json!({}));
    s.silo.script.lock().unwrap().stubborn = true;
    s.silo.answer(SEARCH, Ok(json!({ "results": [wire("movie", 2, false)] })));
    s.silo.answer("/api/v2/requests/detail/movie/5", Ok(wire("movie", 5, false)));
    s.requests.prepare(Movie, 5, "").unwrap();
    s.silo.answer("/api/v2/requests", Ok(json!({ "id": "req-1", "state": "pending" })));
    for path in [SEARCH, "/api/v2/requests"] { s.silo.hold(path); }
    let search = aside(&s.requests, |requests| requests.search("dune"));
    let create = aside(&s.requests, |requests| requests.create(&NewRequest::new(Movie, 5)));
    for path in [SEARCH, "/api/v2/requests"] { s.silo.wait_for(path, 1); }
    s.silo.sign_in("silo-2", "parent");
    s.requests.viewer_changed();
    for path in [SEARCH, "/api/v2/requests"] { s.silo.release(path); }
    assert_eq!(search.join().unwrap(), Err(RequestError::Abandoned));
    assert_eq!(create.join().unwrap(), Err(RequestError::Abandoned));
    // Titles prepared for one account are no use to another.
    assert_eq!(s.requests.create(&NewRequest::new(Movie, 5)), Err(RequestError::NotPrepared));
}

#[test]
fn silo_browse_categories_know_their_media_types() {
    let s = setup(json!({}));
    let category = |slug: &str, series: bool| json!({ "slug": slug, "display_name": slug, "logo_url": "", "series_supported": series });
    s.silo.answer("/api/v2/requests/discover/genres", Ok(json!({ "items": [category("drama", true), category("western", false)] })));
    s.silo.answer("/api/v2/requests/discover/networks", Ok(json!({ "items": [category("hbo", false)] })));
    // Studios fail; the others still show, in their order.
    let groups = s.requests.browse_categories().unwrap();
    assert_eq!(groups.iter().map(|group| (group.kind, group.title)).collect::<Vec<_>>(), [(BrowseKind::Genre, "Genres"), (BrowseKind::Network, "Networks")]);
    let ids = |group: usize| groups[group].items.iter().map(|item| (item.id.as_str(), item.movie_id.as_deref(), item.tv_id.as_deref())).collect::<Vec<_>>();
    assert_eq!(ids(0), [("drama", Some("drama"), Some("drama")), ("western", Some("western"), None)]);
    // Networks air series whatever the brand says.
    assert_eq!(ids(1), [("hbo", None, Some("hbo"))]);

    s.silo.script.lock().unwrap().answers.retain(|(path, _)| path == STATUS);
    assert!(matches!(s.requests.browse_categories(), Err(RequestError::Failed(_))));
    for kind in ["genres", "studios", "networks"] { s.silo.answer(&format!("/api/v2/requests/discover/{kind}"), Ok(json!({ "items": [] }))); }
    assert_eq!(s.requests.browse_categories(), Ok(Vec::new()));
}

#[test]
fn silo_browse_and_the_request_list_route() {
    let s = setup(json!({}));
    s.silo.answer("/api/v2/requests/discover/browse/genre/drama",
        Ok(json!({ "slug": "drama", "display_name": "Drama", "page": 2, "total_pages": 3, "results": [wire("series", 1, false)] })));
    let row = s.requests.browse(BrowseKind::Genre, "drama", Tv, BrowseSort::ReleaseDate, 2).unwrap();
    assert_eq!((row.items.len(), row.page, row.next_page, row.has_more), (1, 2, 3, true));
    assert_eq!(s.silo.endpoints().last().unwrap(), "/api/v2/requests/discover/browse/genre/drama?media_type=series&sort=release_date&page=2");
    assert_eq!(s.requests.browse(BrowseKind::Genre, " ", Tv, BrowseSort::Popularity, 1), Err(RequestError::InvalidTarget));

    let request = json!({ "id": "req-3", "media_type": "movie", "tmdb_id": 3, "title": "Three", "state": "pending", "outcome": "active", "seasons": [] });
    s.silo.answer("/api/v2/requests/mine", Ok(json!({ "items": [request], "page": {} })));
    let mine = s.requests.my_requests().unwrap();
    assert_eq!((mine.len(), mine[0].request_id.as_str(), mine[0].can_cancel), (1, "req-3", true));

    s.silo.answer("/api/v2/requests/req-3/cancel", Ok(request));
    assert_eq!(s.requests.cancel("req-3", Movie, 3), Ok(()));
    let sent = s.silo.sent().pop().unwrap();
    assert_eq!((sent.relative_endpoint.as_str(), sent.retry_safety), ("/api/v2/requests/req-3/cancel", ProviderCatalogRetrySafety::Never));
    assert_eq!(s.requests.cancel(" ", Movie, 3), Err(RequestError::InvalidTarget));
}

#[test]
fn silo_follow_and_watchlist_need_their_features() {
    let s = setup(json!({}));
    assert_eq!(s.requests.set_following(Tv, 9, true), Err(RequestError::FollowUnsupported));
    assert_eq!(s.requests.set_watchlisted(Tv, 9, true), Err(RequestError::WatchlistUnsupported));
    assert_eq!(s.silo.sent().len(), 1);

    // A new capability read turns them on.
    s.silo.answer(STATUS, Ok(status(json!({ "follow_supported": true, "watchlist_titles_supported": true, "watchlist_requests": true }))));
    s.requests.refresh_availability();
    assert_eq!(s.changes(), 1);
    let features = s.requests.availability().features;
    assert!(features.follow_supported && features.watchlist_titles_supported && features.watchlist_requests);
    // The same answer again is no news.
    s.requests.refresh_availability();
    assert_eq!(s.changes(), 1);

    s.silo.answer("/api/v2/requests/follows/series/9", Ok(json!({})));
    s.requests.set_following(Tv, 9, true).unwrap();
    assert_eq!(s.silo.sent().last().unwrap().method, HttpMethod::Put);
    s.silo.answer("/api/v2/watchlist/titles/movie/4", Ok(json!({})));
    s.requests.set_watchlisted(Movie, 4, false).unwrap();
    let sent = s.silo.sent().pop().unwrap();
    assert_eq!((sent.method, sent.retry_safety), (HttpMethod::Delete, ProviderCatalogRetrySafety::Never));
}

#[test]
fn a_switch_of_backend_abandons_the_old_ones_work() {
    let s = setup_with(status(json!({})), Executor::new("test", 2));
    s.silo.wait_for(STATUS, 1);
    let end = std::time::Instant::now() + SOON;
    while s.backend().is_none() { assert!(std::time::Instant::now() < end); std::thread::yield_now(); }
    for path in [STATUS, SEARCH] { s.silo.hold(path); }
    let search = aside(&s.requests, |requests| requests.search("dune"));
    s.silo.wait_for(SEARCH, 1);
    s.requests.refresh_availability();
    s.silo.wait_for(STATUS, 2);
    // One capability read at a time.
    s.requests.refresh_availability();

    // Seerr takes over: the Silo search is abandoned at once.
    s.configure_seerr();
    assert_eq!(s.backend(), Some(RequestBackend::Seerr));
    assert_eq!(search.join().unwrap(), Err(RequestError::Abandoned));
    assert_eq!(s.silo.count(STATUS), 2);

    // The capability read survives, and says Silo no longer takes requests.
    s.silo.answer(STATUS, Ok(status(json!({ "state": "unavailable" }))));
    s.silo.release(STATUS);
    // Seerr's own work is dropped when Seerr goes.
    s.seerr.on("GET", "/api/v1/search", Reply::hang());
    let search = aside(&s.requests, |requests| requests.search("dune"));
    s.seerr.wait_for_requests(1);
    s.config.set_seerr_api_key("");
    assert_eq!(search.join().unwrap(), Err(RequestError::Abandoned));
    while s.backend().is_some() { assert!(std::time::Instant::now() < end); std::thread::yield_now(); }
}

#[test]
fn seerrs_work_survives_a_change_of_viewer() {
    let s = setup(json!({}));
    s.configure_seerr();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let held = gate.clone();
    s.seerr.handle(move |_| {
        drop(held.1.wait_timeout_while(held.0.lock().unwrap(), SOON, |open| !*open).unwrap());
        Some(Reply::json(200, r#"{"results": [{"id": 1, "mediaType": "movie", "title": "Dune"}]}"#))
    });
    let search = aside(&s.requests, |requests| requests.search("dune"));
    s.seerr.wait_for_requests(1);
    s.silo.sign_in("silo-1", "kid");
    s.requests.viewer_changed();
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    assert_eq!(search.join().unwrap().unwrap()[0].name, "Dune");
}

#[test]
fn a_profile_switch_reads_the_capability_again() {
    let s = setup(json!({}));
    let profile = |profile: &str| ServerConnection {
        connection_id: "silo-1".into(), provider_kind: ProviderKind::Silo, protocol_mode: ProtocolMode::Native, base_url: "https://silo.example.test".into(),
        server_id: String::new(), server_name: String::new(), account_id: "account".into(), profile_id: profile.into(), username: "user".into(),
        display_name: String::new(), capabilities: Default::default(), credential_reference: String::new(),
    };
    // Rewriting the connection alone changes nobody.
    s.config.upsert_connection(profile("parent"), true).unwrap();
    assert_eq!((s.silo.count(STATUS), s.changes()), (1, 0));

    s.silo.sign_in("silo-1", "kid");
    s.silo.answer(STATUS, Ok(status(json!({ "allowed": false }))));
    s.config.upsert_connection(profile("kid"), true).unwrap();
    assert_eq!((s.silo.count(STATUS), s.changes(), s.backend()), (2, 1, None));
}

#[test]
fn a_failed_capability_read_keeps_the_last_answer() {
    let s = setup(json!({}));
    s.silo.answer(STATUS, Err(Box::new(NetworkError::transport(NetworkErrorKind::Timeout, "status"))));
    s.requests.refresh_availability();
    assert_eq!((s.silo.count(STATUS), s.changes(), s.backend()), (2, 0, Some(RequestBackend::Silo)));
}

/// A renamed built-in row, a brand row, a list trimmed to 8 titles, a row without titles, a type
/// Bloom does not know, and another brand row. The layout leaves out a built-in row that `items`
/// still has.
fn layout() -> Value {
    json!({
        "items": [section("trending_movies", "Trending Movies", 20, 1, 5, 100), section("r_k3x9", "Staff Picks", 8, 1, 5, 100),
            section("popular_series", "Popular Shows", 20, 1, 5, 100)],
        "row_order": [
            { "key": "trending_movies", "type": "tmdb_chart", "title": "Hot Right Now" }, { "key": "studios", "type": "studios", "title": "Studios" },
            { "key": "r_k3x9", "type": "mdblist", "title": "Staff Picks" }, { "key": "r_empty", "type": "tmdb_discover", "title": "Nothing Yet" },
            { "key": "r_future", "type": "trakt_list", "title": "Future" }, { "key": "genres", "type": "genres", "title": "Browse by Genre" },
        ],
    })
}

#[test]
fn silo_discover_follows_the_layout_only_when_supported() {
    let discover = |supported: bool, collection: Value| {
        let s = setup(json!({ "discover_rows_supported": supported }));
        s.silo.answer(DISCOVER, Ok(collection));
        s.requests.discover().unwrap()
    };
    assert_eq!(keys(&discover(true, layout())), ["trending_movies", "studios", "r_k3x9", "genres"]);
    let rows = discover(false, layout());
    // Every browse category follows the title rows, untitled.
    assert_eq!(keys(&rows), ["trending_movies", "r_k3x9", "popular_series", "browse:genre", "browse:studio", "browse:network"]);
    assert!(matches!(&rows[3], LayoutRow::Brands { title, browse_kind: BrowseKind::Genre, .. } if title.is_empty()));

    // The administrator removed the brand rows, so none comes back; an empty layout is an empty page.
    let mut titles_only = layout();
    titles_only["row_order"] = json!([{ "key": "r_k3x9", "type": "mdblist", "title": "Staff Picks" }, { "key": "trending_movies", "type": "tmdb_chart", "title": "Trending" }]);
    assert_eq!(keys(&discover(true, titles_only)), ["r_k3x9", "trending_movies"]);
    assert!(discover(true, json!({ "items": [], "row_order": [] })).is_empty());
}

#[test]
fn a_silo_admin_row_pages_past_the_first_page() {
    let s = setup(json!({ "discover_rows_supported": true }));
    for (page, has_more) in [(2, true), (3, false)] {
        s.silo.answer("/api/v2/requests/discover/rows/r_k3x9", Ok(section("r_k3x9", "Staff Picks", 20, page, 3, 60)));
        let row = s.requests.discover_row("r_k3x9", page as i32).unwrap();
        assert_eq!(s.silo.endpoints().last().unwrap(), &format!("/api/v2/requests/discover/rows/r_k3x9?page={page}"));
        assert_eq!((row.key.as_str(), row.items.len(), row.next_page, row.has_more), ("r_k3x9", 20, page as i32 + 1, has_more));
    }
    assert_eq!(s.requests.discover_row("r_k3x9", 0), Err(RequestError::InvalidTarget));
    assert!(matches!(s.requests.discover_row("no such row", 1), Err(RequestError::Unsupported(_))));
}

#[test]
fn a_trimmed_silo_row_rereads_its_first_page() {
    let s = setup(json!({ "discover_rows_supported": true }));
    // The page shows 10 of an 18-title list and says to read page 1.
    s.silo.answer(DISCOVER, Ok(json!({ "items": [section("r_list", "List", 10, 1, 1, 18)], "row_order": [{ "key": "r_list", "type": "mdblist", "title": "List" }] })));
    let rows = s.requests.discover().unwrap();
    let LayoutRow::Titles(first) = &rows[0] else { panic!("a title row") };
    assert_eq!((first.next_page, first.has_more), (1, true));
    // Page 1 goes through the row route, without a page parameter, and comes back whole.
    s.silo.answer("/api/v2/requests/discover/rows/r_list", Ok(section("r_list", "List", 18, 1, 1, 18)));
    let again = s.requests.discover_row("r_list", first.next_page).unwrap();
    assert_eq!(s.silo.endpoints().last().unwrap(), "/api/v2/requests/discover/rows/r_list");
    assert_eq!((again.items.len(), again.next_page, again.has_more), (18, 2, false));
}

#[test]
fn the_dialog_knows_what_silo_allows() {
    let everything = json!({ "follow_supported": true, "watchlist_titles_supported": true, "watchlist_requests": true });
    let prepare = |features: &Value, change: fn(&mut Value)| -> SiloOptions {
        let s = setup(features.clone());
        let mut detail = wire("series", 7, false);
        detail["seasons"] = json!([{ "season_number": 0 }, { "season_number": 1, "availability": "available" }, { "season_number": 2, "requested": true }, { "season_number": 3 }]);
        change(&mut detail);
        s.silo.answer("/api/v2/requests/detail/series/7", Ok(detail));
        match s.requests.prepare(Tv, 7, "Fallback").unwrap() { Preparation::Silo(options) => options, other => panic!("{other:?}") }
    };
    let plain = prepare(&everything, |_| {});
    assert_eq!((plain.open_seasons(), plain.covered_seasons()), (vec![3], vec![1, 2]));
    assert!(plain.is_requestable() && !plain.can_follow() && plain.can_watchlist() && plain.watchlisting_requests());
    assert_eq!(plain.withdrawable_request(), None);

    // Someone else's request can be followed; the viewer's own can be withdrawn while it waits.
    let theirs = prepare(&everything, |detail| detail["request"] = json!({ "state": "approved", "requested_by_viewer": false, "requestable": false, "request_id": "r1", "reason": "already_requested" }));
    assert!(theirs.can_follow() && !theirs.is_requestable() && !theirs.watchlisting_requests());
    assert_eq!((theirs.withdrawable_request(), theirs.detail.not_requestable_reason.as_str()), (None, "already_requested"));
    let own = prepare(&everything, |detail| detail["request"] = json!({ "state": "pending", "requested_by_viewer": true, "request_id": "r1" }));
    assert_eq!((own.can_follow(), own.withdrawable_request()), (false, Some("r1")));
    let downloading = prepare(&everything, |detail| detail["request"] = json!({ "state": "downloading", "requested_by_viewer": true, "request_id": "r1" }));
    assert_eq!(downloading.withdrawable_request(), None);

    // A title in the library has the library's watchlist.
    let present = prepare(&everything, |detail| { *detail = wire("series", 7, true); detail["title"] = "".into(); });
    assert!(!present.can_watchlist() && !present.can_follow());
    assert_eq!((present.detail.item.name.as_str(), present.detail.item.status.clone()), ("Fallback", RequestStatus::Available));
    let old = prepare(&json!({ "season_requests_supported": false }), |detail| detail["request"] = json!({ "state": "approved" }));
    assert!(old.open_seasons().is_empty() && !old.can_follow() && !old.can_watchlist());
}

#[test]
fn every_status_of_the_contract_has_a_label() {
    let labels: HashMap<_, _> = ["pending", "approved", "processing", "partial", "available", "deleted", "declined", "cancelled", "failed", "", "new"]
        .map(|status| (status, bloom_requests::status_label(&status.into()))).into();
    assert_eq!((labels["partial"], labels["cancelled"], labels["deleted"], labels[""], labels["new"]), ("Partial", "Cancelled", "Deleted", "", ""));
    assert_eq!(labels.values().filter(|label| label.is_empty()).count(), 2);
    assert_eq!(bloom_requests::not_requestable_text("already_available"), "This title is already in the library.");
    assert_eq!(bloom_requests::not_requestable_text("quota"), "You can't request this title right now.");
}

#[test]
fn a_dropped_service_lets_go_of_the_configuration() {
    let s = setup(json!({}));
    let (config, changes) = (s.config.clone(), s.changes.clone());
    drop(s.requests);
    config.set_seerr_base_url("http://seerr.test");
    config.set_seerr_api_key("key");
    assert_eq!((changes.load(Ordering::SeqCst), Arc::strong_count(&s.silo)), (0, 1));
}
