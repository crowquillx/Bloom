use bloom_jellyfin::{JellyfinAdapter, JellyfinCatalog, UPCOMING_AIRINGS_LIMIT};
use bloom_models::collection::CollectionKind;
use bloom_models::http::{Headers, HttpMethod};
use bloom_models::library::{LibraryFilter, LibrarySort, SortOrder};
use bloom_models::provider::ProviderCatalogOperation as Op;
use bloom_models::provider::*;
use bloom_models::shuffle::ShuffleScopeKind;
use serde_json::{Value, json};

use crate::{
    CONNECTION, Endpoint, for_user, parse, read, request, try_parse, unsupported, unsupported_for,
};

fn items(query: &LibraryQuery) -> Op {
    Op::Items(Box::new(query.clone()))
}

fn item(item_id: &str) -> Op {
    Op::Item {
        item_id: item_id.into(),
        fields: Vec::new(),
    }
}

fn search(term: &str, limit: i32) -> Op {
    Op::Search {
        term: term.into(),
        library_id: String::new(),
        limit,
    }
}

fn page(start_index: i32, cursor: &str, limit: i32) -> CatalogPage {
    CatalogPage {
        start_index,
        cursor: cursor.into(),
        limit,
    }
}

const NOBODY: &ProviderCatalogContext = &ProviderCatalogContext {
    user_id: String::new(),
    etag: String::new(),
    last_modified: String::new(),
};

#[test]
fn sorts_have_native_names() {
    let sorted = |sort_by, types: &[&str]| {
        let include_item_types = types.iter().map(|kind| kind.to_string()).collect();
        let sort_order = SortOrder::Descending;
        read(&items(&LibraryQuery {
            sort_by,
            sort_order,
            include_item_types,
            ..Default::default()
        }))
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
        read(&items(&LibraryQuery {
            library_id: "library-1".into(),
            recursive: true,
            series_status,
            resolution,
            ..Default::default()
        }))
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
    let query = LibraryQuery {
        library_id: "library-1".into(),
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
        ..Default::default()
    };
    let context = ProviderCatalogContext {
        etag: "\"catalog-v2\"".into(),
        last_modified: "Fri, 07 Aug 2026 10:00:00 GMT".into(),
        ..for_user()
    };
    let headers = JellyfinCatalog
        .create_request(items(&query), &context)
        .unwrap()
        .extra_headers;
    assert_eq!(headers.get("If-None-Match"), Some("\"catalog-v2\""));
    assert_eq!(
        headers.get("If-Modified-Since"),
        Some("Fri, 07 Aug 2026 10:00:00 GMT")
    );

    let endpoint = read(&items(&query));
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
    let query = LibraryQuery {
        search_term: "Romeo + Juliet".into(),
        genres: vec!["Action, Adventure".into(), "Drama".into()],
        studios: vec!["Disney+".into(), "A24".into()],
        years: vec![1991, 1990],
        ..Default::default()
    };
    let sent = request(&items(&query)).relative_endpoint;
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
    let context = ProviderCatalogContext {
        user_id: "user/&?=".into(),
        ..Default::default()
    };
    let sent = |operation: Op| {
        let request = JellyfinCatalog.create_request(operation, &context).unwrap();
        Endpoint::new(&request.relative_endpoint)
    };
    let titles = sent(items(&LibraryQuery {
        library_id: "parent&next=bad".into(),
        ..Default::default()
    }));
    assert_eq!(titles.path(), "/Items");
    titles
        .has("UserId", "user/&?=")
        .has("ParentId", "parent&next=bad");
    let one = sent(item("item/child?x=1"));
    assert_eq!(one.path(), "/Items");
    one.has("UserId", "user/&?=").has("Ids", "item/child?x=1");

    read(&search("x", 0)).has("Limit", "50");
    read(&Op::RandomItems { limit: -7 }).has("Limit", "50");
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
        read(&search(term, 24))
            .has("SearchTerm", term)
            .has("Limit", "24");
    }
}

#[test]
fn clearing_a_resume_position_changes_nothing_else() {
    let clear = |item_id: &str| Op::ClearResumePosition {
        item_id: item_id.into(),
    };
    let sent = request(&clear("item 9"));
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
        &clear("item 9"),
        json!({"PlaybackPositionTicks": 0, "Played": false}),
    );
    unsupported(&clear(""));

    // Jellyfin has no Home dismissals.
    unsupported(&Op::SetHomeDismissal {
        item_id: "item 9".into(),
        card: HomeCard::NextUp {
            series_id: "series-1".into(),
        },
        dismissed: true,
    });
}

#[test]
fn state_writes_are_never_replayed() {
    let item_id = "item-9".to_owned();
    let written = |operation: Op| {
        let sent = request(&operation);
        assert_eq!(sent.retry_safety, ProviderCatalogRetrySafety::Never);
        let endpoint = Endpoint::new(&sent.relative_endpoint);
        endpoint.has("UserId", "user-1");
        (sent.method, endpoint.path().to_owned(), sent.extra_headers)
    };
    let (method, path, headers) = written(Op::SetWatched {
        item_id: item_id.clone(),
        watched: true,
    });
    assert_eq!(
        (method, path.as_str()),
        (HttpMethod::Post, "/UserPlayedItems/item-9")
    );
    assert_eq!(headers.get("Content-Type"), Some("application/json"));
    let (method, path, _) = written(Op::SetFavorite {
        item_id,
        favorite: false,
    });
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
        .parse_response(items(&LibraryQuery::default()), body, &headers)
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
    let item_id = || "item-1".to_owned();
    let library_id = || "library-1".to_owned();
    let series_id = || "series-1".to_owned();
    for (operation, path) in [
        (Op::Views, "/UserViews"),
        (items(&LibraryQuery::default()), "/Items"),
        (
            Op::Seasons {
                series_id: series_id(),
            },
            "/Items",
        ),
        (
            Op::Episodes {
                season_id: "season-1".into(),
            },
            "/Items",
        ),
        (
            Op::NextUp {
                rewatching: false,
                cutoff: None,
            },
            "/Shows/NextUp",
        ),
        (Op::ResumeItems { limit: 12 }, "/UserItems/Resume"),
        (
            Op::LatestMedia {
                library_id: library_id(),
            },
            "/Items/Latest",
        ),
        (
            Op::SimilarItems {
                item_id: item_id(),
                limit: 12,
            },
            "/Items/item-1/Similar",
        ),
        (
            Op::NextUnplayedEpisode {
                series_id: series_id(),
            },
            "/Items",
        ),
        (search("x", 12), "/Items"),
        (Op::RandomItems { limit: 12 }, "/Items"),
        (
            Op::HeroItems {
                library_id: library_id(),
                limit: 12,
                unwatched_only: false,
            },
            "/Items",
        ),
    ] {
        let endpoint = read(&operation);
        assert_eq!(endpoint.path(), path, "{operation:?}");
        endpoint.has("UserId", "user-1");
    }
    for (operation, id) in [
        (item("item-1"), "item-1"),
        (Op::Chapters { item_id: item_id() }, "item-1"),
        (Op::Versions { item_id: item_id() }, "item-1"),
        (
            Op::HeroOverviews {
                series_id: series_id(),
            },
            "series-1",
        ),
    ] {
        let endpoint = read(&operation);
        assert_eq!(endpoint.path(), "/Items", "{operation:?}");
        endpoint.has("UserId", "user-1").has("Ids", id);
    }
    let facet = |facet| {
        read(&Op::FilterOptions {
            library_id: library_id(),
            item_types: Vec::new(),
            recursive: true,
            facet,
        })
    };
    let filters = facet(FilterFacet::All);
    assert_eq!(filters.path(), "/Items/Filters2");
    filters.lacks(&["Limit"]);
    let genres = facet(FilterFacet::Genres);
    assert_eq!(genres.path(), "/Genres");
    genres.lacks(&["Recursive"]);

    let detail = parse(
        &item("item-1"),
        json!({"Items": [{"Id": "item-1", "Name": "Refreshed"}], "TotalRecordCount": 1}),
    );
    assert_eq!(
        Value::from(detail.raw_item),
        json!({"Id": "item-1", "Name": "Refreshed"})
    );
}

/// A series' seasons and a season's episodes are light lists in the library's own order.
#[test]
fn seasons_and_episodes_are_read_under_their_parent() {
    for (operation, parent, kind) in [
        (
            Op::Seasons {
                series_id: "series-1".into(),
            },
            "series-1",
            "Season",
        ),
        (
            Op::Episodes {
                season_id: "season-1".into(),
            },
            "season-1",
            "Episode",
        ),
    ] {
        let endpoint = read(&operation);
        endpoint
            .has("ParentId", parent)
            .has("IncludeItemTypes", kind)
            .has("SortBy", "ParentIndexNumber,IndexNumber,SortName")
            .lacks(&["Recursive", "SortOrder", "StartIndex", "Limit"]);
        assert!(!endpoint.get("Fields").unwrap().contains("MediaSources"));
        let page = parse(
            &operation,
            json!({"Items": [{"Id": "a"}, {"Id": "b"}], "TotalRecordCount": 2, "StartIndex": 0}),
        );
        assert_eq!(
            (page.raw_items.len(), page.total, page.has_more),
            (2, 2, false)
        );
    }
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
    let next_up = read(&Op::NextUp {
        rewatching: false,
        cutoff: None,
    });
    assert_eq!(next_up.path(), "/Shows/NextUp");
    next_up
        .has("UserId", "user-1")
        .has("Limit", "20")
        .has("Fields", "Path,Overview,ParentId")
        .has("EnableUserData", "true")
        .has("EnableResumable", "true")
        .lacks(&["EnableRewatching", "NextUpDateCutoff"]);
    read(&Op::NextUp {
        rewatching: true,
        cutoff: Some("2026-08-03".parse().unwrap()),
    })
    .has("EnableRewatching", "true")
    .has("NextUpDateCutoff", "2026-08-03T00:00:00Z");

    let resume_items = Op::ResumeItems { limit: 20 };
    let resume = read(&resume_items);
    assert_eq!(resume.path(), "/UserItems/Resume");
    resume
        .has("UserId", "user-1")
        .has("Limit", "20")
        .has("IncludeItemTypes", "Movie,Episode")
        .has("MediaTypes", "Video");
    for shared in ["Fields", "EnableImageTypes"] {
        assert_eq!(resume.get(shared), next_up.get(shared));
    }
    unsupported_for(&resume_items, NOBODY);

    let parsed = parse(
        &resume_items,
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
    let recommend = |library_id: &str| Op::MovieRecommendations {
        library_id: library_id.into(),
        rows: 4,
        cards_per_row: 15,
    };
    let operation = recommend("library 1");
    let endpoint = read(&operation);
    assert_eq!(endpoint.path(), "/Movies/Recommendations");
    endpoint
        .has("UserId", "user-1")
        .has("ParentId", "library 1")
        .has("CategoryLimit", "4")
        .has("ItemLimit", "15");
    unsupported(&recommend(""));
    unsupported_for(&operation, NOBODY);

    let answer = parse(
        &operation,
        json!([
            {"Items": [{"Id": "movie-1", "Type": "Movie", "Name": "Heat"}],
             "RecommendationType": "SimilarToRecentlyPlayed", "BaselineItemName": "Collateral", "CategoryId": "c-1"},
            42,
            {"RecommendationType": "HasLikedActor", "BaselineItemName": "Al Pacino", "CategoryId": "c-2"}
        ]),
    );
    let row = |recommendation_type: &str, baseline_item_name: &str, items| RecommendationRow {
        recommendation_type: recommendation_type.into(),
        baseline_item_name: baseline_item_name.into(),
        items,
    };
    assert_eq!(
        answer.metadata,
        CatalogMetadata::MovieRecommendations(vec![
            row(
                "SimilarToRecentlyPlayed",
                "Collateral",
                vec![json!({"Id": "movie-1", "Type": "Movie", "Name": "Heat"})]
            ),
            row("HasLikedActor", "Al Pacino", Vec::new()),
        ])
    );
    // Not an array, or not JSON: an error, not an empty answer.
    assert!(try_parse(&operation, r#"{"Items":[]}"#).is_err());
    assert!(try_parse(&operation, "not json").is_err());
    assert!(try_parse(&operation, "[]").is_ok());
}

#[test]
fn library_membership_and_the_server_version() {
    let among = |library_id: &str, ids: &[&str]| Op::LibraryMembership {
        library_id: library_id.into(),
        item_ids: ids.iter().map(ToString::to_string).collect(),
    };
    let operation = among("library-1", &["movie-1", "movie-2"]);
    let membership = read(&operation);
    assert_eq!(membership.path(), "/Items");
    membership
        .has("ParentId", "library-1")
        .has("Ids", "movie-1,movie-2")
        .has("Recursive", "true")
        .has("Limit", "2");
    unsupported(&among("library-1", &[]));
    unsupported(&among("", &["movie-1"]));
    let members = parse(
        &operation,
        json!({"Items": [{"Id": "movie-2", "Type": "Movie"}, {"Name": "no id"}]}),
    );
    assert_eq!(
        members.metadata,
        CatalogMetadata::LibraryMembership(vec!["movie-2".into()])
    );
    assert!(try_parse(&operation, "[]").is_err());

    let info = request(&Op::ServerInfo);
    assert_eq!(info.relative_endpoint, "/System/Info/Public");
    let parsed = parse(
        &Op::ServerInfo,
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
    let one = Op::Person {
        person_id: "person 1".into(),
    };
    let titles = Op::PersonItems {
        person_id: "person 1".into(),
        page: page(60, "", 60),
    };
    // The person by ID, never by name.
    let person = read(&one);
    assert_eq!(person.path(), "/Items/person%201");
    person.has("userId", "user-1");
    let items = read(&titles);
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
    let search = |term: &str| Op::PersonSearch {
        term: term.into(),
        limit: 20,
    };
    let found = read(&search(" Al Pacino "));
    assert_eq!(found.path(), "/Persons");
    found
        .has("searchTerm", "Al Pacino")
        .has("limit", "20")
        .has("enableImages", "true")
        .has("userId", "user-1")
        .has("personTypes", "Actor,Director,Writer,Producer,GuestStar");
    assert!(request(&search("A+B")).relative_endpoint.contains("A%2BB"));
    unsupported(&search("  "));
    // Neither people search nor item images need a capability read here.
    unsupported(&Op::CatalogSearchCapabilities);
    unsupported(&Op::ImageCapabilities);

    assert!(try_parse(&one, r#"{"Name":"No ID"}"#).is_err());
    let found = json!({"Items": [{"Id": "p1", "Name": "Al Pacino"}, {"Id": "p2"}], "TotalRecordCount": 2, "StartIndex": 0});
    let people = parse(&search("al"), found).raw_items;
    let people: Vec<_> = people
        .iter()
        .filter_map(|person| JellyfinAdapter.map_person(person, CONNECTION))
        .collect();
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].artwork, None);
    let page = json!({"Items": [{"Id": "m1", "Name": "Heat", "Type": "Movie"}], "TotalRecordCount": 61, "StartIndex": 59});
    let page = parse(&titles, page);
    assert_eq!((page.has_more, page.total), (true, 61));
}

#[test]
fn watch_history_reads_one_library_by_last_play() {
    assert!(JellyfinAdapter.supports_capability(ProviderCapability::LibraryScopedHistory));
    assert!(!JellyfinAdapter.supports_capability(ProviderCapability::WatchHistoryRemoval));
    assert!(!JellyfinAdapter.supports_capability(ProviderCapability::WatchTonight));
    let watched_in = |library_id: &str, cursor: &str| Op::WatchHistory {
        library_id: library_id.into(),
        page: page(60, cursor, 60),
    };
    let operation = watched_in("lib-movies", "");
    let history = read(&operation);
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
    unsupported(&watched_in("", ""));
    unsupported(&watched_in("lib-movies", "cursor"));
    let page = parse(
        &operation,
        json!({"Items": [{"Id": "m1", "Name": "Heat", "Type": "Movie",
            "UserData": {"Played": true, "LastPlayedDate": "2026-10-30T19:00:00.0000000Z"}}],
            "TotalRecordCount": 61, "StartIndex": 59}),
    );
    assert_eq!((page.has_more, page.total), (true, 61));

    for operation in [
        Op::RemoveFromWatchHistory {
            item_id: "m1".into(),
        },
        Op::WatchTonight { limit: 20 },
        Op::TasteSeedFavorites,
        Op::TasteSeedItems {
            cursor: String::new(),
            limit: 20,
        },
        Op::SubmitTasteSeed {
            item_ids: vec!["m1".into()],
        },
    ] {
        unsupported(&operation);
    }
}

#[test]
fn upcoming_airings() {
    assert!(JellyfinAdapter.supports_capability(ProviderCapability::AiringCalendar));
    // Jellyfin takes no window, preset or zone, so they are not sent.
    let airings = |start_index, limit| Op::UpcomingAirings {
        start: "2026-11-01".parse().unwrap(),
        time_zone_id: "America/New_York".into(),
        filter: "following".into(),
        start_index,
        limit,
    };
    unsupported_for(&airings(0, 0), NOBODY);
    let first = read(&airings(0, 0));
    assert_eq!((first.path(), first.count()), ("/Shows/Upcoming", 4));
    first
        .has("UserId", "user-1")
        .has("Limit", &UPCOMING_AIRINGS_LIMIT.to_string())
        .has("EnableImageTypes", "Primary");
    let second = read(&airings(200, 200));
    assert_eq!(second.count(), 5);
    second.has("StartIndex", "200").has("Limit", "200");

    // No missing-episode metadata: a valid, empty page. The total counts only the page, so the
    // caller pages by itself.
    let empty = parse(
        &airings(0, 0),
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
    use ProviderCollectionScope as Scope;
    let list = |scope, start_index, limit| Op::LibraryCollections {
        scope,
        start_index,
        limit,
    };
    let library = || "library-1".to_owned();

    // API 12 keeps a BoxSet query under a library to that library's box sets.
    let own = read(&list(Scope::Library(library()), 100, 100));
    assert_eq!(own.path(), "/Items");
    own.has("ParentId", "library-1")
        .has("IncludeItemTypes", "BoxSet")
        .has("Recursive", "true")
        .has("SortBy", "SortName")
        .has("StartIndex", "100")
        .has("Limit", "100")
        .lacks(&["CollapseBoxSetItems"]);
    // Before API 12: the library's titles, collapsed into their box sets.
    read(&list(Scope::LibraryScan(library()), 1000, 1000))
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
    read(&list(Scope::Ids(vec!["b7".into(), "b8".into()]), 1000, 100))
        .has("Ids", "b7,b8")
        .has("IncludeItemTypes", "BoxSet")
        .has("Limit", "2")
        .lacks(&["ParentId", "StartIndex"]);
    // Every box set on the server, when a scan cannot scope.
    read(&list(Scope::Server, 0, 100))
        .has("IncludeItemTypes", "BoxSet")
        .lacks(&["ParentId", "Ids"]);
    for scope in [
        Scope::Library(String::new()),
        Scope::LibraryScan(String::new()),
        Scope::Ids(Vec::new()),
    ] {
        unsupported(&list(scope, 0, 100));
    }

    // One box set's movies and series, in its own order or a chosen one.
    let inside = |sort_by| Op::CollectionItems {
        collection_id: "boxset-1".into(),
        kind: CollectionKind::BoxSet,
        sort_by,
        page: page(0, "", 100),
    };
    let ordered = read(&inside(LibrarySort::LibraryOrder));
    assert_eq!(ordered.path(), "/Items");
    ordered
        .has("ParentId", "boxset-1")
        .has("IncludeItemTypes", "Movie,Series")
        .lacks(&["SortBy", "Recursive"]);
    read(&inside(LibrarySort::ReleaseDate))
        .has("SortBy", "PremiereDate,ProductionYear,SortName")
        .has("SortOrder", "Ascending");
    read(&inside(LibrarySort::Title)).has("SortBy", "SortName");
    unsupported(&inside(LibrarySort::Random));

    let holders = |item_id: &str| Op::ItemCollections {
        item_id: item_id.into(),
        limit: 0,
    };
    let part_of = read(&holders("movie 1"));
    assert_eq!(part_of.path(), "/Items/movie%201/Collections");
    part_of.has("userId", "user-1");
    unsupported(&holders(""));

    let page = json!({"Items": [{"Id": "m1", "Name": "Heat", "Type": "Movie"}, {"Id": "s1", "Name": "Lost", "Type": "Series"},
        {"Id": "b7", "Name": "Alien Collection", "Type": "BoxSet"}], "TotalRecordCount": 3, "StartIndex": 0});
    let scanned = parse(&list(Scope::Server, 0, 0), page);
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
    let extras = |item_id: &str| Op::SpecialFeatures {
        item_id: item_id.into(),
    };
    let trailers = |item_id: &str| Op::LocalTrailers {
        item_id: item_id.into(),
    };
    for (operation, unnamed, path) in [
        (
            extras("movie 1"),
            extras(""),
            "/Items/movie%201/SpecialFeatures",
        ),
        (
            trailers("movie 1"),
            trailers(""),
            "/Items/movie%201/LocalTrailers",
        ),
    ] {
        let endpoint = read(&operation);
        assert_eq!((endpoint.path(), endpoint.count()), (path, 1));
        endpoint.has("userId", "user-1");
        unsupported(&unnamed);
        assert!(try_parse(&operation, "{}").is_err());
    }
    // A local trailer is one even when `ExtraType` is missing.
    let trailers = parse(
        &trailers("movie 1"),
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
    let query = LibraryQuery {
        library_id: "library-1".into(),
        include_item_types: vec!["Movie".into()],
        recursive: true,
        favorite: ProviderCatalogTriState::Yes,
        start_index: 200,
        limit: 50,
        sort_by: LibrarySort::Title,
        sort_order: SortOrder::Descending,
        ..Default::default()
    };
    let letters_of = Op::LibraryLetters(Box::new(query.clone()));
    let count_of = Op::LibraryLetterCount(Box::new(query.clone()));
    // No NameLessThan: Jellyfin compares only first characters.
    let letters = read(&letters_of);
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
    let count = read(&count_of);
    assert_eq!(count.path(), "/Items");
    count
        .has("Limit", "0")
        .has("ParentId", "library-1")
        .has("IsFavorite", "true")
        .lacks(&["Fields", "StartIndex"]);
    assert_eq!(
        parse(
            &count_of,
            json!({"Items": [], "TotalRecordCount": 12345, "StartIndex": 0})
        )
        .total,
        12345
    );
    assert!(try_parse(&count_of, r#"{"Items":[]}"#).is_err());

    unsupported(&Op::LibraryLetters(Box::new(LibraryQuery {
        sort_by: LibrarySort::DateAdded,
        ..query
    })));
    unsupported(&Op::LibrarySections {
        library_id: "library-1".into(),
        card_limit: None,
    });
    unsupported(&Op::LibrarySectionItems {
        library_id: "library-1".into(),
        section_id: "section-1".into(),
    });
    unsupported(&Op::CatalogSearchCapabilities);

    // Positions follow the server's order; a missing sort name falls back to the name.
    let index = parse(
        &letters_of,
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
            &letters_of,
            r#"{"Items":[{"Id":"1","SortName":"alien"}],"TotalRecordCount":24}"#
        )
        .is_err()
    );
}

#[test]
fn shuffle_reads_random_pages_under_the_scope() {
    assert!(JellyfinAdapter.supports_capability(ProviderCapability::LocalShuffle));
    assert!(!JellyfinAdapter.supports_capability(ProviderCapability::ServerShuffle));
    let random = |scope, scope_id: &str, limit| Op::ShuffleItems {
        scope,
        scope_id: scope_id.into(),
        limit,
    };
    let series = read(&random(ShuffleScopeKind::Series, "series 1", 50));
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
        read(&random(scope, "scope 1", 50)).has("IncludeItemTypes", types);
    }
    unsupported(&random(
        ShuffleScopeKind::Collection(CollectionKind::User),
        "list 1",
        50,
    ));
    read(&random(ShuffleScopeKind::Series, "series 1", 5000)).has("Limit", "100");
    unsupported(&random(ShuffleScopeKind::Series, "", 50));
    let shuffle_id = || "shuffle-1".to_owned();
    for operation in [
        Op::ShuffleCapability,
        Op::CreateShuffle {
            scope: ShuffleScopeKind::Series,
            scope_id: "series 1".into(),
        },
        Op::GetShuffle {
            shuffle_id: shuffle_id(),
        },
        Op::AdvanceShuffle {
            shuffle_id: shuffle_id(),
            finished_id: "episode-1".into(),
        },
        Op::SkipShuffleItem {
            shuffle_id: shuffle_id(),
            next_id: "episode-2".into(),
        },
        Op::DeleteShuffle {
            shuffle_id: shuffle_id(),
        },
    ] {
        unsupported(&operation);
    }
}
