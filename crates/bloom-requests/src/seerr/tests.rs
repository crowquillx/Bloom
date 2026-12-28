//! Seerr against scripted answers.

use bloom_http::testing::{FakeHttp, Reply};
use bloom_http::{Method, NetworkFailure};
use bloom_models::jiff::civil::date;
use bloom_models::requests::RequestStatus;

use super::*;
use crate::{Seasons, SeerrChoice};
use RequestMediaType::{Movie, Tv};

fn setup() -> (FakeHttp, Seerr) {
    let fake = FakeHttp::new();
    let seerr = Seerr::new(fake.transport(), "https://seerr.test/base/", "the-key").unwrap();
    (fake, seerr)
}

fn ok(body: Value) -> Reply { Reply::json(200, body.to_string()) }
fn refused(status: u16, message: &str) -> Reply { Reply::json(status, json!({ "message": message }).to_string()) }
fn sent(fake: &FakeHttp) -> Vec<String> { fake.requests().iter().map(|request| request.url.strip_prefix("https://seerr.test/base/api/v1/").unwrap().to_owned()).collect() }
fn ids(items: &[DiscoveryItem]) -> Vec<i64> { items.iter().map(|item| item.tmdb_id).collect() }

#[test]
fn a_search_sends_the_key_and_the_encoded_term() {
    let (fake, seerr) = setup();
    fake.handle(|_| Some(ok(json!({ "results": [
        { "id": 1, "mediaType": "movie", "title": "A" }, { "id": 2, "mediaType": "person", "name": "B" }, { "id": 3, "mediaType": "tv", "name": "C" }] }))));
    assert_eq!(ids(&seerr.search(" Tom & Jerry + 1/2 é ", 0).unwrap()), [1, 3]);
    let request = fake.requests().pop().unwrap();
    assert_eq!(sent(&fake), ["search?query=Tom%20%26%20Jerry%20%2B%201%2F2%20%C3%A9&page=1"]);
    assert_eq!((request.headers.get("X-Api-Key"), request.headers.get("Content-Type")), (Some("the-key"), Some("application/json")));
    assert_eq!(seerr.search("  ", 1), Ok(Vec::new()));
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn the_key_stays_out_of_debug_output_and_errors() {
    let (fake, seerr) = setup();
    fake.handle(|_| Some(Reply::fail(NetworkFailure::Tls)));
    let error = seerr.search("x", 1).unwrap_err();
    assert!(!format!("{seerr:?} {error:?} {error}").contains("the-key"));
}

#[test]
fn similar_titles_take_the_type_they_were_asked_for() {
    let (fake, seerr) = setup();
    fake.on("GET", "/base/api/v1/tv/7/similar", ok(json!({ "results": [{ "id": 1, "name": "A" }, { "id": 2, "mediaType": "movie", "title": "B" }] })))
        .on("GET", "/base/api/v1/tv/8/similar", ok(json!({ "nothing": true })));
    let similar = seerr.similar(Tv, 7).unwrap();
    assert_eq!(similar.iter().map(|item| (item.request_media_type, item.name.as_str())).collect::<Vec<_>>(), [(Tv, "A"), (Movie, "B")]);
    assert_eq!(sent(&fake), ["tv/7/similar?page=1"]);
    assert!(matches!(seerr.similar(Tv, 8), Err(RequestError::InvalidResponse(_))));
    assert_eq!(seerr.similar(Movie, -1), Err(RequestError::InvalidTarget));
}

#[test]
fn discover_rows_ask_their_lists_and_keep_their_order() {
    let (fake, seerr) = setup();
    let row = |id: i64| ok(json!({ "page": 1, "totalPages": 2, "results": [{ "id": id, "mediaType": if id == 1 { "movie" } else { "" }, "title": "x", "name": "x" }] }));
    fake.on("GET", "/base/api/v1/discover/trending", row(1)).on("GET", "/base/api/v1/discover/movies", row(2))
        .on("GET", "/base/api/v1/discover/movies/upcoming", Reply::json(500, "{}")).on("GET", "/base/api/v1/discover/tv", row(4))
        .on("GET", "/base/api/v1/discover/tv/upcoming", ok(json!({ "results": [] })));
    let rows = seerr.discover().unwrap();
    // The failed and the empty row are left out.
    assert_eq!(rows.iter().map(|row| (row.key.as_str(), row.title.as_str(), row.items[0].request_media_type, row.has_more)).collect::<Vec<_>>(),
        [("trending", "Trending", Movie, true), ("popular_movies", "Popular Movies", Movie, true), ("popular_series", "Popular Shows", Tv, true)]);
    let mut urls = sent(&fake);
    urls.sort();
    assert_eq!(urls, ["discover/movies/upcoming?page=1", "discover/movies?sortBy=popularity.desc&page=1", "discover/trending?mediaType=all&timeWindow=week&page=1",
        "discover/tv/upcoming?page=1", "discover/tv?sortBy=popularity.desc&page=1"]);
    assert_eq!(seerr.discover_row("popular_movies", 3).unwrap().key, "popular_movies");
    assert_eq!(sent(&fake).pop().unwrap(), "discover/movies?sortBy=popularity.desc&page=3");
    assert_eq!(seerr.discover_row("staff_picks", 1), Err(RequestError::InvalidTarget));
}

#[test]
fn discover_without_rows_says_why() {
    let (fake, seerr) = setup();
    fake.handle(|_| Some(ok(json!({ "results": [] }))));
    assert_eq!(seerr.discover(), Err(RequestError::NoDiscoverRows));
    fake.handle(|_| Some(Reply::json(403, r#"{"status":403,"error":"You do not have permission to access this endpoint"}"#)));
    assert_eq!(seerr.discover(), Err(RequestError::ApiKeyRejected));
}

#[test]
fn genres_merge_by_name() {
    let (fake, seerr) = setup();
    fake.on("GET", "/base/api/v1/genres/movie", ok(json!([{ "id": 28, "name": "Action" }, { "id": 18, "name": "Drama" }, { "id": 5, "name": "" }])))
        .on("GET", "/base/api/v1/genres/tv", ok(json!([{ "id": 18, "name": "Drama" }, { "id": 10759, "name": "Action & Adventure" }])))
        .on("GET", "/base/api/v1/genres/tv", Reply::json(500, "{}"));
    let of = |entries: Vec<BrowseEntry>| entries.into_iter().map(|entry| (entry.name, entry.movie_id, entry.tv_id)).collect::<Vec<_>>();
    let id = |id: &str| Some(id.to_owned());
    assert_eq!(of(seerr.genres().unwrap()), [("Action".into(), id("28"), None), ("Drama".into(), id("18"), id("18")), ("Action & Adventure".into(), None, id("10759"))]);
    assert_eq!(seerr.genres().unwrap().len(), 2);
    fake.handle(|_| Some(Reply::json(500, "{}")));
    assert!(matches!(seerr.genres(), Err(RequestError::Failed(_))));
}

#[test]
fn browsing_sorts_as_the_page_offers() {
    let (fake, seerr) = setup();
    fake.handle(|_| Some(ok(json!({ "page": 1, "totalPages": 1, "results": [{ "id": 1, "title": "x", "name": "x" }] }))));
    let today = date(2026, 3, 9);
    for (media_type, sort, query) in [
        (Movie, BrowseSort::Popularity, "discover/movies?genre=18&page=2&sortBy=popularity.desc"),
        (Tv, BrowseSort::VoteAverage, "discover/tv?genre=18&page=2&sortBy=vote_average.desc&voteCountGte=200"),
        (Movie, BrowseSort::ReleaseDate, "discover/movies?genre=18&page=2&sortBy=primary_release_date.desc&primaryReleaseDateLte=2026-03-09"),
        (Tv, BrowseSort::ReleaseDate, "discover/tv?genre=18&page=2&sortBy=first_air_date.desc&firstAirDateLte=2026-03-09"),
    ] {
        assert_eq!(seerr.browse_genre(18, media_type, sort, 2, today).unwrap().items[0].request_media_type, media_type);
        assert_eq!(sent(&fake).pop().unwrap(), query);
    }
}

#[test]
fn a_movie_request_starts_from_the_default_server() {
    let (fake, seerr) = setup();
    fake.on("GET", "/base/api/v1/service/radarr", ok(json!([
            { "id": 0, "name": "UHD", "is4k": true, "isDefault": true }, { "id": 1, "name": "Spare" }, { "id": 2, "name": "HD", "isDefault": true }])))
        .on("GET", "/base/api/v1/service/radarr/2", ok(json!({
            "server": { "id": 2, "activeProfileId": 6, "activeDirectory": "/movies", "activeTags": [3] },
            "profiles": [{ "id": 4, "name": "Any" }, { "id": 6, "name": "HD-1080p" }],
            "rootFolders": [{ "id": 1, "path": "/old", "freeSpace": 5 }, { "id": 9, "path": "/movies", "freeSpace": 123456789012u64 }],
            "tags": [{ "id": 3, "label": "bloom" }] })))
        .on("GET", "/base/api/v1/service/radarr/0", ok(json!({ "server": { "activeProfileId": -1, "activeDirectory": "/gone" }, "profiles": [], "rootFolders": [{ "id": 1, "path": "/uhd" }] })));
    let options = seerr.prepare(Movie, 603, false).unwrap();
    assert_eq!((options.servers.len(), options.selected.server_id, options.season_count, options.offers_4k()), (3, 2, 0, true));
    let selected = &options.selected;
    assert_eq!((selected.default_profile, selected.default_folder.as_deref(), selected.default_tags.as_slice()), (Some(6), Some("/movies"), &[3][..]));
    assert_eq!((selected.profiles[1].name.as_str(), selected.root_folders[1].free_bytes, selected.tags[0].label.as_str()), ("HD-1080p", Some(123_456_789_012), "bloom"));

    let uhd = seerr.prepare(Movie, 603, true).unwrap().selected;
    // The active folder is gone, so the first one stands in.
    assert_eq!((uhd.server_id, uhd.default_profile, uhd.default_folder.as_deref(), uhd.tags.len()), (0, None, Some("/uhd"), 0));
}

#[test]
fn a_series_request_counts_seasons() {
    let (fake, seerr) = setup();
    fake.on("GET", "/base/api/v1/service/sonarr", ok(json!([{ "id": 5, "name": "Only" }]))).on("GET", "/base/api/v1/service/sonarr/5", ok(json!({ "server": {} })))
        .on("GET", "/base/api/v1/tv/7", ok(json!({ "numberOfSeasons": 4 })));
    let options = seerr.prepare(Tv, 7, false).unwrap();
    assert_eq!((options.selected.server_id, options.season_count, options.offers_4k()), (5, 4, false));
    assert_eq!(seerr.prepare(Tv, 7, true), Err(RequestError::NoServers));
    fake.on("GET", "/base/api/v1/service/radarr", ok(json!([]))).on("GET", "/base/api/v1/service/radarr", ok(json!({})));
    assert_eq!(seerr.prepare(Movie, 7, false), Err(RequestError::NoServers));
    assert!(matches!(seerr.prepare(Movie, 7, false), Err(RequestError::InvalidResponse(_))));
}

#[test]
fn a_request_carries_only_what_was_chosen() {
    let (fake, seerr) = setup();
    fake.on("POST", "/base/api/v1/request", Reply::json(201, r#"{"id": 31, "status": 1}"#)).on("POST", "/base/api/v1/request", Reply::json(201, r#"{"id": 32, "status": 2}"#));
    let body = || -> Value { serde_json::from_slice(fake.requests().last().unwrap().body.as_ref().unwrap()).unwrap() };
    let created = seerr.create(&NewRequest::new(Movie, 603)).unwrap();
    assert_eq!((created.backend, created.request_id.as_str(), created.state.as_str()), (RequestBackend::Seerr, "31", "pending"));
    assert_eq!(body(), json!({ "mediaType": "movie", "mediaId": 603 }));

    let mut request = NewRequest::new(Tv, 7);
    assert_eq!(seerr.create(&request).unwrap().state, "approved");
    assert_eq!(body(), json!({ "mediaType": "tv", "mediaId": 7, "seasons": "all" }));
    request.seasons = Seasons::Chosen(vec![2, 0, 3]);
    request.seerr = SeerrChoice { server_id: Some(0), profile_id: Some(6), root_folder: Some(" /tv ".into()), is_4k: true, tags: Some(vec![]) };
    seerr.create(&request).unwrap();
    assert_eq!(body(), json!({ "mediaType": "tv", "mediaId": 7, "seasons": [2, 3], "serverId": 0, "profileId": 6, "rootFolder": "/tv", "is4k": true, "tags": [] }));
    request.seasons = Seasons::Chosen(vec![0]);
    assert_eq!(seerr.create(&request), Err(RequestError::NoSeasonsChosen));
    assert_eq!(fake.requests().len(), 3);
}

#[test]
fn a_refused_request_says_why() {
    let failure = |reply: Reply| {
        let (fake, seerr) = setup();
        fake.handle(move |_| Some(reply.clone()));
        let error = seerr.create(&NewRequest::new(Tv, 7)).unwrap_err();
        assert_eq!(fake.requests().len(), 1, "a change is sent once: {error:?}");
        error
    };
    assert_eq!(failure(refused(403, "Series Quota exceeded.")), RequestError::QuotaExceeded("Series Quota exceeded.".into()));
    assert_eq!(failure(refused(403, "You do not have permission to make 4K series requests.")),
        RequestError::PermissionDenied("You do not have permission to make 4K series requests.".into()));
    assert_eq!(failure(refused(403, "This media is blocklisted.")), RequestError::Blocklisted);
    assert_eq!(failure(refused(409, "Request for this media already exists.")), RequestError::AlreadyRequested);
    assert_eq!(failure(refused(202, "No seasons available to request")), RequestError::NoSeasonsAvailable);
    assert_eq!(failure(Reply::json(403, r#"{"error": "no"}"#)), RequestError::ApiKeyRejected);
    assert!(matches!(failure(refused(500, "Radarr is down")), RequestError::Failed(error) if error.user_message == "Radarr is down" && error.http_status == Some(500)));
    assert!(matches!(failure(Reply::json(503, "")), RequestError::Failed(_)));
    assert!(matches!(failure(Reply::fail(NetworkFailure::ConnectionClosed)), RequestError::Failed(_)));
    assert!(matches!(failure(Reply::json(200, "<html>")), RequestError::InvalidResponse(_)));
}

#[test]
fn reads_are_not_repeated_either() {
    let (fake, seerr) = setup();
    fake.handle(|_| Some(Reply::json(503, "")));
    assert!(matches!(seerr.search("x", 1), Err(RequestError::Failed(_))));
    assert_eq!((fake.requests().len(), fake.pauses().len()), (1, 0));
}

#[test]
fn the_request_list_reads_each_title() {
    let (fake, seerr) = setup();
    fake.on("GET", "/base/api/v1/request", ok(json!({ "results": [
            { "id": 1, "status": 1, "createdAt": "2026-01-01", "media": { "mediaType": "movie", "tmdbId": 10, "status": 2 } },
            { "id": 2, "status": 2, "media": { "mediaType": "tv", "tmdbId": 20, "status": 4 }, "seasons": [{ "seasonNumber": 2 }] },
            { "id": 3, "status": 1, "media": { "mediaType": "movie", "tmdbId": 404, "status": 2 } },
            { "id": 4, "status": 1, "media": { "mediaType": "movie" } },
            { "id": 5, "status": 1, "media": { "mediaType": "movie", "tmdbId": 10, "status": 2 } }] })))
        .on("GET", "/base/api/v1/movie/10", ok(json!({ "id": 10, "title": "Ten", "posterPath": "/ten.jpg", "mediaInfo": { "status": 5 } })))
        .on("GET", "/base/api/v1/tv/20", ok(json!({ "id": 20, "name": "Twenty" })));
    let requests = seerr.requests(99).unwrap();
    assert!(sent(&fake).contains(&"request?take=50&skip=0&filter=all&sort=added".to_owned()));
    // Titles that cannot be read are left out; two requests for one title both stay.
    assert_eq!(requests.iter().map(|request| (request.request_id.as_str(), request.item.name.as_str(), request.can_cancel)).collect::<Vec<_>>(),
        [("1", "Ten", true), ("2", "Twenty", false), ("5", "Ten", true)]);
    assert_eq!((requests[0].item.status.clone(), requests[1].item.status.clone()), (RequestStatus::Pending, RequestStatus::Partial));
    fake.on("GET", "/base/api/v1/request", ok(json!([])));
    seerr.requests(20).ok();
    assert!(matches!(seerr.requests(20), Err(RequestError::InvalidResponse(_))));
}

#[test]
fn withdrawing_deletes_once() {
    let (fake, seerr) = setup();
    fake.on("DELETE", "/base/api/v1/request/12", Reply::new(204, "")).on("DELETE", "/base/api/v1/request/13", refused(403, "You do not have permission to delete this request."))
        .on("DELETE", "/base/api/v1/request/14", refused(500, "Database is locked"));
    assert_eq!(seerr.cancel(12), Ok(()));
    assert_eq!(fake.requests()[0].method, Method::Delete);
    assert_eq!(seerr.cancel(13), Err(RequestError::PermissionDenied("You do not have permission to delete this request.".into())));
    assert!(matches!(seerr.cancel(14), Err(RequestError::Failed(_))));
    assert_eq!(seerr.cancel(0), Err(RequestError::InvalidTarget));
    assert_eq!(fake.requests().len(), 3);
}

#[test]
fn the_account_tells_what_the_key_may_do() {
    let (fake, seerr) = setup();
    fake.on("GET", "/base/api/v1/auth/me", ok(json!({ "id": 1, "displayName": "Owner", "permissions": 2 })))
        .on("GET", "/base/api/v1/auth/me", Reply::json(403, r#"{"status":403,"error":"You do not have permission to access this endpoint"}"#))
        .on("GET", "/base/api/v1/auth/me", Reply::new(200, "<html>another site</html>"))
        .on("GET", "/base/api/v1/auth/me", Reply::fail(NetworkFailure::HostNotFound));
    let account = seerr.account().unwrap();
    assert_eq!((account.id, account.name.as_str(), account.permissions.can_request(Tv, true)), (1, "Owner", true));
    assert_eq!(seerr.account(), Err(RequestError::ApiKeyRejected));
    assert!(matches!(seerr.account(), Err(RequestError::InvalidResponse(_))));
    assert!(matches!(seerr.account(), Err(RequestError::Failed(error)) if error.user_message.contains("Server not found")));
}

#[test]
fn quotas_without_a_limit_have_none() {
    let (fake, seerr) = setup();
    fake.on("GET", "/base/api/v1/user/4/quota", ok(json!({
        "movie": { "days": 7, "limit": 10, "used": 10, "remaining": 0, "restricted": true }, "tv": { "days": 0, "limit": 0, "used": 3, "restricted": false } })));
    let quotas = seerr.quotas(4).unwrap();
    assert_eq!(quotas.of(Movie), Quota { days: Some(7), limit: Some(10), used: 10, remaining: Some(0), restricted: true });
    assert_eq!(quotas.of(Tv), Quota { days: None, limit: None, used: 3, remaining: None, restricted: false });
}

#[test]
fn work_side_by_side_keeps_its_order_and_its_limit() {
    let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let results = side_by_side(&(0..40).collect::<Vec<_>>(), 4, |number| {
        most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        std::thread::yield_now();
        running.fetch_sub(1, Ordering::SeqCst);
        number * 2
    });
    assert_eq!(results, (0..40).map(|number| number * 2).collect::<Vec<_>>());
    assert!(most.into_inner() <= 4);
    assert!(side_by_side(&[] as &[i32], 4, |number| *number).is_empty());
}
