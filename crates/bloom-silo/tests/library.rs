//! Ports of the collection, people, library row, letter index, theme song and shuffle cases of
//! `tests/ProviderCatalogTest.cpp`.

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
    CatalogMetadata, CatalogPage, CatalogProvider, ProviderAdapter, ProviderCapability,
    ProviderCatalogRetrySafety as RetrySafety, ProviderCatalogTriState, ProviderCollectionScope,
};
use bloom_models::shuffle::ShuffleScopeKind;
use bloom_silo::{SiloCatalogProvider, SiloProviderAdapter};
use common::{
    Op, Query, body, content_ids, items, metadata, parameter, parse, parsed, refused, request,
    with_widths,
};
use jiff::Timestamp;
use serde_json::{Value, json};

fn collections(raw_items: &[Value]) -> Vec<bloom_models::collection::MediaCollection> {
    SiloProviderAdapter::new().map_collections(raw_items, "connection-1")
}

fn collections_of(scope: ProviderCollectionScope) -> Op {
    Op::LibraryCollections {
        scope,
        start_index: 0,
        limit: 0,
    }
}

fn holders_of(item_id: &str) -> Op {
    Op::ItemCollections {
        item_id: item_id.into(),
        limit: 0,
    }
}

fn page(cursor: &str, limit: i32) -> CatalogPage {
    CatalogPage {
        cursor: cursor.into(),
        limit,
        ..CatalogPage::default()
    }
}

// siloCollectionRequestsAndMapping: the requests
#[test]
fn collection_requests() {
    use ProviderCollectionScope as Scope;
    assert!(SiloProviderAdapter::new().supports_capability(ProviderCapability::Collections));

    // The library tab declares no artwork widths.
    let read = request(&collections_of(Scope::Library("lib/1".into())));
    assert_eq!(read.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        read.relative_endpoint,
        "/api/v2/library/lib%2F1/collections"
    );
    // The server scopes the tab to the library; it has no other scope.
    for scope in [Scope::Library(String::new()), Scope::Server] {
        refused(&collections_of(scope));
    }

    // A collection's titles page through the catalog, by its kind's source.
    let titles = |kind, sort_by, cursor: &str| Op::CollectionItems {
        collection_id: "c1".into(),
        kind,
        sort_by,
        page: page(cursor, 100),
    };
    assert_eq!(
        request(&titles(
            CollectionKind::Library,
            LibrarySort::LibraryOrder,
            ""
        ))
        .relative_endpoint,
        with_widths(
            "/api/v2/catalog?source=library_collection&collection_id=c1&type=video&limit=100"
        )
    );
    let user = |sort_by| titles(CollectionKind::User, sort_by, "next 2");
    let by_date = request(&user(LibrarySort::ReleaseDate));
    assert_eq!(
        parameter(&by_date, "source").as_deref(),
        Some("user_collection")
    );
    assert_eq!(parameter(&by_date, "sort").as_deref(), Some("release_date"));
    assert_eq!(parameter(&by_date, "cursor").as_deref(), Some("next 2"));
    assert_eq!(
        parameter(&request(&user(LibrarySort::Title)), "sort").as_deref(),
        Some("title")
    );
    refused(&user(LibrarySort::Random));
    refused(&titles(
        CollectionKind::BoxSet,
        LibrarySort::LibraryOrder,
        "",
    ));

    // "Part of": the profile's own collections, marked by `contains_item`.
    assert_eq!(
        request(&holders_of("m 1")).relative_endpoint,
        "/api/v2/collections?contains_item=m%201"
    );
    refused(&holders_of(""));
}

// siloCollectionRequestsAndMapping: the answers
#[test]
fn collections_map_in_display_order() {
    let library = collections_of(ProviderCollectionScope::Library("1".into()));
    // Groups by `sort_order` with the ungrouped block among them, then curated collections no
    // group listed. Group cards take the curated description; personal ones are the user's.
    let tab = parsed(
        &library,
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
    assert_eq!(poster.source_url(), Some("https://s/p1-card.webp?sig=2"));
    let backdrop = franchise.artwork.backdrop.as_ref().unwrap();
    assert_eq!(backdrop.kind, ArtworkKind::Backdrop);
    assert_eq!(backdrop.owner_kind, ArtworkOwnerKind::Collection);
    assert_eq!(backdrop.item_id, "c1");
    assert_eq!(mapped[1].artwork.primary, None);
    assert!(parse(&library, r#"{"groups":[]}"#).is_none());

    // Without groups the curated list keeps its order. A record without a count keeps it unknown.
    let flat = parsed(
        &library,
        r#"{"library_id":"1","groups":[],"collections":[{"id":"c2","title":"B","item_count":1},{"id":"c1","title":"A"}]}"#,
    );
    let flat: Vec<_> = collections(&flat.raw_items)
        .iter()
        .map(|collection| (collection.collection_id().to_owned(), collection.item_count))
        .collect();
    assert_eq!(flat, [("c2".to_owned(), Some(1)), ("c1".to_owned(), None)]);

    // Only collections that hold the title.
    let holders = parsed(
        &holders_of("m1"),
        r#"{"groups":[],"items":[{"id":"u1","name":"Rainy days","description":"Cosy.","poster_url":"","item_count":3,"contains":true},{"id":"u2","name":"Not this one","poster_url":"","item_count":1,"contains":false},{"id":"u3","name":"Shared list","poster_url":"","item_count":1}]}"#,
    );
    let holders = collections(&holders.raw_items);
    assert_eq!(holders.len(), 1);
    assert_eq!(holders[0].collection_kind, CollectionKind::User);
    assert_eq!(holders[0].overview, "Cosy.");

    // Collection pages keep only movie and series cards and their cursor.
    let answer = parsed(
        &Op::CollectionItems {
            collection_id: "c1".into(),
            kind: CollectionKind::Library,
            sort_by: LibrarySort::LibraryOrder,
            page: page("", 0),
        },
        r#"{"items":[{"content_id":"m1","type":"movie","title":"Alien"},{"content_id":"e1","type":"episode","title":"Pilot"},{"content_id":"s1","type":"series","title":"Show"}],"total":3,"page":{"has_more":true,"next_cursor":"n2"}}"#,
    );
    assert_eq!(content_ids(&answer.raw_items), ["m1", "s1"]);
    assert!(answer.has_more);
    assert_eq!(answer.next_cursor, "n2");
}

// siloPersonRequestsAndMapping, and the mapping of personReadsMapCanonicalPeopleAndTitles
#[test]
fn person_requests_and_mapping() {
    let person = |person_id: &str| Op::Person {
        person_id: person_id.into(),
    };
    assert_eq!(
        request(&person("7/a")).relative_endpoint,
        "/api/v2/catalog/people/7%2Fa"
    );
    refused(&person(""));

    let titles = |cursor: &str| Op::PersonItems {
        person_id: "7".into(),
        page: page(cursor, 60),
    };
    assert_eq!(
        request(&titles("")).relative_endpoint,
        with_widths("/api/v2/catalog?source=person&person_id=7&type=video&sort=-year&limit=60")
    );
    assert_eq!(
        parameter(&request(&titles("c2")), "cursor").as_deref(),
        Some("c2")
    );

    // People search declares no artwork widths.
    let search = |term: &str| Op::PersonSearch {
        term: term.into(),
        limit: 20,
    };
    for (term, encoded) in [(" al pacino ", "al%20pacino"), ("A+B", "A%2BB")] {
        assert_eq!(
            request(&search(term)).relative_endpoint,
            format!("/api/v2/catalog/people?q={encoded}&limit=20&media_scope=video")
        );
    }
    refused(&search(""));

    let detail = parsed(
        &person("7"),
        r#"{"id":"7","name":"Al Pacino","bio":"Actor.","birth_date":"1940-04-25","death_date":"2099-01-02","birthplace":"New York City","photo_url":"https://cdn.example.test/people/7/500.jpg?X-Amz-Signature=secret","photo_thumbhash":"hash","imdb_id":"nm0000199","tmdb_id":"1158"}"#,
    );
    // A numeric ID is not the contract's string ID, and a person without a name cannot be shown.
    assert!(parse(&person("7"), r#"{"id":7,"name":"Al Pacino"}"#).is_none());
    assert!(parse(&person("7"), r#"{"id":"7"}"#).is_none());

    let adapter = SiloProviderAdapter::new();
    let mapped = adapter
        .map_person(&Value::Object(detail.raw_item), "connection-1")
        .unwrap();
    assert_eq!(mapped.media.item_id, "7");
    assert_eq!(mapped.media.connection_id, "connection-1");
    assert_eq!(mapped.name, "Al Pacino");
    assert_eq!(mapped.overview, "Actor.");
    assert_eq!(mapped.birth_date, "1940-04-25");
    assert_eq!(mapped.death_date, "2099-01-02");
    assert_eq!(mapped.birthplace, "New York City");
    assert_eq!(mapped.provider_ids["Tmdb"], "1158");
    let photo = mapped.artwork.as_ref().unwrap();
    assert_eq!(photo.kind, ArtworkKind::Person);
    assert_eq!(photo.owner_kind, ArtworkOwnerKind::Person);
    assert_eq!(photo.tag.len(), 16);
    // The signed URL is a transient source, never part of the projection.
    let json = serde_json::to_string(&mapped).unwrap();
    assert!(!json.contains("X-Amz-Signature"));
    assert!(!json.contains("\"bio\""));

    let found = parsed(
        &search("al"),
        r#"{"items":[{"id":"7","name":"Al Pacino"},{"id":"8","name":""}]}"#,
    );
    let people = adapter.map_people(&found.raw_items, "connection-1");
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].name, "Al Pacino");

    let answer = parsed(
        &titles(""),
        r#"{"items":[{"content_id":"m1","type":"movie","title":"Heat"}],"total":2,"page":{"has_more":true,"next_cursor":"c2"}}"#,
    );
    assert_eq!(content_ids(&answer.raw_items), ["m1"]);
    assert!(answer.has_more);
    assert_eq!(answer.next_cursor, "c2");
}

// siloLibrarySectionsKeepTitleRowsInOrder
#[test]
fn library_sections_keep_title_rows_in_order() {
    assert!(SiloProviderAdapter::new().supports_capability(ProviderCapability::LibrarySections));
    let sections = |library_id: &str, card_limit| Op::LibrarySections {
        library_id: library_id.into(),
        card_limit,
    };
    let read = request(&sections("lib 1", None));
    assert_eq!(read.method, HttpMethod::Get);
    assert_eq!(read.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        read.relative_endpoint,
        with_widths("/api/v2/library/lib%201/sections")
    );
    for (limit, sent) in [(20, 20), (500, 100)] {
        assert_eq!(
            request(&sections("lib 1", Some(limit))).relative_endpoint,
            with_widths(&format!(
                "/api/v2/library/lib%201/sections?item_limit={sent}"
            ))
        );
    }
    refused(&sections("", None));

    // Rows keep the server's order and only movie and series cards, once each; rows left empty
    // and repeated sections go.
    let card = |id: &str, kind: &str| json!({"content_id": id, "type": kind, "title": id});
    let wire = json!({"sections": [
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
    .to_string();
    let rows = |card_limit| match metadata(&sections("lib 1", card_limit), &wire) {
        CatalogMetadata::LibrarySections(rows) => rows,
        other => panic!("{other:?}"),
    };
    let uncapped = rows(None);
    let [scifi, recent, capped] = &uncapped[..] else {
        panic!("three rows")
    };
    assert_eq!(scifi.id, "genre-scifi");
    assert_eq!(scifi.title, "Sci-Fi");
    assert_eq!(scifi.section_type, "genre");
    assert!(scifi.featured);
    assert_eq!(content_ids(&scifi.items), ["m1", "s1"]);
    assert_eq!(content_ids(&recent.items), ["m2"]);
    assert_eq!(recent.total_count, 120);
    assert_eq!(capped.id, "capped");
    assert!(parse(&sections("lib 1", None), r#"{"rows":[]}"#).is_none());

    // librarySectionsShareTheHomeRowCap: only the limit asked for cuts a row, counted in wire
    // cards. `total_count` past the cards sent is no claim of more by itself.
    let cut = |card_limit| {
        rows(card_limit)
            .iter()
            .map(|row| row.has_more)
            .collect::<Vec<_>>()
    };
    assert_eq!(cut(None), [false, false, false]);
    assert_eq!(cut(Some(20)), [false, false, false]);
    assert_eq!(cut(Some(2)), [false, true, false]);
    assert_eq!(cut(Some(1)), [false, true, true]);

    // A row's every card.
    let row = |section_id: &str| Op::LibrarySectionItems {
        library_id: "lib 1".into(),
        section_id: section_id.into(),
    };
    assert_eq!(
        request(&row("genre/scifi")).relative_endpoint,
        with_widths("/api/v2/library/lib%201/sections/genre%2Fscifi/items")
    );
    refused(&row(""));
    let section = parsed(
        &row("recent"),
        r#"{"id":"recent","section_type":"recently_added","title":"Recently Added","item_limit":100,"total_count":3,"items":[{"content_id":"m2","type":"movie"},{"content_id":"e1","type":"episode"},{"content_id":"s2","type":"series"}]}"#,
    );
    assert_eq!(content_ids(&section.raw_items), ["m2", "s2"]);
    assert_eq!(section.total, 2);
}

// siloLetterIndexUsesTheLibraryQuery, and the capability half of siloPersonRequestsAndMapping
#[test]
fn letter_index_uses_the_library_query() {
    assert_eq!(
        request(&Op::CatalogSearchCapabilities).relative_endpoint,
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
                &Op::CatalogSearchCapabilities,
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
        assert!(parse(&Op::CatalogSearchCapabilities, wire).is_none());
    }
    // Silo answers the index itself: no count read.
    refused(&Op::LibraryLetterCount(Box::default()));
    let letters_of = |query: &Query| Op::LibraryLetters(Box::new(query.clone()));

    // The same scope and rule groups as the grid's query, in title order.
    let mut query = Query {
        library_id: "7".into(),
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
    let letters = request(&letters_of(&query));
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
            "groups": body(&request(&items(&query)))["groups"],
        })
    );
    query.sort_order = SortOrder::Ascending;
    assert!(body(&request(&letters_of(&query))).get("order").is_none());

    // Other sorts and searches have no index.
    refused(&letters_of(&Query {
        sort_by: LibrarySort::DateAdded,
        ..query.clone()
    }));
    refused(&letters_of(&Query {
        search_term: "star".into(),
        ..query.clone()
    }));

    // Malformed letters and out-of-order runs are dropped.
    let answer = parsed(
        &letters_of(&query),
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
    assert!(parse(&letters_of(&query), r#"{"total":1}"#).is_none());
}

// siloThemeMetadataCapabilitiesAndGrants
#[test]
fn theme_metadata_capabilities_and_grants() {
    let songs = Op::ThemeSongs {
        item_id: "series/one".into(),
    };
    assert_eq!(
        request(&songs).relative_endpoint,
        "/api/v2/catalog/items/series%2Fone"
    );
    let themes = parsed(
        &songs,
        r#"{"themes":{"owner_id":"series/one","items":[{"id":"theme-1","title":"Theme","container":"mp3","duration_seconds":29}]},"future_field":true}"#,
    );
    assert_eq!(
        themes.metadata,
        CatalogMetadata::ThemeSongs {
            owner_id: "series/one".into()
        }
    );
    assert_eq!(themes.raw_items.len(), 1);

    let playback = Op::ThemeSongPlayback {
        owner_id: "series/one".into(),
        theme_id: "theme/one".into(),
    };
    let grant = request(&playback);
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
            &Op::ThemeSongsCapability,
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
                playback.clone(),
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
    let playable = |grant| {
        let url = SiloProviderAdapter::new().theme_song_url("https://silo.test/base/", grant)?;
        Some(url.expose().to_owned())
    };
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

    let capability = request(&Op::ShuffleCapability);
    assert_eq!(capability.method, HttpMethod::Get);
    assert_eq!(capability.retry_safety, RetrySafety::Idempotent);
    assert_eq!(
        capability.relative_endpoint,
        "/api/v2/shuffles/capabilities"
    );
    // Only available and allowed documents allow it; unknown kinds are dropped.
    assert_eq!(
        metadata(
            &Op::ShuffleCapability,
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
            &Op::ShuffleCapability,
            r#"{"state":"not_configured","allowed":true,"revision":"r1","scope_kinds":[]}"#
        ),
        CatalogMetadata::ShuffleCapability {
            allowed: false,
            scope_kinds: Vec::new()
        }
    );
    assert!(parse(&Op::ShuffleCapability, r#"{"state":"available"}"#).is_none());

    // Starting one is never replayed.
    let start = |scope, id: &str| Op::CreateShuffle {
        scope,
        scope_id: id.into(),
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
        let create = request(&start(scope, "scope-1"));
        assert_eq!(create.method, HttpMethod::Post);
        assert_eq!(create.retry_safety, RetrySafety::Never);
        assert_eq!(create.relative_endpoint, with_widths("/api/v2/shuffles"));
        assert_eq!(
            body(&create),
            json!({"scope": {"kind": wire_kind, "id": "scope-1"}})
        );
    }
    // Jellyfin box sets and an empty scope have no Silo shuffle.
    refused(&start(
        ShuffleScopeKind::Collection(CollectionKind::BoxSet),
        "c1",
    ));
    refused(&start(ShuffleScopeKind::Series, ""));
    refused(&Op::ShuffleItems {
        scope: ShuffleScopeKind::Series,
        scope_id: "s1".into(),
        limit: 20,
    });

    // Reading, advancing, skipping and stopping one shuffle.
    let get = |shuffle_id: &str| Op::GetShuffle {
        shuffle_id: shuffle_id.into(),
    };
    let advance = |finished_id: &str| Op::AdvanceShuffle {
        shuffle_id: "2c4f/9".into(),
        finished_id: finished_id.into(),
    };
    let skip = |next_id: &str| Op::SkipShuffleItem {
        shuffle_id: "2c4f/9".into(),
        next_id: next_id.into(),
    };
    let delete = |shuffle_id: &str| Op::DeleteShuffle {
        shuffle_id: shuffle_id.into(),
    };
    let read = request(&get("2c4f/9"));
    assert_eq!(read.method, HttpMethod::Get);
    assert_eq!(
        read.relative_endpoint,
        with_widths("/api/v2/shuffles/2c4f%2F9")
    );
    for (operation, route, key) in [
        (advance("episode:s1e2"), "advance", "from_content_id"),
        (skip("episode:s1e2"), "skip", "next_content_id"),
    ] {
        let step = request(&operation);
        assert_eq!(step.method, HttpMethod::Post);
        assert_eq!(step.retry_safety, RetrySafety::Idempotent);
        assert_eq!(
            step.relative_endpoint,
            with_widths(&format!("/api/v2/shuffles/2c4f%2F9/{route}"))
        );
        assert_eq!(body(&step), json!({key: "episode:s1e2"}));
    }
    refused(&advance(""));
    refused(&skip(""));
    let stop = request(&delete("2c4f/9"));
    assert_eq!(stop.method, HttpMethod::Delete);
    assert_eq!(stop.retry_safety, RetrySafety::Idempotent);
    assert_eq!(stop.relative_endpoint, "/api/v2/shuffles/2c4f%2F9");
    parsed(&delete("2c4f/9"), "");
    refused(&get(""));
    refused(&delete(""));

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
    let started = start(ShuffleScopeKind::Series, "s1");
    for operation in [&started, &get("7d1f"), &advance("e1"), &skip("e1")] {
        assert_eq!(parsed(operation, &wire).raw_item["id"], "7d1f");
    }
    let answer = parsed(&started, &wire).raw_item;
    let shuffle = adapter.map_shuffle(&answer.into(), "connection-1").unwrap();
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
        assert!(parse(&get("7d1f"), wire).is_none());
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
    let library_id = "library-1".to_owned();
    for operation in [
        Op::ResumeItems { limit: 10 },
        Op::MovieRecommendations {
            library_id: library_id.clone(),
            rows: 4,
            cards_per_row: 10,
        },
        Op::LibraryMembership {
            library_id,
            item_ids: vec!["movie-1".into()],
        },
        Op::ServerInfo,
    ] {
        refused(&operation);
    }
}

// The time zone retry of `LibraryService::readAiringCalendar`
#[test]
fn an_unknown_time_zone_is_told_from_other_failures() {
    let adapter = SiloProviderAdapter::new();
    let error = |status, location: &str| NetworkError {
        http_status: Some(status),
        response_body: json!({"title": "Unprocessable", "errors": [{"location": location}]})
            .to_string()
            .into_bytes(),
        ..NetworkError::default()
    };
    assert!(adapter.rejects_time_zone(&error(422, "query.timezone")));
    assert!(adapter.rejects_time_zone(&error(400, "query.timezone")));
    assert!(!adapter.rejects_time_zone(&error(422, "query.start")));
    assert!(!adapter.rejects_time_zone(&error(500, "query.timezone")));
}
