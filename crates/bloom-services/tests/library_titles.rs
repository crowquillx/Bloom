//! Ports the service cases of `tests/SiloCatalogServiceTest.cpp` about single titles: details,
//! extras, people, collections, and what the viewer changes. A failure there was a signal; here it
//! is the call's own error.

mod support;

use std::sync::Arc;

use bloom_http::Method;
use bloom_models::provider::{HomeSurface, ProviderKind};
use bloom_models::{CollectionKind, LibrarySort, MediaItem, MediaRef, MediaType, SubtitleAppearance};
use bloom_services::auth::SignIn;
use bloom_services::library::{Fetched, HomeCardCapabilities, ItemQuery, artwork_url_for};
use bloom_services::{LibraryEvent, LibraryService, ServiceError};
use serde_json::{Value, json};
use support::*;

#[test]
fn artwork_urls_keep_the_connection() {
    let url = artwork_url_for("connection-2", "movie-1", bloom_models::ArtworkKind::Primary, 0, "tag-1", 640).unwrap();
    let key = url.strip_prefix("image://cached/").unwrap();
    let key = percent_encoding::percent_decode_str(key).decode_utf8().unwrap();
    let artwork = bloom_models::ArtworkRef::from_cache_key(&key).unwrap();
    assert!(artwork.is_valid());
    assert_eq!(artwork.connection_id, "connection-2");
    assert_eq!(artwork.item_id, "movie-1");
    assert_eq!(artwork.requested_width, 640);
}

#[test]
fn a_library_read_works_from_the_sign_in_event() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    let service = LibraryService::new(app.auth.clone());
    let views = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (seen, library) = (views.clone(), service.clone());
    app.auth
        .events()
        .subscribe(move |event| {
            if matches!(event, bloom_services::AuthEvent::SignedIn { .. }) {
                seen.lock().unwrap().push(library.active().unwrap().libraries().unwrap());
            }
        })
        .forever();
    queue.reply(200, SILO_LOGIN).reply(200, ONE_PROFILE);
    queue.reply(200, r#"[{"id":"1","name":"Movies","type":"movies"}]"#);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    app.auth.sign_in(SILO, "Alice", &"password".into()).unwrap();
    assert_eq!(path_of(&queue.last()), "/api/v2/user/libraries");
    let views = views.lock().unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].iter().map(|view| view.library_id()).collect::<Vec<_>>(), ["1"]);
}

/// Ports `requestHeadersAndGenerationSuppressStaleReplies`.
#[test]
fn a_changed_account_or_profile_drops_answers_under_way() {
    let queue = Queue::new();
    let app = Arc::new(App::new(&queue.http));
    let two_profiles = r#"{"items":[{"id":"profile-1","name":"Alice","has_pin":false,"is_child":false,"is_primary":true},{"id":"profile-2","name":"Cinema","has_pin":false,"is_child":false,"is_primary":false}]}"#;
    queue.reply(200, SILO_LOGIN).reply(200, two_profiles);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    app.auth.sign_in(SILO, "Alice", &"password".into()).unwrap();
    app.auth.select_profile("profile-1").unwrap();
    let service = LibraryService::new(app.auth.clone());
    let library = |id: &str| format!(r#"[{{"id":"{id}","name":"Library {id}","type":"movies"}}]"#);

    let (auth, server) = (app.auth.clone(), queue.clone());
    let login = SILO_LOGIN.replace("access-1", "access-2").replace("\"42\"", "\"43\"");
    queue.during(
        move || {
            server.reply(200, login).reply(200, two_profiles);
            auth.sign_in(SILO, "Bob", &"password".into()).unwrap();
            auth.select_profile("profile-1").unwrap();
        },
        answer(200, library("1")),
    );
    let before = queue.requests().len();
    assert_eq!(service.active().unwrap().libraries(), Err(ServiceError::SessionChanged));
    let first = &queue.requests()[before];
    assert_eq!((first.method, path_of(first).as_str()), (Method::Get, "/api/v2/user/libraries"));
    assert_eq!(header_of(first, "Authorization"), "Bearer access-1");
    assert_eq!(header_of(first, "X-Profile-Id"), "profile-1");
    assert!(first.body.is_none());

    queue.reply(200, library("2"));
    let current = service.active().unwrap();
    assert_eq!(current.libraries().unwrap()[0].library_id(), "2");
    assert_eq!(header_of(&queue.last(), "Authorization"), "Bearer access-2");
    assert_eq!(header_of(&queue.last(), "X-Profile-Id"), "profile-1");

    let auth = app.auth.clone();
    queue.during(move || assert_eq!(auth.select_profile("profile-2"), Ok(SignIn::Done)), answer(200, library("3")));
    assert_eq!(current.libraries(), Err(ServiceError::SessionChanged));
    // The old handle stays over.
    let sent = queue.requests().len();
    assert_eq!(current.libraries(), Err(ServiceError::SessionChanged));
    assert_eq!(queue.requests().len(), sent);
    queue.reply(200, library("4"));
    assert_eq!(service.active().unwrap().libraries().unwrap()[0].library_id(), "4");
    assert_eq!(header_of(&queue.last(), "Authorization"), "Bearer access-2");
    assert_eq!(header_of(&queue.last(), "X-Profile-Id"), "profile-2");
}

#[test]
fn theme_songs_play_through_a_fresh_grant() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    let grant = json!({
        "url": "/api/v2/catalog/items/series-1/themes/theme-1/audio?token=secret%2Bvalue",
        "delivery": "converted", "content_type": "audio/mp4", "expires_at": "2099-01-01T00:00:00.000Z",
    })
    .to_string();
    let themes = r#"{"themes":{"owner_id":"series-1","items":[{"id":"theme-1"}]}}"#;
    queue.push(
        answer(200, r#"{"state":"available","allowed":true,"delivery":"routed"}"#)
            .header("ETag", "opaque-theme-validator"),
    );
    queue.reply(200, themes).reply(200, grant.clone());
    let songs = library.theme_songs("series-1").unwrap();
    assert_eq!(
        songs.urls.iter().map(|url| url.expose()).collect::<Vec<_>>(),
        ["https://silo.example.test/api/v2/catalog/items/series-1/themes/theme-1/audio?token=secret%2Bvalue"]
    );
    assert!(songs.single_use);
    assert!(!format!("{songs:?}").contains("secret"));

    queue.push(answer(304, "")).reply(200, themes).reply(200, grant);
    assert_eq!(library.theme_songs("series-1").unwrap().urls.len(), 1);
    let requests = queue.requests();
    assert_eq!(header_of(&requests[3], "If-None-Match"), "opaque-theme-validator");
    let last = requests.last().unwrap();
    assert_eq!(last.method, Method::Post);
    assert_eq!(path_of(last), "/api/v2/catalog/items/series-1/themes/theme-1/playback");
    assert!(requests.iter().all(|request| header_of(request, "X-Profile-Id") == "profile-1"));
    // Without a grant there is silence, not an error.
    queue.reply(404, NOT_FOUND);
    assert_eq!(library.theme_songs("series-1").unwrap().urls, []);
}

#[test]
fn a_stale_first_page_cannot_replace_the_current_cursor() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    let page = |id: &str, more: &str, window: &str| {
        format!(
            r#"{{"items":[{{"content_id":"{id}","title":"{id}"}}],"page":{{{more}}},"window_cursor":"{window}","total":2}}"#
        )
    };
    let mut query = ItemQuery { parent_id: "opaque-library".into(), limit: 1, ..ItemQuery::default() };
    // While the first read waits, the same page is read again.
    let (again, same) = (library.clone(), query.clone());
    queue.during(
        move || {
            let newer = again.items(&same).unwrap().changed().unwrap();
            assert_eq!(ids(&newer.items), ["new-item"]);
        },
        answer(200, page("old-item", r#""has_more":true,"next_cursor":"stale-cursor""#, "old-window")),
    );
    queue.reply(200, page("new-item", r#""has_more":true,"next_cursor":"current-cursor""#, "new-window"));
    queue.reply(200, page("next-item", r#""has_more":false"#, "new-window"));
    assert_eq!(ids(&library.items(&query).unwrap().changed().unwrap().items), ["old-item"]);
    query.start_index = 1;
    let next = library.items(&query).unwrap().changed().unwrap();
    assert_eq!(query_of(&queue.last(), "cursor").as_deref(), Some("current-cursor"));
    assert_eq!((next.total, next.has_more), (2, false));
}

#[test]
fn an_unchanged_page_answers_not_modified() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    queue.push(answer(200, r#"{"items":[],"page":{"has_more":false}}"#).header("ETag", "v1"));
    let query = ItemQuery { parent_id: "library".into(), use_cache_validation: true, ..ItemQuery::default() };
    assert!(matches!(library.items(&query), Ok(Fetched::Changed(_))));
    queue.push(answer(304, ""));
    assert_eq!(library.items(&query), Ok(Fetched::NotModified));
    assert_eq!(header_of(&queue.last(), "If-None-Match"), "v1");
}

#[test]
fn the_next_episode_comes_from_every_season() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    let episode = |id: &str, season: i32, number: i32, played: bool| {
        json!({"content_id": id, "season_number": season, "episode_number": number, "title": id, "runtime": 30,
               "user_data": {"played": played}})
    };
    queue.route(
        "/api/v2/catalog/series/series%3Ax/seasons",
        200,
        r#"{"items":[{"content_id":"season:1","season_number":1,"title":"Season 1","episode_count":2},{"content_id":"season:2","season_number":2,"title":"Season 2","episode_count":1}]}"#,
    );
    let first = json!({"items": [episode("ep:1", 1, 1, true), episode("ep:2", 1, 2, false)]});
    queue.route("/api/v2/catalog/items/season%3A1/episodes", 200, first.to_string());
    let second = json!({"items": [episode("ep:3", 2, 1, false)]});
    queue.route("/api/v2/catalog/items/season%3A2/episodes", 200, second.to_string());
    let next = library.next_unplayed_episode("series:x", None).unwrap().unwrap();
    assert_eq!((next.item_id(), &next.media_type), ("ep:2", &MediaType::Episode));
    assert_eq!(queue.requests().len(), 3);
    // Autoplay leaves out the episode that just played.
    let next = library.next_unplayed_episode("series:x", Some("ep:2")).unwrap().unwrap();
    assert_eq!(next.item_id(), "ep:3");
    let seasons = library.seasons("series:x", false).unwrap().changed().unwrap().items;
    assert_eq!((&seasons[1].media_type, seasons[1].index_number), (&MediaType::Season, Some(2)));
    // A season that cannot be read fails the search, or the wrong episode would come next.
    queue.route("/api/v2/catalog/items/season%3A1/episodes", 404, NOT_FOUND);
    assert_eq!(library.next_unplayed_episode("series:x", None).unwrap_err().http_status(), Some(404));
}

#[test]
fn hero_items_are_a_shuffled_window_where_the_server_picks_none() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    let window: Vec<Value> = (0..10)
        .map(
            |index| json!({"content_id": format!("movie:{index}"), "type": "movie", "title": format!("Movie {index}")}),
        )
        .collect();
    queue.reply(200, r#"{"items":[{"content_id":"movie:0","type":"movie","title":"Movie 0"}],"total":250,"page":{"has_more":true,"next_cursor":"next"}}"#);
    queue.reply(200, json!({"items": window, "total": 250}).to_string());
    assert_eq!(library.hero_items(5, &["lib-1".into()], false).unwrap().len(), 5);
    let requests = queue.requests();
    let count = body_of(&requests[0]);
    assert_eq!((&count["limit"], &count["library_id"]), (&json!(1), &json!("lib-1")));
    let window = body_of(&requests[1]);
    assert_eq!(window["limit"], 100);
    assert!((0..=150).contains(&window["seek"].as_i64().unwrap_or(0)));
}

#[test]
fn a_small_list_is_read_once_for_hero_items() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    queue.reply(200, r#"{"items":[{"content_id":"movie:0","type":"movie","title":"Movie 0"}],"total":1}"#);
    assert_eq!(ids(&library.random_items(5).unwrap()), ["movie:0"]);
    assert_eq!(queue.requests().len(), 1);
}

#[test]
fn jellyfin_extras_put_trailers_first_and_flag_partial_answers() {
    let (queue, app) = jellyfin_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    let extra_ids = |extras: &bloom_services::library::Extras| {
        extras.items.iter().map(|extra| extra.media.item_id.clone()).collect::<Vec<_>>()
    };
    let (trailers, features) = ("/Items/movie-1/LocalTrailers", "/Items/movie-1/SpecialFeatures");
    // Jellyfin lists a local trailer among the special features too.
    let feature_list = r#"[{"Id":"featurette-1","Name":"Making Of","ExtraType":"Featurette"},{"Id":"trailer-1","Name":"Trailer","ExtraType":"Trailer"}]"#;
    queue.route(trailers, 200, r#"[{"Id":"trailer-1","Name":"Trailer","Type":"Trailer"}]"#);
    queue.route(features, 200, feature_list);
    let extras = library.extras("movie-1").unwrap();
    assert_eq!(extra_ids(&extras), ["trailer-1", "featurette-1"]);
    assert!(extras.complete);

    queue.route(trailers, 404, NOT_FOUND);
    let extras = library.extras("movie-1").unwrap();
    assert_eq!(extra_ids(&extras), ["featurette-1", "trailer-1"]);
    assert!(!extras.complete);

    // Both fail: a failure, not an empty list.
    queue.route(features, 404, NOT_FOUND);
    assert_eq!(library.extras("movie-1").unwrap_err().http_status(), Some(404));
}

#[test]
fn silo_extras_are_empty_without_requests() {
    let (queue, app) = silo_app();
    let extras = LibraryService::new(app.auth.clone()).active().unwrap().extras("movie-1").unwrap();
    assert!(extras.items.is_empty() && extras.complete);
    assert!(queue.requests().is_empty());
}

#[test]
fn people_and_their_titles_are_mapped() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    queue.reply(200, r#"{"id":"7","name":"Al Pacino","bio":"Actor.","birth_date":"1940-04-25","birthplace":"New York City","photo_url":"https://cdn.example.test/people/7.jpg?sig=a","imdb_id":"nm0000199","tmdb_id":"1158"}"#);
    let person = library.person("7").unwrap();
    assert_eq!(path_of(&queue.last()), "/api/v2/catalog/people/7");
    assert_eq!(person.name, "Al Pacino");
    assert_eq!(person.media.connection_id, library.connection_id());
    assert_eq!(person.birth_date, "1940-04-25");
    assert!(person.artwork.unwrap().cache_key().starts_with("artwork:"));

    queue.reply(200, r#"{"items":[{"content_id":"m1","type":"movie","title":"Heat","year":1995},{"content_id":"s1","type":"series","title":"Angels"}],"total":3,"page":{"has_more":true,"next_cursor":"c2"}}"#);
    let page = library.person_items("7", 0, "", 60).unwrap();
    let sent = queue.last();
    assert_eq!(path_of(&sent), "/api/v2/catalog");
    for (name, value) in [("source", "person"), ("person_id", "7"), ("type", "video")] {
        assert_eq!(query_of(&sent, name).as_deref(), Some(value));
    }
    let kinds: Vec<_> = page.items.iter().map(|item| item.media_type.clone()).collect();
    assert_eq!(kinds, [MediaType::Movie, MediaType::Series]);
    assert_eq!((page.has_more, page.next_cursor.as_str()), (true, "c2"));

    queue.reply(200, r#"{"items":[],"total":3,"page":{"has_more":false}}"#);
    assert!(!library.person_items("7", 2, "c2", 60).unwrap().has_more);
    assert_eq!(query_of(&queue.last(), "cursor").as_deref(), Some("c2"));

    // A person without a name cannot be shown.
    queue.reply(200, r#"{"id":"8"}"#);
    assert!(matches!(library.person("8"), Err(ServiceError::InvalidResponse(_))));
}

#[test]
fn silo_collections_are_mapped_and_part_of_stops_when_unknown() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    assert!(library.supports_collections());
    queue.reply(200, r#"{"library_id":"lib-1","groups":[],"collections":[{"id":"c1","title":"Alien","description":"Six films.","poster_url":"https://cdn.example.test/c1.webp?sig=a","backdrop_url":"","item_count":6}]}"#);
    let page = library.collections("lib-1", 0, 100).unwrap();
    assert_eq!(path_of(&queue.last()), "/api/v2/library/lib-1/collections");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].collection_kind, CollectionKind::Library);
    assert_eq!(page.items[0].media.connection_id, library.connection_id());
    assert!(page.items[0].artwork.primary.as_ref().unwrap().cache_key().starts_with("artwork:"));
    assert!(!page.has_more && !page.server_wide);

    queue.reply(200, r#"{"items":[{"content_id":"m1","type":"movie","title":"Alien"},{"content_id":"e1","type":"episode","title":"Pilot"}],"total":6,"page":{"has_more":true,"next_cursor":"n2"}}"#);
    let titles = library.collection_items("c1", CollectionKind::Library, LibrarySort::ReleaseDate, 0, "", 100).unwrap();
    for (name, value) in [("source", "library_collection"), ("collection_id", "c1"), ("sort", "release_date")] {
        assert_eq!(query_of(&queue.last(), name).as_deref(), Some(value));
    }
    assert_eq!(titles.items.len(), 1);
    assert_eq!((titles.has_more, titles.next_cursor.as_str()), (true, "n2"));

    // "Part of": the profile's own collections that hold the title.
    queue.reply(
        200,
        r#"{"groups":[],"items":[{"id":"u1","name":"Rainy days","poster_url":"","item_count":3,"contains":true}]}"#,
    );
    assert_eq!(library.collections_of("m1").unwrap().len(), 1);
    assert_eq!(query_of(&queue.last(), "contains_item").as_deref(), Some("m1"));
    // A server error is a failure, and the read is asked again next time.
    for _ in 0..3 {
        queue.reply(500, r#"{"title":"boom","status":500}"#);
    }
    assert_eq!(library.collections_of("m2").unwrap_err().http_status(), Some(500));
    // A 404 is about that title; the next one is still asked.
    queue.reply(404, r#"{"title":"Not Found","status":404}"#);
    assert_eq!(library.collections_of("gone"), Ok(Vec::new()));
    // A server without contains_item rejects it, and is not asked again.
    queue.reply(422, r#"{"title":"Unprocessable","status":422}"#);
    assert_eq!(library.collections_of("m3"), Ok(Vec::new()));
    let sent = queue.requests().len();
    assert_eq!(library.collections_of("m4"), Ok(Vec::new()));
    assert_eq!(queue.requests().len(), sent);
}

fn names(page: &bloom_services::library::CollectionPage) -> Vec<&str> {
    page.items.iter().map(|collection| collection.name.as_str()).collect()
}

#[test]
fn jellyfin_collections_before_12_scan_the_library() {
    let (queue, app) = jellyfin_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    queue.reply(200, r#"{"Version":"10.11.10","ProductName":"Jellyfin Server"}"#);
    // Titles in a box set come back as the box set.
    let first = r#"{"Id":"m1","Name":"Heat","Type":"Movie"},{"Id":"b1","Name":"Zed Collection","Type":"BoxSet"},{"Id":"b2","Name":"Alien Collection","Type":"BoxSet"}"#;
    let second = r#"{"Id":"b1","Name":"Zed Collection","Type":"BoxSet"},{"Id":"m2","Name":"Ronin","Type":"Movie"}"#;
    let sets = r#"{"Id":"b2","Name":"Alien Collection","Type":"BoxSet","ChildCount":4,"ImageTags":{"Primary":"p2"}},{"Id":"b1","Name":"Zed Collection","Type":"BoxSet","ChildCount":2}"#;
    queue.reply(200, jellyfin_items(first, 5, 0));
    queue.reply(200, jellyfin_items(second, 5, 3));
    queue.reply(200, jellyfin_items(sets, 2, 0));
    let page = library.collections("lib-1", 0, 100).unwrap();
    assert_eq!(queue.paths(0), ["/System/Info/Public", "/Items", "/Items", "/Items"]);
    let requests = queue.requests();
    for (request, start) in requests[1..3].iter().zip(["0", "3"]) {
        for (name, value) in [
            ("ParentId", "lib-1"),
            ("IncludeItemTypes", "Movie,Series"),
            ("Recursive", "true"),
            ("CollapseBoxSetItems", "true"),
            ("EnableImages", "false"),
            ("EnableUserData", "false"),
            ("StartIndex", start),
            ("Limit", "1000"),
        ] {
            assert_eq!(query_of(request, name).as_deref(), Some(value), "{name}");
        }
        assert_eq!(query_of(request, "Fields"), None);
    }
    assert_eq!(query_of(&requests[3], "Ids").as_deref(), Some("b1,b2"));
    assert_eq!(query_of(&requests[3], "IncludeItemTypes").as_deref(), Some("BoxSet"));
    assert_eq!(query_of(&requests[3], "ParentId"), None);
    assert_eq!(names(&page), ["Alien Collection", "Zed Collection"]);
    assert_eq!((page.total, page.has_more, page.server_wide), (2, false, false));

    // Later pages come from the kept scan, and "Part of" needs API 12.
    let page = library.collections("lib-1", 1, 1).unwrap();
    assert_eq!((names(&page), page.has_more), (vec!["Zed Collection"], false));
    assert_eq!(library.collections_of("m1"), Ok(Vec::new()));
    assert_eq!(queue.requests().len(), 4);

    // No title collapsed: the server's whole list, and it says so.
    queue.reply(200, jellyfin_items(r#"{"Id":"m3","Name":"Up","Type":"Movie"}"#, 1, 0));
    queue.reply(200, jellyfin_items(r#"{"Id":"b9","Name":"Pixar","Type":"BoxSet"}"#, 1, 0));
    let page = library.collections("lib-2", 0, 100).unwrap();
    assert_eq!(queue.requests().len(), 6);
    let sent = queue.last();
    assert_eq!(query_of(&sent, "IncludeItemTypes").as_deref(), Some("BoxSet"));
    assert_eq!((query_of(&sent, "ParentId"), query_of(&sent, "Ids")), (None, None));
    assert_eq!((names(&page), page.server_wide), (vec!["Pixar"], true));

    // A library past the scan limit is not paged through.
    queue.reply(200, jellyfin_items(r#"{"Id":"m4","Name":"Big","Type":"Movie"}"#, 8001, 0));
    queue.reply(200, jellyfin_items(r#"{"Id":"b9","Name":"Pixar","Type":"BoxSet"}"#, 1, 0));
    assert!(library.collections("lib-3", 0, 100).unwrap().server_wide);
    assert_eq!(queue.requests().len(), 8);
    assert_eq!(query_of(&queue.last(), "ParentId"), None);

    // A failed scan fails the page and is tried again next time.
    for sent in [9, 10] {
        queue.reply(400, r#"{"title":"Bad"}"#);
        assert_eq!(library.collections("lib-4", 0, 100).unwrap_err().http_status(), Some(400));
        assert_eq!(queue.requests().len(), sent);
    }
}

#[test]
fn jellyfin_collections_from_12_are_scoped_by_the_server() {
    let (queue, app) = jellyfin_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    let alien = jellyfin_items(r#"{"Id":"b1","Name":"Alien Collection","Type":"BoxSet"}"#, 1, 0);
    queue.reply(200, r#"{"Version":"12.0.0","ProductName":"Jellyfin Server"}"#).reply(200, alien.clone());
    let page = library.collections("lib-1", 0, 100).unwrap();
    assert_eq!(queue.requests().len(), 2);
    let sent = queue.last();
    assert_eq!(query_of(&sent, "ParentId").as_deref(), Some("lib-1"));
    assert_eq!(query_of(&sent, "IncludeItemTypes").as_deref(), Some("BoxSet"));
    assert_eq!(query_of(&sent, "CollapseBoxSetItems"), None);
    assert_eq!((names(&page), page.server_wide), (vec!["Alien Collection"], false));
    // The version is read once, and a 404 for one title does not stop "Part of".
    queue.reply(404, r#"{"title":"Not Found"}"#).reply(200, alien);
    assert_eq!(library.collections_of("gone"), Ok(Vec::new()));
    assert_eq!(library.collections_of("m1").unwrap()[0].name, "Alien Collection");
    assert_eq!(queue.paths(2), ["/Items/gone/Collections", "/Items/m1/Collections"]);
}

#[test]
fn watchlist_writes_report_success_and_failure() {
    let (queue, app) = silo_app();
    let service = LibraryService::new(app.auth.clone());
    let events = library_events(&service);
    let library = service.active().unwrap();
    queue.reply(204, "").reply(204, "");
    library.set_in_watchlist("movie:heat-1995", true).unwrap();
    let sent = queue.last();
    assert_eq!((sent.method, path_of(&sent).as_str()), (Method::Put, "/api/v2/watchlist/movie%3Aheat-1995"));
    assert_eq!(header_of(&sent, "X-Profile-Id"), "profile-1");
    assert_eq!(header_of(&sent, "Authorization"), "Bearer access-1");
    assert!(sent.body.unwrap_or_default().is_empty());
    library.set_in_watchlist("movie:heat-1995", false).unwrap();
    assert_eq!(queue.last().method, Method::Delete);
    let media = MediaRef::new(library.connection_id(), "movie:heat-1995");
    let changed = |in_watchlist| LibraryEvent::WatchlistChanged { media: media.clone(), in_watchlist };
    assert_eq!(*lock(&events), [changed(true), changed(false)]);
    // A 404 is not replayed.
    queue.reply(404, NOT_FOUND);
    let error = library.set_in_watchlist("movie:gone", true).unwrap_err();
    assert!(!error.user_message().is_empty());
    assert_eq!((lock(&events).len(), queue.requests().len()), (2, 3));
}

#[test]
fn subtitle_appearance_documents_stay_in_the_service() {
    let (queue, app) = silo_app();
    let app = Arc::new(app);
    let service = LibraryService::new(app.auth.clone());
    let library = service.active().unwrap();
    assert_eq!(library.subtitle_appearance_scope(), Some(format!("{}\nprofile-1", library.connection_id())));
    assert!(!library.has_subtitle_appearance_document());
    let document = json!({"fontSize": "large", "textOpacity": 60, "futureField": "kept"});
    let effective = json!({
        "key": "subtitle_appearance", "profile_id": "profile-1",
        "effective_value": document.to_string(), "has_device_override": false,
    })
    .to_string();
    queue.reply(200, effective.clone());
    assert!(library.subtitle_appearance().unwrap().is_some());
    assert!(library.has_subtitle_appearance_document());

    queue.reply(200, effective.clone());
    let larger = SubtitleAppearance { size_percent: 150, ..SubtitleAppearance::default() };
    library.set_subtitle_appearance(&larger).unwrap();
    let sent = queue.last();
    assert_eq!((sent.method, path_of(&sent).as_str()), (Method::Put, "/api/v2/settings/device/subtitle-appearance"));
    let value: Value = serde_json::from_str(body_of(&sent)["value"].as_str().unwrap()).unwrap();
    assert_eq!(value["fontSize"], "xxlarge");
    assert_eq!(value["textOpacity"], 60);
    assert_eq!(value["futureField"], "kept");

    // Removing the override drops the document; the next read brings the profile's.
    queue.reply(204, "");
    library.reset_subtitle_appearance().unwrap();
    assert_eq!(queue.last().method, Method::Delete);
    assert!(!library.has_subtitle_appearance_document());

    let (other, server) = (app.clone(), queue.clone());
    queue.during(move || replace_silo_account(&server, &other), answer(200, effective));
    assert_eq!(library.subtitle_appearance(), Err(ServiceError::SessionChanged));
    assert!(!service.active().unwrap().has_subtitle_appearance_document());
}

#[test]
fn home_dismissals_report_success_and_failure() {
    let (queue, app) = silo_app();
    let library = LibraryService::new(app.auth.clone()).active().unwrap();
    let card = |id: &str, series: &str, stamp: &str| MediaItem {
        media: MediaRef::new(library.connection_id(), id),
        series_id: series.into(),
        progress_updated_at: stamp.into(),
        ..MediaItem::default()
    };
    queue.reply(204, "").reply(204, "");
    let stamp = "2026-10-30T20:15:00.000Z";
    library.set_home_dismissed(HomeSurface::ContinueWatching, &card("movie:heat-1995", "", stamp), true).unwrap();
    let sent = queue.last();
    assert_eq!(sent.method, Method::Put);
    assert_eq!(path_of(&sent), "/api/v2/home/dismissals/continue_watching/movie%3Aheat-1995");
    assert_eq!(header_of(&sent, "X-Profile-Id"), "profile-1");
    assert_eq!(body_of(&sent)["progress_updated_at"], stamp);
    library.set_home_dismissed(HomeSurface::ContinueWatching, &card("movie:heat-1995", "", ""), false).unwrap();
    assert_eq!(queue.last().method, Method::Delete);
    // A refusal is not replayed.
    queue.reply(404, NOT_FOUND);
    let gone = library.set_home_dismissed(HomeSurface::NextUp, &card("episode:gone", "series:gone", ""), true);
    assert_eq!(gone.unwrap_err().http_status(), Some(404));
    assert_eq!(queue.requests().len(), 3);
    // One the provider cannot build is not sent.
    let broken = library.set_home_dismissed(HomeSurface::NextUp, &card("episode:x", "", ""), true);
    assert!(matches!(broken, Err(ServiceError::Unsupported(_))));
    assert_eq!(queue.requests().len(), 3);
}

/// `SessionChanged` says that the write may have landed, for callers that cannot just undo.
#[test]
fn a_write_answers_when_the_session_changes() {
    let (queue, app) = silo_app();
    let app = Arc::new(app);
    let service = LibraryService::new(app.auth.clone());
    let events = library_events(&service);
    let (other, server) = (app.clone(), queue.clone());
    queue.during(move || replace_silo_account(&server, &other), answer(204, ""));
    let library = service.active().unwrap();
    assert_eq!(library.set_favorite("movie:heat-1995", true), Err(ServiceError::SessionChanged));
    assert!(lock(&events).iter().all(|event| !matches!(event, LibraryEvent::FavoriteChanged { .. })));
}

#[test]
fn home_card_actions_follow_the_provider() {
    let (_, silo) = silo_app();
    let silo = LibraryService::new(silo.auth.clone()).active().unwrap().home_card_capabilities();
    assert!(silo.dismissals && !silo.resume_reset && silo.watchlist);
    let (queue, jellyfin) = jellyfin_app();
    let library = LibraryService::new(jellyfin.auth.clone()).active().unwrap();
    let resume_only = HomeCardCapabilities { resume_reset: true, ..HomeCardCapabilities::default() };
    assert_eq!(library.home_card_capabilities(), resume_only);
    // Silo's compatibility listener has no such route, which is remembered.
    queue.reply(404, "");
    assert!(library.clear_resume_position("movie").is_err());
    assert_eq!(library.home_card_capabilities(), HomeCardCapabilities::default());
}
