//! Ports the service cases of `tests/SiloCatalogServiceTest.cpp` and
//! `tests/WorkspaceRoutingTest.cpp` about search, ratings, the calendar, history, taste seeding,
//! shuffles and detail artwork.

mod support;

use std::sync::Arc;
use std::time::Duration;

use bloom_http::Method;
use bloom_models::jiff::civil::Date;
use bloom_models::jiff::tz::TimeZone;
use bloom_models::jiff::{ToSpan, Zoned};
use bloom_models::provider::{ProviderCapability, ProviderKind};
use bloom_models::{
    Airing, CollectionKind, LibraryKind, LibrarySort, MediaRef, MediaType, ShuffleScope, ShuffleScopeKind,
    hero_backdrops,
};
use bloom_services::auth::SignIn;
use bloom_services::library::{Detail, ItemQuery, RatingScale, next_airing_for};
use bloom_services::{Library, LibraryEvent, LibraryService, ServiceError};
use serde_json::{Value, json};
use support::servers::{Servers, account};
use support::*;

const SEARCH_CAPABILITIES: &str = "/api/v2/catalog/search/capabilities";
const PEOPLE: &str = "/api/v2/catalog/people";
const LETTERS: &str = "/api/v2/catalog/letters";
const FOUND: &str =
    r#"{"items":[{"id":"7","name":"Al Pacino","photo_url":"https://cdn.example.test/7.jpg"},{"id":"9"}]}"#;

fn problem_body(status: u16) -> String {
    json!({"type": "about:blank", "title": "Problem", "status": status}).to_string()
}

fn search_capabilities(people: bool, letters: bool) -> String {
    let mut document = json!({"revision": "r1", "state": "available", "allowed": true});
    if people {
        document["people_media_scope"] = true.into();
    }
    if letters {
        document["letter_index"] = true.into();
    }
    document.to_string()
}

/// A service with nothing read yet.
fn fresh(app: &App) -> Library {
    LibraryService::new(app.auth.clone()).active().unwrap()
}

#[test]
fn people_search_follows_the_search_capability() {
    let (queue, app) = silo_app();
    let library = fresh(&app);
    queue.reply(200, search_capabilities(true, false)).reply(200, FOUND).reply(200, FOUND);
    // The nameless entry is dropped.
    let people = library.search_people("  pacino ", 20).unwrap();
    assert_eq!(people.iter().map(|person| person.media.item_id.as_str()).collect::<Vec<_>>(), ["7"]);
    let search = queue.last();
    for (name, value) in [("q", "pacino"), ("limit", "20"), ("media_scope", "video")] {
        assert_eq!(query_of(&search, name).as_deref(), Some(value));
    }
    library.search_people("pacino", 20).unwrap();
    assert_eq!(queue.paths(0), [SEARCH_CAPABILITIES, PEOPLE, PEOPLE]);

    // A server that cannot limit the search shows no people and is not asked for any.
    let library = fresh(&app);
    let sent = queue.requests().len();
    queue.reply(200, search_capabilities(false, false));
    assert_eq!(library.search_people("pacino", 20), Ok(Vec::new()));
    assert_eq!(library.search_people("pacino", 20), Ok(Vec::new()));
    assert_eq!(queue.paths(sent), [SEARCH_CAPABILITIES]);

    // A failed read of the capability fails that search only. Later ones, every keystroke, show
    // no people instead of asking again.
    let library = fresh(&app);
    let sent = queue.requests().len();
    queue.reply(403, problem_body(403));
    assert_eq!(library.search_people("pacino", 20).unwrap_err().http_status(), Some(403));
    assert_eq!(library.search_people("pacin", 20), Ok(Vec::new()));
    assert_eq!(library.search_people("pacino", 20), Ok(Vec::new()));
    assert_eq!(queue.paths(sent), [SEARCH_CAPABILITIES]);
    // After a while it is asked again.
    app.timers.advance(Duration::from_secs(5 * 60));
    queue.reply(200, search_capabilities(true, false)).reply(200, FOUND);
    assert_eq!(library.search_people("pacino", 20).unwrap().len(), 1);
}

fn by_title(sort: LibrarySort) -> ItemQuery {
    ItemQuery {
        parent_id: "lib-1".into(),
        include_item_types: vec!["Movie".into()],
        recursive: true,
        sort_by: sort,
        start_index: 100,
        limit: 100,
        ..ItemQuery::default()
    }
}

#[test]
fn people_and_letters_share_one_capability_read() {
    let (queue, app) = silo_app();
    let library = fresh(&app);
    let letters =
        r#"{"total":1,"letters":[{"letter":"A","count":1,"position":0}],"runs":[{"letter":"A","position":0}]}"#;
    let gate = Gate::default();
    let held = gate.clone();
    queue.route(PEOPLE, 200, FOUND).route(LETTERS, 200, letters).route_with(SEARCH_CAPABILITIES, move || {
        held.pass();
        answer(200, search_capabilities(true, true))
    });
    std::thread::scope(|scope| {
        let people = scope.spawn(|| library.search_people("pacino", 20));
        let index = scope.spawn(|| library.letters(&by_title(LibrarySort::Title)));
        eventually("the capability read", || !queue.requests().is_empty());
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(queue.paths(0), [SEARCH_CAPABILITIES]);
        gate.open();
        assert_eq!(people.join().unwrap().unwrap().len(), 1);
        assert_eq!(index.join().unwrap().unwrap().total, 1);
    });
    library.search_people("pacin", 20).unwrap();
    library.letters(&by_title(LibrarySort::Title)).unwrap();
    assert_eq!(queue.requests().len(), 5);
    assert_eq!(queue.paths(3), [PEOPLE, LETTERS]);
}

#[test]
fn letters_are_read_only_where_the_server_has_an_index() {
    let (queue, app) = silo_app();
    let library = fresh(&app);
    let letters = r#"{"total":3,"letters":[{"letter":"A","count":2,"position":0},{"letter":"B","count":1,"position":2}],"runs":[{"letter":"A","position":0},{"letter":"B","position":2}]}"#;
    queue.reply(200, search_capabilities(false, true)).reply(200, letters).reply(200, letters);
    let index = library.letters(&by_title(LibrarySort::Title)).unwrap();
    assert_eq!((index.total, index.letters.len()), (3, 2));
    let sent = queue.last();
    assert_eq!(sent.method, Method::Post);
    assert_eq!(body_of(&sent)["library_id"], "lib-1");
    assert!(body_of(&sent).get("seek").is_none());
    library.letters(&by_title(LibrarySort::Title)).unwrap();
    assert_eq!(queue.paths(0), [SEARCH_CAPABILITIES, LETTERS, LETTERS]);
    // Other sorts fail at once, without a request.
    assert!(matches!(library.letters(&by_title(LibrarySort::DateAdded)), Err(ServiceError::Unsupported(_))));
    assert_eq!(queue.requests().len(), 3);

    // A server without the index is never asked for it.
    let library = fresh(&app);
    queue.reply(200, search_capabilities(false, false));
    for _ in 0..2 {
        assert!(matches!(library.letters(&by_title(LibrarySort::Title)), Err(ServiceError::Unsupported(_))));
    }
    assert_eq!(queue.paths(3), [SEARCH_CAPABILITIES]);

    // A failed capability read is not repeated on the next load.
    let library = fresh(&app);
    let before = queue.requests().len();
    queue.reply(503, problem_body(503)).reply(503, problem_body(503)).reply(503, problem_body(503));
    assert!(library.letters(&by_title(LibrarySort::Title)).is_err());
    let after = queue.requests().len();
    assert!(after > before);
    assert!(library.letters(&by_title(LibrarySort::Title)).is_err());
    assert_eq!(queue.requests().len(), after);
    assert!(queue.paths(before).iter().all(|path| path == SEARCH_CAPABILITIES));
}

#[test]
fn jellyfin_has_no_library_rows_and_indexes_its_own_list() {
    let (queue, app) = jellyfin_app();
    let library = fresh(&app);
    assert!(!library.supports_library_rows());
    assert_eq!(library.library_rows("lib-1"), Ok(Vec::new()));
    assert!(queue.requests().is_empty());
    // The list is counted first. Past the threshold it is not downloaded.
    queue.reply(200, r#"{"Items":[],"TotalRecordCount":5001}"#);
    assert!(library.letters(&by_title(LibrarySort::Title)).is_err());
    assert_eq!(queue.requests().len(), 1);
    assert_eq!(query_of(&queue.last(), "Limit").as_deref(), Some("0"));
    // A small list is read whole, in one attempt.
    let unavailable = r#"{"title":"Unavailable"}"#;
    queue.reply(200, r#"{"Items":[],"TotalRecordCount":2}"#).reply(503, unavailable);
    assert!(library.letters(&by_title(LibrarySort::Title)).is_err());
    assert_eq!(queue.requests().len(), 3);
    assert_eq!(query_of(&queue.last(), "Limit"), None);
    assert_eq!(query_of(&queue.last(), "Fields").as_deref(), Some("SortName"));
    queue.reply(200, r#"{"Items":[],"TotalRecordCount":2}"#);
    queue
        .reply(200, r#"{"Items":[{"Id":"1","SortName":"alien"},{"Id":"2","SortName":"brazil"}],"TotalRecordCount":2}"#);
    assert_eq!(library.letters(&by_title(LibrarySort::Title)).unwrap().letters.len(), 2);
    assert_eq!(queue.requests().len(), 5);
}

/// Libraries of one Jellyfin account with a title "Heist" each: `(library, collection type)`.
fn heists(libraries: &'static [(&'static str, &'static str)]) -> (Servers, App) {
    let servers = Servers::new();
    let app = App::new(&servers.http);
    app.save(&connection(ProviderKind::Jellyfin, "alice", "media.test", "u-alice"), "token-alice", "", true);
    servers.add("token-alice", account("u-alice", "media.test"));
    servers.route(move |sent| match sent.path.as_str() {
        "/UserViews" => {
            let views: Vec<_> = libraries
                .iter()
                .map(|(id, kind)| json!({"Id": id, "Name": id, "Type": "CollectionFolder", "CollectionType": kind}))
                .collect();
            Some(answer(200, json!({"Items": views}).to_string()))
        }
        "/Items" => {
            let within = sent.query.get("ParentId");
            let found: Vec<_> = libraries
                .iter()
                .filter(|(id, _)| within.is_none_or(|within| within == id))
                .map(|(id, _)| json!({"Id": format!("in-{id}"), "Name": "Heist", "Type": "Movie"}))
                .collect();
            Some(answer(200, json!({"Items": found, "TotalRecordCount": found.len()}).to_string()))
        }
        _ => None,
    });
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
    servers.http.clear_requests();
    (servers, app)
}

fn searched(servers: &Servers) -> Vec<Option<String>> {
    let searches = servers.requests().into_iter().filter(|sent| sent.path == "/Items");
    let mut scopes: Vec<_> = searches.map(|sent| sent.query.get("ParentId").cloned()).collect();
    scopes.sort();
    scopes
}

#[test]
fn unsupported_libraries_leave_views_and_search() {
    let (servers, app) = heists(&[("lib-movies", "movies"), ("lib-music", "music")]);
    // Searching before the libraries are known lists them first.
    let found = fresh(&app).search("Heist", 50, &[]).unwrap();
    assert_eq!(ids(&found.movies), ["in-lib-movies"]);
    let library = fresh(&app);
    let views = library.libraries().unwrap();
    assert_eq!(
        views.iter().map(|view| (view.library_id(), view.library_kind)).collect::<Vec<_>>(),
        [("lib-movies", Some(LibraryKind::Movies))]
    );
    servers.http.clear_requests();
    assert_eq!(ids(&library.search("Heist", 50, &[]).unwrap().movies), ["in-lib-movies"]);
    assert_eq!(searched(&servers), [Some("lib-movies".to_owned())]);
}

#[test]
fn excluded_libraries_are_not_searched() {
    let (servers, app) = heists(&[("lib-movies", "movies"), ("lib-kids", "movies"), ("lib-films", "movies")]);
    let library = fresh(&app);
    let found = library.search("Heist", 50, &["lib-kids".into()]).unwrap();
    assert_eq!(ids(&found.movies), ["in-lib-movies", "in-lib-films"]);
    assert_eq!(searched(&servers), [Some("lib-films".to_owned()), Some("lib-movies".to_owned())]);
    servers.http.clear_requests();
    // Without any, one search covers them all.
    assert_eq!(library.search("Heist", 50, &[]).unwrap().movies.len(), 3);
    assert_eq!(searched(&servers), [None]);
}

#[test]
fn not_interested_follows_the_profiles_capability() {
    let (queue, app) = silo_app();
    let service = LibraryService::new(app.auth.clone());
    let events = library_events(&service);
    let library = service.active().unwrap();
    assert!(!library.supports_not_interested());
    // Pages asking at the same time share the read.
    queue.route("/api/v2/capabilities/not-interested", 200, r#"{"revision":"r1","state":"available","allowed":true}"#);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| assert_eq!(library.load_not_interested_support(), Ok(true)));
        }
    });
    assert!(library.supports_not_interested());
    assert_eq!(library.load_not_interested_support(), Ok(true));
    assert_eq!(queue.requests().len(), 1);
    assert_eq!(header_of(&queue.last(), "X-Profile-Id"), "profile-1");
    assert!(lock(&events).contains(&LibraryEvent::SupportChanged { connection_id: library.connection_id().into() }));
    lock(&events).clear();

    queue.reply(204, "").reply(204, "");
    library.set_not_interested("movie:heat-1995", true).unwrap();
    let mark = queue.last();
    assert_eq!((mark.method, path_of(&mark).as_str()), (Method::Put, "/api/v2/not-interested/movie%3Aheat-1995"));
    assert_eq!(header_of(&mark, "X-Profile-Id"), "profile-1");
    assert!(mark.body.unwrap_or_default().is_empty());
    library.set_not_interested("movie:heat-1995", false).unwrap();
    assert_eq!(queue.last().method, Method::Delete);
    let media = MediaRef::new(library.connection_id(), "movie:heat-1995");
    let changed = |not_interested| LibraryEvent::NotInterestedChanged { media: media.clone(), not_interested };
    assert_eq!(*lock(&events), [changed(true), changed(false)]);
    queue.reply(422, problem_body(422));
    assert_eq!(library.set_not_interested("episode:x", true).unwrap_err().http_status(), Some(422));
    assert_eq!(lock(&events).len(), 2);
}

#[test]
fn a_capability_read_the_session_outlived_is_asked_again() {
    let (queue, app) = silo_app();
    let app = Arc::new(app);
    let service = LibraryService::new(app.auth.clone());
    let allowed = r#"{"revision":"r1","state":"available","allowed":true}"#;
    let (other, server) = (app.clone(), queue.clone());
    queue.during(move || replace_silo_account(&server, &other), answer(200, allowed));
    assert_eq!(service.active().unwrap().load_not_interested_support(), Err(ServiceError::SessionChanged));
    let current = service.active().unwrap();
    assert!(!current.supports_not_interested());
    queue.reply(200, allowed);
    assert_eq!(current.load_not_interested_support(), Ok(true));
}

#[test]
fn star_ratings_never_repeat_and_hide_when_unavailable() {
    let (queue, app) = silo_app();
    let service = LibraryService::new(app.auth.clone());
    let events = library_events(&service);
    let library = service.active().unwrap();
    // Silo has no capability document for ratings.
    assert_eq!(library.rating_scale(), Some(RatingScale::Stars));
    assert!(queue.requests().is_empty());
    let media = MediaRef::new(library.connection_id(), "movie:heat-1995");
    queue.reply(204, "").reply(204, "");
    library.set_rating("movie:heat-1995", 4).unwrap();
    let rate = queue.last();
    assert_eq!((rate.method, path_of(&rate).as_str()), (Method::Put, "/api/v2/ratings/movie%3Aheat-1995"));
    assert_eq!(header_of(&rate, "X-Profile-Id"), "profile-1");
    assert_eq!(body_of(&rate), json!({"rating": 4}));
    library.set_rating("movie:heat-1995", 0).unwrap();
    assert_eq!(queue.last().method, Method::Delete);
    let changed = |rating| LibraryEvent::RatingChanged { media: media.clone(), rating };
    assert_eq!(*lock(&events), [changed(4), changed(0)]);

    // An ordinary refusal is reported once and keeps the stars.
    queue.reply(422, problem_body(422));
    assert_eq!(library.set_rating("movie:heat-1995", 2).unwrap_err().http_status(), Some(422));
    assert_eq!((queue.requests().len(), lock(&events).len()), (3, 2));
    assert_eq!(library.rating_scale(), Some(RatingScale::Stars));
    // No ratings service: fails once and hides them.
    queue.reply(503, problem_body(503));
    assert_eq!(library.set_rating("movie:heat-1995", 3).unwrap_err().http_status(), Some(503));
    assert_eq!(queue.requests().len(), 4);
    assert_eq!(
        lock(&events).last(),
        Some(&LibraryEvent::SupportChanged { connection_id: library.connection_id().into() })
    );
    assert_eq!(library.rating_scale(), None);
}

#[test]
fn a_rating_fails_when_the_session_changes() {
    let (queue, app) = silo_app();
    let app = Arc::new(app);
    let service = LibraryService::new(app.auth.clone());
    let events = library_events(&service);
    let (other, server) = (app.clone(), queue.clone());
    queue.during(move || replace_silo_account(&server, &other), answer(204, ""));
    assert_eq!(service.active().unwrap().set_rating("movie:heat-1995", 4), Err(ServiceError::SessionChanged));
    assert!(lock(&events).iter().all(|event| !matches!(event, LibraryEvent::RatingChanged { .. })));
}

#[test]
fn jellyfin_rates_by_likes() {
    let (queue, app) = jellyfin_app();
    let library = fresh(&app);
    assert_eq!(library.rating_scale(), Some(RatingScale::Likes));
    assert!(queue.requests().is_empty());
    queue.reply(200, r#"{"Likes":false}"#);
    library.set_rating("movie-1", -1).unwrap();
    assert_eq!((queue.last().method, path_of(&queue.last()).as_str()), (Method::Post, "/UserItems/movie-1/Rating"));
}

#[test]
fn because_watched_has_its_own_route_or_similar_titles() {
    let (queue, app) = silo_app();
    queue.reply(
        200,
        r#"{"items":[{"content_id":"movie:ronin-1998","type":"movie","title":"Ronin"}],"page":{"next_cursor":null}}"#,
    );
    assert_eq!(ids(&fresh(&app).because_watched("movie:heat-1995", 12).unwrap()), ["movie:ronin-1998"]);
    let sent = queue.last();
    assert_eq!(path_of(&sent), "/api/v2/recommendations/because-watched/movie%3Aheat-1995");
    assert_eq!(query_of(&sent, "limit").as_deref(), Some("12"));
    assert_eq!(header_of(&sent, "X-Profile-Id"), "profile-1");

    let (queue, app) = jellyfin_app();
    let library = fresh(&app);
    queue.reply(200, r#"{"Items":[{"Id":"movie-2","Name":"Ronin","Type":"Movie"}],"TotalRecordCount":1}"#);
    assert_eq!(ids(&library.because_watched("movie-1", 6).unwrap()), ["movie-2"]);
    assert_eq!(path_of(&queue.last()), "/Items/movie-1/Similar");
    assert_eq!(query_of(&queue.last(), "Limit").as_deref(), Some("6"));
    queue.reply(404, NOT_FOUND);
    assert_eq!(library.because_watched("movie-1", 6).unwrap_err().http_status(), Some(404));
}

fn calendar(day: Date) -> String {
    let event = |series: &str, episode: i32| {
        json!({"content_id": format!("episode:{series}-{episode}"), "type": "episode", "title": series,
               "series_id": format!("series:{series}"), "season_number": 1, "episode_number": episode,
               "air_date": day.to_string(), "local_air_date": day.to_string(), "watched": false, "badges": []})
    };
    json!({"events": [{"date": day.to_string(), "items": [event("a", 2), event("b", 5)]}]}).to_string()
}

fn today() -> Date {
    Zoned::now().date()
}

fn in_days(days: i32) -> Date {
    today().checked_add(days.days()).unwrap()
}

#[test]
fn next_airings_share_and_keep_one_calendar() {
    const CALENDAR: &str = "/api/v2/calendar";
    let (queue, app) = silo_app();
    let library = fresh(&app);
    assert!(library.supports_upcoming_airings());
    // A failed read is not kept.
    queue.reply(404, r#"{"type":"about:blank","status":404}"#);
    assert_eq!(library.next_airing("series:a").unwrap_err().http_status(), Some(404));
    let gate = Gate::default();
    let held = gate.clone();
    queue.route_with(CALENDAR, move || {
        held.pass();
        answer(200, calendar(in_days(3)))
    });
    let episode = |series: &str| library.next_airing(series).unwrap().and_then(|airing| airing.episode_number);
    std::thread::scope(|scope| {
        let waiting: Vec<_> =
            ["series:a", "series:b", "series:a"].map(|series| scope.spawn(move || episode(series))).into();
        eventually("the calendar read", || queue.requests().len() == 2);
        std::thread::sleep(Duration::from_millis(20));
        gate.open();
        let found: Vec<_> = waiting.into_iter().map(|thread| thread.join().unwrap()).collect();
        assert_eq!(found, [Some(2), Some(5), Some(2)]);
    });
    assert_eq!(episode("series:c"), None);
    assert_eq!(episode("series:b"), Some(5));
    assert_eq!(queue.requests().len(), 2);
    assert_eq!(path_of(&queue.last()), CALENDAR);
    assert_eq!(query_of(&queue.last(), "start"), Some(today().to_string()));
    assert_eq!(header_of(&queue.last(), "X-Profile-Id"), "profile-1");
    // It is read again after a while, and by a new session.
    app.timers.advance(Duration::from_secs(12 * 60));
    assert_eq!(episode("series:a"), Some(2));
    assert_eq!(queue.requests().len(), 3);
    replace_silo_account(&queue, &app);
    let sent = queue.requests().len();
    fresh(&app).next_airing("series:a").unwrap();
    assert_eq!(queue.paths(sent), [CALENDAR]);
}

#[test]
fn the_upcoming_page_reads_its_preset() {
    let (queue, app) = silo_app();
    let app = Arc::new(app);
    let library = fresh(&app);
    queue.reply(200, calendar(in_days(1)));
    let upcoming = library.upcoming_airings("following").unwrap();
    let sent = queue.last();
    assert_eq!(path_of(&sent), "/api/v2/calendar");
    assert_eq!(query_of(&sent, "start"), Some(today().to_string()));
    assert_eq!(query_of(&sent, "end"), Some(in_days(30).to_string()));
    assert_eq!(query_of(&sent, "filter").as_deref(), Some("following"));
    assert!(query_of(&sent, "timezone").is_some_and(|zone| !zone.is_empty()));
    assert_eq!(header_of(&sent, "X-Profile-Id"), "profile-1");
    assert_eq!(upcoming.airings.len(), 2);
    assert_eq!(upcoming.airings[0].connection_id, library.connection_id());
    assert_eq!(upcoming.airings[0].series_name, "a");
    assert!(upcoming.filterable);
    queue.reply(404, r#"{"type":"about:blank","status":404}"#);
    assert_eq!(library.upcoming_airings("trending").unwrap_err().http_status(), Some(404));
    let (other, server) = (app.clone(), queue.clone());
    queue.during(move || replace_silo_account(&server, &other), answer(200, calendar(today())));
    assert_eq!(library.upcoming_airings("everything"), Err(ServiceError::SessionChanged));
}

/// The system zone is the process', so this runs itself again in one with a whole-hour offset.
#[test]
fn a_zone_the_server_does_not_know_is_sent_as_an_offset() {
    const INNER: &str = "BLOOM_TEST_IN_TOKYO";
    if std::env::var_os(INNER).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_zone_the_server_does_not_know_is_sent_as_an_offset"])
            .env(INNER, "1")
            .env("TZ", "Asia/Tokyo")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    if Zoned::now().time_zone().iana_name() != Some("Asia/Tokyo") {
        // Without zone data Bloom sends the offset at once.
        return;
    }
    let (queue, app) = silo_app();
    queue.reply(422, r#"{"type":"https://silo.example.test/problems/validation_failed","status":422,"errors":[{"location":"query.timezone","code":"invalid"}]}"#);
    queue.reply(200, calendar(in_days(2)));
    assert_eq!(fresh(&app).next_airing("series:b").unwrap().unwrap().episode_number, Some(5));
    let zones: Vec<_> = queue.requests().iter().map(|sent| query_of(sent, "timezone").unwrap()).collect();
    // Etc/GMT zones invert the sign: UTC+9 is Etc/GMT-9.
    assert_eq!(zones, ["Asia/Tokyo", "Etc/GMT-9"]);
}

#[test]
fn the_next_airing_is_the_earliest_still_ahead() {
    let airing = |series: &str, episode: i32, day: &str, instant: &str| Airing {
        series_id: format!("series:{series}"),
        season_number: Some(1),
        episode_number: Some(episode),
        air_date: day.into(),
        air_at: instant.into(),
        ..Airing::default()
    };
    let now = "2026-11-05T12:00:00Z".parse::<bloom_models::jiff::Timestamp>().unwrap().to_zoned(TimeZone::UTC);
    let next = |airings: &[Airing], series: &str, days| {
        next_airing_for(airings, &format!("series:{series}"), &now, days).and_then(|airing| airing.episode_number)
    };
    let airings = [
        // Aired earlier today.
        airing("a", 1, "2026-11-05", "2026-11-05T02:00:00Z"),
        airing("b", 7, "2026-11-05", "2026-11-05T20:00:00Z"),
        airing("a", 3, "2026-11-12", "2026-11-12T20:00:00Z"),
        airing("a", 2, "2026-11-06", ""),
        // One without a time counts for the whole of its day.
        airing("d", 4, "2026-11-05", ""),
    ];
    assert_eq!(next(&airings, "a", None), Some(2));
    assert_eq!(next(&airings, "b", None), Some(7));
    assert_eq!(next(&airings, "c", None), None);
    assert_eq!(next(&airings, "d", None), Some(4));
    let far = [
        airing("e", 1, "2026-12-06", ""),
        airing("f", 1, "2026-12-05", ""),
        airing("g", 1, "2026-12-15", "2026-12-15T12:00:00Z"),
    ];
    assert_eq!(next(&far, "e", Some(30)), None);
    assert_eq!(next(&far, "e", None), Some(1));
    assert_eq!(next(&far, "f", Some(30)), Some(1));
    assert_eq!(next(&far, "g", Some(30)), None);
}

fn jellyfin_episode(id: &str, series: &str, day: Date) -> String {
    json!({"Id": id, "Name": "E", "Type": "Episode", "SeriesId": series, "SeriesName": series,
           "ParentIndexNumber": 1, "IndexNumber": 2, "PremiereDate": format!("{day}T00:00:00.0000000Z")})
    .to_string()
}

#[test]
fn jellyfin_probes_its_calendar_then_pages_it() {
    let (queue, app) = jellyfin_app();
    let service = LibraryService::new(app.auth.clone());
    let events = library_events(&service);
    let supported = LibraryEvent::SupportChanged { connection_id: "connection-jellyfin".into() };
    let changes = || lock(&events).iter().filter(|event| **event == supported).count();
    let many = |count: usize, prefix: &str, day: Date| {
        (0..count)
            .map(|index| jellyfin_episode(&format!("{prefix}{index}"), &format!("s-{prefix}"), day))
            .collect::<Vec<_>>()
            .join(",")
    };
    // Signs in again, which probes: the validation, then the pages.
    let probe = |pages: Vec<String>| {
        app.auth.suspend();
        queue.reply(200, r#"{"Id":"user-1","Name":"Alice"}"#);
        for page in pages {
            queue.reply(200, page);
        }
        queue.http.clear_requests();
        assert_eq!(app.auth.activate("connection-jellyfin"), Ok(SignIn::Done));
        service.active().unwrap()
    };
    assert!(!service.active().unwrap().supports_upcoming_airings());

    // One small page, here empty.
    let library = probe(vec![jellyfin_items("", 0, 0)]);
    assert_eq!(queue.paths(1), ["/Shows/Upcoming"]);
    assert_eq!(query_of(&queue.last(), "Limit").as_deref(), Some("20"));
    assert_eq!(query_of(&queue.last(), "StartIndex"), None);
    assert!(!library.supports_upcoming_airings());
    assert_eq!(changes(), 1);
    // Kept: asking again reads nothing.
    assert_eq!(library.next_airing("s-a"), Ok(None));
    assert!(matches!(library.upcoming_airings(""), Err(ServiceError::Unsupported(_))));
    assert_eq!(queue.requests().len(), 2);

    // The next session probes again. A full page of yesterday's episodes reads on until one in
    // the window shows up.
    let library = probe(vec![
        jellyfin_items(&many(20, "old", in_days(-1)), 20, 0),
        jellyfin_items(&jellyfin_episode("new", "s-new", in_days(2)), 1, 20),
    ]);
    assert_eq!(queue.paths(1), ["/Shows/Upcoming", "/Shows/Upcoming"]);
    assert_eq!(query_of(&queue.last(), "StartIndex").as_deref(), Some("20"));
    assert!(library.supports_upcoming_airings());
    assert_eq!(changes(), 2);

    // The page reads full pages until one ends past the window.
    let near_and_far =
        [jellyfin_episode("near", "s-near", in_days(5)), jellyfin_episode("far", "s-far", in_days(40))].join(",");
    let sent = queue.requests().len();
    queue.reply(200, jellyfin_items(&many(200, "a", today()), 200, 0));
    queue.reply(200, jellyfin_items(&near_and_far, 2, 200));
    let upcoming = library.upcoming_airings("").unwrap();
    let pages = queue.requests().split_off(sent);
    assert_eq!(pages.len(), 2);
    assert_eq!(query_of(&pages[0], "Limit").as_deref(), Some("200"));
    assert_eq!(query_of(&pages[1], "StartIndex").as_deref(), Some("200"));
    assert_eq!((upcoming.airings.len(), upcoming.filterable), (202, false));

    // A calendar that keeps coming back full stops after five pages.
    let sent = queue.requests().len();
    for page in 0..6 {
        queue.reply(200, jellyfin_items(&many(200, &format!("p{page}-"), today()), 200, page * 200));
    }
    assert_eq!(library.upcoming_airings("").unwrap().airings.len(), 1000);
    assert_eq!(queue.requests().len(), sent + 5);
    queue.clear();

    // A series' next airing reads the same pages, but names nothing past 30 days.
    queue.reply(200, jellyfin_items(&near_and_far, 2, 0));
    assert_eq!(library.next_airing("s-near").unwrap().unwrap().item_id, "near");
    assert_eq!(library.next_airing("s-far"), Ok(None));

    // The probe is repeated every four hours.
    let sent = queue.requests().len();
    queue.reply(200, jellyfin_items("", 0, 0));
    app.timers.advance(Duration::from_secs(4 * 60 * 60));
    assert_eq!(queue.paths(sent), ["/Shows/Upcoming"]);
    assert!(!library.supports_upcoming_airings());
}

#[test]
fn history_is_paged_and_edited() {
    let (queue, app) = silo_app();
    let service = LibraryService::new(app.auth.clone());
    let events = library_events(&service);
    let library = service.active().unwrap();
    assert!(!library.history_is_by_library());
    assert!(library.supports(ProviderCapability::WatchHistoryRemoval));
    queue.reply(200, r#"{"items":[{"content_id":"movie:heat","type":"movie","title":"Heat","genres":[],"keywords":[],"status":"matched","watch":{"media_item_id":"movie:heat","watched_at":"2026-10-30T19:00:00.000Z","duration_seconds":10200,"completed":true}}],"page":{"has_more":true,"next_cursor":"next-1"}}"#);
    // The library is ignored: Silo has one list for the profile.
    let page = library.watch_history("lib-1", 0, "cursor-0", 60).unwrap();
    let sent = queue.last();
    assert_eq!(path_of(&sent), "/api/v2/history");
    assert_eq!(query_of(&sent, "cursor").as_deref(), Some("cursor-0"));
    assert_eq!(header_of(&sent, "X-Profile-Id"), "profile-1");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].media_type, MediaType::Movie);
    assert_eq!(page.items[0].media.connection_id, library.connection_id());
    assert_eq!((page.has_more, page.next_cursor.as_str()), (true, "next-1"));
    // The status reaches the page, which starts over on a rejected cursor.
    queue.reply(400, r#"{"type":"invalid_cursor","title":"Invalid cursor","status":400}"#);
    assert_eq!(library.watch_history("", 0, "next-1", 60).unwrap_err().http_status(), Some(400));

    // Removal is one request; the server also clears the watched state.
    let sent = queue.requests().len();
    queue.reply(204, "");
    library.remove_from_history("series:sev").unwrap();
    let remove = queue.last();
    assert_eq!((remove.method, path_of(&remove).as_str()), (Method::Post, "/api/v2/history/remove"));
    assert_eq!(header_of(&remove, "X-Profile-Id"), "profile-1");
    assert_eq!(body_of(&remove)["targets"][0]["content_id"], "series:sev");
    let media = MediaRef::new(library.connection_id(), "series:sev");
    let expected = [
        LibraryEvent::WatchedChanged { media: media.clone(), watched: false },
        LibraryEvent::RemovedFromHistory { media },
    ];
    assert_eq!(*lock(&events), expected);
    queue.reply(500, problem_body(500));
    assert!(library.remove_from_history("movie:heat").is_err());
    assert_eq!((queue.requests().len(), lock(&events).len()), (sent + 2, 2));
}

#[test]
fn taste_seeds_are_read_and_submitted() {
    let (queue, app) = silo_app();
    let app = Arc::new(app);
    let service = LibraryService::new(app.auth.clone());
    let events = library_events(&service);
    let library = service.active().unwrap();
    assert_eq!(library.taste_seed_scope(), Some(format!("{}\nprofile-1", library.connection_id())));
    // One favorites card tells whether the profile is cold.
    queue.reply(200, r#"{"items":[]}"#);
    assert_eq!(library.needs_taste_seed(), Ok(true));
    let sent = queue.last();
    assert_eq!((path_of(&sent).as_str(), query_of(&sent, "limit").as_deref()), ("/api/v2/favorites", Some("1")));
    assert_eq!(header_of(&sent, "X-Profile-Id"), "profile-1");

    queue.reply(200, r#"{"items":[{"content_id":"movie:heat-1995","type":"movie","title":"Heat","genres":[],"keywords":[],"status":"matched","user_state":{"is_favorite":true}}],"page":{"has_more":true,"next_cursor":"next-1"}}"#);
    let page = library.taste_seed_items("cursor-0", 60).unwrap();
    let sent = queue.last();
    assert_eq!(path_of(&sent), "/api/v2/recommendations/taste-seed/items");
    assert_eq!(query_of(&sent, "cursor").as_deref(), Some("cursor-0"));
    assert_eq!(query_of(&sent, "limit").as_deref(), Some("60"));
    assert_eq!(page.items[0].media_type, MediaType::Movie);
    assert_eq!(page.items[0].media.connection_id, library.connection_id());
    assert!(page.items[0].user_state.favorite);
    assert_eq!((page.has_more, page.next_cursor.as_str()), (true, "next-1"));

    // Each pick is a favorite now, and Home hears about the seed.
    let picks = ["movie:a".to_owned(), "series:b".to_owned()];
    queue.reply(200, r#"{"added":2}"#);
    library.submit_taste_seed(&picks).unwrap();
    let submit = queue.last();
    assert_eq!((submit.method, path_of(&submit).as_str()), (Method::Post, "/api/v2/recommendations/taste-seed"));
    assert_eq!(header_of(&submit, "X-Profile-Id"), "profile-1");
    assert_eq!(body_of(&submit)["item_ids"], json!(picks));
    let mut expected: Vec<_> = picks
        .iter()
        .map(|id| LibraryEvent::FavoriteChanged { media: MediaRef::new(library.connection_id(), id), favorite: true })
        .collect();
    let connection_id = library.connection_id().to_owned();
    expected.push(LibraryEvent::TasteSeedSubmitted { connection_id, item_ids: picks.to_vec() });
    assert_eq!(*lock(&events), expected);

    // A refusal is never repeated, even on a 503.
    let sent = queue.requests().len();
    queue.reply(503, problem_body(503));
    assert_eq!(library.submit_taste_seed(&picks).unwrap_err().http_status(), Some(503));
    assert_eq!((queue.requests().len(), lock(&events).len()), (sent + 1, 3));
    let (other, server) = (app.clone(), queue.clone());
    queue.during(move || replace_silo_account(&server, &other), answer(200, r#"{"added":1}"#));
    assert_eq!(library.submit_taste_seed(&["movie:c".into()]), Err(ServiceError::SessionChanged));
    assert!(
        !lock(&events)
            .iter()
            .any(|event| matches!(event, LibraryEvent::TasteSeedSubmitted { item_ids, .. } if item_ids.len() == 1))
    );
}

#[test]
fn collection_shuffles_follow_the_providers_kinds() {
    let collection = |kind| ShuffleScopeKind::Collection(kind);
    let scope = |kind, id: &str| ShuffleScope {
        kind: ShuffleScopeKind::Collection(kind),
        id: id.into(),
        title: String::new(),
        connection_id: String::new(),
    };
    let (queue, app) = silo_app();
    let library = fresh(&app);
    // Hidden until the profile's capability is known.
    assert!(!library.supports_shuffle(collection(CollectionKind::Library)));
    queue.reply(200, r#"{"state":"available","allowed":true,"revision":"r1","scope_kinds":["library","series","season","library_collection"]}"#);
    library.load_shuffle_support().unwrap();
    assert_eq!(queue.paths(0), ["/api/v2/shuffles/capabilities"]);
    assert!(library.supports_shuffle(collection(CollectionKind::Library)));
    assert!(!library.supports_shuffle(collection(CollectionKind::User)));
    assert!(!library.supports_shuffle(collection(CollectionKind::BoxSet)));
    for (kind, wire) in [(CollectionKind::Library, "library_collection"), (CollectionKind::User, "user_collection")] {
        queue.reply(404, "");
        assert!(library.create_shuffle(&scope(kind, "collection-7")).is_err());
        let create = queue.last();
        assert_eq!((create.method, path_of(&create).as_str()), (Method::Post, "/api/v2/shuffles"));
        assert_eq!(body_of(&create), json!({"scope": {"kind": wire, "id": "collection-7"}}));
    }

    let (queue, app) = jellyfin_app();
    let library = fresh(&app);
    assert!(library.supports_shuffle(collection(CollectionKind::BoxSet)));
    assert!(!library.supports_shuffle(collection(CollectionKind::Library)));
    assert!(!library.supports_shuffle(collection(CollectionKind::User)));
    queue.reply(200, r#"{"Items":[],"TotalRecordCount":0}"#);
    library.shuffle_items(&scope(CollectionKind::BoxSet, "boxset-3"), 50).unwrap();
    let sent = queue.last();
    // A box set of series shuffles their episodes, never missing ones.
    for (name, value) in [
        ("ParentId", "boxset-3"),
        ("IncludeItemTypes", "Movie,Episode"),
        ("SortBy", "Random"),
        ("Recursive", "true"),
        ("IsMissing", "false"),
    ] {
        assert_eq!(query_of(&sent, name).as_deref(), Some(value), "{name}");
    }
}

/// Ports `imageCapabilitiesGateDetailArtworkOncePerProfile`.
#[test]
fn extended_artwork_follows_the_detail() {
    const CAPABILITIES: &str = "/api/v2/images/capabilities";
    let (queue, app) = silo_app();
    let capabilities = |extended: bool| {
        json!({"revision": "r1", "state": "available", "allowed": true, "episode_still_provenance": true,
               "episode_parent_artwork": true, "extended_item_artwork": extended, "param": "image_size"})
        .to_string()
    };
    queue.route("/api/v2/catalog/items/movie-1", 200, extended_movie("a").to_string());
    let detail =
        |library: &Library, id: &str| -> Detail { library.detail(id).unwrap().changed().expect("a new answer") };
    let backdrops = |item: &bloom_models::MediaItem| hero_backdrops::refs(&item.artwork, usize::MAX).len();
    let reads = |skip: usize| queue.paths(skip).iter().filter(|path| *path == CAPABILITIES).count();

    // The title comes at once with its one backdrop, and the rest once the server was asked.
    queue.route(CAPABILITIES, 200, capabilities(true));
    let library = fresh(&app);
    let shown = detail(&library, "movie-1");
    assert_eq!((backdrops(&shown.item), reads(0)), (1, 0));
    assert!(shown.item.artwork.thumb.is_none());
    let more = shown.artwork.unwrap().load().unwrap();
    assert_eq!((backdrops(&more), reads(0)), (3, 1));
    assert!(more.artwork.thumb.is_some());
    // A later page maps with the answer Bloom already has.
    let later = detail(&library, "movie-1");
    assert_eq!((backdrops(&later.item), later.artwork.is_none(), reads(0)), (3, true, 1));

    // Episodes have no extended artwork.
    let mut episode: Value = extended_movie("a");
    episode["content_id"] = "episode-1".into();
    episode["type"] = "episode".into();
    queue.route("/api/v2/catalog/items/episode-1", 200, episode.to_string());
    assert!(detail(&fresh(&app), "episode-1").artwork.is_none());

    // A failed read is tried once, and not again for five minutes.
    let library = fresh(&app);
    let sent = queue.requests().len();
    queue.route(CAPABILITIES, 500, r#"{"error":"boom"}"#);
    let shown = detail(&library, "movie-1");
    assert_eq!(shown.artwork.unwrap().load(), None);
    let again = detail(&library, "movie-1");
    assert_eq!(backdrops(&again.item), 1);
    assert_eq!(again.artwork.and_then(|artwork| artwork.load()), None);
    assert_eq!(reads(sent), 1);

    // A server that does not announce it, or has no such document, maps the one backdrop.
    for (status, body) in [(200, capabilities(false)), (404, r#"{"type":"about:blank","status":404}"#.to_owned())] {
        let library = fresh(&app);
        let sent = queue.requests().len();
        queue.route(CAPABILITIES, status, body);
        assert_eq!(detail(&library, "movie-1").artwork.unwrap().load(), None);
        let again = detail(&library, "movie-1");
        assert_eq!((backdrops(&again.item), again.artwork.is_none(), reads(sent)), (1, true, 1));
    }

    // An answer after a session change is dropped.
    let shown = detail(&fresh(&app), "movie-1").artwork.unwrap();
    replace_silo_account(&queue, &app);
    queue.route(CAPABILITIES, 200, capabilities(true));
    assert_eq!(shown.load(), None);
}
