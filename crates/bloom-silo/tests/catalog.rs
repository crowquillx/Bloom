//! Ports of the request and response cases of `tests/SiloCatalogServiceTest.cpp` and the catalog
//! cases of `tests/ProviderCatalogTest.cpp`.

mod common;

use bloom_models::HttpMethod;
use bloom_models::http::Headers;
use bloom_models::library::{LibraryFilter, LibrarySort, SortOrder};
use bloom_models::provider::{
    CatalogMetadata, CatalogProvider, HomeSurface, ProviderAdapter, ProviderCapability,
    ProviderCatalogRetrySafety as RetrySafety, ProviderCatalogTriState, ResolutionFilter,
    SeriesStatusFilter,
};
use bloom_silo::{SiloCatalogProvider, SiloProviderAdapter, added_since_range};
use common::{
    Op, Query, body, content_ids, metadata, parameter, parse, parsed, path, refused, request,
    with_widths,
};
use jiff::civil::date;
use jiff::tz::TimeZone;
use serde_json::json;

fn types(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

// nativeRoutesUseContentIdentityAndCorrectMethods
#[test]
fn native_routes_use_content_identity_and_correct_methods() {
    let views = request(Op::Views, &Query::default());
    assert_eq!(views.method, HttpMethod::Get);
    assert_eq!(views.relative_endpoint, "/api/v2/user/libraries");
    assert!(views.body.is_empty());

    let items = request(Op::Items, &Query::default());
    assert_eq!(items.method, HttpMethod::Get);
    assert_eq!(
        items.relative_endpoint,
        with_widths("/api/v2/catalog?source=query")
    );

    let latest = request(Op::LatestMedia, &Query::default());
    assert_eq!(parameter(&latest, "sort").as_deref(), Some("-added_at"));
    assert_eq!(parameter(&latest, "order"), None);

    let cursor = "opaque/snapshot + token";
    let paged = request(
        Op::Items,
        &Query {
            cursor: cursor.into(),
            ..Query::default()
        },
    );
    assert_eq!(parameter(&paged, "cursor").as_deref(), Some(cursor));

    let item = Query {
        item_id: "content/with space".into(),
        ..Query::default()
    };
    let detail = request(Op::Item, &item);
    assert_eq!(detail.method, HttpMethod::Get);
    assert_eq!(
        detail.relative_endpoint,
        with_widths("/api/v2/catalog/items/content%2Fwith%20space")
    );
    let versions = request(Op::Versions, &item);
    assert_eq!(versions.method, HttpMethod::Get);
    assert_eq!(
        versions.relative_endpoint,
        with_widths("/api/v2/catalog/items/content%2Fwith%20space/versions")
    );

    let mut hierarchy = Query {
        series_id: "series/one".into(),
        ..Query::default()
    };
    let seasons = with_widths("/api/v2/catalog/series/series%2Fone/seasons");
    let episodes = with_widths("/api/v2/catalog/items/season%2Fone/episodes");
    assert_eq!(request(Op::Items, &hierarchy).relative_endpoint, seasons);
    hierarchy.parent_id = "season/one".into();
    assert_eq!(request(Op::Items, &hierarchy).relative_endpoint, episodes);

    // A season or episode read with only a parent and one item type uses the hierarchy routes,
    // never `library_id`.
    let children = |parent: &str, kind: &str| {
        let query = Query {
            parent_id: parent.into(),
            include_item_types: types(&[kind]),
            ..Query::default()
        };
        request(Op::Items, &query).relative_endpoint
    };
    assert_eq!(children("season/one", "Episode"), episodes);
    assert_eq!(children("series/one", "Season"), seasons);

    let mut state = Query {
        item_id: "content-42".into(),
        state_value: true,
        ..Query::default()
    };
    let watched = request(Op::SetWatched, &state);
    assert_eq!(watched.method, HttpMethod::Post);
    assert_eq!(watched.retry_safety, RetrySafety::Never);
    assert_eq!(watched.relative_endpoint, "/api/v2/watched/content-42");
    let favorite = request(Op::SetFavorite, &state);
    assert_eq!(favorite.method, HttpMethod::Put);
    assert_eq!(favorite.relative_endpoint, "/api/v2/favorites/content-42");
    state.state_value = false;
    let watched = request(Op::SetWatched, &state);
    assert_eq!(watched.method, HttpMethod::Delete);
    assert_eq!(watched.relative_endpoint, "/api/v2/watched/content-42");
    let favorite = request(Op::SetFavorite, &state);
    assert_eq!(favorite.method, HttpMethod::Delete);
    assert_eq!(favorite.relative_endpoint, "/api/v2/favorites/content-42");
    parsed(Op::SetWatched, "");
    parsed(Op::SetFavorite, "");
}

// structuredFiltersUseNativeQueryBody
#[test]
fn structured_filters_use_native_query_body() {
    let mut query = Query {
        parent_id: "17".into(),
        start_index: 40,
        limit: 250,
        genres: vec!["Science Fiction".into()],
        studios: vec!["Example Studio".into()],
        years: vec![1982, 2026],
        include_item_types: types(&["Movie", "Series"]),
        watched: ProviderCatalogTriState::No,
        favorite: ProviderCatalogTriState::Yes,
        sort_by: LibrarySort::ReleaseDate,
        sort_order: SortOrder::Descending,
        ..Query::default()
    };
    let structured = request(Op::Items, &query);
    assert_eq!(structured.method, HttpMethod::Post);
    assert_eq!(structured.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        structured.relative_endpoint,
        with_widths("/api/v2/catalog/query")
    );
    assert_eq!(
        structured.extra_headers.get("Content-Type"),
        Some("application/json")
    );

    let wire = body(&structured);
    assert_eq!(wire["library_id"], "17");
    assert_eq!(wire["seek"], 40);
    assert_eq!(wire["limit"], 100);
    assert_eq!(wire["sort"], "release_date");
    assert_eq!(wire["order"], "desc");
    assert_eq!(wire["match"], "all");

    let groups = wire["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0]["match"], "all");
    let rules = groups[0]["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 4);
    assert_eq!(rules[0]["field"], "genre");
    assert_eq!(rules[0]["op"], "contains");
    assert_eq!(rules[1]["field"], "studio");
    assert_eq!(rules[2]["field"], "watched");
    assert_eq!(rules[2]["value"], false);
    assert_eq!(rules[3]["field"], "favorited");
    assert_eq!(rules[3]["value"], true);
    for group in &groups[1..] {
        assert_eq!(group["match"], "any");
        assert_eq!(group["rules"].as_array().unwrap().len(), 2);
    }

    query.parent_id.clear();
    assert!(
        body(&request(Op::Items, &query))
            .get("library_id")
            .is_none()
    );

    let search = request(
        Op::Search,
        &Query {
            parent_id: "17".into(),
            search_term: "Alien & Aliens".into(),
            limit: 30,
            ..Query::default()
        },
    );
    assert_eq!(search.method, HttpMethod::Get);
    assert!(search.body.is_empty());
    assert_eq!(path(&search), "/api/v2/catalog");
    for (name, value) in [
        ("source", "query"),
        ("library_id", "17"),
        ("q", "Alien & Aliens"),
        ("limit", "30"),
    ] {
        assert_eq!(parameter(&search, name).as_deref(), Some(value), "{name}");
    }
}

// bookQueriesUseEbookType
#[test]
fn book_queries_use_ebook_type() {
    let books = request(
        Op::Items,
        &Query {
            include_item_types: types(&["Book"]),
            ..Query::default()
        },
    );
    assert_eq!(books.method, HttpMethod::Post);
    let rule = &body(&books)["groups"][0]["rules"][0];
    assert_eq!(rule["field"], "type");
    assert_eq!(rule["value"], "ebook");
}

// unsupportedFiltersAreExplicit. The unknown sort and sort order strings have no Rust form.
#[test]
fn unsupported_filters_are_explicit() {
    for query in [
        Query {
            tags: vec!["award-winner".into()],
            ..Query::default()
        },
        Query {
            include_item_types: types(&["Audio"]),
            ..Query::default()
        },
        Query {
            min_premiere_date: Some(date(2020, 1, 1)),
            ..Query::default()
        },
        Query {
            item_ids: vec!["content-1".into()],
            ..Query::default()
        },
    ] {
        refused(Op::Items, &query);
    }

    let next_up = request(Op::NextUp, &Query::default());
    assert_eq!(next_up.method, HttpMethod::Get);
    assert_eq!(
        next_up.relative_endpoint,
        with_widths("/api/v2/home/sections")
    );
    refused(Op::RandomItems, &Query::default());
    refused(Op::ResolveLibrary, &Query::default());
}

// addedSinceUsesFixedRange
#[test]
fn added_since_uses_fixed_range() {
    // The local start of the date as a UTC instant, up to a fixed far bound: the same on every
    // page, whatever the clock says.
    let day = date(2026, 7, 1);
    let new_york = TimeZone::get("America/New_York").unwrap();
    assert_eq!(
        added_since_range(day, &new_york),
        ["2026-07-01T04:00:00Z", "9999-12-31T23:59:59Z"]
    );

    let mut query = Query {
        parent_id: "17".into(),
        min_date_last_saved: Some(day),
        ..Query::default()
    };
    let first = request(Op::Items, &query);
    assert_eq!(first.method, HttpMethod::Post);
    let first = body(&first);
    assert_eq!(first["groups"].as_array().unwrap().len(), 1);
    assert_eq!(
        first["groups"][0]["rules"],
        json!([{
            "field": "added_at",
            "op": "between",
            "value": added_since_range(day, &TimeZone::system()),
        }])
    );

    // A later page sends the same rules, so Silo accepts the cursor of the first.
    query.start_index = 100;
    assert_eq!(body(&request(Op::Items, &query))["groups"], first["groups"]);
}

// libraryTitleQueriesAcceptRecursiveScope
#[test]
fn library_title_queries_accept_recursive_scope() {
    // Silo's library catalog is already the flat list of titles a recursive query asks for.
    let mut query = Query {
        parent_id: "17".into(),
        include_item_types: types(&["Movie"]),
        recursive: true,
        sort_by: LibrarySort::Title,
        min_date_last_saved: Some(date(2026, 7, 1)),
        genres: vec!["Drama".into()],
        ..Query::default()
    };
    request(Op::Items, &query);
    query.include_item_types = types(&["Series"]);
    request(Op::Items, &query);

    // Other recursive scopes stay unsupported.
    query.include_item_types = types(&["Episode"]);
    refused(Op::Items, &query);
    query.include_item_types = types(&["Movie"]);
    query.parent_id.clear();
    refused(Op::Items, &query);
}

// libraryQueryCapabilitiesFollowProvider
#[test]
fn library_query_capabilities_follow_provider() {
    let adapter = SiloProviderAdapter::new();
    let capabilities = adapter.catalog_provider().library_query_capabilities();
    assert!(!capabilities.sorts.contains(&LibrarySort::Random));
    for sort in [
        LibrarySort::DatePlayed,
        LibrarySort::Runtime,
        LibrarySort::RecentlyUpdated,
    ] {
        assert!(capabilities.sorts.contains(&sort), "{sort}");
    }
    assert!(!capabilities.filters.contains(&LibraryFilter::Tags));
    assert!(!capabilities.filters.contains(&LibraryFilter::SeriesStatus));
    assert!(capabilities.filters.contains(&LibraryFilter::AddedSince));
    assert!(capabilities.filters.contains(&LibraryFilter::Resolution));
    // History names episodes, so a show row has no last-watched date.
    assert_eq!(
        capabilities.series_excluded_sorts,
        [LibrarySort::DatePlayed]
    );

    // Every sort Silo reports is one its catalog request accepts.
    for sort_by in capabilities.sorts {
        request(
            Op::Items,
            &Query {
                sort_by,
                sort_order: SortOrder::Descending,
                ..Query::default()
            },
        );
    }
    refused(
        Op::Items,
        &Query {
            sort_by: LibrarySort::Random,
            ..Query::default()
        },
    );
}

// librarySortsAndFiltersMapToQueryVocabulary
#[test]
fn library_sorts_and_filters_map_to_query_vocabulary() {
    // By GET without rules, and in the POST body once a rule is sent.
    for (sort_by, native) in [
        (LibrarySort::DatePlayed, "date_viewed"),
        (LibrarySort::Runtime, "runtime"),
        (LibrarySort::RecentlyUpdated, "latest_episode_added"),
    ] {
        let mut query = Query {
            parent_id: "17".into(),
            sort_by,
            sort_order: SortOrder::Descending,
            ..Query::default()
        };
        let get = request(Op::Items, &query);
        assert_eq!(get.method, HttpMethod::Get);
        assert_eq!(parameter(&get, "sort"), Some(format!("-{native}")));

        query.include_item_types = types(&["Series"]);
        query.recursive = true;
        let post = request(Op::Items, &query);
        assert_eq!(post.method, HttpMethod::Post);
        assert_eq!(body(&post)["sort"], native);
        assert_eq!(body(&post)["order"], "desc");
    }

    // A resolution is one group of exact classes, any of which matches; HD reaches up through 4K.
    let resolutions = |resolution| {
        let query = Query {
            parent_id: "17".into(),
            include_item_types: types(&["Movie"]),
            recursive: true,
            resolution,
            ..Query::default()
        };
        let wire = body(&request(Op::Items, &query));
        wire["groups"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|group| group["match"] == "any")
            .flat_map(|group| group["rules"].as_array().unwrap())
            .filter(|rule| rule["field"] == "resolution" && rule["op"] == "is")
            .map(|rule| rule["value"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(resolutions(Some(ResolutionFilter::Uhd)), ["2160p", "4320p"]);
    assert_eq!(
        resolutions(Some(ResolutionFilter::Hd)),
        ["720p", "1080p", "2160p", "4320p"]
    );
    assert!(resolutions(None).is_empty());

    // Silo has no series lifecycle rule: its status rule is the metadata match state.
    refused(
        Op::Items,
        &Query {
            parent_id: "17".into(),
            series_status: Some(SeriesStatusFilter::Ended),
            ..Query::default()
        },
    );
    // A hierarchy read never drops a filter it cannot apply.
    refused(
        Op::Items,
        &Query {
            parent_id: "series-1".into(),
            include_item_types: types(&["Season"]),
            resolution: Some(ResolutionFilter::Uhd),
            ..Query::default()
        },
    );
}

// responsePreservesSnapshotAndPaginationTruth
#[test]
fn response_preserves_snapshot_and_pagination_truth() {
    let headers: Headers = [
        ("ETAG", "\"silo-page-v1\""),
        ("last-modified", "Fri, 07 Aug 2026 11:22:33 GMT"),
    ]
    .into_iter()
    .collect();
    let page = SiloCatalogProvider::new()
        .parse_response(
            Op::Items,
            br#"{"items":[{"content_id":"content-1"},{"content_id":"content-2"}],"total":912,"total_exact":false,"has_more":true,"window_cursor":"window-1","page":{"has_more":true,"next_cursor":"opaque-next"}}"#,
            &headers,
        )
        .unwrap();
    assert_eq!(content_ids(&page.raw_items), ["content-1", "content-2"]);
    assert_eq!(page.total, 912);
    assert!(page.has_more);
    assert!(page.total_present);
    assert_eq!(page.total_exact, Some(false));
    assert!(page.has_more_present);
    assert_eq!(page.next_cursor, "opaque-next");
    assert_eq!(page.window_cursor, "window-1");
    assert_eq!(page.snapshot.etag, "\"silo-page-v1\"");
    assert_eq!(page.snapshot.last_modified, "Fri, 07 Aug 2026 11:22:33 GMT");

    let window = parsed(
        Op::Items,
        r#"{"items":[{"content_id":"content-3"}],"total":1,"total_exact":false,"page":{"has_more":false}}"#,
    );
    assert_eq!(content_ids(&window.raw_items), ["content-3"]);
    assert_eq!(window.total, 1);
    assert!(!window.has_more);
    assert_eq!(window.total_exact, Some(false));
    assert_eq!(window.snapshot, Default::default());

    let detail = parsed(
        Op::Item,
        r#"{"content_id":"content-42","versions":[{"file_id":"file-99"}]}"#,
    );
    assert_eq!(detail.raw_item["content_id"], "content-42");
    assert_eq!(detail.raw_item["versions"][0]["file_id"], "file-99");
}

// nativeResponseShapesPreserveHomeLibrarySearchAndDetailData
#[test]
fn native_response_shapes_preserve_home_library_search_and_detail_data() {
    let home = parsed(
        Op::Views,
        r#"{"sections":[{"id":"system-next-up","title":"Next Up","type":"next_up"},{"id":"library-17","title":"Movies","type":"library"}]}"#,
    );
    assert_eq!(home.raw_items.len(), 2);
    assert_eq!(home.raw_items[0]["id"], "system-next-up");
    assert_eq!(home.raw_items[1]["type"], "library");

    // Next Up reads the home layout: video cards from Continue Watching (which folds in Next Up)
    // and a separate Next Up section, without other sections or duplicates.
    let next_up = parsed(
        Op::NextUp,
        &json!({"sections": [
            {"id": "default-continue-watching", "section_type": "continue_watching", "items": [
                {"content_id": "movie:heat", "type": "movie", "title": "Heat", "position_seconds": 1200, "item_source": "in_progress"},
                {"content_id": "episode:s1e2", "type": "episode", "title": "Two", "item_source": "next_up"}]},
            {"id": "default-continue-listening", "section_type": "continue_watching", "items": [
                {"content_id": "audiobook:one", "type": "audiobook", "title": "Book"}]},
            {"id": "system-next-up", "section_type": "next_up", "items": [
                {"content_id": "episode:s1e2", "type": "episode", "title": "Two"},
                {"content_id": "episode:x1", "type": "episode", "title": "Other"}]},
            {"id": "recently_added", "section_type": "recently_added", "items": [
                {"content_id": "movie:new", "type": "movie", "title": "New"}]}]})
        .to_string(),
    );
    assert_eq!(
        content_ids(&next_up.raw_items),
        ["movie:heat", "episode:s1e2", "episode:x1"]
    );

    let library = parsed(
        Op::Items,
        r#"{"items":[{"content_id":"content-1","type":"movie","title":"One"},{"content_id":"content-2","type":"movie","title":"Two"}],"total":2,"total_exact":true,"page":{"has_more":false}}"#,
    );
    assert_eq!(content_ids(&library.raw_items), ["content-1", "content-2"]);
    assert_eq!(library.total, 2);
    assert_eq!(library.total_exact, Some(true));
    assert!(!library.has_more);

    let search = parsed(
        Op::Search,
        r#"{"items":[{"content_id":"content-9","type":"series","title":"Alien"}],"total":1,"total_exact":true,"has_more":false,"search_diagnostics":{"term":"Alien"}}"#,
    );
    assert_eq!(content_ids(&search.raw_items), ["content-9"]);
    assert_eq!(search.search_diagnostics.unwrap()["term"], "Alien");

    let detail = parsed(
        Op::Item,
        r#"{"content_id":"content-42","type":"movie","title":"Example","provider_ids":{"imdb_id":"tt123"},"user_state":{"played":true,"is_favorite":true},"versions":[{"file_id":"file-99","duration":123.456}],"playback_variants":[{"variant_id":"variant-1","part_count":2}],"subtitles":[{"language":"en"}]}"#,
    )
    .raw_item;
    assert_eq!(detail["content_id"], "content-42");
    assert_eq!(detail["provider_ids"]["imdb_id"], "tt123");
    assert_eq!(detail["versions"].as_array().unwrap().len(), 1);
    assert_eq!(detail["playback_variants"][0]["part_count"], 2);
    assert_eq!(detail["subtitles"].as_array().unwrap().len(), 1);
}

/// A Home layout with every kind of row Bloom must keep or drop.
fn curated_home_layout(with_watchlist_row: bool) -> String {
    let card =
        |id: &str, kind: &str, title: &str| json!({"content_id": id, "type": kind, "title": title});
    let mut sections = vec![
        json!({"id": "default-continue-watching", "section_type": "continue_watching",
               "title": "Continue Watching", "items": [card("movie:resume", "movie", "Resume")]}),
        json!({"id": "for-you", "section_type": "recommended_for_you", "title": "For You",
               "featured": false, "items": [
                   card("movie:a", "movie", "Alpha"),
                   card("series:b", "series", "Bravo"),
                   card("audiobook:c", "audiobook", "Charlie")]}),
        json!({"id": "listening", "section_type": "custom_filter", "title": "Listen Again",
               "items": [card("audiobook:d", "audiobook", "Delta"), card("ebook:e", "ebook", "Echo")]}),
        json!({"id": "default-recently-added-movies", "section_type": "recently_added",
               "title": "Recently Added Movies", "items": [card("movie:new", "movie", "New")]}),
        json!({"id": "empty-genre", "section_type": "genre", "title": "Westerns", "items": []}),
        json!({"id": "spotlight", "section_type": "editorial_spotlight", "title": "Spotlight",
               "featured": true, "items": [
                   card("episode:s1e1", "episode", "Pilot"),
                   card("season:s1", "season", "Season 1")]}),
        json!({"id": "system-next-up", "section_type": "next_up", "title": "Next Up",
               "items": [card("episode:next", "episode", "Next")]}),
        json!({"id": "fresh", "section_type": "new_to_library", "title": "New to the Library",
               "items": [card("movie:fresh", "movie", "Fresh")]}),
        json!({"id": "classics", "section_type": "collection", "title": "Classics",
               "items": [card("movie:a", "movie", "Alpha"), card("movie:a", "movie", "Alpha")]}),
    ];
    if with_watchlist_row {
        sections.push(
            json!({"id": "my-list", "section_type": "watchlist", "title": "My List",
                   "items": [card("movie:w", "movie", "Wanted")]}),
        );
    }
    json!({ "sections": sections }).to_string()
}

// homeSectionsKeepCuratedVideoRowsInLayoutOrder
#[test]
fn home_sections_keep_curated_video_rows_in_layout_order() {
    let sections = request(Op::HomeSections, &Query::default());
    assert_eq!(sections.method, HttpMethod::Get);
    assert_eq!(sections.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        sections.relative_endpoint,
        with_widths("/api/v2/home/sections")
    );
    let mut query = Query {
        limit: 10,
        ..Query::default()
    };
    assert_eq!(
        request(Op::HomeSections, &query).relative_endpoint,
        with_widths("/api/v2/home/sections?item_limit=10")
    );
    query.start_index = 1;
    refused(Op::HomeSections, &query);
    refused(
        Op::HomeSections,
        &Query {
            limit: -1,
            ..Query::default()
        },
    );

    // The Home capabilities report the largest cap only on servers that accept `item_limit`.
    assert_eq!(
        request(Op::HomeCapabilities, &Query::default()).relative_endpoint,
        "/api/v2/home/capabilities"
    );
    for (wire, section_item_limit_max) in [
        (
            r#"{"revision":"r1","state":"available","allowed":true,"section_item_limit_max":100}"#,
            Some(100),
        ),
        (
            r#"{"revision":"r1","state":"available","allowed":true}"#,
            None,
        ),
    ] {
        assert_eq!(
            metadata(Op::HomeCapabilities, wire),
            CatalogMetadata::HomeCapabilities {
                section_item_limit_max
            }
        );
    }
    assert!(parse(Op::HomeCapabilities, r#"{"sections":[]}"#).is_none());

    // Rows Bloom already shows are skipped; non-video cards are dropped, and so are rows left
    // empty; a card shows once per row.
    let home = parsed(Op::HomeSections, &curated_home_layout(false));
    assert_eq!(
        home.metadata,
        CatalogMetadata::HomeSections {
            layout_has_watchlist: false
        }
    );
    let rows: Vec<_> = home
        .raw_items
        .iter()
        .map(|row| {
            let cards = content_ids(row["items"].as_array().unwrap());
            (row["id"].as_str().unwrap(), cards)
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("for-you", vec!["movie:a", "series:b"]),
            ("spotlight", vec!["episode:s1e1"]),
            ("classics", vec!["movie:a"]),
        ]
    );
    assert_eq!(home.raw_items[0]["title"], "For You");

    let home = parsed(Op::HomeSections, &curated_home_layout(true));
    assert_eq!(
        home.metadata,
        CatalogMetadata::HomeSections {
            layout_has_watchlist: true
        }
    );
    assert_eq!(home.raw_items.last().unwrap()["id"], "my-list");
    assert!(parse(Op::HomeSections, r#"{"items":[]}"#).is_none());
}

// artworkWidthsOnlyOnRoutesThatDeclareThem
#[test]
fn artwork_widths_only_on_routes_that_declare_them() {
    // Silo answers 422 to query parameters a route does not declare.
    let has_widths = |operation, query: &Query| {
        let request = request(operation, query);
        [
            ("poster_width", "1000"),
            ("backdrop_width", "3840"),
            ("logo_width", "1280"),
            ("still_width", "1280"),
        ]
        .iter()
        .all(|(name, value)| parameter(&request, name).as_deref() == Some(value))
    };
    let mentions_widths = |operation, query: &Query| {
        request(operation, query)
            .relative_endpoint
            .contains("_width")
    };

    let mut query = Query::default();
    for operation in [
        Op::Views,
        Op::FilterOptions,
        Op::ThemeSongsCapability,
        Op::PosterBadgeSettings,
        Op::PosterBadgeDefaults,
    ] {
        assert!(!mentions_widths(operation, &query), "{operation:?}");
    }
    query.parent_id = "home".into();
    assert!(has_widths(Op::Views, &query));
    query.parent_id = "library-1".into();
    assert!(has_widths(Op::Views, &query));
    query.item_id = "section-1".into();
    assert!(has_widths(Op::Items, &query));

    let mut item = Query {
        item_id: "movie-1".into(),
        limit: 12,
        ..Query::default()
    };
    assert!(has_widths(Op::SimilarItems, &item));
    item.limit = 0;
    assert!(!mentions_widths(Op::ThemeSongs, &item));
    item.theme_id = "theme-1".into();
    assert_eq!(
        request(Op::ThemeSongPlayback, &item).relative_endpoint,
        "/api/v2/catalog/items/movie-1/themes/theme-1/playback"
    );
    item.state_value = true;
    for write in [Op::SetWatched, Op::SetFavorite, Op::SetWatchlist] {
        assert!(!mentions_widths(write, &item), "{write:?}");
    }
    assert!(has_widths(
        Op::Search,
        &Query {
            search_term: "heat".into(),
            ..Query::default()
        }
    ));
}

// watchlistRequestsUseMembershipRoutes
#[test]
fn watchlist_requests_use_membership_routes() {
    let mut state = Query {
        item_id: "movie/heat 1995".into(),
        state_value: true,
        ..Query::default()
    };
    for (state_value, method) in [(true, HttpMethod::Put), (false, HttpMethod::Delete)] {
        state.state_value = state_value;
        let write = request(Op::SetWatchlist, &state);
        assert_eq!(write.method, method);
        assert_eq!(write.retry_safety, RetrySafety::Idempotent);
        assert_eq!(
            write.relative_endpoint,
            "/api/v2/watchlist/movie%2Fheat%201995"
        );
        assert!(write.body.is_empty());
    }
    refused(Op::SetWatchlist, &Query::default());
    parsed(Op::SetWatchlist, "");

    let mut list = Query {
        limit: 20,
        ..Query::default()
    };
    let read = request(Op::Watchlist, &list);
    assert_eq!(read.method, HttpMethod::Get);
    assert_eq!(
        read.relative_endpoint,
        with_widths("/api/v2/watchlist?limit=20")
    );
    list.start_index = 20;
    refused(Op::Watchlist, &list);

    let watchlist = parsed(
        Op::Watchlist,
        r#"{"items":[{"content_id":"movie:w","type":"movie","title":"Wanted"},{"content_id":"audiobook:x","type":"audiobook","title":"Book"},{"content_id":"series:y","type":"series","title":"Show"}],"page":{"has_more":false}}"#,
    );
    assert_eq!(content_ids(&watchlist.raw_items), ["movie:w", "series:y"]);
}

// homeDismissalRequestsCarryTheirAnchor
#[test]
fn home_dismissal_requests_carry_their_anchor() {
    let query = Query {
        item_id: "episode:severance/1/2".into(),
        home_surface: Some(HomeSurface::ContinueWatching),
        progress_updated_at: "2026-10-30T20:15:00.000Z".into(),
        series_id: "series:severance".into(),
        state_value: true,
        ..Query::default()
    };
    // A dismissal carries the card's progress stamp only, and a lost response may be replayed.
    let dismiss = request(Op::SetHomeDismissal, &query);
    assert_eq!(dismiss.method, HttpMethod::Put);
    assert_eq!(dismiss.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        dismiss.relative_endpoint,
        "/api/v2/home/dismissals/continue_watching/episode%3Aseverance%2F1%2F2"
    );
    assert_eq!(
        body(&dismiss),
        json!({"progress_updated_at": "2026-10-30T20:15:00.000Z"})
    );

    // Next Up anchors on the series.
    let next_up = Query {
        home_surface: Some(HomeSurface::NextUp),
        ..query.clone()
    };
    let dismiss = request(Op::SetHomeDismissal, &next_up);
    assert_eq!(
        dismiss.relative_endpoint,
        "/api/v2/home/dismissals/next_up/episode%3Aseverance%2F1%2F2"
    );
    assert_eq!(body(&dismiss), json!({"series_id": "series:severance"}));

    let undo = request(
        Op::SetHomeDismissal,
        &Query {
            state_value: false,
            ..next_up.clone()
        },
    );
    assert_eq!(undo.method, HttpMethod::Delete);
    assert_eq!(undo.retry_safety, RetrySafety::Idempotent);
    assert!(undo.body.is_empty());

    // A dismissal without its anchor, surface or item is not sent.
    for query in [
        Query {
            series_id: String::new(),
            ..next_up
        },
        Query {
            progress_updated_at: String::new(),
            ..query.clone()
        },
        Query {
            home_surface: None,
            ..query.clone()
        },
        Query {
            item_id: String::new(),
            ..query.clone()
        },
    ] {
        refused(Op::SetHomeDismissal, &query);
    }
    parsed(Op::SetHomeDismissal, "");
    // Silo hides cards with dismissals; it never clears a resume position.
    refused(Op::ClearResumePosition, &query);
}

// notInterestedRequestsAndCapabilityParse
#[test]
fn not_interested_requests_and_capability_parse() {
    let mut state = Query {
        item_id: "series/the wire".into(),
        state_value: true,
        ..Query::default()
    };
    let mark = request(Op::SetNotInterested, &state);
    assert_eq!(mark.method, HttpMethod::Put);
    assert_eq!(mark.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        mark.relative_endpoint,
        "/api/v2/not-interested/series%2Fthe%20wire"
    );
    assert!(mark.body.is_empty());
    state.state_value = false;
    let unmark = request(Op::SetNotInterested, &state);
    assert_eq!(unmark.method, HttpMethod::Delete);
    assert_eq!(unmark.retry_safety, RetrySafety::Idempotent);
    refused(Op::SetNotInterested, &Query::default());
    parsed(Op::SetNotInterested, "");

    let capability = request(Op::NotInterestedCapability, &Query::default());
    assert_eq!(capability.method, HttpMethod::Get);
    assert_eq!(
        capability.relative_endpoint,
        "/api/v2/capabilities/not-interested"
    );
    for (state, allowed, expected) in [
        ("available", true, true),
        ("available", false, false),
        ("disabled", true, false),
    ] {
        let wire = json!({"revision": "r1", "state": state, "allowed": allowed}).to_string();
        assert_eq!(
            metadata(Op::NotInterestedCapability, &wire),
            CatalogMetadata::Allowed(expected)
        );
    }
    assert!(parse(Op::NotInterestedCapability, r#"{"state":"available"}"#).is_none());
    assert!(SiloProviderAdapter::new().supports_capability(ProviderCapability::NotInterested));
}

// becauseWatchedAndRatingRequestsParse
#[test]
fn because_watched_and_rating_requests_parse() {
    let mut query = Query {
        item_id: "movie:heat-1995".into(),
        limit: 80,
        ..Query::default()
    };
    // The route answers at most 50 cards.
    let because = request(Op::BecauseWatched, &query);
    assert_eq!(because.method, HttpMethod::Get);
    assert_eq!(
        path(&because).replace("%3A", ":"),
        "/api/v2/recommendations/because-watched/movie:heat-1995"
    );
    assert_eq!(parameter(&because, "limit").as_deref(), Some("50"));
    refused(Op::BecauseWatched, &Query::default());
    let cards = parsed(
        Op::BecauseWatched,
        r#"{"items":[{"content_id":"movie:ronin-1998","type":"movie","title":"Ronin"},{"content_id":"series:the-wire","type":"series","title":"The Wire"}],"page":{"next_cursor":null}}"#,
    );
    assert_eq!(
        content_ids(&cards.raw_items),
        ["movie:ronin-1998", "series:the-wire"]
    );

    // Rating writes are never replayed.
    query.rating_value = 4;
    let rate = request(Op::SetUserRating, &query);
    assert_eq!(rate.method, HttpMethod::Put);
    assert_eq!(rate.retry_safety, RetrySafety::Never);
    assert_eq!(rate.relative_endpoint, "/api/v2/ratings/movie%3Aheat-1995");
    assert_eq!(body(&rate), json!({"rating": 4}));
    query.rating_value = 0;
    let clear = request(Op::SetUserRating, &query);
    assert_eq!(clear.method, HttpMethod::Delete);
    assert_eq!(clear.retry_safety, RetrySafety::Never);
    assert!(clear.body.is_empty());
    for rating_value in [6, -1] {
        query.rating_value = rating_value;
        refused(Op::SetUserRating, &query);
    }
    parsed(Op::SetUserRating, "");

    let adapter = SiloProviderAdapter::new();
    assert!(adapter.supports_capability(ProviderCapability::StarRatings));
    assert!(!adapter.supports_capability(ProviderCapability::LikeRatings));
}

// upcomingAiringsReadTheViewerCalendar: the request and the response
#[test]
fn upcoming_airings_read_the_viewer_calendar() {
    refused(Op::UpcomingAirings, &Query::default());
    let endpoint = |filter: &str, zone: &str| {
        let query = Query {
            calendar_start: Some(date(2026, 11, 1)),
            calendar_filter: filter.into(),
            time_zone_id: zone.into(),
            ..Query::default()
        };
        let request = request(Op::UpcomingAirings, &query);
        assert_eq!(request.method, HttpMethod::Get);
        assert_eq!(request.retry_safety, RetrySafety::Idempotent);
        request.relative_endpoint
    };
    // At most 31 days, and the `+` of the zone survives the query string.
    let range = "/api/v2/calendar?start=2026-11-01&end=2026-12-01";
    assert_eq!(
        endpoint("", "Etc/GMT+5"),
        format!("{range}&timezone=Etc%2FGMT%2B5")
    );
    assert_eq!(endpoint("", ""), range);
    assert_eq!(
        endpoint("following", ""),
        format!("{range}&filter=following")
    );
    assert_eq!(
        endpoint("everything", "America/New_York"),
        format!("{range}&filter=everything&timezone=America%2FNew_York")
    );
    // A filter the contract does not list is not sent.
    refused(
        Op::UpcomingAirings,
        &Query {
            calendar_start: Some(date(2026, 11, 1)),
            calendar_filter: "mine".into(),
            ..Query::default()
        },
    );

    let calendar = parsed(
        Op::UpcomingAirings,
        r#"{"events":[{"date":"2026-11-05","items":[{"content_id":"movie:dune-3","type":"movie","local_air_date":"2026-11-05"},{"content_id":"episode:sev-s02e05","type":"episode","local_air_date":"2026-11-05"}]},{"date":"2026-11-07","items":[{"content_id":"season:sev-s03","type":"season_premiere"}]}]}"#,
    );
    assert!(matches!(
        calendar.metadata,
        CatalogMetadata::UpcomingAirings {
            filterable: true,
            ..
        }
    ));
    // One entry per event; one without its own local day takes its day's.
    assert_eq!(calendar.raw_items.len(), 3);
    assert_eq!(calendar.raw_items[2]["local_air_date"], "2026-11-07");
    assert!(parse(Op::UpcomingAirings, r#"{"events":null}"#).is_none());
    assert!(SiloProviderAdapter::new().supports_capability(ProviderCapability::AiringCalendar));
}

// watchHistoryAndWatchTonightRequests
#[test]
fn watch_history_and_watch_tonight_requests() {
    // The whole profile's history by cursor, with the artwork widths.
    let query = Query {
        limit: 60,
        ..Query::default()
    };
    let history = request(Op::WatchHistory, &query);
    assert_eq!(history.method, HttpMethod::Get);
    assert_eq!(history.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        history.relative_endpoint,
        with_widths("/api/v2/history?limit=60")
    );
    let query = Query {
        cursor: "eyJvIjo1MH0".into(),
        ..query
    };
    assert_eq!(
        request(Op::WatchHistory, &query).relative_endpoint,
        with_widths("/api/v2/history?limit=60&cursor=eyJvIjo1MH0")
    );
    refused(
        Op::WatchHistory,
        &Query {
            start_index: 60,
            ..query.clone()
        },
    );
    refused(
        Op::WatchHistory,
        &Query {
            parent_id: "lib-1".into(),
            ..query
        },
    );

    // Pages keep movie, series and episode cards once each; the cursor says whether there is more.
    let page = parsed(
        Op::WatchHistory,
        r#"{"items":[{"content_id":"series:sev","type":"series"},{"content_id":"audiobook:x","type":"audiobook"},{"content_id":"movie:heat","type":"movie"},{"content_id":"movie:heat","type":"movie"}],"page":{"has_more":true,"next_cursor":"next-1"}}"#,
    );
    assert_eq!(content_ids(&page.raw_items), ["series:sev", "movie:heat"]);
    assert!(page.has_more);
    assert_eq!(page.next_cursor, "next-1");
    // An empty page may still have more.
    let page = parsed(
        Op::WatchHistory,
        r#"{"items":[],"page":{"has_more":true,"next_cursor":"next-2"}}"#,
    );
    assert!(page.raw_items.is_empty());
    assert!(page.has_more);

    // One target by content identity, never replayed, no artwork widths.
    let remove = request(
        Op::RemoveFromWatchHistory,
        &Query {
            item_id: "series:sev".into(),
            ..Query::default()
        },
    );
    assert_eq!(remove.method, HttpMethod::Post);
    assert_eq!(remove.retry_safety, RetrySafety::Never);
    assert_eq!(remove.relative_endpoint, "/api/v2/history/remove");
    assert_eq!(
        body(&remove),
        json!({"targets": [{"content_id": "series:sev"}]})
    );
    parsed(Op::RemoveFromWatchHistory, "");
    refused(Op::RemoveFromWatchHistory, &Query::default());

    // Watch Tonight in discover mode, at most 20 cards.
    let tonight = request(
        Op::WatchTonight,
        &Query {
            limit: 50,
            ..Query::default()
        },
    );
    assert_eq!(tonight.method, HttpMethod::Get);
    assert_eq!(tonight.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        tonight.relative_endpoint,
        with_widths("/api/v2/recommendations/watch-tonight/cards?mode=discover&limit=20")
    );
    let picks = parsed(
        Op::WatchTonight,
        r#"{"items":[{"content_id":"movie:a","type":"movie"},{"content_id":"podcast:p","type":"podcast"},{"content_id":"series:b","type":"series"}],"has_more":true,"paging_limited":false,"is_cold":false}"#,
    );
    assert_eq!(content_ids(&picks.raw_items), ["movie:a", "series:b"]);
    assert_eq!(
        picks.metadata,
        CatalogMetadata::WatchTonight { is_cold: false }
    );
    assert!(picks.has_more);
    assert_eq!(
        metadata(
            Op::WatchTonight,
            r#"{"items":[],"has_more":false,"paging_limited":false,"is_cold":true}"#
        ),
        CatalogMetadata::WatchTonight { is_cold: true }
    );
    assert!(parse(Op::WatchTonight, r#"{"cards":[]}"#).is_none());

    let adapter = SiloProviderAdapter::new();
    assert!(adapter.supports_capability(ProviderCapability::WatchHistoryRemoval));
    assert!(adapter.supports_capability(ProviderCapability::WatchTonight));
    assert!(!adapter.supports_capability(ProviderCapability::LibraryScopedHistory));
}

// tasteSeedRequests
#[test]
fn taste_seed_requests() {
    // One favorite card tells a cold profile, without artwork.
    let favorites = request(Op::TasteSeedFavorites, &Query::default());
    assert_eq!(favorites.method, HttpMethod::Get);
    assert_eq!(favorites.retry_safety, RetrySafety::Idempotent);
    assert_eq!(favorites.relative_endpoint, "/api/v2/favorites?limit=1");
    for (wire, has_favorites) in [
        (r#"{"items":[]}"#, false),
        (
            r#"{"items":[],"page":{"has_more":false,"next_cursor":""}}"#,
            false,
        ),
        (
            r#"{"items":[{"content_id":"movie:heat-1995","type":"movie","title":"Heat"}]}"#,
            true,
        ),
        // The newest one is hidden while more follow.
        (
            r#"{"items":[],"page":{"has_more":true,"next_cursor":"cursor-1"}}"#,
            true,
        ),
    ] {
        assert_eq!(
            metadata(Op::TasteSeedFavorites, wire),
            CatalogMetadata::TasteSeedFavorites { has_favorites }
        );
    }
    assert!(parse(Op::TasteSeedFavorites, r#"{"page":{"has_more":true}}"#).is_none());

    // Titles to pick, by cursor, at most 60 a page.
    let items = request(
        Op::TasteSeedItems,
        &Query {
            limit: 100,
            cursor: "eyJvIjozMH0".into(),
            ..Query::default()
        },
    );
    assert_eq!(items.method, HttpMethod::Get);
    assert_eq!(items.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        items.relative_endpoint,
        with_widths("/api/v2/recommendations/taste-seed/items?limit=60&cursor=eyJvIjozMH0")
    );
    assert_eq!(
        request(Op::TasteSeedItems, &Query::default()).relative_endpoint,
        with_widths("/api/v2/recommendations/taste-seed/items")
    );
    refused(
        Op::TasteSeedItems,
        &Query {
            start_index: 30,
            ..Query::default()
        },
    );
    let page = parsed(
        Op::TasteSeedItems,
        r#"{"items":[{"content_id":"movie:heat-1995","type":"movie"},{"content_id":"audiobook:x","type":"audiobook"},{"content_id":"series:sev","type":"series"},{"content_id":"movie:heat-1995","type":"movie"}],"page":{"has_more":true,"next_cursor":"next-1"}}"#,
    );
    assert_eq!(
        content_ids(&page.raw_items),
        ["movie:heat-1995", "series:sev"]
    );
    assert!(page.has_more);
    assert_eq!(page.next_cursor, "next-1");
    assert!(
        parse(
            Op::TasteSeedItems,
            r#"{"items":[],"page":{"has_more":true}}"#
        )
        .is_none()
    );

    // 1 to 200 picks, blanks and repeats dropped, never replayed.
    let submit = |item_ids: Vec<String>| Query {
        item_ids,
        ..Query::default()
    };
    let picks = request(
        Op::SubmitTasteSeed,
        &submit(types(&[
            "movie:heat-1995",
            " ",
            "series:sev",
            "movie:heat-1995",
        ])),
    );
    assert_eq!(picks.method, HttpMethod::Post);
    assert_eq!(picks.retry_safety, RetrySafety::Never);
    assert_eq!(
        picks.relative_endpoint,
        "/api/v2/recommendations/taste-seed"
    );
    assert_eq!(
        picks.extra_headers.get("Content-Type"),
        Some("application/json")
    );
    assert_eq!(
        body(&picks),
        json!({"item_ids": ["movie:heat-1995", "series:sev"]})
    );
    refused(Op::SubmitTasteSeed, &submit(types(&[" "])));
    let numbered = |count| (0..count).map(|n| format!("movie:{n}")).collect::<Vec<_>>();
    request(Op::SubmitTasteSeed, &submit(numbered(200)));
    refused(Op::SubmitTasteSeed, &submit(numbered(201)));
    assert_eq!(
        metadata(Op::SubmitTasteSeed, r#"{"added":2}"#),
        CatalogMetadata::TasteSeedSubmitted { added: 2 }
    );
}

// extendedItemArtworkMapsOnlyWithTheCapability: the capability document
#[test]
fn image_capabilities_read_the_extended_artwork_flag() {
    let capabilities = request(Op::ImageCapabilities, &Query::default());
    assert_eq!(capabilities.method, HttpMethod::Get);
    assert_eq!(
        capabilities.relative_endpoint,
        "/api/v2/images/capabilities"
    );
    // The flag alone decides, and older servers leave it out.
    for (wire, extended_item_artwork) in [
        (
            r#"{"revision":"r1","state":"available","allowed":true,"extended_item_artwork":true}"#,
            true,
        ),
        (
            r#"{"revision":"r1","state":"disabled","allowed":false}"#,
            false,
        ),
    ] {
        assert_eq!(
            metadata(Op::ImageCapabilities, wire),
            CatalogMetadata::ImageCapabilities {
                extended_item_artwork
            }
        );
    }
    assert!(parse(Op::ImageCapabilities, r#"{"sizes":[]}"#).is_none());
}
