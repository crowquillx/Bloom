//! Ports of the Silo wire cases of `tests/MediaRequestServiceTest.cpp`.

mod common;

use bloom_models::HttpMethod;
use bloom_models::media::MediaType;
use bloom_models::provider::{CatalogMetadata, ProviderCatalogRetrySafety as RetrySafety};
use bloom_models::requests::{
    BrowseKind, BrowseSort, DiscoverRow, DiscoveryItem, LayoutRow, RequestBackend, RequestDetail,
    RequestFeatures, RequestMediaType, RequestStatus,
};
use common::{Op, Query, body, metadata, parse, parsed, refused, request};
use serde_json::{Value, json};

fn wire_result(media_type: &str, tmdb_id: i64, availability: &str) -> Value {
    let available = availability == "available";
    json!({
        "media_type": media_type,
        "tmdb_id": tmdb_id,
        "title": format!("Wire {tmdb_id}"),
        "availability": availability,
        "in_watchlist": false,
        "poster_path": "/poster.jpg",
        "backdrop_path": "/backdrop.jpg",
        "release_date": "2021-03-04",
        "library_content_id": if available { "content-9" } else { "" },
        "request": {
            "requestable": !available, "following": false, "requested_by_viewer": false,
            "state": "pending",
        },
    })
}

fn wire_section(
    key: &str,
    title: &str,
    results: i64,
    page: i64,
    total_pages: i64,
    total_results: i64,
) -> Value {
    let results: Vec<_> = (1..=results)
        .map(|n| wire_result("movie", page * 100 + n, "missing"))
        .collect();
    json!({
        "key": key, "title": title, "page": page, "total_pages": total_pages,
        "total_results": total_results, "results": results,
    })
}

fn detail(wire: &Value) -> RequestDetail {
    match metadata(Op::MediaRequestDetail, &wire.to_string()) {
        CatalogMetadata::RequestDetail(detail) => *detail,
        other => panic!("{other:?}"),
    }
}

fn features(wire: &Value) -> RequestFeatures {
    match metadata(Op::MediaRequestStatus, &wire.to_string()) {
        CatalogMetadata::RequestFeatures(features) => features,
        other => panic!("{other:?}"),
    }
}

fn discover_row(operation: Op, wire: &Value) -> DiscoverRow {
    match metadata(operation, &wire.to_string()) {
        CatalogMetadata::DiscoverRow(row) => row,
        other => panic!("{other:?}"),
    }
}

fn discover(wire: &Value) -> (Vec<DiscoverRow>, Option<Vec<LayoutRow>>) {
    match metadata(Op::MediaRequestDiscover, &wire.to_string()) {
        CatalogMetadata::Discover { rows, layout_rows } => (rows, layout_rows),
        other => panic!("{other:?}"),
    }
}

fn section(key: &str, page: i32) -> Query {
    Query {
        section_key: key.into(),
        page,
        ..Query::default()
    }
}

// siloRequestRoutesAreProfileScopedAndSafelyRetried
#[test]
fn request_routes_are_safely_retried() {
    let status = request(Op::MediaRequestStatus, &Query::default());
    assert_eq!(status.relative_endpoint, "/api/v2/requests/status");
    assert_eq!(status.retry_safety, RetrySafety::Idempotent);

    let mut query = Query {
        request_media_type: Some(RequestMediaType::Tv),
        tmdb_id: 1399,
        ..Query::default()
    };
    // Request routes never carry the catalog's artwork widths.
    assert_eq!(
        request(Op::MediaRequestDetail, &query).relative_endpoint,
        "/api/v2/requests/detail/series/1399"
    );
    query.request_media = Some(DiscoveryItem {
        name: "Show".into(),
        ..DiscoveryItem::new(RequestBackend::Silo, RequestMediaType::Tv, 1399)
    });
    let create = request(Op::CreateMediaRequest, &query);
    assert_eq!(create.method, HttpMethod::Post);
    assert_eq!(create.relative_endpoint, "/api/v2/requests");
    // A replay could file a second request.
    assert_eq!(create.retry_safety, RetrySafety::Never);

    assert_eq!(
        request(Op::MediaRequestDiscover, &Query::default()).relative_endpoint,
        "/api/v2/requests/discover"
    );
    assert_eq!(
        request(
            Op::MediaRequestDiscoverSection,
            &section("trending_series", 3)
        )
        .relative_endpoint,
        "/api/v2/requests/discover/trending_series?page=3"
    );
    refused(Op::MediaRequestDiscoverSection, &section("../admin", 3));
}

// siloSearchEncodesTheTermAndPage
#[test]
fn search_encodes_the_term_and_page() {
    let mut query = Query {
        search_term: "  C++ & co  ".into(),
        page: 2,
        ..Query::default()
    };
    assert_eq!(
        request(Op::MediaRequestSearch, &query).relative_endpoint,
        "/api/v2/requests/search?q=C%2B%2B%20%26%20co&page=2"
    );
    query.search_term = "   ".into();
    refused(Op::MediaRequestSearch, &query);
}

// siloCreateBodyCarriesTitleAndSeasons
#[test]
fn create_body_carries_title_and_seasons() {
    let query = |media_type, tmdb_id, seasons: &[i32]| Query {
        request_media_type: Some(media_type),
        tmdb_id,
        request_seasons: seasons.to_vec(),
        request_media: Some(DiscoveryItem {
            name: "Severance".into(),
            production_year: 2022,
            overview: "Work.".into(),
            poster_path: "/p.jpg".into(),
            ..DiscoveryItem::new(RequestBackend::Silo, media_type, tmdb_id)
        }),
        ..Query::default()
    };
    let create = |query: &Query| body(&request(Op::CreateMediaRequest, query));

    let series = create(&query(RequestMediaType::Tv, 95396, &[2, 0, 2, 3]));
    assert_eq!(series["media_type"], "series");
    assert_eq!(series["tmdb_id"], 95396);
    assert_eq!(series["title"], "Severance");
    assert_eq!(series["year"], 2022);
    assert_eq!(series["poster_path"], "/p.jpg");
    assert!(series.get("backdrop_path").is_none());
    // Silo refuses seasons below 1; duplicates collapse.
    assert_eq!(series["seasons"], json!([2, 3]));

    // No seasons: Silo requests every aired season the library lacks. Movies never send any.
    for query in [
        query(RequestMediaType::Tv, 95396, &[]),
        query(RequestMediaType::Movie, 5, &[1]),
    ] {
        assert!(create(&query).get("seasons").is_none());
    }
    // The title is required.
    refused(
        Op::CreateMediaRequest,
        &Query {
            request_media: None,
            ..query(RequestMediaType::Movie, 5, &[])
        },
    );
}

// siloResultsMapToDiscoveryItems
#[test]
fn results_map_to_discovery_items() {
    let page = json!({
        "page": 1, "total_pages": 4, "total_results": 70,
        "results": [
            wire_result("series", 7, "missing"), wire_result("movie", 8, "available"),
            wire_result("series", 7, "missing"), wire_result("episode", 9, "missing")],
    });
    let CatalogMetadata::RequestSearch { items, .. } =
        metadata(Op::MediaRequestSearch, &page.to_string())
    else {
        panic!("a search page")
    };
    // Duplicates and non-video types are dropped.
    let [series, movie] = &items[..] else {
        panic!("two items")
    };
    assert_eq!(series.backend, RequestBackend::Silo);
    assert_eq!(series.request_media_type, RequestMediaType::Tv);
    assert_eq!(series.tmdb_id, 7);
    assert_eq!(series.item_id(), "request:tv:7");
    assert_eq!(series.media_type(), MediaType::Series);
    assert_eq!(series.production_year, 2021);
    assert_eq!(
        series.image_url,
        "https://image.tmdb.org/t/p/w342/poster.jpg"
    );
    assert_eq!(
        series.backdrop_url,
        "https://image.tmdb.org/t/p/w1280/backdrop.jpg"
    );
    assert_eq!(series.status, RequestStatus::Pending);
    assert_eq!(series.requestable, Some(true));
    assert_eq!(series.library_item_id, "");

    assert_eq!(movie.status, RequestStatus::Available);
    assert_eq!(movie.library_item_id, "content-9");
    assert_ne!(movie.requestable, Some(true));

    assert!(parse(Op::MediaRequestSearch, "[]").is_none());
}

// siloDetailMapsSeasonsAndReason
#[test]
fn detail_maps_seasons_and_reason() {
    let mut wire = wire_result("series", 1399, "missing");
    wire["number_of_seasons"] = 3.into();
    wire["request"] = json!({
        "requestable": false, "reason": "already_requested", "state": "approved",
        "requested_by_viewer": true, "following": true,
    });
    wire["seasons"] = json!([
        {"season_number": 1, "episode_count": 10, "availability": "available", "requested": false},
        {"season_number": 2, "episode_count": 10, "availability": "missing", "requested": true},
        {"season_number": 3, "episode_count": 8, "availability": "missing", "requested": false},
    ]);
    wire["recommendations"] = json!([wire_result("series", 1400, "missing")]);

    let detail = detail(&wire);
    assert_ne!(detail.item.requestable, Some(true));
    assert_eq!(detail.not_requestable_reason, "already_requested");
    assert_eq!(detail.request_state, "approved");
    assert!(detail.requested_by_viewer);
    assert_eq!(detail.season_count, 3);
    assert_eq!(detail.seasons.len(), 3);
    assert_eq!(detail.seasons[0].availability, "available");
    assert!(detail.seasons[1].requested);
    assert_eq!(detail.recommendations.len(), 1);
}

// siloStatusRequiresEnabledAllowedAndAvailable
#[test]
fn status_requires_enabled_allowed_and_available() {
    for (enabled, allowed, state, available) in [
        (true, true, "available", true),
        (false, true, "available", false),
        (true, false, "available", false),
        (true, true, "not_configured", false),
    ] {
        let features = features(&json!({
            "requests_enabled": enabled, "allowed": allowed, "state": state,
            "season_requests_supported": true,
        }));
        assert_eq!(features.available, available);
        assert!(features.season_requests_supported);
    }
    assert!(parse(Op::MediaRequestStatus, r#"{"state":"available"}"#).is_none());

    let status = |extra: Value| {
        let mut wire = json!({"requests_enabled": true, "allowed": true, "state": "available"});
        wire.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        features(&wire)
    };
    let features = status(json!({
        "follow_supported": true, "watchlist_titles_supported": true, "watchlist_requests": false,
    }));
    assert!(features.follow_supported);
    assert!(features.watchlist_titles_supported);
    assert!(!features.watchlist_requests);
    assert!(status(json!({"discover_rows_supported": true})).discover_rows_supported);
    assert!(!status(json!({"discover_rows_supported": false})).discover_rows_supported);
    assert!(!status(json!({})).discover_rows_supported);
}

// siloDiscoverRowsPageAndDropEmptyRows
#[test]
fn discover_rows_page_and_drop_empty_rows() {
    let (rows, layout) = discover(&json!({"items": [
        {"key": "trending_series", "title": "Trending Shows", "page": 1, "total_pages": 5,
         "total_results": 90, "next_page": 3, "results": [wire_result("series", 1, "missing")]},
        {"key": "upcoming_movies", "title": "Upcoming", "page": 1, "total_pages": 1,
         "total_results": 0, "results": []},
    ]}));
    assert_eq!(layout, None);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, "trending_series");
    assert_eq!(rows[0].title, "Trending Shows");
    // Rating backfill consumed page 2: continue from `next_page`.
    assert_eq!(rows[0].next_page, 3);
    assert!(rows[0].has_more);

    let last = discover_row(
        Op::MediaRequestDiscoverSection,
        &json!({"key": "popular_movies", "title": "Popular", "page": 4, "total_pages": 4,
                "total_results": 80, "results": [wire_result("movie", 2, "missing")]}),
    );
    assert_eq!(last.next_page, 5);
    assert!(!last.has_more);
}

// siloDiscoverLayoutFollowsRowOrder
#[test]
fn discover_layout_follows_row_order() {
    // An administrator's layout: a renamed built-in row, a brand row, a custom list trimmed to 8
    // titles, a title row with no titles, a type Bloom does not know, and another brand row. A
    // built-in row the layout leaves out still comes back in `items`.
    let mut wire = json!({
        "items": [
            wire_section("trending_movies", "Trending Movies", 20, 1, 5, 100),
            wire_section("r_k3x9", "Staff Picks", 8, 1, 5, 100),
            wire_section("popular_series", "Popular Shows", 20, 1, 5, 100)],
        "row_order": [
            {"key": "trending_movies", "type": "tmdb_chart", "title": "Hot Right Now"},
            {"key": "studios", "type": "studios", "title": "Studios"},
            {"key": "r_k3x9", "type": "mdblist", "title": "Staff Picks"},
            {"key": "r_empty", "type": "tmdb_discover", "title": "Nothing Yet"},
            {"key": "r_future", "type": "trakt_list", "title": "Future"},
            {"key": "genres", "type": "genres", "title": "Browse by Genre"}],
    });
    let (rows, layout) = discover(&wire);
    // Older clients' view: every title row in `items` order.
    assert_eq!(rows.len(), 3);
    let layout = layout.unwrap();
    let [
        LayoutRow::Titles(trending),
        LayoutRow::Brands {
            key: studios,
            title: studios_title,
            browse_kind: BrowseKind::Studio,
        },
        LayoutRow::Titles(picks),
        LayoutRow::Brands {
            key: genres,
            title: genres_title,
            browse_kind: BrowseKind::Genre,
        },
    ] = &layout[..]
    else {
        panic!("{layout:?}")
    };
    assert_eq!(trending.key, "trending_movies");
    assert_eq!(trending.title, "Hot Right Now");
    assert_eq!(trending.items.len(), 20);
    // A full first page continues at page 2.
    assert_eq!(trending.next_page, 2);
    assert!(trending.has_more);
    assert_eq!((&studios[..], &studios_title[..]), ("studios", "Studios"));
    // Trimmed to the row's limit with no cursor: the rest of page 1 is read again.
    assert_eq!(picks.key, "r_k3x9");
    assert_eq!(picks.items.len(), 8);
    assert_eq!(picks.next_page, 1);
    assert!(picks.has_more);
    assert_eq!(
        (&genres[..], &genres_title[..]),
        ("genres", "Browse by Genre")
    );

    // A server without layouts sends no `row_order`.
    wire.as_object_mut().unwrap().remove("row_order");
    assert_eq!(discover(&wire).1, None);
    // The short first page of an older server's row keeps page + 1.
    let short = wire_section("popular_movies", "Popular", 8, 1, 5, 100);
    assert_eq!(
        discover_row(Op::MediaRequestDiscoverSection, &short).next_page,
        2
    );
}

// siloAdminRowsPageThroughTheRowRoute
#[test]
fn admin_rows_page_through_the_row_route() {
    let endpoint = |key, page| {
        let row = request(Op::MediaRequestDiscoverSection, &section(key, page));
        assert_eq!(row.method, HttpMethod::Get);
        assert_eq!(row.retry_safety, RetrySafety::Idempotent);
        row.relative_endpoint
    };
    let rows = "/api/v2/requests/discover/rows";
    assert_eq!(endpoint("r_k3x9", 2), format!("{rows}/r_k3x9?page=2"));
    // Page 1 needs no parameter.
    assert_eq!(endpoint("r_k3x9", 1), format!("{rows}/r_k3x9"));
    // Built-in rows keep their own route.
    assert_eq!(
        endpoint("on_air_series", 2),
        "/api/v2/requests/discover/on_air_series?page=2"
    );
    // Brand rows have no pages, and a row ID is `^[a-z0-9_]{1,40}$`.
    let long = "a".repeat(41);
    for key in [
        "studios",
        "networks",
        "genres",
        "R_K3X9",
        "r-k3x9",
        "r_k3x9/../x",
        &long,
        "",
    ] {
        refused(Op::MediaRequestDiscoverSection, &section(key, 2));
    }
}

// siloTrimmedRowsContinueWhereTheirTitlesEnd
#[test]
fn trimmed_rows_continue_where_their_titles_end() {
    // A layout row's first page, and where it continues.
    let layout_row = |section: Value| {
        let wire = json!({
            "items": [section],
            "row_order": [{"key": "r_list", "type": "mdblist", "title": "List"}],
        });
        match discover(&wire).1.unwrap().pop().unwrap() {
            LayoutRow::Titles(row) => row,
            other => panic!("{other:?}"),
        }
    };
    for (titles, total_pages, total_results, next_page, has_more) in [
        // Limit 90: pages 1 to 4 shown whole, page 5 in part.
        (90, 50, 1000, 5, true),
        // Limit 45: page 3 in part.
        (45, 50, 1000, 3, true),
        // Limit 40: page 3 is new.
        (40, 50, 1000, 3, true),
        // Limit 8 of a long chart: the rest of page 1.
        (8, 5, 100, 1, true),
        // Limit 10 of an 18-title list on one page: the rest of page 1.
        (10, 1, 18, 1, true),
        // A full page continues at page 2, as without a layout.
        (20, 5, 100, 2, true),
        // A short list shown whole has nothing more to read.
        (18, 1, 18, 2, false),
    ] {
        let wire = wire_section("r_list", "List", titles, 1, total_pages, total_results);
        let row = layout_row(wire);
        assert_eq!(row.items.len(), usize::try_from(titles).unwrap());
        assert_eq!(row.next_page, next_page, "{titles} titles");
        assert_eq!(row.has_more, has_more, "{titles} titles");
    }

    // A cursor from the server always wins.
    let mut with_cursor = wire_section("r_list", "List", 12, 1, 50, 1000);
    with_cursor["next_page"] = 3.into();
    assert_eq!(layout_row(with_cursor).next_page, 3);
    // Later pages and rows outside a layout keep page + 1.
    let later = wire_section("r_list", "List", 12, 2, 50, 1000);
    assert_eq!(layout_row(later).next_page, 3);
    let outside = wire_section("r_list", "List", 45, 1, 50, 1000);
    assert_eq!(
        discover_row(Op::MediaRequestDiscoverSection, &outside).next_page,
        2
    );
}

// siloRequestManagementRoutes
#[test]
fn request_management_routes() {
    let list = request(
        Op::MediaRequestList,
        &Query {
            cursor: "next 1".into(),
            ..Query::default()
        },
    );
    assert_eq!(
        list.relative_endpoint,
        "/api/v2/requests/mine?limit=50&cursor=next%201"
    );
    assert_eq!(list.retry_safety, RetrySafety::Idempotent);

    let cancel = request(
        Op::CancelMediaRequest,
        &Query {
            item_id: "req/7".into(),
            ..Query::default()
        },
    );
    assert_eq!(cancel.method, HttpMethod::Post);
    assert_eq!(cancel.relative_endpoint, "/api/v2/requests/req%2F7/cancel");
    assert_eq!(cancel.body, b"{}");
    assert_eq!(cancel.retry_safety, RetrySafety::Never);
    refused(Op::CancelMediaRequest, &Query::default());

    for (state_value, method) in [(true, HttpMethod::Put), (false, HttpMethod::Delete)] {
        let title = Query {
            request_media_type: Some(RequestMediaType::Tv),
            tmdb_id: 1399,
            state_value,
            ..Query::default()
        };
        let follow = request(Op::SetMediaRequestFollow, &title);
        assert_eq!(follow.method, method);
        assert_eq!(
            follow.relative_endpoint,
            "/api/v2/requests/follows/series/1399"
        );
        assert_eq!(follow.retry_safety, RetrySafety::Idempotent);
        // Watchlist title writes can request the title: never replayed.
        let watchlist = request(Op::SetWatchlistTitle, &title);
        assert_eq!(watchlist.method, method);
        assert_eq!(
            watchlist.relative_endpoint,
            "/api/v2/watchlist/titles/series/1399"
        );
        assert_eq!(watchlist.retry_safety, RetrySafety::Never);
    }
    refused(
        Op::SetWatchlistTitle,
        &Query {
            tmdb_id: 1399,
            ..Query::default()
        },
    );

    // Removing answers 204; adding answers a document Bloom does not need.
    parsed(Op::SetMediaRequestFollow, "");
    parsed(Op::SetWatchlistTitle, "{}");
}

// siloBrowseRoutes
#[test]
fn browse_routes() {
    let categories = Query {
        browse_kind: Some(BrowseKind::Network),
        ..Query::default()
    };
    assert_eq!(
        request(Op::MediaRequestBrowseCategories, &categories).relative_endpoint,
        "/api/v2/requests/discover/networks"
    );
    refused(Op::MediaRequestBrowseCategories, &Query::default());

    let mut genre = Query {
        browse_kind: Some(BrowseKind::Genre),
        browse_id: "sci-fi".into(),
        request_media_type: Some(RequestMediaType::Tv),
        browse_sort: BrowseSort::VoteAverage,
        page: 2,
        ..Query::default()
    };
    assert_eq!(
        request(Op::MediaRequestBrowse, &genre).relative_endpoint,
        "/api/v2/requests/discover/browse/genre/sci-fi?media_type=series&sort=vote_average&page=2"
    );
    // A genre needs a media type.
    genre.request_media_type = None;
    refused(Op::MediaRequestBrowse, &genre);

    // Studios and networks take no media type.
    let mut studio = Query {
        browse_kind: Some(BrowseKind::Studio),
        browse_id: "a24".into(),
        request_media_type: Some(RequestMediaType::Movie),
        ..Query::default()
    };
    assert_eq!(
        request(Op::MediaRequestBrowse, &studio).relative_endpoint,
        "/api/v2/requests/discover/browse/studio/a24?sort=popularity"
    );
    studio.browse_id.clear();
    refused(Op::MediaRequestBrowse, &studio);
}

// siloRequestsMapWithCancelRules
#[test]
fn requests_map_with_cancel_rules() {
    let wire_request = |id: &str, state: &str, outcome: &str| {
        json!({
            "id": id, "provider": "silo", "media_type": "series", "tmdb_id": 1399, "title": "Show",
            "status": "pending", "outcome": outcome, "state": state, "seasons": [1, 2],
            "season_progress": [], "source": "direct", "is_anime": false, "targets": [],
            "year": 2011, "poster_path": "/p.jpg", "created_at": "2026-10-01T00:00:00.000Z",
            "updated_at": "2026-10-01T00:00:00.000Z",
        })
    };
    let list = json!({
        "items": [
            wire_request("a", "pending", "active"), wire_request("b", "processing", "active"),
            wire_request("c", "partially_available", "active"),
            wire_request("d", "cancelled", "cancelled")],
        "page": {"has_more": true, "next_cursor": "cursor-2"},
    });
    let CatalogMetadata::RequestList {
        items,
        has_more,
        next_cursor,
    } = metadata(Op::MediaRequestList, &list.to_string())
    else {
        panic!("a request list")
    };
    assert!(has_more);
    assert_eq!(next_cursor, "cursor-2");
    let [pending, processing, partial, cancelled] = &items[..] else {
        panic!("four requests")
    };
    assert_eq!(pending.request_id, "a");
    assert_eq!(pending.item.request_media_type, RequestMediaType::Tv);
    assert_eq!(pending.item.name, "Show");
    assert_eq!(pending.item.production_year, 2011);
    assert_eq!(pending.requested_seasons, [1, 2]);
    assert!(pending.can_cancel);
    // Downloads have started: Bloom does not offer withdrawing.
    assert!(!processing.can_cancel);
    assert_eq!(partial.item.status, RequestStatus::Partial);
    assert!(!cancelled.can_cancel);
    assert_eq!(cancelled.item.status.as_str(), "cancelled");

    let answer = wire_request("a", "cancelled", "cancelled").to_string();
    assert!(matches!(
        metadata(Op::CancelMediaRequest, &answer),
        CatalogMetadata::RequestCancelled(request) if request.request_id == "a"
    ));

    // The title detail says who requested it, whether the viewer follows it, and whether it is on
    // the watchlist.
    let mut wire = wire_result("series", 1399, "missing");
    wire["in_watchlist"] = true.into();
    wire["request"] = json!({
        "requestable": false, "reason": "already_requested", "state": "pending",
        "request_id": "req-1", "requested_by_viewer": false, "following": true,
    });
    let detail = detail(&wire);
    assert!(detail.following);
    assert!(detail.in_watchlist);
    assert_eq!(detail.active_request_id, "req-1");
}

// siloBrowseResponsesMap
#[test]
fn browse_responses_map() {
    let brands = json!({"items": [
        {"slug": "netflix", "display_name": "Netflix", "logo_url": "https://img.test/n.png",
         "series_supported": true},
        {"slug": "", "display_name": "Nameless"},
    ]});
    let CatalogMetadata::BrowseCategories(categories) =
        metadata(Op::MediaRequestBrowseCategories, &brands.to_string())
    else {
        panic!("categories")
    };
    assert_eq!(categories.len(), 1);
    assert_eq!(categories[0].id, "netflix");
    assert_eq!(categories[0].name, "Netflix");
    assert_eq!(categories[0].logo_url, "https://img.test/n.png");
    assert!(categories[0].series_supported);

    let row = discover_row(
        Op::MediaRequestBrowse,
        &json!({"kind": "network", "slug": "netflix", "display_name": "Netflix",
                "media_type": "series", "sort": "popularity", "page": 2, "total_pages": 3,
                "results": [wire_result("series", 5, "missing")]}),
    );
    assert_eq!(row.items.len(), 1);
    assert_eq!(row.page, 2);
    assert_eq!(row.next_page, 3);
    assert!(row.has_more);
}

// siloPartialStateUsesThePartialStatus
#[test]
fn partial_state_uses_the_partial_status() {
    let mut wire = wire_result("series", 7, "missing");
    wire["request"] = json!({
        "requestable": false, "state": "partially_available", "following": false,
        "requested_by_viewer": true,
    });
    assert_eq!(detail(&wire).item.status, RequestStatus::Partial);
}
