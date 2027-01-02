//! Ports the Home and library-row cases of `tests/SiloCatalogServiceTest.cpp` and
//! `tests/WorkspaceRoutingTest.cpp`. "A newer read replaces an older one" is the caller's to do.

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bloom_http::testing::Reply;
use bloom_models::jiff::{ToSpan, Zoned};
use bloom_models::provider::{ProviderCapability, ProviderKind};
use bloom_models::{MediaItem, MediaRow, MediaType};
use bloom_services::auth::SignIn;
use bloom_services::library::{HomeRequest, WATCH_TONIGHT_ROW_ID};
use bloom_services::{Library, LibraryService, ServiceError};
use serde_json::{Value, json};
use support::servers::{Sent, Servers, account};
use support::*;

const CAPABILITIES: &str = "/api/v2/home/capabilities";
const LAYOUT: &str = "/api/v2/home/sections";
const CARDS: &str = "/api/v2/recommendations/watch-tonight/cards";
const PICKS: &str = r#"{"items":[{"content_id":"movie:pick","type":"movie","title":"Pick","genres":[],"keywords":[],"status":"matched","cast":[],"watch_tonight_source":"recommendation"},{"content_id":"ebook:e","type":"ebook","title":"Echo","genres":[],"keywords":[],"status":"matched","cast":[],"watch_tonight_source":"recommendation"}],"has_more":false,"paging_limited":false,"is_cold":false}"#;
const FAILED: &str = r#"{"type":"about:blank","title":"Error","status":500}"#;

fn capabilities(item_limit: Option<i32>) -> String {
    let mut document = json!({"revision": "r1", "state": "available", "allowed": true});
    if let Some(limit) = item_limit {
        document["section_item_limit_max"] = limit.into();
    }
    document.to_string()
}

/// A layout with every kind of row Bloom must keep or drop.
fn layout(with_watchlist: bool) -> String {
    let item = |id: &str, kind: &str, title: &str| json!({"content_id": id, "type": kind, "title": title});
    let section = |id: &str, kind: &str, title: &str, items: Value| json!({"id": id, "section_type": kind, "title": title, "items": items});
    let mut alpha = item("movie:a", "movie", "Alpha");
    alpha["user_state"] = json!({"played": false, "is_favorite": false, "in_watchlist": true, "not_interested": false});
    let mut pilot = item("episode:s1e1", "episode", "Pilot");
    pilot["series_title"] = "Show".into();
    let mut spotlight = section(
        "spotlight",
        "editorial_spotlight",
        "Spotlight",
        json!([pilot, item("season:s1", "season", "Season 1")]),
    );
    spotlight["featured"] = true.into();
    let mut sections = vec![
        section(
            "default-continue-watching",
            "continue_watching",
            "Continue Watching",
            json!([item("movie:resume", "movie", "Resume")]),
        ),
        section(
            "for-you",
            "recommended_for_you",
            "For You",
            json!([alpha, item("series:b", "series", "Bravo"), item("audiobook:c", "audiobook", "Charlie")]),
        ),
        section(
            "listening",
            "custom_filter",
            "Listen Again",
            json!([item("audiobook:d", "audiobook", "Delta"), item("ebook:e", "ebook", "Echo")]),
        ),
        section(
            "default-recently-added-movies",
            "recently_added",
            "Recently Added Movies",
            json!([item("movie:new", "movie", "New")]),
        ),
        section("empty-genre", "genre", "Westerns", json!([])),
        spotlight,
        section("system-next-up", "next_up", "Next Up", json!([item("episode:next", "episode", "Next")])),
        section("fresh", "new_to_library", "New to the Library", json!([item("movie:fresh", "movie", "Fresh")])),
        section(
            "classics",
            "collection",
            "Classics",
            json!([item("movie:a", "movie", "Alpha"), item("movie:a", "movie", "Alpha")]),
        ),
    ];
    if with_watchlist {
        sections.push(section("my-list", "watchlist", "My List", json!([item("movie:w", "movie", "Wanted")])));
    }
    json!({"sections": sections}).to_string()
}

fn row_ids(rows: &[MediaRow]) -> Vec<&str> {
    rows.iter().map(|row| row.section_id.as_str()).collect()
}

fn titles(rows: &[MediaRow]) -> Vec<&str> {
    rows.iter().map(|row| row.title.as_str()).collect()
}

/// Every set of rows a read of Home publishes.
fn publish(library: &Library, reload_picks: bool) -> Result<Vec<Vec<MediaRow>>, ServiceError> {
    let mut published = Vec::new();
    library.home_rows(&HomeRequest { reload_picks, ..HomeRequest::default() }, |rows| published.push(rows))?;
    Ok(published)
}

/// The rows Home ends up with.
fn home(library: &Library, reload_picks: bool) -> Result<Vec<MediaRow>, ServiceError> {
    Ok(publish(library, reload_picks)?.pop().expect("rows"))
}

/// Reads since the first `skip` requests with their `item_limit`, without the Watch Tonight reads,
/// which run beside the layout.
fn reads(queue: &Queue, skip: usize) -> Vec<String> {
    let requests = queue.requests();
    let layout_reads = requests.iter().skip(skip).filter(|request| path_of(request) != CARDS);
    layout_reads
        .map(|request| {
            let limit = query_of(request, "item_limit").map(|limit| format!("={limit}")).unwrap_or_default();
            path_of(request) + &limit
        })
        .collect()
}

fn card_reads(queue: &Queue, skip: usize) -> usize {
    queue.paths(skip).iter().filter(|path| *path == CARDS).count()
}

#[test]
fn a_watchlist_row_is_added_only_without_one() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    assert!(app.config.home_watch_tonight_enabled());
    assert!(library.supports(ProviderCapability::Watchlist));
    queue.route(CARDS, 200, PICKS);
    queue.reply(200, capabilities(Some(100))).reply(200, layout(false));
    queue.reply(200, r#"{"items":[{"content_id":"movie:w","type":"movie","title":"Wanted"},{"content_id":"audiobook:x","type":"audiobook","title":"Book"}],"page":{"has_more":false}}"#);
    let rows = home(&library, false).unwrap();
    assert_eq!(reads(&queue, 0), [CAPABILITIES, "/api/v2/home/sections=20", "/api/v2/watchlist"]);
    assert_eq!(card_reads(&queue, 0), 1);
    let requests = queue.requests();
    assert!(requests.iter().all(|request| header_of(request, "X-Profile-Id") == "profile-1"));
    let watchlist = requests.iter().find(|request| path_of(request) == "/api/v2/watchlist").unwrap();
    assert_eq!(query_of(watchlist, "limit").as_deref(), Some("20"));

    // Watch Tonight first, then Bloom's Watchlist row and the profile's.
    assert_eq!(row_ids(&rows), [WATCH_TONIGHT_ROW_ID, "bloom:watchlist", "for-you", "spotlight", "classics"]);
    assert_eq!(ids(&rows[0].items), ["movie:pick"]);
    assert_eq!((rows[1].title.as_str(), ids(&rows[1].items)), ("Watchlist", vec!["movie:w"]));
    assert_eq!(ids(&rows[2].items), ["movie:a", "series:b"]);
    let alpha = &rows[2].items[0];
    assert_eq!((&alpha.media_type, alpha.media.connection_id.as_str()), (&MediaType::Movie, library.connection_id()));
    assert!(alpha.user_state.in_watchlist);
    let pilot = &rows[3].items[0];
    assert_eq!((&pilot.media_type, pilot.series_name.as_str()), (&MediaType::Episode, "Show"));

    // The profile's own row stays where the layout puts it. A refresh that is not a new Home
    // reuses the Watch Tonight row.
    let sent = queue.requests().len();
    queue.reply(200, layout(true));
    let published = publish(&library, false).unwrap();
    assert_eq!(published.len(), 1);
    assert_eq!(row_ids(&published[0]), [WATCH_TONIGHT_ROW_ID, "for-you", "spotlight", "classics", "my-list"]);
    assert_eq!(published[0].last().unwrap().title, "My List");
    assert_eq!(queue.requests().len(), sent + 1);

    // An empty watchlist adds no row, and a failed read of it keeps the profile's rows.
    queue.reply(200, layout(false)).reply(200, r#"{"items":[],"page":{"has_more":false}}"#);
    assert_eq!(home(&library, false).unwrap()[1].section_id, "for-you");
    queue.reply(200, layout(false)).reply(404, NOT_FOUND);
    assert_eq!(home(&library, false).unwrap().len(), 4);
    assert_eq!(card_reads(&queue, sent), 0);
}

#[test]
fn rows_are_capped_only_when_the_server_accepts_it() {
    let (queue, app) = silo_app();
    queue.route(CARDS, 200, PICKS);
    // Each case has its own service, so its own caches.
    let check = |replies: &[(u16, String)], reload: bool, expected: &[&str]| {
        let library = LibraryService::new(app.auth.clone()).active().unwrap();
        let sent = queue.requests().len();
        for (status, body) in replies {
            queue.reply(*status, body.clone());
        }
        let layouts = replies.iter().filter(|(status, body)| *status == 200 && body.contains("sections")).count();
        for _ in 0..layouts {
            let rows = home(&library, reload).unwrap();
            assert_eq!(rows.first().unwrap().section_id, WATCH_TONIGHT_ROW_ID);
            assert_eq!(rows.last().unwrap().section_id, "my-list");
        }
        assert_eq!(reads(&queue, sent), expected);
        assert_eq!(card_reads(&queue, sent), if reload { layouts } else { 1 });
        assert_eq!(queue.left(), 0);
    };
    let rows = || (200, layout(true));
    let capped = "/api/v2/home/sections=20";
    // A server without the cap rejects item_limit, and its capabilities are read once.
    check(&[(200, capabilities(None)), rows(), rows()], false, &[CAPABILITIES, LAYOUT, LAYOUT]);
    // A smaller server cap wins over Bloom's row size.
    check(&[(200, capabilities(Some(12))), rows()], false, &[CAPABILITIES, "/api/v2/home/sections=12"]);
    // A failed read of the capabilities still loads the rows, and the next load asks again.
    let forbidden = r#"{"type":"about:blank","title":"Forbidden","status":403}"#;
    check(
        &[(403, forbidden.into()), rows(), (200, capabilities(Some(100))), rows()],
        false,
        &[CAPABILITIES, LAYOUT, CAPABILITIES, capped],
    );
    // A server without the route has no cap; that is remembered.
    check(&[(404, NOT_FOUND.into()), rows(), rows()], false, &[CAPABILITIES, LAYOUT, LAYOUT]);
    // A remembered cap the server now rejects is dropped, and the rows are read once more. A new
    // Home reads Watch Tonight again.
    for (status, reload) in [(400, false), (422, true)] {
        let refused = json!({"type": "about:blank", "title": "Refused", "status": status}).to_string();
        check(
            &[(200, capabilities(Some(100))), (status, refused), rows(), rows()],
            reload,
            &[CAPABILITIES, capped, LAYOUT, LAYOUT],
        );
    }
}

#[test]
fn a_failed_layout_fails_home() {
    let (queue, app) = silo_app();
    app.config.set_home_watch_tonight_enabled(false);
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    queue.reply(200, capabilities(Some(100))).reply(404, NOT_FOUND);
    assert_eq!(home(&library, false).unwrap_err().http_status(), Some(404));
    assert_eq!(card_reads(&queue, 0), 0);
}

#[test]
fn watch_tonight_comes_first_unless_cold_or_off() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    assert!(library.supports_watch_tonight());
    queue.route(CAPABILITIES, 200, capabilities(Some(100))).route(LAYOUT, 200, layout(true)).route(CARDS, 200, PICKS);
    let every_row = [WATCH_TONIGHT_ROW_ID, "for-you", "spotlight", "classics", "my-list"];

    let rows = home(&library, false).unwrap();
    assert_eq!(row_ids(&rows), every_row);
    assert_eq!((rows[0].title.as_str(), ids(&rows[0].items)), ("Watch Tonight", vec!["movie:pick"]));
    let requests = queue.requests();
    let cards = requests.iter().find(|request| path_of(request) == CARDS).unwrap();
    assert_eq!(query_of(cards, "mode").as_deref(), Some("discover"));
    assert_eq!(query_of(cards, "limit").as_deref(), Some("20"));
    assert_eq!(header_of(cards, "X-Profile-Id"), "profile-1");

    // A refresh that is not a new Home reuses the row.
    assert_eq!(row_ids(&home(&library, false).unwrap()), every_row);
    assert_eq!(card_reads(&queue, 0), 1);

    // The server's generic fallback, or no picks, takes the row away.
    for none in [
        PICKS.replace(r#""is_cold":false"#, r#""is_cold":true"#),
        r#"{"items":[],"has_more":false,"paging_limited":false,"is_cold":false}"#.to_owned(),
    ] {
        queue.route(CARDS, 200, PICKS);
        assert_eq!(home(&library, true).unwrap()[0].section_id, WATCH_TONIGHT_ROW_ID);
        queue.route(CARDS, 200, none);
        let sent = queue.requests().len();
        assert_eq!(home(&library, true).unwrap()[0].section_id, "for-you");
        assert_eq!(card_reads(&queue, sent), 1);
    }

    // The layout never waits for the picks: they are added when they land.
    let gate = Gate::default();
    let held = gate.clone();
    queue.route_with(CARDS, move || {
        held.pass();
        answer(200, PICKS)
    });
    let mut published = Vec::new();
    library
        .home_rows(&HomeRequest { reload_picks: true, ..HomeRequest::default() }, |rows| {
            published.push(rows);
            gate.open();
        })
        .unwrap();
    assert_eq!(published.len(), 2);
    assert_eq!(published[0][0].section_id, "for-you");
    assert_eq!(row_ids(&published[1]), every_row);

    // A failed read keeps the row shown before.
    queue.route(CARDS, 500, FAILED);
    let sent = queue.requests().len();
    assert_eq!(home(&library, true).unwrap()[0].section_id, WATCH_TONIGHT_ROW_ID);
    assert!(card_reads(&queue, sent) >= 1);

    // Without a layout the picks still show: Home waits for the read under way.
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    queue.route_with(CARDS, || {
        std::thread::sleep(std::time::Duration::from_millis(30));
        answer(200, PICKS)
    });
    queue.route(LAYOUT, 404, NOT_FOUND);
    let published = publish(&library, false).unwrap();
    assert_eq!(published.len(), 1);
    assert_eq!(row_ids(&published[0]), [WATCH_TONIGHT_ROW_ID]);

    // Both failing, with no row known, is a failure.
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    queue.route(CARDS, 500, FAILED);
    assert_eq!(home(&library, false).unwrap_err().http_status(), Some(404));

    // Turned off, the picks are not read.
    app.config.set_home_watch_tonight_enabled(false);
    queue.route(LAYOUT, 200, layout(true)).route(CARDS, 200, PICKS);
    let sent = queue.requests().len();
    assert_eq!(home(&library, true).unwrap()[0].section_id, "for-you");
    assert_eq!(card_reads(&queue, sent), 0);
}

#[test]
fn library_rows_share_homes_row_cap() {
    let (queue, app) = silo_app();
    app.config.set_home_watch_tonight_enabled(false);
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    assert!(library.supports_library_rows());
    let sections = r#"{"sections":[
        {"id":"recent","section_type":"recently_added","title":"Recently Added","featured":false,"item_limit":20,"total_count":45,"is_custom":false,"customized":false,"items":[{"content_id":"movie:a","type":"movie","title":"Alpha"},{"content_id":"episode:x","type":"episode","title":"Pilot"}]},
        {"id":"tracks","section_type":"genre","title":"Soundtracks","featured":false,"item_limit":20,"total_count":1,"is_custom":false,"customized":false,"items":[{"content_id":"album:z","type":"album","title":"Zeta"}]},
        {"id":"crime","section_type":"genre","title":"Crime","featured":true,"item_limit":20,"total_count":1,"is_custom":false,"customized":false,"items":[{"content_id":"series:b","type":"series","title":"Bravo"}]}]}"#;
    // At a cap of 2 "recent" comes back full and counts more, so it has more; "crime" sent fewer
    // cards than the cap.
    queue.reply(200, capabilities(Some(2))).reply(200, sections).reply(200, layout(true));
    let rows = library.library_rows("lib-1").unwrap();
    assert_eq!(row_ids(&rows), ["recent", "crime"]);
    assert_eq!(ids(&rows[0].items), ["movie:a"]);
    assert_eq!((rows[0].has_more, rows[0].total_count), (true, 45));
    assert_eq!((rows[1].has_more, rows[1].featured), (false, true));
    home(&library, false).unwrap();
    assert_eq!(reads(&queue, 0), [CAPABILITIES, "/api/v2/library/lib-1/sections=2", "/api/v2/home/sections=2"]);

    // Every card of a row.
    queue.reply(200, r#"{"id":"recent","section_type":"recently_added","title":"Recently Added","featured":false,"item_limit":100,"total_count":3,"is_custom":false,"customized":false,"items":[{"content_id":"movie:a","type":"movie"},{"content_id":"movie:c","type":"movie"},{"content_id":"episode:x","type":"episode"}]}"#);
    assert_eq!(library.library_row_items("lib-1", "recent").unwrap().len(), 2);
    assert_eq!(path_of(&queue.last()), "/api/v2/library/lib-1/sections/recent/items");

    // A remembered cap the server now rejects is dropped. Without it a section answers its own
    // limit, which its items read does not exceed: a larger total claims no more cards.
    let sent = queue.requests().len();
    queue.reply(400, r#"{"type":"about:blank","title":"Bad Request","status":400}"#).reply(200, sections);
    let rows = library.library_rows("lib-1").unwrap();
    assert_eq!(reads(&queue, sent), ["/api/v2/library/lib-1/sections=2", "/api/v2/library/lib-1/sections"]);
    assert_eq!((rows[0].total_count, rows[0].has_more), (45, false));
}

/// What one Jellyfin account answers for Home, as `Account` in `WorkspaceRoutingTest`.
#[derive(Default)]
struct Shelves {
    next_up: Vec<Value>,
    resume: Vec<Value>,
    resume_status: Option<u16>,
    favorites: Vec<Value>,
    favorites_status: Option<u16>,
    recommendations: HashMap<&'static str, Vec<Value>>,
    failing_libraries: Vec<&'static str>,
    /// A library not listed holds every item asked for.
    members: HashMap<&'static str, Vec<&'static str>>,
    membership_status: Option<u16>,
    version: Option<&'static str>,
    version_status: Option<u16>,
}

impl Shelves {
    fn answer(&self, sent: &Sent) -> Option<Reply> {
        let parent = sent.query.get("ParentId").map(String::as_str).unwrap_or_default();
        let (status, body) = match sent.path.as_str() {
            "/Shows/NextUp" => (None, items(&self.next_up)),
            "/UserItems/Resume" => (self.resume_status, items(&self.resume)),
            "/System/Info/Public" => (
                self.version_status,
                json!({"Version": self.version.unwrap_or("12.0.0"), "ProductName": "Jellyfin Server"}),
            ),
            "/Movies/Recommendations" => (
                self.failing_libraries.contains(&parent).then_some(404),
                self.recommendations.get(parent).cloned().unwrap_or_default().into(),
            ),
            "/Items" if sent.query.contains_key("IsFavorite") => (self.favorites_status, items(&self.favorites)),
            "/Items" if sent.query.contains_key("Ids") => {
                let held = self.members.get(parent);
                let kept: Vec<_> = sent.query["Ids"]
                    .split(',')
                    .filter(|id| held.is_none_or(|held| held.contains(id)))
                    .map(|id| json!({"Id": id, "Type": "Movie"}))
                    .collect();
                (self.membership_status, items(&kept))
            }
            _ => return None,
        };
        Some(status.map_or_else(|| answer(200, body.to_string()), |status| answer(status, "")))
    }
}

fn items(items: &[Value]) -> Value {
    json!({"Items": items, "TotalRecordCount": items.len(), "StartIndex": 0})
}

fn movie(id: &str, name: &str) -> Value {
    json!({"Id": id, "Name": name, "Type": "Movie"})
}

fn playable(id: &str, kind: &str, position_ticks: i64, last_played: &str) -> Value {
    let mut item = json!({"Id": id, "Name": id, "Type": kind, "RunTimeTicks": 60_000_000_000_i64,
                          "UserData": {"PlaybackPositionTicks": position_ticks}});
    if !last_played.is_empty() {
        item["UserData"]["LastPlayedDate"] = last_played.into();
    }
    item
}

fn category(kind: &str, baseline: &str, items: Vec<Value>) -> Value {
    json!({"RecommendationType": kind, "BaselineItemName": baseline, "CategoryId": baseline, "Items": items})
}

/// Alice's and Bob's accounts on one Jellyfin server, signed in as Alice.
struct Jellyfin {
    servers: Servers,
    app: App,
    alice: Arc<Mutex<Shelves>>,
    bob: Arc<Mutex<Shelves>>,
}

impl Jellyfin {
    fn new() -> Self {
        let servers = Servers::new();
        let app = App::new(&servers.http);
        for id in ["alice", "bob"] {
            let saved = connection(ProviderKind::Jellyfin, id, "media.test", &format!("u-{id}"));
            app.save(&saved, &format!("token-{id}"), "", id == "alice");
            servers.add(&format!("token-{id}"), account(&format!("u-{id}"), "media.test"));
        }
        let (alice, bob) = (Arc::<Mutex<Shelves>>::default(), Arc::<Mutex<Shelves>>::default());
        let shelves = [("token-alice", alice.clone()), ("token-bob", bob.clone())];
        servers.route(move |sent| {
            shelves.iter().find(|(token, _)| *token == sent.token).and_then(|(_, shelves)| lock(shelves).answer(sent))
        });
        assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
        servers.http.clear_requests();
        Self { servers, app, alice, bob }
    }

    fn set(&self, change: impl FnOnce(&mut Shelves)) {
        change(&mut lock(&self.alice));
    }

    fn library(&self) -> Library {
        LibraryService::new(self.app.auth.clone()).active().unwrap()
    }

    /// Requests since the last call.
    fn sent(&self) -> Vec<Sent> {
        let sent = self.servers.requests();
        self.servers.http.clear_requests();
        sent
    }
}

fn recommend(library: &Library, libraries: &[&str], reload_picks: bool) -> Result<Vec<MediaRow>, ServiceError> {
    let request =
        HomeRequest { movie_library_ids: libraries.iter().map(|id| (*id).to_owned()).collect(), reload_picks };
    let mut rows = Vec::new();
    library.home_rows(&request, |published| rows = published)?;
    Ok(rows)
}

fn refs(items: &[MediaItem]) -> Vec<String> {
    items.iter().map(|item| format!("{}/{}", item.media.connection_id, item.item_id())).collect()
}

fn count(sent: &[Sent], path: &str) -> usize {
    sent.iter().filter(|request| request.path == path).count()
}

#[test]
fn jellyfin_next_up_adds_the_resume_list_and_options() {
    let server = Jellyfin::new();
    let part = playable("episode-part", "Episode", 3_000_000_000, "2026-10-31T21:00:00.0000000Z");
    server.set(|alice| {
        alice.resume =
            vec![playable("movie-half", "Movie", 6_000_000_000, "2026-10-30T20:15:00.1234567Z"), part.clone()];
        // Listed by both reads: shown once, as in progress.
        alice.next_up = vec![playable("episode-next", "Episode", 0, ""), part];
    });
    let library = server.library();
    assert!(library.supports(ProviderCapability::NextUpOptions));
    // Movies in progress join Continue Watching, last played first.
    assert_eq!(refs(&library.next_up().unwrap()), ["alice/episode-part", "alice/movie-half", "alice/episode-next"]);
    let sent = server.sent();
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|request| request.token == "token-alice"));
    let of = |sent: &[Sent], path: &str| sent.iter().find(|request| request.path == path).unwrap().query.clone();
    let next_up = of(&sent, "/Shows/NextUp");
    assert_eq!(next_up["EnableResumable"], "true");
    assert!(!next_up.contains_key("EnableRewatching") && !next_up.contains_key("NextUpDateCutoff"));
    let resume = of(&sent, "/UserItems/Resume");
    assert_eq!((resume["UserId"].as_str(), resume["Limit"].as_str()), ("u-alice", "20"));
    assert_eq!(resume["IncludeItemTypes"], "Movie,Episode");

    server.app.config.set_next_up_rewatching(true);
    server.app.config.set_next_up_cutoff_days(90);
    library.next_up().unwrap();
    let next_up = of(&server.sent(), "/Shows/NextUp");
    assert_eq!(next_up["EnableRewatching"], "true");
    let cutoff = Zoned::now().date().checked_sub(90.days()).unwrap();
    assert_eq!(next_up["NextUpDateCutoff"], format!("{cutoff}T00:00:00Z"));

    // A failed resume list leaves Next Up.
    server.set(|alice| alice.resume_status = Some(404));
    assert_eq!(refs(&library.next_up().unwrap()), ["alice/episode-part", "alice/episode-next"]);
}

#[test]
fn jellyfin_home_has_a_favorites_row_behind_its_setting() {
    let server = Jellyfin::new();
    server.set(|alice| {
        alice.favorites =
            vec![playable("series-fav", "Series", 0, "2026-10-31T10:00:00Z"), movie("movie-fav", "Loved")];
    });
    let library = server.library();
    assert!(!library.supports(ProviderCapability::Watchlist) && library.supports_favorites_row());
    let rows = home(&library, false).unwrap();
    assert_eq!((row_ids(&rows), titles(&rows)), (vec!["bloom:favorites"], vec!["Favorites"]));
    assert_eq!(refs(&rows[0].items), ["alice/series-fav", "alice/movie-fav"]);
    let sent = server.sent();
    assert_eq!((sent.len(), sent[0].path.as_str()), (1, "/Items"));
    for (name, value) in [
        ("UserId", "u-alice"),
        ("IsFavorite", "true"),
        ("IncludeItemTypes", "Movie,Series"),
        ("Recursive", "true"),
        ("SortBy", "DatePlayed,SortName"),
        ("SortOrder", "Descending,Ascending"),
        ("Limit", "20"),
    ] {
        assert_eq!(sent[0].query[name], value, "{name}");
    }
    server.set(|alice| alice.favorites.clear());
    assert_eq!(home(&library, false).unwrap(), []);
    // Turned off: no row and no read.
    server.set(|alice| alice.favorites = vec![movie("movie-fav", "Loved")]);
    server.app.config.set_home_favorites_row_enabled(false);
    server.sent();
    assert_eq!(home(&library, false).unwrap(), []);
    assert!(server.sent().is_empty());
}

#[test]
fn jellyfin_home_recommends_from_each_movie_library() {
    let server = Jellyfin::new();
    server.set(|alice| {
        alice.favorites = vec![movie("movie-fav", "Loved")];
        alice.recommendations = HashMap::from([
            (
                "lib-movies",
                vec![
                    category(
                        "SimilarToRecentlyPlayed",
                        "Heat",
                        vec![movie("m1", "Thief"), playable("series-1", "Series", 0, "")],
                    ),
                    category("HasLikedActor", "Al Pacino", vec![]),
                ],
            ),
            // From the same title: one row.
            (
                "lib-films",
                vec![
                    category("SimilarToRecentlyPlayed", "Heat", vec![movie("m1", "Thief"), movie("m2", "Collateral")]),
                    category("HasLikedDirector", "Michael Mann", vec![movie("m3", "Ali")]),
                ],
            ),
            ("lib-hidden", vec![category("SimilarToLikedItem", "Alien", vec![movie("m4", "Aliens")])]),
        ]);
    });
    let library = server.library();
    assert!(library.supports_recommendations());
    let rows = recommend(&library, &["lib-movies", "lib-films"], false).unwrap();
    // Favorites first, then movies only, each once.
    assert_eq!(titles(&rows), ["Favorites", "Because you watched Heat", "Directed by Michael Mann"]);
    assert_eq!(refs(&rows[1].items), ["alice/m1", "alice/m2"]);
    assert_eq!(refs(&rows[2].items), ["alice/m3"]);
    let mut libraries = Vec::new();
    for request in server.sent().iter().filter(|request| request.path == "/Movies/Recommendations") {
        libraries.push(request.query["ParentId"].clone());
        assert_eq!(request.query["UserId"], "u-alice");
        assert_eq!((request.query["CategoryLimit"].as_str(), request.query["ItemLimit"].as_str()), ("4", "15"));
    }
    libraries.sort();
    assert_eq!(libraries, ["lib-films", "lib-movies"]);

    // Without movie libraries there is nothing to read.
    assert_eq!(titles(&home(&library, false).unwrap()), ["Favorites"]);
    assert_eq!(count(&server.sent(), "/Movies/Recommendations"), 0);
    server.app.config.set_home_recommendations_enabled(false);
    assert_eq!(titles(&recommend(&library, &["lib-movies"], false).unwrap()), ["Favorites"]);
    let sent = server.sent();
    assert_eq!((sent.len(), sent[0].path.as_str()), (1, "/Items"));
    // Both off: no reads at all.
    server.app.config.set_home_favorites_row_enabled(false);
    assert_eq!(recommend(&library, &["lib-movies"], false).unwrap(), []);
    assert!(server.sent().is_empty());
}

#[test]
fn jellyfin_recommendation_reads_fail_alone() {
    let server = Jellyfin::new();
    server.set(|alice| {
        alice.favorites = vec![movie("movie-fav", "Loved")];
        alice.recommendations = HashMap::from([
            ("lib-movies", vec![category("SimilarToRecentlyPlayed", "Heat", vec![movie("m1", "Thief")])]),
            ("lib-films", vec![category("HasLikedActor", "Al Pacino", vec![movie("m2", "Serpico")])]),
        ]);
        alice.failing_libraries = vec!["lib-films"];
    });
    let library = server.library();
    let shown = || recommend(&library, &["lib-movies", "lib-films"], false);
    assert_eq!(titles(&shown().unwrap()), ["Favorites", "Because you watched Heat"]);
    server.set(|alice| alice.favorites_status = Some(404));
    assert_eq!(titles(&shown().unwrap()), ["Because you watched Heat"]);
    // Every read fails, so Home keeps the rows it shows.
    server.set(|alice| alice.failing_libraries.push("lib-movies"));
    assert_eq!(shown().unwrap_err().http_status(), Some(404));
}

#[test]
fn recommendations_stay_with_their_account() {
    let server = Jellyfin::new();
    server.app.config.set_home_favorites_row_enabled(false);
    server.set(|alice| {
        alice.recommendations = HashMap::from([(
            "lib-movies",
            vec![category("SimilarToRecentlyPlayed", "Heat", vec![movie("m1", "Thief")])],
        )]);
    });
    lock(&server.bob).recommendations =
        HashMap::from([("lib-movies", vec![category("SimilarToLikedItem", "Alien", vec![movie("m9", "Aliens")])])]);
    let service = LibraryService::new(server.app.auth.clone());
    let alice = service.active().unwrap();
    assert_eq!(titles(&recommend(&alice, &["lib-movies"], false).unwrap()), ["Because you watched Heat"]);
    assert_eq!(server.app.auth.activate("bob"), Ok(SignIn::Done));
    // Alice's connection is not in use any more.
    assert_eq!(recommend(&alice, &["lib-movies"], true), Err(ServiceError::SessionChanged));
    let bob = service.active().unwrap();
    let rows = recommend(&bob, &["lib-movies"], false).unwrap();
    assert_eq!(titles(&rows), ["More like Alien"]);
    assert_eq!(refs(&rows[0].items), ["bob/m9"]);
}

#[test]
fn jellyfin_recommendations_stay_in_the_shown_libraries() {
    let server = Jellyfin::new();
    server.app.config.set_home_favorites_row_enabled(false);
    // A parent picks the seed titles only: people's films come from every library.
    server.set(|alice| {
        let pacino = vec![movie("m1", "Heat"), movie("hidden-1", "Scarface")];
        alice.recommendations.insert(
            "lib-movies",
            vec![
                category("HasLikedActor", "Al Pacino", pacino),
                category("HasLikedDirector", "Brian De Palma", vec![movie("hidden-2", "Carrie")]),
            ],
        );
        alice.members.insert("lib-movies", vec!["m1"]);
    });
    let library = server.library();
    let rows = recommend(&library, &["lib-movies"], false).unwrap();
    assert_eq!(titles(&rows), ["Starring Al Pacino"]);
    assert_eq!(refs(&rows[0].items), ["alice/m1"]);
    let sent = server.sent();
    let membership: Vec<_> = sent.iter().filter(|request| request.query.contains_key("Ids")).collect();
    assert_eq!(membership.len(), 1);
    assert_eq!(membership[0].query["ParentId"], "lib-movies");
    assert_eq!(membership[0].query["Ids"], "m1,hidden-1,hidden-2");
    assert_eq!(membership[0].query["Recursive"], "true");

    // A failed membership read keeps only what is known to lie in these libraries.
    server.set(|alice| {
        alice.membership_status = Some(404);
        alice.members.insert("lib-movies", vec!["m1", "hidden-1"]);
    });
    let rows = recommend(&library, &["lib-movies"], true).unwrap();
    assert_eq!(titles(&rows), ["Starring Al Pacino"]);
    assert_eq!(refs(&rows[0].items), ["alice/m1"]);
    // For other libraries nothing is known yet.
    server.set(|alice| {
        let pacino = category("HasLikedActor", "Al Pacino", vec![movie("m1", "Heat")]);
        alice.recommendations.insert("lib-films", vec![pacino]);
    });
    assert_eq!(recommend(&library, &["lib-films"], false).unwrap(), []);
}

#[test]
fn similar_rows_are_hidden_on_jellyfin_10_11() {
    let server = Jellyfin::new();
    server.app.config.set_home_favorites_row_enabled(false);
    server.set(|alice| {
        alice.version = Some("10.11.10");
        alice.recommendations.insert(
            "lib-movies",
            vec![
                category("SimilarToRecentlyPlayed", "Heat", vec![movie("m1", "Thief")]),
                category("SimilarToLikedItem", "Alien", vec![movie("m2", "Aliens")]),
                category("HasLikedActor", "Al Pacino", vec![movie("m3", "Serpico")]),
            ],
        );
    });
    // 10.11 fills "similar to" rows with arbitrary movies: only the people rows show.
    let library = server.library();
    assert_eq!(titles(&recommend(&library, &["lib-movies"], false).unwrap()), ["Starring Al Pacino"]);
    assert_eq!(count(&server.sent(), "/System/Info/Public"), 1);
    recommend(&library, &["lib-movies"], true).unwrap();
    let sent = server.sent();
    assert_eq!((count(&sent, "/Movies/Recommendations"), count(&sent, "/System/Info/Public")), (1, 0));

    // A failed version read hides them too, and is asked again next time.
    let other = server.library();
    server.set(|alice| alice.version_status = Some(404));
    assert_eq!(titles(&recommend(&other, &["lib-movies"], false).unwrap()), ["Starring Al Pacino"]);
    server.set(|alice| (alice.version, alice.version_status) = (Some("12.0.0"), None));
    server.sent();
    assert_eq!(
        titles(&recommend(&other, &["lib-movies"], false).unwrap()),
        ["Because you watched Heat", "More like Alien", "Starring Al Pacino"]
    );
    assert_eq!(count(&server.sent(), "/System/Info/Public"), 1);
}

#[test]
fn jellyfin_recommendations_are_reused_until_asked_again() {
    let server = Jellyfin::new();
    let offer = |library: &'static str, kind: &str, name: &str, id: &str| {
        let row = category(kind, name, vec![movie(id, id)]);
        server.set(|alice| drop(alice.recommendations.insert(library, vec![row])));
    };
    server.set(|alice| alice.favorites = vec![movie("movie-fav", "Loved")]);
    offer("lib-movies", "HasLikedActor", "Al Pacino", "m1");
    let library = server.library();
    let shown = |libraries: &[&str], reload| {
        let rows = recommend(&library, libraries, reload).unwrap();
        rows.into_iter().map(|row| row.title).collect::<Vec<_>>()
    };
    assert_eq!(shown(&["lib-movies"], false), ["Favorites", "Starring Al Pacino"]);
    // The server would answer other rows now: it picks at random.
    offer("lib-movies", "HasLikedDirector", "Michael Mann", "m2");
    server.sent();
    assert_eq!(shown(&["lib-movies"], false), ["Favorites", "Starring Al Pacino"]);
    let sent = server.sent();
    assert_eq!((sent.len(), sent[0].query["IsFavorite"].as_str()), (1, "true"));
    assert_eq!(shown(&["lib-movies"], true), ["Favorites", "Directed by Michael Mann"]);
    assert_eq!(count(&server.sent(), "/Movies/Recommendations"), 1);

    // A plain refresh after a reload that failed reads again, not what the reload replaces.
    server.set(|alice| alice.failing_libraries = vec!["lib-movies"]);
    shown(&["lib-movies"], true);
    server.set(|alice| alice.failing_libraries.clear());
    offer("lib-movies", "HasLikedActor", "Robert De Niro", "m3");
    assert_eq!(shown(&["lib-movies"], false), ["Favorites", "Starring Robert De Niro"]);
    offer("lib-movies", "HasLikedDirector", "Michael Mann", "m2");
    shown(&["lib-movies"], true);

    // Other libraries shown: read.
    offer("lib-films", "HasLikedActor", "Bruce Willis", "m5");
    server.sent();
    assert_eq!(
        shown(&["lib-movies", "lib-films"], false),
        ["Favorites", "Directed by Michael Mann", "Starring Bruce Willis"]
    );
    assert_eq!(count(&server.sent(), "/Movies/Recommendations"), 2);
    // The same in another order: the rows follow, without a read.
    assert_eq!(
        shown(&["lib-films", "lib-movies"], false),
        ["Favorites", "Starring Bruce Willis", "Directed by Michael Mann"]
    );
    assert_eq!(count(&server.sent(), "/Movies/Recommendations"), 0);
}

#[test]
fn a_failed_library_keeps_its_last_recommendations() {
    let server = Jellyfin::new();
    server.app.config.set_home_favorites_row_enabled(false);
    server.set(|alice| {
        alice.recommendations = HashMap::from([
            ("lib-movies", vec![category("HasLikedActor", "Al Pacino", vec![movie("m1", "Heat")])]),
            ("lib-films", vec![category("HasLikedDirector", "Michael Mann", vec![movie("m2", "Thief")])]),
        ]);
    });
    let library = server.library();
    let libraries = ["lib-movies", "lib-films"];
    let rows = recommend(&library, &libraries, false).unwrap();
    assert_eq!(titles(&rows), ["Starring Al Pacino", "Directed by Michael Mann"]);
    server.set(|alice| {
        alice.failing_libraries = vec!["lib-films"];
        let niro = category("HasLikedActor", "Robert De Niro", vec![movie("m3", "Ronin")]);
        alice.recommendations.insert("lib-movies", vec![niro]);
    });
    let rows = recommend(&library, &libraries, true).unwrap();
    assert_eq!(titles(&rows), ["Starring Robert De Niro", "Directed by Michael Mann"]);
    // That read is not reused: the next refresh asks again.
    server.sent();
    recommend(&library, &libraries, false).unwrap();
    assert_eq!(count(&server.sent(), "/Movies/Recommendations"), 2);
}
