use bloom_models::jiff::civil::date;
use bloom_models::provider::ProviderLibraryQueryCapabilities;
use bloom_models::*;
use serde_json::{Value, json};
use url::Url;

fn poster(id: &str) -> ArtworkRef {
    ArtworkRef::new("c1", id, ArtworkKind::Primary, "p")
        .with_source_url("https://img.test/p?sig=secret-token")
}

/// An item as the C++ mappers write it to the disk cache.
#[test]
fn reads_items_from_existing_caches() {
    let item: MediaItem = serde_json::from_value(json!({
        "media": { "connectionId": "c1", "itemId": "e1" },
        "connectionId": "c1", "itemId": "e1", "name": "Pilot", "mediaType": "Episode",
        "indexNumber": 1, "parentIndexNumber": -1, "communityRating": 8, "durationMs": 3600000,
        "watched": true, "positionMs": 5000, "userRating": 4,
        "userState": { "watched": false, "favorite": true, "positionMs": 1, "lastPlayedAt": "2026-10-20T08:00:00Z" },
        "primaryArtwork": { "connectionId": "c1", "itemId": "e1", "kind": "primary", "ownerKind": "mediaItem",
            "index": 0, "tag": "p", "requestedWidth": 0, "cacheKey": "artwork:x" },
        "primaryArtworkUrl": "https://img.test/p", "logoArtwork": {},
        "people": [{ "media": { "connectionId": "c1", "itemId": "p1" }, "connectionId": "c1", "personId": "p1",
            "name": "A", "role": "B", "kind": "Actor", "artwork": {} }],
        "somethingNewer": [1, 2]
    }))
    .unwrap();
    assert_eq!(item.media, MediaRef::new("c1", "e1"));
    assert_eq!(item.media_type, MediaType::Episode);
    assert_eq!(
        (item.index_number, item.parent_index_number),
        (Some(1), None)
    );
    assert_eq!(item.duration_ms, 3_600_000);
    // The top-level copies win; the rest comes from `userState`.
    let state = &item.user_state;
    assert_eq!(
        (
            state.watched,
            state.favorite,
            state.position_ms,
            state.user_rating
        ),
        (true, true, 5000, 4)
    );
    assert_eq!(state.last_played_at, "2026-10-20T08:00:00Z");
    assert_eq!(item.artwork.primary.as_ref().unwrap().tag, "p");
    assert_eq!(item.artwork.logo, None);
    assert_eq!(item.people[0].person_id(), "p1");
    assert_eq!(item.people[0].artwork, None);
    assert_eq!(item.extras, None);
}

#[test]
fn items_round_trip_with_canonical_keys() {
    let item = MediaItem {
        media: MediaRef::new("c1", "s1"),
        name: "Show".into(),
        media_type: MediaType::Series,
        library_kind: Some(LibraryKind::Series),
        index_number: Some(0),
        user_state: UserMediaState {
            in_watchlist: true,
            user_rating: 5,
            ..UserMediaState::default()
        },
        progress_updated_at: "2026-10-20T08:00:00.123456789+02:00".into(),
        people: vec![Person {
            media: MediaRef::new("c1", "p1"),
            artwork: Some(poster("p1")),
            ..Person::default()
        }],
        next_airing: Some(Airing {
            airing_type: AiringType::Episode,
            air_date: "2026-11-01".into(),
            episode_number: Some(3),
            badges: vec![AiringBadge::Finale, AiringBadge::Other("special".into())],
            ..Airing::default()
        }),
        versions: vec![MediaVersion {
            file_id: "f1".into(),
            presentation_part_index: Some(0),
            media_streams: vec![MediaStream {
                index: 0,
                kind: MediaStreamKind::Video,
                ..MediaStream::default()
            }],
            chapters: vec![Chapter {
                name: "One".into(),
                artwork: Some(poster("s1")),
                ..Chapter::default()
            }],
            ..MediaVersion::default()
        }],
        extras: Some(vec![Extra {
            media: MediaRef::new("c1", "x1"),
            extra_kind: ExtraKind::Trailer,
            ..Extra::default()
        }]),
        artwork: ArtworkSet {
            primary: Some(poster("s1")),
            all: vec![poster("s1")],
            ..ArtworkSet::default()
        },
        restrictions: Some(json!({ "level": 2 })),
        ..MediaItem::default()
    };
    let saved = serde_json::to_string(&item).unwrap();
    assert!(!saved.contains("secret-token"));
    assert!(!format!("{item:?}").contains("secret-token"));
    assert_eq!(serde_json::from_str::<MediaItem>(&saved).unwrap(), item);

    let map: Value = serde_json::from_str(&saved).unwrap();
    for (pointer, expected) in [
        ("/connectionId", json!("c1")),
        ("/itemId", json!("s1")),
        ("/media/itemId", json!("s1")),
        ("/mediaType", json!("Series")),
        ("/libraryKind", json!("series")),
        ("/indexNumber", json!(0)),
        ("/parentIndexNumber", json!(-1)),
        ("/inWatchlist", json!(true)),
        ("/userState/inWatchlist", json!(true)),
        (
            "/progressUpdatedAt",
            json!("2026-10-20T08:00:00.123456789+02:00"),
        ),
        ("/people/0/personId", json!("p1")),
        ("/nextAiring/type", json!("episode")),
        ("/nextAiring/badges", json!(["finale", "special"])),
        ("/extras/0/extraKind", json!("trailer")),
        ("/primaryArtwork/kind", json!("primary")),
        ("/artwork/0/itemId", json!("s1")),
    ] {
        assert_eq!(map.pointer(pointer), Some(&expected), "{pointer}");
    }
    // A title without extras is not one whose extras are unknown.
    let none = MediaItem {
        extras: Some(Vec::new()),
        ..MediaItem::default()
    };
    assert_eq!(serde_json::to_value(&none).unwrap()["extras"], json!([]));
    assert!(
        serde_json::to_value(MediaItem::default())
            .unwrap()
            .get("extras")
            .is_none()
    );
}

#[test]
fn collections_and_libraries_round_trip() {
    let collection = MediaCollection {
        media: MediaRef::new("c1", "b1"),
        collection_kind: CollectionKind::BoxSet,
        name: "Alien".into(),
        overview: String::new(),
        item_count: None,
        artwork: ArtworkSet {
            primary: Some(poster("b1")),
            ..ArtworkSet::default()
        },
    };
    let saved = serde_json::to_value(&collection).unwrap();
    assert_eq!(
        (
            &saved["collectionId"],
            &saved["mediaType"],
            &saved["itemCount"]
        ),
        (&json!("b1"), &json!("Collection"), &json!(-1))
    );
    assert_eq!(
        serde_json::from_value::<MediaCollection>(saved).unwrap(),
        collection
    );

    let library = LibraryView {
        media: MediaRef::new("c1", "l1"),
        name: "Movies".into(),
        collection_type: "movies".into(),
        section: Some(SectionInfo {
            item_limit: 20,
            ..SectionInfo::default()
        }),
        ..LibraryView::default()
    };
    assert_eq!(
        serde_json::from_value::<LibraryView>(serde_json::to_value(&library).unwrap()).unwrap(),
        library
    );
}

#[test]
fn playback_descriptor_exposes_provider_neutral_shape() {
    let mut descriptor = PlaybackDescriptor {
        media: MediaRef::new("connection-1", "movie-1"),
        ..PlaybackDescriptor::default()
    };
    descriptor.stream.url =
        Url::parse("https://media.example.test/stream?api_key=secret-token").ok();
    descriptor
        .stream
        .headers
        .insert("Authorization", "secret-token");
    assert!(!descriptor.is_valid());
    descriptor.stream.method = PlaybackMethod::DirectPlay;
    descriptor.duration_ms = 7_200_000;
    descriptor.start_position_ms = 30_000;
    descriptor.subtitle_tracks = vec![PlaybackTrack {
        external_url: Url::parse("https://media.example.test/sub.srt?api_key=secret-token").ok(),
        ..PlaybackTrack::default()
    }];
    assert!(descriptor.is_valid());

    let map = serde_json::to_value(&descriptor).unwrap();
    assert_eq!(map["durationMs"], 7_200_000);
    assert_eq!(map["startPositionMs"], 30_000);
    assert_eq!(map["stream"]["method"], "directPlay");
    assert_eq!(map["subtitleTracks"][0]["sourceIndex"], -1);
    assert!(map.get("RunTimeTicks").is_none() && map.get("MediaSourceId").is_none());
    for shown in [map.to_string(), format!("{descriptor:?}")] {
        assert!(!shown.contains("secret-token"), "{shown}");
    }
}

#[test]
fn media_sources_hide_their_stream_urls() {
    let source = MediaSource {
        id: "s".into(),
        direct_stream_url: "/v?api_key=secret-token".into(),
        transcoding_url: "/t?api_key=secret-token".into(),
        default_audio_stream_index: Some(1),
        server_track_preferences: ServerTrackPreferences {
            subtitle_mode: Some(ServerSubtitleMode::Auto),
            subtitle_language: "en".into(),
            resolved_audio_stream_index: Some(2),
            ..ServerTrackPreferences::default()
        },
        ..MediaSource::default()
    };
    let saved = serde_json::to_value(&source).unwrap();
    assert!(
        !saved.to_string().contains("secret-token")
            && !format!("{source:?}").contains("secret-token")
    );
    assert_eq!(
        saved["serverTrackPreferences"],
        json!({ "subtitleMode": "auto", "subtitleLanguage": "en" })
    );
    assert_eq!(saved["defaultSubtitleStreamIndex"], -1);
    assert!(saved.get("directPlayAvailable").is_none());
    let read: MediaSource = serde_json::from_value(saved).unwrap();
    assert_eq!(
        (
            read.default_audio_stream_index,
            read.default_subtitle_stream_index
        ),
        (Some(1), None)
    );
}

#[test]
fn versions_become_media_sources() {
    let version = MediaVersion {
        id: "v".into(),
        file_id: "f".into(),
        file_name: "a.mkv".into(),
        duration_ms: 9,
        presentation_part_index: Some(1),
        ..MediaVersion::default()
    };
    let source = version.to_media_source();
    assert_eq!(
        (source.id.as_str(), source.name.as_str(), source.duration_ms),
        ("f", "a.mkv", 9)
    );
    assert_eq!(source.presentation_part_index, 1);
}

#[test]
fn request_titles_share_one_shape() {
    let mut item = DiscoveryItem::new(RequestBackend::Silo, RequestMediaType::Tv, 1399);
    item.status = RequestStatus::Pending;
    let request = RequestItem {
        item: item.clone(),
        request_id: "r1".into(),
        request_state: "queued".into(),
        requested_seasons: vec![1, 2],
        created_at: String::new(),
        can_cancel: true,
    };
    let saved = serde_json::to_value(&request).unwrap();
    for (key, expected) in [
        ("source", json!("request")),
        ("itemId", json!("request:tv:1399")),
        ("requestMediaType", json!("tv")),
        ("requestTmdbId", json!(1399)),
        ("mediaType", json!("Series")),
        ("requestStatus", json!("pending")),
        ("requestBackend", json!("silo")),
        ("requestId", json!("r1")),
    ] {
        assert_eq!(saved[key], expected, "{key}");
    }
    assert_eq!(
        serde_json::from_value::<RequestItem>(saved).unwrap(),
        request
    );
}

#[test]
fn dates_read_what_providers_send() {
    let ms = dates::parse_epoch_ms;
    assert_eq!(ms("1970-01-01T00:00:01.5000000Z"), Some(1500));
    assert_eq!(ms("1970-01-01T01:00:00+01:00"), Some(0));
    assert_eq!(ms("1970-01-02"), Some(86_400_000));
    assert_eq!((ms(""), ms("yesterday")), (None, None));
    assert_eq!(
        dates::parse_calendar_date("2026-10-31T21:30:00Z"),
        Some(date(2026, 10, 31))
    );
    assert_eq!(
        (
            dates::parse_calendar_date("2026-13-01"),
            dates::parse_calendar_date("20261031")
        ),
        (None, None)
    );
}

#[test]
fn providers_serve_every_sort_and_filter_unless_they_say_otherwise() {
    let all = ProviderLibraryQueryCapabilities::default();
    let names: Vec<_> = all.sorts.iter().map(|sort| sort.as_str()).collect();
    assert_eq!(
        names,
        [
            "title",
            "releaseDate",
            "dateAdded",
            "rating",
            "year",
            "random",
            "datePlayed",
            "runtime",
            "recentlyUpdated"
        ]
    );
    assert_eq!(all.filters.len(), 10);
    assert!(all.series_excluded_sorts.is_empty());
}
