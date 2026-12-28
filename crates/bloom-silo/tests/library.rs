//! Ports of the collection, people, library row, letter index, theme song and shuffle cases of
//! `tests/ProviderCatalogTest.cpp`, and tests of the helpers in `src/rows.rs`.

mod common;

use std::sync::Arc;

use bloom_models::HttpMethod;
use bloom_models::artwork::{ArtworkKind, ArtworkOwnerKind};
use bloom_models::collection::CollectionKind;
use bloom_models::error::NetworkError;
use bloom_models::http::Headers;
use bloom_models::library::{LibrarySort, SortOrder};
use bloom_models::media::MediaType;
use bloom_models::provider::{
    CatalogMetadata, CatalogProvider, ProviderAdapter, ProviderCapability,
    ProviderCatalogRetrySafety as RetrySafety, ProviderCatalogTriState, ProviderCollectionScope,
};
use bloom_models::shuffle::ShuffleScopeKind;
use bloom_silo::{
    SiloCatalogProvider, SiloProviderAdapter, library_row_has_more, map_shuffle,
    offset_time_zone_id, rejects_time_zone, theme_song_url,
};
use common::{
    Op, Query, body, content_ids, metadata, parameter, parse, parsed, refused, request, with_widths,
};
use jiff::Timestamp;
use serde_json::{Value, json};

fn collections(raw_items: &[Value]) -> Vec<bloom_models::collection::MediaCollection> {
    SiloProviderAdapter::new().map_collections(raw_items, "connection-1")
}

// siloCollectionRequestsAndMapping: the requests
#[test]
fn collection_requests() {
    assert!(SiloProviderAdapter::new().supports_capability(ProviderCapability::Collections));

    // The library tab declares no artwork widths.
    let mut tab = Query {
        parent_id: "lib/1".into(),
        ..Query::default()
    };
    let read = request(Op::LibraryCollections, &tab);
    assert_eq!(read.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        read.relative_endpoint,
        "/api/v2/library/lib%2F1/collections"
    );
    refused(Op::LibraryCollections, &Query::default());
    // The server scopes the tab to the library; it has no other scope.
    tab.collection_scope = ProviderCollectionScope::Server;
    refused(Op::LibraryCollections, &tab);

    // A collection's titles page through the catalog, by its kind's source.
    let mut query = Query {
        item_id: "c1".into(),
        collection_kind: Some(CollectionKind::Library),
        limit: 100,
        ..Query::default()
    };
    assert_eq!(
        request(Op::CollectionItems, &query).relative_endpoint,
        with_widths(
            "/api/v2/catalog?source=library_collection&collection_id=c1&type=video&limit=100"
        )
    );
    query.collection_kind = Some(CollectionKind::User);
    query.sort_by = LibrarySort::ReleaseDate;
    query.cursor = "next 2".into();
    let user = request(Op::CollectionItems, &query);
    assert_eq!(
        parameter(&user, "source").as_deref(),
        Some("user_collection")
    );
    assert_eq!(parameter(&user, "sort").as_deref(), Some("release_date"));
    assert_eq!(parameter(&user, "cursor").as_deref(), Some("next 2"));
    query.sort_by = LibrarySort::Title;
    assert_eq!(
        parameter(&request(Op::CollectionItems, &query), "sort").as_deref(),
        Some("title")
    );
    query.sort_by = LibrarySort::Random;
    refused(Op::CollectionItems, &query);
    query.sort_by = LibrarySort::LibraryOrder;
    query.collection_kind = Some(CollectionKind::BoxSet);
    refused(Op::CollectionItems, &query);

    // "Part of": the profile's own collections, marked by `contains_item`.
    let part_of = Query {
        item_id: "m 1".into(),
        ..Query::default()
    };
    assert_eq!(
        request(Op::ItemCollections, &part_of).relative_endpoint,
        "/api/v2/collections?contains_item=m%201"
    );
    refused(Op::ItemCollections, &Query::default());
}

// siloCollectionRequestsAndMapping: the answers
#[test]
fn collections_map_in_display_order() {
    // Groups by `sort_order` with the ungrouped block among them, then curated collections no
    // group listed. Group cards take the curated description; personal ones are the user's.
    let tab = parsed(
        Op::LibraryCollections,
        &json!({
            "library_id": "1",
            "collections": [
                {"id": "c1", "title": "Franchise A", "description": "First.",
                 "poster_url": "https://s/p1.webp?sig=1", "backdrop_url": "https://s/b1.webp?sig=1",
                 "item_count": 4},
                {"id": "c2", "title": "Oscar Winners", "description": "", "poster_url": "",
                 "backdrop_url": "", "item_count": 30},
                {"id": "c3", "title": "Hidden From Groups", "description": "", "poster_url": "",
                 "backdrop_url": "", "item_count": 2}],
            "groups": [
                {"id": "g2", "name": "Mine", "kind": "user_collections", "sort_order": 5, "collections": [
                    {"id": "u1", "title": "Rainy days", "poster_url": "", "item_count": 3,
                     "poster_is_collage": false, "creator_profile_id": "p1"}]},
                {"id": "g1", "name": "Franchises", "kind": "admin", "sort_order": 0, "collections": [
                    {"id": "c1", "title": "Franchise A", "poster_url": "https://s/p1-card.webp?sig=2",
                     "item_count": 4, "poster_is_collage": false}]}],
            "ungrouped": {"sort_order": 2, "collections": [
                {"id": "c2", "title": "Oscar Winners", "poster_url": "", "item_count": 30,
                 "poster_is_collage": true},
                {"id": "x", "title": "", "poster_url": "", "item_count": 0,
                 "poster_is_collage": false}]},
        })
        .to_string(),
    );
    let mapped = collections(&tab.raw_items);
    let order: Vec<_> = mapped
        .iter()
        .map(|collection| (collection.collection_id(), collection.collection_kind))
        .collect();
    assert_eq!(
        order,
        [
            ("c1", CollectionKind::Library),
            ("c2", CollectionKind::Library),
            ("u1", CollectionKind::User),
            ("c3", CollectionKind::Library),
        ]
    );
    let franchise = &mapped[0];
    assert_eq!(franchise.name, "Franchise A");
    assert_eq!(franchise.overview, "First.");
    assert_eq!(franchise.item_count, Some(4));
    // The poster is the tab's; the backdrop comes from the curated record. The collection owns
    // both.
    let poster = franchise.artwork.primary.as_ref().unwrap();
    assert_eq!(
        poster.source_url().as_deref(),
        Some("https://s/p1-card.webp?sig=2")
    );
    let backdrop = franchise.artwork.backdrop.as_ref().unwrap();
    assert_eq!(backdrop.kind, ArtworkKind::Backdrop);
    assert_eq!(backdrop.owner_kind, ArtworkOwnerKind::Collection);
    assert_eq!(backdrop.item_id, "c1");
    assert_eq!(mapped[1].artwork.primary, None);
    assert!(parse(Op::LibraryCollections, r#"{"groups":[]}"#).is_none());

    // Without groups the curated list keeps its order. A record without a count keeps it unknown.
    let flat = parsed(
        Op::LibraryCollections,
        r#"{"library_id":"1","groups":[],"collections":[{"id":"c2","title":"B","item_count":1},{"id":"c1","title":"A"}]}"#,
    );
    let flat: Vec<_> = collections(&flat.raw_items)
        .iter()
        .map(|collection| (collection.collection_id().to_owned(), collection.item_count))
        .collect();
    assert_eq!(flat, [("c2".to_owned(), Some(1)), ("c1".to_owned(), None)]);

    // Only collections that hold the title.
    let holders = parsed(
        Op::ItemCollections,
        r#"{"groups":[],"items":[{"id":"u1","name":"Rainy days","description":"Cosy.","poster_url":"","item_count":3,"contains":true},{"id":"u2","name":"Not this one","poster_url":"","item_count":1,"contains":false},{"id":"u3","name":"Shared list","poster_url":"","item_count":1}]}"#,
    );
    let holders = collections(&holders.raw_items);
    assert_eq!(holders.len(), 1);
    assert_eq!(holders[0].collection_kind, CollectionKind::User);
    assert_eq!(holders[0].overview, "Cosy.");

    // Collection pages keep only movie and series cards and their cursor.
    let page = parsed(
        Op::CollectionItems,
        r#"{"items":[{"content_id":"m1","type":"movie","title":"Alien"},{"content_id":"e1","type":"episode","title":"Pilot"},{"content_id":"s1","type":"series","title":"Show"}],"total":3,"page":{"has_more":true,"next_cursor":"n2"}}"#,
    );
    assert_eq!(content_ids(&page.raw_items), ["m1", "s1"]);
    assert!(page.has_more);
    assert_eq!(page.next_cursor, "n2");
}

// siloPersonRequestsAndMapping, and the mapping of personReadsMapCanonicalPeopleAndTitles
#[test]
fn person_requests_and_mapping() {
    let person = Query {
        item_id: "7/a".into(),
        ..Query::default()
    };
    assert_eq!(
        request(Op::Person, &person).relative_endpoint,
        "/api/v2/catalog/people/7%2Fa"
    );
    refused(Op::Person, &Query::default());

    let mut titles = Query {
        item_id: "7".into(),
        limit: 60,
        ..Query::default()
    };
    assert_eq!(
        request(Op::PersonItems, &titles).relative_endpoint,
        with_widths("/api/v2/catalog?source=person&person_id=7&type=video&sort=-year&limit=60")
    );
    titles.cursor = "c2".into();
    assert_eq!(
        parameter(&request(Op::PersonItems, &titles), "cursor").as_deref(),
        Some("c2")
    );

    // People search declares no artwork widths.
    let search = |term: &str| Query {
        search_term: term.into(),
        limit: 20,
        ..Query::default()
    };
    for (term, encoded) in [(" al pacino ", "al%20pacino"), ("A+B", "A%2BB")] {
        assert_eq!(
            request(Op::PersonSearch, &search(term)).relative_endpoint,
            format!("/api/v2/catalog/people?q={encoded}&limit=20&media_scope=video")
        );
    }
    refused(Op::PersonSearch, &search(""));

    let detail = parsed(
        Op::Person,
        r#"{"id":"7","name":"Al Pacino","bio":"Actor.","birth_date":"1940-04-25","death_date":"2099-01-02","birthplace":"New York City","photo_url":"https://cdn.example.test/people/7/500.jpg?X-Amz-Signature=secret","photo_thumbhash":"hash","imdb_id":"nm0000199","tmdb_id":"1158"}"#,
    );
    // A numeric ID is not the contract's string ID, and a person without a name cannot be shown.
    assert!(parse(Op::Person, r#"{"id":7,"name":"Al Pacino"}"#).is_none());
    assert!(parse(Op::Person, r#"{"id":"7"}"#).is_none());

    let adapter = SiloProviderAdapter::new();
    let person = adapter
        .map_person(&Value::Object(detail.raw_item), "connection-1")
        .unwrap();
    assert_eq!(person.media.item_id, "7");
    assert_eq!(person.media.connection_id, "connection-1");
    assert_eq!(person.name, "Al Pacino");
    assert_eq!(person.overview, "Actor.");
    assert_eq!(person.birth_date, "1940-04-25");
    assert_eq!(person.death_date, "2099-01-02");
    assert_eq!(person.birthplace, "New York City");
    assert_eq!(person.provider_ids["Tmdb"], "1158");
    let photo = person.artwork.as_ref().unwrap();
    assert_eq!(photo.kind, ArtworkKind::Person);
    assert_eq!(photo.owner_kind, ArtworkOwnerKind::Person);
    assert_eq!(photo.tag.len(), 16);
    // The signed URL is a transient source, never part of the projection.
    let json = serde_json::to_string(&person).unwrap();
    assert!(!json.contains("X-Amz-Signature"));
    assert!(!json.contains("\"bio\""));

    let found = parsed(
        Op::PersonSearch,
        r#"{"items":[{"id":"7","name":"Al Pacino"},{"id":"8","name":""}]}"#,
    );
    let people = adapter.map_people(&found.raw_items, "connection-1");
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].name, "Al Pacino");

    let page = parsed(
        Op::PersonItems,
        r#"{"items":[{"content_id":"m1","type":"movie","title":"Heat"}],"total":2,"page":{"has_more":true,"next_cursor":"c2"}}"#,
    );
    assert_eq!(content_ids(&page.raw_items), ["m1"]);
    assert!(page.has_more);
    assert_eq!(page.next_cursor, "c2");
}

// siloNumericSeasonRoutesAndEnvelopeOperation
#[test]
fn numeric_season_routes_and_envelope() {
    let mut query = Query {
        series_id: "series/one".into(),
        parent_id: "0".into(),
        ..Query::default()
    };
    let season = "/api/v2/catalog/series/series%2Fone/seasons/0";
    assert_eq!(
        request(Op::Items, &query).relative_endpoint,
        with_widths(season)
    );
    let answer = parsed(
        Op::Items,
        r#"{"season":{"content_id":"series/one-S00","season_number":0,"title":"Specials"}}"#,
    );
    assert_eq!(answer.raw_item["content_id"], "series/one-S00");
    assert_eq!(answer.envelope, "season");

    query.include_item_types = vec!["Episode".into()];
    assert_eq!(
        request(Op::Items, &query).relative_endpoint,
        with_widths(&format!("{season}/episodes"))
    );
    query.include_item_types = vec!["Movie".into()];
    refused(Op::Items, &query);
}

// siloLibrarySectionsKeepTitleRowsInOrder
#[test]
fn library_sections_keep_title_rows_in_order() {
    assert!(SiloProviderAdapter::new().supports_capability(ProviderCapability::LibrarySections));
    let sections = |limit| Query {
        parent_id: "lib 1".into(),
        limit,
        ..Query::default()
    };
    let read = request(Op::LibrarySections, &sections(0));
    assert_eq!(read.method, HttpMethod::Get);
    assert_eq!(read.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        read.relative_endpoint,
        with_widths("/api/v2/library/lib%201/sections")
    );
    for (limit, sent) in [(20, 20), (500, 100)] {
        assert_eq!(
            request(Op::LibrarySections, &sections(limit)).relative_endpoint,
            with_widths(&format!(
                "/api/v2/library/lib%201/sections?item_limit={sent}"
            ))
        );
    }
    refused(Op::LibrarySections, &Query::default());

    // Rows keep the server's order and only movie and series cards, once each; rows left empty
    // and repeated sections go. Each carries how many wire items it sent.
    let card = |id: &str, kind: &str| json!({"content_id": id, "type": kind, "title": id});
    let rows = parsed(
        Op::LibrarySections,
        &json!({"sections": [
            {"id": "genre-scifi", "section_type": "genre", "title": "Sci-Fi", "featured": true,
             "item_limit": 20, "total_count": 2,
             "items": [card("m1", "movie"), card("m1", "movie"), card("s1", "series")]},
            {"id": "music", "section_type": "recently_added", "title": "Albums",
             "item_limit": 20, "total_count": 1, "items": [card("a1", "album")]},
            {"id": "recent", "section_type": "recently_added", "title": "Recently Added",
             "item_limit": 20, "total_count": 120, "items": [card("e1", "episode"), card("m2", "movie")]},
            {"id": "genre-scifi", "section_type": "genre", "title": "Again",
             "item_limit": 20, "total_count": 1, "items": [card("m3", "movie")]},
            {"id": "capped", "section_type": "collection", "title": "Capped", "item_limit": 1,
             "total_count": 1, "has_more": true, "items": [card("m4", "movie")]},
        ]})
        .to_string(),
    )
    .raw_items;
    let [scifi, recent, capped] = &rows[..] else {
        panic!("three rows")
    };
    assert_eq!(scifi["id"], "genre-scifi");
    assert_eq!(scifi["title"], "Sci-Fi");
    assert_eq!(scifi["featured"], true);
    assert_eq!(
        content_ids(scifi["items"].as_array().unwrap()),
        ["m1", "s1"]
    );
    assert_eq!(scifi["item_count"], 3);
    assert_ne!(scifi["has_more"], true);
    assert_eq!(content_ids(recent["items"].as_array().unwrap()), ["m2"]);
    // `total_count` past the cards sent is no claim of more by itself.
    assert_eq!(recent["total_count"], 120);
    assert_eq!(recent["item_count"], 2);
    assert_ne!(recent["has_more"], true);
    assert_eq!(capped["has_more"], true);
    assert!(parse(Op::LibrarySections, r#"{"rows":[]}"#).is_none());

    // librarySectionsShareTheHomeRowCap: only the sent limit cuts a row.
    assert!(library_row_has_more(recent, 2));
    assert!(!library_row_has_more(recent, 20));
    assert!(!library_row_has_more(recent, 0));
    assert!(library_row_has_more(capped, 1));
    assert!(!library_row_has_more(capped, 0));

    // A row's every card.
    let mut row = Query {
        item_id: "genre/scifi".into(),
        ..sections(0)
    };
    assert_eq!(
        request(Op::LibrarySectionItems, &row).relative_endpoint,
        with_widths("/api/v2/library/lib%201/sections/genre%2Fscifi/items")
    );
    row.item_id.clear();
    refused(Op::LibrarySectionItems, &row);
    let section = parsed(
        Op::LibrarySectionItems,
        r#"{"id":"recent","section_type":"recently_added","title":"Recently Added","item_limit":100,"total_count":3,"items":[{"content_id":"m2","type":"movie"},{"content_id":"e1","type":"episode"},{"content_id":"s2","type":"series"}]}"#,
    );
    assert_eq!(content_ids(&section.raw_items), ["m2", "s2"]);
    assert_eq!(section.total, 2);
}

// siloLetterIndexUsesTheLibraryQuery, and the capability half of siloPersonRequestsAndMapping
#[test]
fn letter_index_uses_the_library_query() {
    assert_eq!(
        request(Op::CatalogSearchCapabilities, &Query::default()).relative_endpoint,
        "/api/v2/catalog/search/capabilities"
    );
    // One document answers both features it gates.
    for (rest, people_media_scope, letter_index) in [
        (
            r#""state":"available","allowed":true,"people_media_scope":true,"letter_index":true"#,
            true,
            true,
        ),
        (
            r#""state":"available","allowed":true,"letter_index":true"#,
            false,
            true,
        ),
        (r#""state":"available","allowed":true"#, false, false),
        (
            r#""state":"available","allowed":false,"letter_index":true"#,
            false,
            false,
        ),
        (
            r#""state":"disabled","allowed":true,"letter_index":true"#,
            false,
            false,
        ),
    ] {
        assert_eq!(
            metadata(
                Op::CatalogSearchCapabilities,
                &format!(r#"{{"revision":"r",{rest}}}"#)
            ),
            CatalogMetadata::SearchCapabilities {
                people_media_scope,
                letter_index
            },
            "{rest}"
        );
    }
    for wire in ["{}", r#"{"revision":"r"}"#] {
        assert!(parse(Op::CatalogSearchCapabilities, wire).is_none());
    }
    // Silo answers the index itself: no count read.
    refused(Op::LibraryLetterCount, &Query::default());

    // The same scope and rule groups as the grid's query, in title order.
    let mut query = Query {
        parent_id: "7".into(),
        include_item_types: vec!["Movie".into()],
        recursive: true,
        genres: vec!["Drama".into()],
        favorite: ProviderCatalogTriState::Yes,
        sort_by: LibrarySort::Title,
        sort_order: SortOrder::Descending,
        start_index: 300,
        limit: 100,
        ..Query::default()
    };
    let letters = request(Op::LibraryLetters, &query);
    assert_eq!(letters.method, HttpMethod::Post);
    assert_eq!(letters.retry_safety, RetrySafety::Idempotent);
    assert_eq!(letters.relative_endpoint, "/api/v2/catalog/letters");
    assert_eq!(
        letters.extra_headers.get("Content-Type"),
        Some("application/json")
    );
    assert_eq!(
        body(&letters),
        json!({
            "library_id": "7", "match": "all", "order": "desc",
            "groups": body(&request(Op::Items, &query))["groups"],
        })
    );
    query.sort_order = SortOrder::Ascending;
    assert!(
        body(&request(Op::LibraryLetters, &query))
            .get("order")
            .is_none()
    );

    // Other sorts and searches have no index.
    refused(
        Op::LibraryLetters,
        &Query {
            sort_by: LibrarySort::DateAdded,
            ..query.clone()
        },
    );
    refused(
        Op::LibraryLetters,
        &Query {
            search_term: "star".into(),
            ..query
        },
    );

    // Malformed letters and out-of-order runs are dropped.
    let answer = parsed(
        Op::LibraryLetters,
        r##"{"total":40,"letters":[{"letter":"#","count":4,"position":0},{"letter":"A","count":0,"position":4},{"letter":"","count":3,"position":4},{"letter":"B","count":36,"position":4}],"runs":[{"letter":"#","position":0},{"letter":"B","position":4},{"letter":"X","position":2}]}"##,
    );
    assert_eq!(answer.total, 40);
    let CatalogMetadata::Letters(index) = answer.metadata else {
        panic!("letters")
    };
    assert_eq!(index.letters.len(), 2);
    assert_eq!(index.position_of("B"), Some(4));
    assert_eq!(index.runs.len(), 2);
    assert_eq!(index.letter_at(20), Some("B"));
    assert!(parse(Op::LibraryLetters, r#"{"total":1}"#).is_none());
}

// siloThemeMetadataCapabilitiesAndGrants
#[test]
fn theme_metadata_capabilities_and_grants() {
    let query = Query {
        item_id: "series/one".into(),
        theme_id: "theme/one".into(),
        ..Query::default()
    };
    assert_eq!(
        request(Op::ThemeSongs, &query).relative_endpoint,
        "/api/v2/catalog/items/series%2Fone"
    );
    let themes = parsed(
        Op::ThemeSongs,
        r#"{"themes":{"owner_id":"series/one","items":[{"id":"theme-1","title":"Theme","container":"mp3","duration_seconds":29}]},"future_field":true}"#,
    );
    assert_eq!(
        themes.metadata,
        CatalogMetadata::ThemeSongs {
            owner_id: "series/one".into()
        }
    );
    assert_eq!(themes.raw_items.len(), 1);

    let grant = request(Op::ThemeSongPlayback, &query);
    assert_eq!(grant.method, HttpMethod::Post);
    assert_eq!(grant.retry_safety, RetrySafety::Never);
    assert_eq!(
        grant.relative_endpoint,
        "/api/v2/catalog/items/series%2Fone/themes/theme%2Fone/playback"
    );
    assert!(
        !body(&grant)["accepted_formats"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let headers: Headers = [("ETag", "opaque-validator")].into_iter().collect();
    let capability = SiloCatalogProvider::new()
        .parse_response(
            Op::ThemeSongsCapability,
            br#"{"state":"available","allowed":true,"delivery":"routed","future_field":true}"#,
            &headers,
        )
        .unwrap();
    assert_eq!(capability.metadata, CatalogMetadata::Allowed(true));
    assert_eq!(capability.snapshot.etag, "opaque-validator");
    assert_eq!(
        metadata(
            Op::ThemeSongsCapability,
            r#"{"state":"future_state","allowed":true,"delivery":"routed"}"#
        ),
        CatalogMetadata::Allowed(false)
    );

    let now: Timestamp = "2026-11-01T12:00:00Z".parse().unwrap();
    let provider = SiloCatalogProvider::with_clock(Arc::new(move || now));
    let grant = |delivery: &str, expires_at: &str| {
        let wire = json!({
            "url": "/audio?token=secret%2Bvalue", "delivery": delivery,
            "expires_at": expires_at, "content_type": "audio/mp4",
        });
        provider
            .parse_response(
                Op::ThemeSongPlayback,
                wire.to_string().as_bytes(),
                &Headers::default(),
            )
            .ok()
    };
    let granted = grant("converted", "2026-11-01T12:01:00.000Z").unwrap();
    // The signed URL is a secret.
    assert!(!format!("{granted:?}").contains("secret%2Bvalue"));
    let CatalogMetadata::ThemeSongPlayback { url, .. } = granted.metadata else {
        panic!("a grant")
    };
    assert_eq!(url.expose(), "/audio?token=secret%2Bvalue");
    assert!(grant("future_delivery", "2026-11-01T12:01:00.000Z").is_none());
    assert!(grant("original", "2026-11-01T11:59:59.000Z").is_none());

    // Relative grants start at the server's origin; no other scheme plays.
    let server = "https://silo.test/base/".parse().unwrap();
    let playable = |grant| theme_song_url(&server, grant).map(String::from);
    assert_eq!(
        playable("/audio?token=secret%2Bvalue").as_deref(),
        Some("https://silo.test/audio?token=secret%2Bvalue")
    );
    assert_eq!(
        playable("https://cdn.test/a.mp3?sig=1").as_deref(),
        Some("https://cdn.test/a.mp3?sig=1")
    );
    assert_eq!(playable("file:///etc/passwd"), None);
}

// siloShuffleRequestsFollowTheContract
#[test]
fn shuffle_requests_follow_the_contract() {
    let adapter = SiloProviderAdapter::new();
    assert!(adapter.supports_capability(ProviderCapability::ServerShuffle));
    assert!(!adapter.supports_capability(ProviderCapability::LocalShuffle));

    let capability = request(Op::ShuffleCapability, &Query::default());
    assert_eq!(capability.method, HttpMethod::Get);
    assert_eq!(capability.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        capability.relative_endpoint,
        "/api/v2/shuffles/capabilities"
    );
    // Only available and allowed documents allow it; unknown kinds are dropped.
    assert_eq!(
        metadata(
            Op::ShuffleCapability,
            r#"{"state":"available","allowed":true,"revision":"r1","scope_kinds":["library","series","season","library_collection","user_collection","playlist"]}"#
        ),
        CatalogMetadata::ShuffleCapability {
            allowed: true,
            scope_kinds: vec![
                ShuffleScopeKind::Library,
                ShuffleScopeKind::Series,
                ShuffleScopeKind::Season,
                ShuffleScopeKind::Collection(CollectionKind::Library),
                ShuffleScopeKind::Collection(CollectionKind::User),
            ],
        }
    );
    assert_eq!(
        metadata(
            Op::ShuffleCapability,
            r#"{"state":"not_configured","allowed":true,"revision":"r1","scope_kinds":[]}"#
        ),
        CatalogMetadata::ShuffleCapability {
            allowed: false,
            scope_kinds: Vec::new()
        }
    );
    assert!(parse(Op::ShuffleCapability, r#"{"state":"available"}"#).is_none());

    // Starting one is never replayed.
    let start = |scope, id: &str| Query {
        shuffle_scope: Some(scope),
        parent_id: id.into(),
        ..Query::default()
    };
    for (scope, wire_kind) in [
        (ShuffleScopeKind::Series, "series"),
        (ShuffleScopeKind::Library, "library"),
        (ShuffleScopeKind::Season, "season"),
        (
            ShuffleScopeKind::Collection(CollectionKind::Library),
            "library_collection",
        ),
        (
            ShuffleScopeKind::Collection(CollectionKind::User),
            "user_collection",
        ),
    ] {
        let create = request(Op::CreateShuffle, &start(scope, "scope-1"));
        assert_eq!(create.method, HttpMethod::Post);
        assert_eq!(create.retry_safety, RetrySafety::Never);
        assert_eq!(create.relative_endpoint, with_widths("/api/v2/shuffles"));
        assert_eq!(
            body(&create),
            json!({"scope": {"kind": wire_kind, "id": "scope-1"}})
        );
    }
    // Jellyfin box sets and an empty scope have no Silo shuffle.
    refused(
        Op::CreateShuffle,
        &start(ShuffleScopeKind::Collection(CollectionKind::BoxSet), "c1"),
    );
    refused(Op::CreateShuffle, &start(ShuffleScopeKind::Series, ""));
    refused(Op::ShuffleItems, &start(ShuffleScopeKind::Series, ""));

    // Reading, advancing, skipping and stopping one shuffle.
    let query = Query {
        shuffle_id: "2c4f/9".into(),
        shuffle_content_id: "episode:s1e2".into(),
        ..Query::default()
    };
    let read = request(Op::GetShuffle, &query);
    assert_eq!(read.method, HttpMethod::Get);
    assert_eq!(
        read.relative_endpoint,
        with_widths("/api/v2/shuffles/2c4f%2F9")
    );
    for (operation, route, key) in [
        (Op::AdvanceShuffle, "advance", "from_content_id"),
        (Op::SkipShuffleItem, "skip", "next_content_id"),
    ] {
        let step = request(operation, &query);
        assert_eq!(step.method, HttpMethod::Post);
        assert_eq!(step.retry_safety, RetrySafety::Idempotent);
        assert_eq!(
            step.relative_endpoint,
            with_widths(&format!("/api/v2/shuffles/2c4f%2F9/{route}"))
        );
        assert_eq!(body(&step), json!({key: "episode:s1e2"}));
        refused(
            operation,
            &Query {
                shuffle_content_id: String::new(),
                ..query.clone()
            },
        );
    }
    let stop = request(Op::DeleteShuffle, &query);
    assert_eq!(stop.method, HttpMethod::Delete);
    assert_eq!(stop.retry_safety, RetrySafety::Idempotent);
    assert_eq!(stop.relative_endpoint, "/api/v2/shuffles/2c4f%2F9");
    parsed(Op::DeleteShuffle, "");
    let unnamed = Query {
        shuffle_id: String::new(),
        ..query
    };
    refused(Op::GetShuffle, &unnamed);
    refused(Op::DeleteShuffle, &unnamed);

    // A shuffle names what plays now and next, both movie or episode cards.
    let wire = json!({
        "id": "7d1f",
        "scope": {"kind": "series", "id": "s1", "title": "Dark"},
        "current": {"content_id": "episode:s1e2", "type": "episode", "title": "Lies",
                    "series_id": "s1", "season_number": 1, "episode_number": 2},
        "next": {"content_id": "episode:s2e5", "type": "episode", "title": "Truths",
                 "series_id": "s1", "season_number": 2, "episode_number": 5},
    })
    .to_string();
    for operation in [
        Op::CreateShuffle,
        Op::GetShuffle,
        Op::AdvanceShuffle,
        Op::SkipShuffleItem,
    ] {
        assert_eq!(parsed(operation, &wire).raw_item["id"], "7d1f");
    }
    let shuffle = map_shuffle(&parsed(Op::CreateShuffle, &wire).raw_item, "connection-1");
    assert_eq!(shuffle.shuffle_id, "7d1f");
    assert_eq!(shuffle.scope_title, "Dark");
    assert_eq!(shuffle.current.item_id(), "episode:s1e2");
    assert_eq!(shuffle.current.connection_id(), "connection-1");
    assert_eq!(shuffle.current.media_type, MediaType::Episode);
    assert_eq!(shuffle.current.series_id, "s1");
    assert_eq!(shuffle.current.parent_index_number, Some(1));
    // Cards carry no season ID; the shuffle session looks it up.
    assert_eq!(shuffle.current.season_id, "");
    assert_eq!(shuffle.next.item_id(), "episode:s2e5");
    for wire in [
        r#"{"id":"7d1f","current":{"content_id":"s1","type":"series"},"next":{"content_id":"m1","type":"movie"}}"#,
        r#"{"current":{},"next":{}}"#,
    ] {
        assert!(parse(Op::GetShuffle, wire).is_none());
    }
}

// jellyfinNextUpOptionsAndResumeList, jellyfinMovieRecommendationsRequestAndParse,
// jellyfinRecommendationLibraryAndServerReads: what Silo does not do
#[test]
fn jellyfin_only_reads_are_refused() {
    let adapter = SiloProviderAdapter::new();
    for capability in [
        ProviderCapability::NextUpOptions,
        ProviderCapability::ResumeItems,
        ProviderCapability::MovieRecommendations,
    ] {
        assert!(!adapter.supports_capability(capability), "{capability:?}");
    }
    let query = Query {
        parent_id: "library-1".into(),
        item_ids: vec!["movie-1".into()],
        limit: 10,
        ..Query::default()
    };
    for operation in [
        Op::ResumeItems,
        Op::MovieRecommendations,
        Op::LibraryMembership,
        Op::ServerInfo,
    ] {
        refused(operation, &query);
    }
}

// The time zone retry of `LibraryService::readAiringCalendar`
#[test]
fn an_unknown_time_zone_falls_back_to_its_offset() {
    let at =
        |zone: &str| offset_time_zone_id(&format!("2026-11-05T12:00[{zone}]").parse().unwrap());
    // Etc names invert the sign.
    assert_eq!(at("America/New_York").as_deref(), Some("Etc/GMT+5"));
    assert_eq!(at("Europe/Berlin").as_deref(), Some("Etc/GMT-1"));
    assert_eq!(at("UTC").as_deref(), Some("Etc/UTC"));
    assert_eq!(at("Pacific/Kiritimati").as_deref(), Some("Etc/GMT-14"));
    assert_eq!(at("Asia/Kolkata"), None);

    let error = |status, location: &str| NetworkError {
        http_status: Some(status),
        response_body: json!({"title": "Unprocessable", "errors": [{"location": location}]})
            .to_string()
            .into_bytes(),
        ..NetworkError::default()
    };
    assert!(rejects_time_zone(&error(422, "query.timezone")));
    assert!(rejects_time_zone(&error(400, "query.timezone")));
    assert!(!rejects_time_zone(&error(422, "query.start")));
    assert!(!rejects_time_zone(&error(500, "query.timezone")));
}
