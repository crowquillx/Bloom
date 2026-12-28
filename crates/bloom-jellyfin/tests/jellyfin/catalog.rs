use bloom_jellyfin::{JellyfinAdapter, JellyfinCatalog, UPCOMING_AIRINGS_LIMIT};
use bloom_models::collection::CollectionKind;
use bloom_models::http::{Headers, HttpMethod};
use bloom_models::library::{LibraryFilter, LibrarySort, SortOrder};
use bloom_models::provider::ProviderCatalogOperation as Op;
use bloom_models::provider::*;
use bloom_models::shuffle::ShuffleScopeKind;
use serde_json::{Value, json};

use crate::{CONNECTION, Endpoint, for_user, parse, read, request, try_parse, unsupported};

#[test]
fn sorts_have_native_names() {
    let sorted = |sort_by, types: &[&str]| {
        let include_item_types = types.iter().map(|kind| kind.to_string()).collect();
        let sort_order = SortOrder::Descending;
        read(
            Op::Items,
            &ProviderCatalogQuery {
                sort_by,
                sort_order,
                include_item_types,
                ..for_user()
            },
        )
    };
    for (sort, native) in [
        (
            LibrarySort::LibraryOrder,
            "ParentIndexNumber,IndexNumber,SortName",
        ),
        (LibrarySort::Title, "SortName"),
        (LibrarySort::ReleaseDate, "PremiereDate"),
        (LibrarySort::DateAdded, "DateCreated"),
        (LibrarySort::Rating, "CommunityRating"),
        (LibrarySort::Year, "ProductionYear"),
        (LibrarySort::Random, "Random"),
        (LibrarySort::DatePlayed, "DatePlayed,SortName"),
        (LibrarySort::Runtime, "Runtime"),
        (LibrarySort::RecentlyUpdated, "DateLastContentAdded"),
    ] {
        // The name tie-break of DatePlayed stays A to Z (one order per key).
        let order = if sort == LibrarySort::DatePlayed {
            "Descending,Ascending"
        } else {
            "Descending"
        };
        sorted(sort, &[])
            .has("SortBy", native)
            .has("SortOrder", order);
    }
    // A series' own DatePlayed is set only when the whole show is marked played.
    sorted(LibrarySort::DatePlayed, &["Series"])
        .has("SortBy", "SeriesDatePlayed,SortName")
        .has("SortOrder", "Descending,Ascending");
    sorted(LibrarySort::DatePlayed, &["Movie", "Series"]).has("SortBy", "DatePlayed,SortName");
}

#[test]
fn library_filters_have_native_parameters() {
    let filtered = |series_status, resolution| {
        let parent_id = "library-1".into();
        let query = ProviderCatalogQuery {
            parent_id,
            recursive: true,
            series_status,
            resolution,
            ..for_user()
        };
        read(Op::Items, &query)
    };
    filtered(None, None).lacks(&["SeriesStatus", "Is4K", "IsHd"]);
    filtered(Some(SeriesStatusFilter::Continuing), None).has("SeriesStatus", "Continuing");
    filtered(Some(SeriesStatusFilter::Ended), None).has("SeriesStatus", "Ended");
    filtered(None, Some(ResolutionFilter::Uhd))
        .has("Is4K", "true")
        .lacks(&["IsHd"]);
    // Jellyfin's HD leaves 4K out, and matches any that is asked for.
    filtered(None, Some(ResolutionFilter::Hd))
        .has("Is4K", "true")
        .has("IsHd", "true");

    let offered = JellyfinCatalog.library_query_capabilities();
    for sort in [
        LibrarySort::DatePlayed,
        LibrarySort::Runtime,
        LibrarySort::RecentlyUpdated,
    ] {
        assert!(offered.sorts.contains(&sort));
    }
    assert!(offered.filters.contains(&LibraryFilter::SeriesStatus));
    assert!(offered.filters.contains(&LibraryFilter::Resolution));
}

#[test]
fn items_request_keeps_the_native_contract() {
    let query = ProviderCatalogQuery {
        parent_id: "library-1".into(),
        start_index: 20,
        limit: 25,
        search_term: "Alien".into(),
        genres: vec!["Science Fiction".into(), "Drama".into()],
        include_item_types: vec!["Movie".into()],
        sort_by: LibrarySort::ReleaseDate,
        sort_order: SortOrder::Descending,
        watched: ProviderCatalogTriState::No,
        recursive: true,
        min_premiere_date: Some("2020-02-03".parse().unwrap()),
        max_premiere_date: Some("2024-11-12".parse().unwrap()),
        min_date_last_saved: Some("2026-08-07".parse().unwrap()),
        use_cache_validation: true,
        etag: "\"catalog-v2\"".into(),
        last_modified: "Fri, 07 Aug 2026 10:00:00 GMT".into(),
        ..for_user()
    };
    let headers = request(Op::Items, &query).extra_headers;
    assert_eq!(headers.get("If-None-Match"), Some("\"catalog-v2\""));
    assert_eq!(
        headers.get("If-Modified-Since"),
        Some("Fri, 07 Aug 2026 10:00:00 GMT")
    );

    let endpoint = read(Op::Items, &query);
    assert_eq!(endpoint.path(), "/Items");
    for (name, value) in [
        ("UserId", "user-1"),
        ("ParentId", "library-1"),
        ("StartIndex", "20"),
        ("Limit", "25"),
        ("SearchTerm", "Alien"),
        ("Genres", "Drama|Science Fiction"),
        ("IncludeItemTypes", "Movie"),
        ("SortBy", "PremiereDate"),
        ("SortOrder", "Descending"),
        ("IsPlayed", "false"),
        ("Recursive", "true"),
        ("MinPremiereDate", "2020-02-03T00:00:00Z"),
        ("MaxPremiereDate", "2024-11-12T23:59:59Z"),
        ("MinDateLastSaved", "2026-08-07T00:00:00Z"),
        ("EnableImageTypes", "Primary,Backdrop,Thumb,Logo"),
    ] {
        endpoint.has(name, value);
    }
    assert!(endpoint.get("Fields").unwrap().contains("MediaSources"));
}

/// Jellyfin splits names on bars and years on commas, and reads a bare `+` as a space.
#[test]
fn several_filters_reach_the_server_apart() {
    let query = ProviderCatalogQuery {
        search_term: "Romeo + Juliet".into(),
        genres: vec!["Action, Adventure".into(), "Drama".into()],
        studios: vec!["Disney+".into(), "A24".into()],
        years: vec![1991, 1990],
        ..for_user()
    };
    let sent = request(Op::Items, &query).relative_endpoint;
    for part in [
        "SearchTerm=Romeo%20%2B%20Juliet",
        "Genres=Action%2C%20Adventure%7CDrama",
        "Studios=A24%7CDisney%2B",
        "Years=1990,1991",
    ] {
        assert!(sent.contains(part), "{part} in {sent}");
    }
}

#[test]
fn reserved_characters_stay_in_their_value() {
    let query = ProviderCatalogQuery {
        user_id: "user/&?=".into(),
        parent_id: "parent&next=bad".into(),
        item_id: "item/child?x=1".into(),
        series_id: "series#fragment".into(),
        ..Default::default()
    };
    let items = read(Op::Items, &query);
    assert_eq!(items.path(), "/Items");
    items
        .has("UserId", "user/&?=")
        .has("ParentId", "parent&next=bad");
    let item = read(Op::Item, &query);
    assert_eq!(item.path(), "/Items");
    item.has("UserId", "user/&?=").has("Ids", "item/child?x=1");

    read(
        Op::Search,
        &ProviderCatalogQuery {
            search_term: "x".into(),
            ..query.clone()
        },
    )
    .has("Limit", "50");
    read(
        Op::RandomItems,
        &ProviderCatalogQuery { limit: -7, ..query },
    )
    .has("Limit", "50");
}

/// The C++ sent `Star%20Wars50A%20Episode` here: its string templates took `%3A` for a placeholder.
#[test]
fn title_search_sends_punctuation_unchanged() {
    for term in [
        "Star Wars: Episode IV",
        "Crouching Tiger, Hidden Dragon",
        "Love+Hate",
        "Face/Off",
        "100% Wolf",
    ] {
        let query = ProviderCatalogQuery {
            search_term: term.into(),
            limit: 24,
            ..for_user()
        };
        read(Op::Search, &query)
            .has("SearchTerm", term)
            .has("Limit", "24");
    }
}

#[test]
fn clearing_a_resume_position_changes_nothing_else() {
    let query = ProviderCatalogQuery {
        item_id: "item 9".into(),
        ..for_user()
    };
    let sent = request(Op::ClearResumePosition, &query);
    assert_eq!(
        (sent.method, sent.retry_safety),
        (HttpMethod::Post, ProviderCatalogRetrySafety::Never)
    );
    let endpoint = Endpoint::new(&sent.relative_endpoint);
    assert_eq!(endpoint.path(), "/UserItems/item%209/UserData");
    endpoint.has("UserId", "user-1");
    assert_eq!(
        serde_json::from_slice::<Value>(&sent.body).unwrap(),
        json!({"PlaybackPositionTicks": 0})
    );
    assert_eq!(
        sent.extra_headers.get("Content-Type"),
        Some("application/json")
    );
    parse(
        Op::ClearResumePosition,
        json!({"PlaybackPositionTicks": 0, "Played": false}),
    );
    unsupported(Op::ClearResumePosition, &for_user());

    // Jellyfin has no Home dismissals.
    let dismissal = ProviderCatalogQuery {
        home_surface: Some(HomeSurface::NextUp),
        series_id: "series-1".into(),
        state_value: true,
        ..query
    };
    unsupported(Op::SetHomeDismissal, &dismissal);
}

#[test]
fn state_writes_are_never_replayed() {
    let query = |state_value| ProviderCatalogQuery {
        item_id: "item-9".into(),
        state_value,
        ..for_user()
    };
    let written = |operation, state| {
        let sent = request(operation, &query(state));
        assert_eq!(sent.retry_safety, ProviderCatalogRetrySafety::Never);
        let endpoint = Endpoint::new(&sent.relative_endpoint);
        endpoint.has("UserId", "user-1");
        (sent.method, endpoint.path().to_owned(), sent.extra_headers)
    };
    let (method, path, headers) = written(Op::SetWatched, true);
    assert_eq!(
        (method, path.as_str()),
        (HttpMethod::Post, "/UserPlayedItems/item-9")
    );
    assert_eq!(headers.get("Content-Type"), Some("application/json"));
    let (method, path, _) = written(Op::SetFavorite, false);
    assert_eq!(
        (method, path.as_str()),
        (HttpMethod::Delete, "/UserFavoriteItems/item-9")
    );
}

#[test]
fn pages_know_whether_more_follow() {
    let mut headers = Headers::new();
    headers.insert("etag", "\"items-v3\"");
    headers.insert("LAST-MODIFIED", "Fri, 07 Aug 2026 11:00:00 GMT");
    let body =
        br#"{"Items":[{"Id":"item-21"},{"Id":"item-22"}],"StartIndex":20,"TotalRecordCount":23}"#;
    let page = JellyfinCatalog
        .parse_response(Op::Items, body, &headers)
        .unwrap();
    assert_eq!(
        (page.raw_items.len(), page.total, page.has_more),
        (2, 23, true)
    );
    assert_eq!(page.snapshot.etag, "\"items-v3\"");
    assert_eq!(page.snapshot.last_modified, "Fri, 07 Aug 2026 11:00:00 GMT");
}

#[test]
fn reads_use_current_routes() {
    let query = ProviderCatalogQuery {
        item_id: "item-1".into(),
        parent_id: "library-1".into(),
        series_id: "series-1".into(),
        search_term: "x".into(),
        limit: 12,
        recursive: true,
        ..for_user()
    };
    for (operation, path) in [
        (Op::Views, "/UserViews"),
        (Op::Items, "/Items"),
        (Op::NextUp, "/Shows/NextUp"),
        (Op::ResumeItems, "/UserItems/Resume"),
        (Op::LatestMedia, "/Items/Latest"),
        (Op::Item, "/Items"),
        (Op::Chapters, "/Items"),
        (Op::SimilarItems, "/Items/item-1/Similar"),
        (Op::NextUnplayedEpisode, "/Items"),
        (Op::Search, "/Items"),
        (Op::RandomItems, "/Items"),
        (Op::HeroItems, "/Items"),
        (Op::HeroOverviews, "/Items"),
        (Op::Versions, "/Items"),
    ] {
        let endpoint = read(operation, &query);
        assert_eq!(endpoint.path(), path, "{operation:?}");
        endpoint.has("UserId", "user-1");
        match operation {
            Op::Item | Op::Chapters | Op::Versions => _ = endpoint.has("Ids", "item-1"),
            Op::HeroOverviews => _ = endpoint.has("Ids", "series-1"),
            _ => {}
        }
    }
    let facet = |name: &str| {
        read(
            Op::FilterOptions,
            &ProviderCatalogQuery {
                filter_facet: name.into(),
                ..query.clone()
            },
        )
    };
    let filters = facet("filters");
    assert_eq!(filters.path(), "/Items/Filters2");
    filters.lacks(&["Limit"]);
    let genres = facet("genres");
    assert_eq!(genres.path(), "/Genres");
    genres.lacks(&["Recursive"]);

    let detail = parse(
        Op::Item,
        json!({"Items": [{"Id": "item-1", "Name": "Refreshed"}], "TotalRecordCount": 1}),
    );
    assert_eq!(
        Value::from(detail.raw_item),
        json!({"Id": "item-1", "Name": "Refreshed"})
    );
}

#[test]
fn next_up_options_and_the_resume_list() {
    for capability in [
        ProviderCapability::NextUpOptions,
        ProviderCapability::ResumeItems,
    ] {
        assert!(JellyfinAdapter.supports_capability(capability));
    }
    assert!(!JellyfinAdapter.supports_capability(ProviderCapability::Watchlist));

    // Part-watched episodes stay in Next Up: the resume copy wins later. Options the viewer did not
    // choose are not sent.
    let next_up = read(Op::NextUp, &for_user());
    assert_eq!(next_up.path(), "/Shows/NextUp");
    next_up
        .has("UserId", "user-1")
        .has("Limit", "20")
        .has("Fields", "Path,Overview,ParentId")
        .has("EnableUserData", "true")
        .has("EnableResumable", "true")
        .lacks(&["EnableRewatching", "NextUpDateCutoff"]);
    let next_up_cutoff = Some("2026-08-03".parse().unwrap());
    read(
        Op::NextUp,
        &ProviderCatalogQuery {
            next_up_rewatching: true,
            next_up_cutoff,
            ..for_user()
        },
    )
    .has("EnableRewatching", "true")
    .has("NextUpDateCutoff", "2026-08-03T00:00:00Z");

    let resume = read(
        Op::ResumeItems,
        &ProviderCatalogQuery {
            limit: 20,
            ..for_user()
        },
    );
    assert_eq!(resume.path(), "/UserItems/Resume");
    resume
        .has("UserId", "user-1")
        .has("Limit", "20")
        .has("IncludeItemTypes", "Movie,Episode")
        .has("MediaTypes", "Video");
    for shared in ["Fields", "EnableImageTypes"] {
        assert_eq!(resume.get(shared), next_up.get(shared));
    }
    unsupported(Op::ResumeItems, &ProviderCatalogQuery::default());

    let parsed = parse(
        Op::ResumeItems,
        json!({"Items": [{"Id": "movie-1", "Type": "Movie", "Name": "Halfway",
            "UserData": {"PlaybackPositionTicks": 6_000_000_000_i64, "LastPlayedDate": "2026-10-30T20:15:00.1234567Z"}}],
            "TotalRecordCount": 1, "StartIndex": 0}),
    );
    let item = JellyfinAdapter
        .map_media_item(&parsed.raw_items[0], CONNECTION)
        .unwrap();
    assert_eq!(
        (
            item.media.connection_id.as_str(),
            item.user_state.position_ms
        ),
        (CONNECTION, 600_000)
    );
}

#[test]
fn movie_recommendations() {
    assert!(JellyfinAdapter.supports_capability(ProviderCapability::MovieRecommendations));
    let query = ProviderCatalogQuery {
        parent_id: "library 1".into(),
        limit: 4,
        recommendation_item_limit: 15,
        ..for_user()
    };
    let endpoint = read(Op::MovieRecommendations, &query);
    assert_eq!(endpoint.path(), "/Movies/Recommendations");
    endpoint
        .has("UserId", "user-1")
        .has("ParentId", "library 1")
        .has("CategoryLimit", "4")
        .has("ItemLimit", "15");
    unsupported(Op::MovieRecommendations, &for_user());
    unsupported(
        Op::MovieRecommendations,
        &ProviderCatalogQuery {
            user_id: String::new(),
            ..query
        },
    );

    let rows = parse(
        Op::MovieRecommendations,
        json!([
            {"Items": [{"Id": "movie-1", "Type": "Movie", "Name": "Heat"}],
             "RecommendationType": "SimilarToRecentlyPlayed", "BaselineItemName": "Collateral", "CategoryId": "c-1"},
            42,
            {"RecommendationType": "HasLikedActor", "BaselineItemName": "Al Pacino", "CategoryId": "c-2"}
        ]),
    )
    .raw_items;
    assert_eq!(
        rows,
        [
            json!({"recommendationType": "SimilarToRecentlyPlayed", "baselineItemName": "Collateral",
                "categoryId": "c-1", "items": [{"Id": "movie-1", "Type": "Movie", "Name": "Heat"}]}),
            json!({"recommendationType": "HasLikedActor", "baselineItemName": "Al Pacino",
                "categoryId": "c-2", "items": []}),
        ]
    );
    // Not an array, or not JSON: an error, not an empty answer.
    assert!(try_parse(Op::MovieRecommendations, r#"{"Items":[]}"#).is_err());
    assert!(try_parse(Op::MovieRecommendations, "not json").is_err());
    assert!(try_parse(Op::MovieRecommendations, "[]").is_ok());
}

#[test]
fn library_membership_and_the_server_version() {
    let query = ProviderCatalogQuery {
        parent_id: "library-1".into(),
        item_ids: vec!["movie-1".into(), "movie-2".into()],
        ..for_user()
    };
    let membership = read(Op::LibraryMembership, &query);
    assert_eq!(membership.path(), "/Items");
    membership
        .has("ParentId", "library-1")
        .has("Ids", "movie-1,movie-2")
        .has("Recursive", "true")
        .has("Limit", "2");
    unsupported(
        Op::LibraryMembership,
        &ProviderCatalogQuery {
            item_ids: vec![],
            ..query.clone()
        },
    );
    unsupported(
        Op::LibraryMembership,
        &ProviderCatalogQuery {
            parent_id: String::new(),
            ..query
        },
    );
    let members = parse(
        Op::LibraryMembership,
        json!({"Items": [{"Id": "movie-2", "Type": "Movie"}, {"Name": "no id"}]}),
    );
    assert_eq!(members.raw_items, [json!({"itemId": "movie-2"})]);
    assert!(try_parse(Op::LibraryMembership, "[]").is_err());

    let info = request(Op::ServerInfo, &ProviderCatalogQuery::default());
    assert_eq!(info.relative_endpoint, "/System/Info/Public");
    let parsed = parse(
        Op::ServerInfo,
        json!({"Version": "10.11.10", "ProductName": "Jellyfin Server", "Id": "x"}),
    );
    let (version, product_name) = ("10.11.10".into(), "Jellyfin Server".into());
    assert_eq!(
        parsed.metadata,
        CatalogMetadata::ServerInfo {
            version,
            product_name
        }
    );
}

#[test]
fn people() {
    let query = ProviderCatalogQuery {
        item_id: "person 1".into(),
        start_index: 60,
        limit: 60,
        ..for_user()
    };
    // The person by ID, never by name.
    let person = read(Op::Person, &query);
    assert_eq!(person.path(), "/Items/person%201");
    person.has("userId", "user-1");
    let items = read(Op::PersonItems, &query);
    assert_eq!(items.path(), "/Items");
    items
        .has("PersonIds", "person 1")
        .has("IncludeItemTypes", "Movie,Series")
        .has("Recursive", "true")
        .has("SortBy", "PremiereDate,SortName")
        .has("SortOrder", "Descending,Ascending")
        .has("StartIndex", "60")
        .has("Limit", "60");

    // GetPersons, not /Search/Hints. It has no media scope, so only film and TV credits are asked for.
    let search = |term: &str| ProviderCatalogQuery {
        search_term: term.into(),
        limit: 20,
        ..for_user()
    };
    let found = read(Op::PersonSearch, &search(" Al Pacino "));
    assert_eq!(found.path(), "/Persons");
    found
        .has("searchTerm", "Al Pacino")
        .has("limit", "20")
        .has("enableImages", "true")
        .has("userId", "user-1")
        .has("personTypes", "Actor,Director,Writer,Producer,GuestStar");
    assert!(
        request(Op::PersonSearch, &search("A+B"))
            .relative_endpoint
            .contains("A%2BB")
    );
    unsupported(Op::PersonSearch, &search("  "));
    // Neither people search nor item images need a capability read here.
    unsupported(Op::CatalogSearchCapabilities, &query);
    unsupported(Op::ImageCapabilities, &query);

    assert!(try_parse(Op::Person, r#"{"Name":"No ID"}"#).is_err());
    let found = json!({"Items": [{"Id": "p1", "Name": "Al Pacino"}, {"Id": "p2"}], "TotalRecordCount": 2, "StartIndex": 0});
    let people = parse(Op::PersonSearch, found).raw_items;
    let people: Vec<_> = people
        .iter()
        .filter_map(|person| JellyfinAdapter.map_person(person, CONNECTION))
        .collect();
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].artwork, None);
    let page = json!({"Items": [{"Id": "m1", "Name": "Heat", "Type": "Movie"}], "TotalRecordCount": 61, "StartIndex": 59});
    let page = parse(Op::PersonItems, page);
    assert_eq!((page.has_more, page.total), (true, 61));
}

#[test]
fn watch_history_reads_one_library_by_last_play() {
    assert!(JellyfinAdapter.supports_capability(ProviderCapability::LibraryScopedHistory));
    assert!(!JellyfinAdapter.supports_capability(ProviderCapability::WatchHistoryRemoval));
    assert!(!JellyfinAdapter.supports_capability(ProviderCapability::WatchTonight));
    let query = ProviderCatalogQuery {
        parent_id: "lib-movies".into(),
        start_index: 60,
        limit: 60,
        ..for_user()
    };
    let history = read(Op::WatchHistory, &query);
    assert_eq!(history.path(), "/Items");
    history
        .has("UserId", "user-1")
        .has("ParentId", "lib-movies")
        .has("IsPlayed", "true")
        .has("IncludeItemTypes", "Episode,Movie")
        .has("Recursive", "true")
        .has("SortBy", "DatePlayed,SortName")
        .has("SortOrder", "Descending,Ascending")
        .has("StartIndex", "60")
        .has("Limit", "60");
    assert!(!history.get("Fields").unwrap().contains("MediaSources"));
    // One library at a time, by offset.
    unsupported(Op::WatchHistory, &for_user());
    unsupported(
        Op::WatchHistory,
        &ProviderCatalogQuery {
            cursor: "cursor".into(),
            ..query
        },
    );
    let page = parse(
        Op::WatchHistory,
        json!({"Items": [{"Id": "m1", "Name": "Heat", "Type": "Movie",
            "UserData": {"Played": true, "LastPlayedDate": "2026-10-30T19:00:00.0000000Z"}}],
            "TotalRecordCount": 61, "StartIndex": 59}),
    );
    assert_eq!((page.has_more, page.total), (true, 61));

    let item = ProviderCatalogQuery {
        item_id: "m1".into(),
        item_ids: vec!["m1".into()],
        ..for_user()
    };
    for operation in [
        Op::RemoveFromWatchHistory,
        Op::WatchTonight,
        Op::TasteSeedFavorites,
        Op::TasteSeedItems,
        Op::SubmitTasteSeed,
    ] {
        unsupported(operation, &item);
    }
}

#[test]
fn upcoming_airings() {
    assert!(JellyfinAdapter.supports_capability(ProviderCapability::AiringCalendar));
    unsupported(Op::UpcomingAirings, &ProviderCatalogQuery::default());
    // Jellyfin takes no window, preset or zone, so they are not sent.
    let query = ProviderCatalogQuery {
        calendar_start: Some("2026-11-01".parse().unwrap()),
        time_zone_id: "America/New_York".into(),
        calendar_filter: "following".into(),
        ..for_user()
    };
    let first = read(Op::UpcomingAirings, &query);
    assert_eq!((first.path(), first.count()), ("/Shows/Upcoming", 4));
    first
        .has("UserId", "user-1")
        .has("Limit", &UPCOMING_AIRINGS_LIMIT.to_string())
        .has("EnableImageTypes", "Primary");
    let second = read(
        Op::UpcomingAirings,
        &ProviderCatalogQuery {
            start_index: 200,
            limit: 200,
            ..query
        },
    );
    assert_eq!(second.count(), 5);
    second.has("StartIndex", "200").has("Limit", "200");

    // No missing-episode metadata: a valid, empty page. The total counts only the page, so the
    // caller pages by itself.
    let empty = parse(
        Op::UpcomingAirings,
        json!({"Items": [], "TotalRecordCount": 0, "StartIndex": 0}),
    );
    assert!(empty.raw_items.is_empty() && !empty.has_more);
    assert_eq!(
        empty.metadata,
        CatalogMetadata::UpcomingAirings {
            filterable: false,
            paged: true
        }
    );
}

#[test]
fn collections() {
    assert!(JellyfinAdapter.supports_capability(ProviderCapability::Collections));
    let scoped = |collection_scope| ProviderCatalogQuery {
        collection_scope,
        limit: 100,
        ..for_user()
    };
    let library = |scope| ProviderCatalogQuery {
        parent_id: "library-1".into(),
        start_index: 100,
        ..scoped(scope)
    };
    let read_all = |query: &ProviderCatalogQuery| read(Op::LibraryCollections, query);

    // API 12 keeps a BoxSet query under a library to that library's box sets.
    let own = read_all(&library(ProviderCollectionScope::Library));
    assert_eq!(own.path(), "/Items");
    own.has("ParentId", "library-1")
        .has("IncludeItemTypes", "BoxSet")
        .has("Recursive", "true")
        .has("SortBy", "SortName")
        .has("StartIndex", "100")
        .has("Limit", "100")
        .lacks(&["CollapseBoxSetItems"]);
    // Before API 12: the library's titles, collapsed into their box sets.
    let query = ProviderCatalogQuery {
        start_index: 1000,
        limit: 1000,
        ..library(ProviderCollectionScope::LibraryScan)
    };
    read_all(&query)
        .has("ParentId", "library-1")
        .has("IncludeItemTypes", "Movie,Series")
        .has("Recursive", "true")
        .has("CollapseBoxSetItems", "true")
        .has("EnableImages", "false")
        .has("EnableUserData", "false")
        .has("StartIndex", "1000")
        .has("Limit", "1000")
        .lacks(&["Fields"]);
    // The box sets a scan found, by ID, with their artwork.
    let item_ids = vec!["b7".into(), "b8".into()];
    read_all(&ProviderCatalogQuery {
        item_ids,
        start_index: 1000,
        ..scoped(ProviderCollectionScope::Ids)
    })
    .has("Ids", "b7,b8")
    .has("IncludeItemTypes", "BoxSet")
    .has("Limit", "2")
    .lacks(&["ParentId", "StartIndex"]);
    // Every box set on the server, when a scan cannot scope.
    read_all(&scoped(ProviderCollectionScope::Server))
        .has("IncludeItemTypes", "BoxSet")
        .lacks(&["ParentId", "Ids"]);
    for scope in [
        ProviderCollectionScope::Library,
        ProviderCollectionScope::LibraryScan,
        ProviderCollectionScope::Ids,
    ] {
        unsupported(Op::LibraryCollections, &scoped(scope));
    }

    // One box set's movies and series, in its own order or a chosen one.
    let inside = |sort_by| ProviderCatalogQuery {
        item_id: "boxset-1".into(),
        limit: 100,
        sort_by,
        ..for_user()
    };
    let ordered = read(Op::CollectionItems, &inside(LibrarySort::LibraryOrder));
    assert_eq!(ordered.path(), "/Items");
    ordered
        .has("ParentId", "boxset-1")
        .has("IncludeItemTypes", "Movie,Series")
        .lacks(&["SortBy", "Recursive"]);
    read(Op::CollectionItems, &inside(LibrarySort::ReleaseDate))
        .has("SortBy", "PremiereDate,ProductionYear,SortName")
        .has("SortOrder", "Ascending");
    read(Op::CollectionItems, &inside(LibrarySort::Title)).has("SortBy", "SortName");
    unsupported(Op::CollectionItems, &inside(LibrarySort::Random));

    let part_of = read(
        Op::ItemCollections,
        &ProviderCatalogQuery {
            item_id: "movie 1".into(),
            ..for_user()
        },
    );
    assert_eq!(part_of.path(), "/Items/movie%201/Collections");
    part_of.has("userId", "user-1");
    unsupported(Op::ItemCollections, &for_user());

    let page = json!({"Items": [{"Id": "m1", "Name": "Heat", "Type": "Movie"}, {"Id": "s1", "Name": "Lost", "Type": "Series"},
        {"Id": "b7", "Name": "Alien Collection", "Type": "BoxSet"}], "TotalRecordCount": 3, "StartIndex": 0});
    let scanned = parse(Op::LibraryCollections, page);
    assert_eq!(scanned.total, 3);
    let found = JellyfinAdapter.map_collections(&scanned.raw_items, CONNECTION);
    assert_eq!(
        found
            .iter()
            .map(|found| found.media.item_id.as_str())
            .collect::<Vec<_>>(),
        ["b7"]
    );
}

#[test]
fn extras_take_only_the_user() {
    let query = ProviderCatalogQuery {
        item_id: "movie 1".into(),
        ..for_user()
    };
    for (operation, path) in [
        (Op::SpecialFeatures, "/Items/movie%201/SpecialFeatures"),
        (Op::LocalTrailers, "/Items/movie%201/LocalTrailers"),
    ] {
        let endpoint = read(operation, &query);
        assert_eq!((endpoint.path(), endpoint.count()), (path, 1));
        endpoint.has("userId", "user-1");
        unsupported(operation, &for_user());
        assert!(try_parse(operation, "{}").is_err());
    }
    // A local trailer is one even when `ExtraType` is missing.
    let trailers = parse(
        Op::LocalTrailers,
        json!([{"Id": "trailer-1", "Name": "Trailer"}]),
    )
    .raw_items;
    let trailers = JellyfinAdapter.map_extras(&trailers, CONNECTION, "movie 1");
    assert_eq!(trailers.len(), 1);
    assert_eq!(
        trailers[0].extra_kind,
        bloom_models::extras::ExtraKind::Trailer
    );
}

#[test]
fn the_letter_index_reads_every_sort_name() {
    assert!(!JellyfinAdapter.supports_capability(ProviderCapability::LibrarySections));
    let query = ProviderCatalogQuery {
        parent_id: "library-1".into(),
        include_item_types: vec!["Movie".into()],
        recursive: true,
        favorite: ProviderCatalogTriState::Yes,
        start_index: 200,
        limit: 50,
        sort_by: LibrarySort::Title,
        sort_order: SortOrder::Descending,
        ..for_user()
    };
    // No NameLessThan: Jellyfin compares only first characters.
    let letters = read(Op::LibraryLetters, &query);
    assert_eq!(letters.path(), "/Items");
    letters
        .has("UserId", "user-1")
        .has("ParentId", "library-1")
        .has("IsFavorite", "true")
        .has("IncludeItemTypes", "Movie")
        .has("SortBy", "SortName")
        .has("SortOrder", "Descending")
        .has("Fields", "SortName")
        .has("EnableImages", "false")
        .has("EnableUserData", "false")
        .lacks(&["StartIndex", "Limit", "EnableImageTypes", "NameLessThan"]);
    let count = read(Op::LibraryLetterCount, &query);
    assert_eq!(count.path(), "/Items");
    count
        .has("Limit", "0")
        .has("ParentId", "library-1")
        .has("IsFavorite", "true")
        .lacks(&["Fields", "StartIndex"]);
    assert_eq!(
        parse(
            Op::LibraryLetterCount,
            json!({"Items": [], "TotalRecordCount": 12345, "StartIndex": 0})
        )
        .total,
        12345
    );
    assert!(try_parse(Op::LibraryLetterCount, r#"{"Items":[]}"#).is_err());

    unsupported(
        Op::LibraryLetters,
        &ProviderCatalogQuery {
            sort_by: LibrarySort::DateAdded,
            ..query.clone()
        },
    );
    for operation in [
        Op::LibrarySections,
        Op::LibrarySectionItems,
        Op::CatalogSearchCapabilities,
    ] {
        unsupported(operation, &query);
    }

    // Positions follow the server's order; a missing sort name falls back to the name.
    let index = parse(
        Op::LibraryLetters,
        json!({"Items": [{"Id": "1", "Name": "1917", "SortName": "1917"},
            {"Id": "2", "Name": "The Matrix", "SortName": "matrix"},
            {"Id": "3", "Name": "Memento", "SortName": "memento"},
            {"Id": "4", "Name": "Zodiac"}], "TotalRecordCount": 4}),
    );
    assert!(index.raw_items.is_empty());
    let CatalogMetadata::Letters(letters) = index.metadata else {
        panic!()
    };
    assert_eq!(
        (index.total, letters.total, letters.letters.len()),
        (4, 4, 3)
    );
    let entries: Vec<_> = letters
        .letters
        .iter()
        .map(|entry| (entry.letter.as_str(), entry.position, entry.count))
        .collect();
    assert_eq!(entries, [("#", 0, 1), ("M", 1, 2), ("Z", 3, 1)]);
    // A server that pages anyway answers part of the list: no index.
    assert!(
        try_parse(
            Op::LibraryLetters,
            r#"{"Items":[{"Id":"1","SortName":"alien"}],"TotalRecordCount":24}"#
        )
        .is_err()
    );
}

#[test]
fn shuffle_reads_random_pages_under_the_scope() {
    assert!(JellyfinAdapter.supports_capability(ProviderCapability::LocalShuffle));
    assert!(!JellyfinAdapter.supports_capability(ProviderCapability::ServerShuffle));
    let query = |scope| ProviderCatalogQuery {
        parent_id: "series 1".into(),
        shuffle_scope: Some(scope),
        limit: 50,
        ..for_user()
    };
    let series = read(Op::ShuffleItems, &query(ShuffleScopeKind::Series));
    assert_eq!(series.path(), "/Items");
    series
        .has("ParentId", "series 1")
        .has("IncludeItemTypes", "Episode")
        .has("Recursive", "true")
        .has("SortBy", "Random")
        .has("IsMissing", "false")
        .has("Limit", "50")
        .has("EnableTotalRecordCount", "true");
    for (scope, types) in [
        (ShuffleScopeKind::Season, "Episode"),
        (ShuffleScopeKind::Library, "Movie,Episode"),
        (
            ShuffleScopeKind::Collection(CollectionKind::BoxSet),
            "Movie,Episode",
        ),
    ] {
        read(Op::ShuffleItems, &query(scope)).has("IncludeItemTypes", types);
    }
    unsupported(
        Op::ShuffleItems,
        &query(ShuffleScopeKind::Collection(CollectionKind::User)),
    );
    let series = query(ShuffleScopeKind::Series);
    unsupported(
        Op::ShuffleItems,
        &ProviderCatalogQuery {
            shuffle_scope: None,
            ..series.clone()
        },
    );
    read(
        Op::ShuffleItems,
        &ProviderCatalogQuery {
            limit: 5000,
            ..series.clone()
        },
    )
    .has("Limit", "100");
    unsupported(
        Op::ShuffleItems,
        &ProviderCatalogQuery {
            parent_id: String::new(),
            ..series.clone()
        },
    );
    for operation in [
        Op::ShuffleCapability,
        Op::CreateShuffle,
        Op::GetShuffle,
        Op::AdvanceShuffle,
        Op::SkipShuffleItem,
        Op::DeleteShuffle,
    ] {
        unsupported(operation, &series);
    }
}
