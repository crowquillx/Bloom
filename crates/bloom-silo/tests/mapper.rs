//! Ports of the item, artwork, state, version and segment mapping cases of
//! `tests/SiloCatalogServiceTest.cpp` and `tests/ProviderCatalogTest.cpp`.

mod common;

use bloom_models::airing::{AiringBadge, AiringType};
use bloom_models::artwork::{ArtworkKind, ArtworkOwnerKind, ArtworkRef};
use bloom_models::extras::ExtraKind;
use bloom_models::hero_backdrops::{self, MAX_BACKDROPS};
use bloom_models::media::{MediaItem, MediaType};
use bloom_models::provider::{ProviderAdapter, ProviderCapability, ProviderDetailMapping};
use bloom_models::segments::MediaSegmentType;
use bloom_silo::SiloProviderAdapter;
use common::{Op, Query, item, parsed, refused, request};
use serde_json::{Value, json};

fn source_url(artwork: &Option<ArtworkRef>) -> String {
    artwork.as_ref().unwrap().source_url().unwrap()
}

/// The tag of an image, read back from an item that carries it as its poster.
fn tag(url: &str) -> String {
    let wire = json!({"content_id": "tagged", "type": "movie", "poster_url": url});
    item(&wire).artwork.primary.unwrap().tag
}

/// Cache tags fixed by the Qt build: the first 16 hex digits of the SHA-256 of the URL as `QUrl`
/// normalizes it, without its query and fragment. An installed image cache is keyed by them.
#[test]
fn artwork_tags_match_the_qt_build() {
    for (url, expected) in [
        ("https://cdn.test/series-p.webp?sig=c", "b9b5f948453a6a82"),
        ("/images/posters/sev.jpg?sig=abc", "df58645f213f5a2a"),
        ("images/a.jpg#x?y", "32f7e84ed700cc22"),
        ("HTTPS://CDN.Test:443/A/b.webp", "2e126d5809c99c03"),
        ("https://cdn.test:8443", "beeb4cce40112dda"),
        ("https://cdn.test?x=1", "08f361e89f4418ee"),
        ("https://cdn.test/a/../b/./c.webp", "eebaf5763ebc5e68"),
        (
            "https://cdn.test/a%3Ab%7Ec%2Fd%20e%2de.webp",
            "4c5e2149122abae3",
        ),
        (
            "https://cdn.test/a b\"<>[]{}|\\^`c.webp",
            "aed1ef2b975f2a42",
        ),
        ("https://cdn.test/ü/%c3%bc.webp", "29cb22145b4ee63e"),
        ("https://cdn.test/%zz/50%.webp", "4bb125732e851d65"),
        ("https://user:pa%40ss@cdn.test/p.webp", "b1d32db68882e19d"),
        (
            "https://cdn.test/a:b@c!$&'()*+,;=d.webp",
            "25d8630f8e6d16f3",
        ),
        (
            "https://cdn.test/a%21%24%26%27%28%29%2A%2B%2C%3B%3D%3A%40.webp",
            "4a2e4226b6d3de20",
        ),
        (
            "https://cdn.test/a%3F%23%25%5B%5D%22%3C.webp",
            "de8538506e1b00d6",
        ),
        ("https://bücher.test/p.webp", "244a0502bf8ab79b"),
        ("still-url", "1221a6f15e826933"),
        ("https://[::1]:80/p.webp", "fae9252eb9a84b62"),
        ("https://cdn.test/a//b/", "9e272c0ca2c6375f"),
        ("https://cdn.test/%41%e2%82%ac%ff.webp", "7905764bdac385e8"),
        ("http://cdn.test:80/x", "123ccf7d32be17b0"),
    ] {
        assert_eq!(tag(url), expected, "{url}");
    }
}

// siloArtworkCacheIdentityFollowsStoredVariant
#[test]
fn artwork_cache_identity_follows_stored_variant() {
    let poster_key = |url: &str| {
        let wire = json!({"content_id": "movie-1", "type": "movie", "poster_url": url});
        item(&wire).artwork.primary.unwrap().cache_key()
    };
    // Signed queries change daily without changing the stored image.
    let w500 = poster_key(
        "https://s3.example/assets/poster/w500.abc.webp?X-Amz-Date=20261027&X-Amz-Signature=1",
    );
    assert_eq!(
        poster_key(
            "https://s3.example/assets/poster/w500.abc.webp?X-Amz-Date=20261028&X-Amz-Signature=2"
        ),
        w500
    );
    for other in ["w1000.abc", "w500.def"] {
        let url = format!("https://s3.example/assets/poster/{other}.webp?X-Amz-Date=20261028");
        assert_ne!(poster_key(&url), w500);
    }
}

// canonicalArtworkAndPlaybackChapterMetadataRemainProviderNeutral: the artwork half
#[test]
fn signed_urls_never_reach_a_cache_key_or_json() {
    let wire = json!({
        "content_id": "movie-1", "type": "movie", "title": "Heat",
        "poster_url": "https://cdn.test/p.webp?X-Amz-Signature=rotating",
        "backdrop_url": "https://cdn.test/b.webp?X-Amz-Signature=rotating",
        "logo_url": "https://cdn.test/l.webp?X-Amz-Signature=rotating",
        "versions": [{"file_id": "file-1", "chapters": [
            {"index": 0, "title": "One", "start_seconds": 0,
             "thumbnail_url": "https://cdn.test/c.webp?X-Amz-Signature=rotating"}]}],
        "cast": [{"person_id": "7", "name": "Al Pacino",
                  "photo_url": "https://cdn.test/a.webp?X-Amz-Signature=rotating"}],
        "extras": [{"content_id": "x", "kind": "trailer",
                    "still_url": "https://cdn.test/x.webp?X-Amz-Signature=rotating"}],
    });
    let item = item(&wire);
    let primary = item.artwork.primary.as_ref().unwrap();
    assert!(primary.source_url().unwrap().contains("rotating"));
    let restored = ArtworkRef::from_cache_key(&primary.cache_key()).unwrap();
    assert_eq!(&restored, primary);
    for text in [
        primary.cache_key(),
        serde_json::to_string(&item).unwrap(),
        format!("{item:?}"),
    ] {
        assert!(!text.contains("rotating"));
    }
}

// sparseNativeMappingsPreserveFallbacksAndState
#[test]
fn sparse_native_mappings_preserve_fallbacks_and_state() {
    let mapped = item(&json!({
        "content_id": "content-1",
        "title": "Sparse",
        "poster_url": "",
        "still_url": "still-url",
        "poster_thumbhash": "",
        "still_thumbhash": "still-hash",
        "user_state": {"position_seconds": 12.5, "is_in_progress": false},
        "versions": [{"file_id": "file-1", "chapters": [{"start_seconds": 0.0}]}],
    }));
    assert_eq!(source_url(&mapped.artwork.primary), "still-url");
    assert_eq!(mapped.artwork.thumbhashes.poster, "still-hash");
    assert!(mapped.is_in_progress);
    assert_eq!(mapped.versions.len(), 1);
    assert_eq!(mapped.versions[0].chapters.len(), 1);
    assert_eq!(mapped.versions[0].chapters[0].end_ms, None);

    let native = SiloProviderAdapter::new()
        .map_native_state(
            &json!({"content_id": "content-1", "state": {"position_seconds": 4.0, "played": false}}),
            "silo",
        )
        .unwrap();
    assert_eq!(native.item_id, "content-1");
    assert!(native.is_in_progress);
}

// episodeCardsMapParentArtwork
#[test]
fn episode_cards_map_parent_artwork() {
    // A browse card: `backdrop_url` is the episode still, so the series backdrop stands in.
    let mut card = json!({
        "content_id": "episode:1",
        "type": "episode",
        "series_id": "series:1",
        "series_title": "Show",
        "poster_url": "https://cdn.test/season-1.webp?sig=a",
        "backdrop_url": "https://cdn.test/still-1.webp?sig=b",
        "backdrop_is_episode_still": true,
        "backdrop_thumbhash": "still-hash",
        "backdrop_url_expires_at": "2026-11-01T00:00:00Z",
        "series_poster_url": "https://cdn.test/series-p.webp?sig=c",
        "series_poster_thumbhash": "series-poster-hash",
        "season_poster_url": "https://cdn.test/season-1-poster.webp?sig=d",
        "season_poster_thumbhash": "season-poster-hash",
        "series_backdrop_url": "https://cdn.test/series-b.webp?sig=e",
        "series_backdrop_thumbhash": "series-backdrop-hash",
    });
    let artwork = item(&card).artwork;

    let series_poster = artwork.series_primary.as_ref().unwrap();
    assert_eq!(series_poster.item_id, "series:1");
    assert_eq!(series_poster.kind, ArtworkKind::Primary);
    assert_eq!(series_poster.tag, tag("https://cdn.test/series-p.webp"));
    assert_eq!(
        source_url(&artwork.series_primary),
        "https://cdn.test/series-p.webp?sig=c"
    );

    // Cards carry no season ID, so the episode owns its season poster.
    let season_poster = artwork.parent_primary.as_ref().unwrap();
    assert_eq!(season_poster.item_id, "episode:1");
    assert_eq!(season_poster.kind, ArtworkKind::Primary);
    assert_eq!(
        season_poster.tag,
        tag("https://cdn.test/season-1-poster.webp")
    );
    assert_ne!(season_poster.tag, artwork.primary.as_ref().unwrap().tag);

    assert_eq!(artwork.backdrop.as_ref().unwrap().item_id, "series:1");
    assert_eq!(
        source_url(&artwork.backdrop),
        "https://cdn.test/series-b.webp?sig=e"
    );
    assert_eq!(artwork.thumbhashes.backdrop, "series-backdrop-hash");
    assert_eq!(artwork.thumbhashes.series_poster, "series-poster-hash");
    assert_eq!(artwork.thumbhashes.season_poster, "season-poster-hash");
    // The still's expiry no longer describes the backdrop.
    assert_eq!(artwork.expires_at.backdrop, "");
    // The still stays in the artwork list after the series backdrop.
    let owners: Vec<_> = artwork
        .all
        .iter()
        .filter(|image| image.kind == ArtworkKind::Backdrop)
        .map(|image| image.item_id.as_str())
        .collect();
    assert_eq!(owners, ["series:1", "episode:1"]);

    // Continue Watching and Next Up cards already carry the season backdrop; it stays first.
    card["backdrop_url"] = "https://cdn.test/season-b.webp?sig=f".into();
    card["backdrop_is_episode_still"] = false.into();
    let artwork = item(&card).artwork;
    assert_eq!(artwork.backdrop.as_ref().unwrap().item_id, "episode:1");
    assert_eq!(
        source_url(&artwork.backdrop),
        "https://cdn.test/season-b.webp?sig=f"
    );
    assert_eq!(artwork.thumbhashes.backdrop, "still-hash");

    // Servers before `episode_parent_artwork` send none of the fields.
    for field in [
        "series_poster_url",
        "season_poster_url",
        "series_backdrop_url",
    ] {
        card.as_object_mut().unwrap().remove(field);
    }
    card["backdrop_url"] = "https://cdn.test/still-1.webp?sig=b".into();
    card["backdrop_is_episode_still"] = true.into();
    let artwork = item(&card).artwork;
    assert_eq!(artwork.series_primary, None);
    assert_eq!(artwork.parent_primary, None);
    assert_eq!(artwork.backdrop.as_ref().unwrap().item_id, "episode:1");
    assert_eq!(artwork.expires_at.backdrop, "2026-11-01T00:00:00Z");
}

fn artwork_url(name: &str) -> String {
    format!("https://silo.example.test/api/v2/artwork/{name}.webp?sig=a")
}

fn extended_movie_detail() -> Value {
    json!({
        "content_id": "movie-1",
        "type": "movie",
        "title": "Heat",
        "poster_url": artwork_url("poster"),
        "backdrop_url": artwork_url("backdrop-0"),
        "backdrop_thumbhash": "backdrop-hash",
        "backdrop_urls": [artwork_url("backdrop-0"), artwork_url("backdrop-1"), artwork_url("backdrop-2")],
        "thumb_url": artwork_url("thumb"),
        "thumb_thumbhash": "thumb-hash",
        "banner_url": artwork_url("banner"),
        "banner_thumbhash": "banner-hash",
        "clearart_url": artwork_url("clearart"),
        "disc_url": artwork_url("disc"),
    })
}

fn detail(wire: &Value, extended_artwork: bool) -> MediaItem {
    SiloProviderAdapter::new()
        .map_media_detail(wire, "silo", ProviderDetailMapping { extended_artwork })
        .unwrap()
}

fn backdrop_urls(item: &MediaItem) -> Vec<String> {
    hero_backdrops::refs(&item.artwork, MAX_BACKDROPS)
        .iter()
        .map(|image| image.source_url().unwrap())
        .collect()
}

// extendedItemArtworkMapsOnlyWithTheCapability: the mapping
#[test]
fn extended_item_artwork_maps_only_with_the_capability() {
    let wire = extended_movie_detail();

    // Without the capability: one backdrop and no extended kinds.
    let plain = detail(&wire, false);
    assert_eq!(backdrop_urls(&plain), [artwork_url("backdrop-0")]);
    for image in [
        &plain.artwork.thumb,
        &plain.artwork.banner,
        &plain.artwork.clear_art,
        &plain.artwork.disc,
    ] {
        assert_eq!(*image, None);
    }
    assert_eq!(plain.artwork.thumbhashes.thumb, "");

    // With it every backdrop is listed at its position, `backdrop_url` first and once.
    let extended = detail(&wire, true);
    assert_eq!(
        backdrop_urls(&extended),
        ["backdrop-0", "backdrop-1", "backdrop-2"].map(artwork_url)
    );
    let backdrops: Vec<_> = extended
        .artwork
        .all
        .iter()
        .filter(|image| image.kind == ArtworkKind::Backdrop)
        .map(|image| (image.index, image.item_id.as_str()))
        .collect();
    assert_eq!(backdrops, [(0, "movie-1"), (1, "movie-1"), (2, "movie-1")]);
    assert_eq!(
        source_url(&extended.artwork.backdrop),
        artwork_url("backdrop-0")
    );
    for (image, kind, name) in [
        (&extended.artwork.thumb, ArtworkKind::Thumb, "thumb"),
        (&extended.artwork.banner, ArtworkKind::Banner, "banner"),
        (
            &extended.artwork.clear_art,
            ArtworkKind::ClearArt,
            "clearart",
        ),
        (&extended.artwork.disc, ArtworkKind::Disc, "disc"),
    ] {
        let reference = image.as_ref().unwrap();
        assert_eq!(reference.kind, kind);
        assert_eq!(reference.tag, tag(&artwork_url(name)));
        assert_eq!(source_url(image), artwork_url(name));
        let restored = ArtworkRef::from_cache_key(&reference.cache_key()).unwrap();
        assert_eq!(restored.kind, kind);
    }
    assert_eq!(extended.artwork.thumbhashes.thumb, "thumb-hash");
    assert_eq!(extended.artwork.thumbhashes.banner, "banner-hash");
    assert_eq!(extended.artwork.thumbhashes.backdrop, "backdrop-hash");

    // A server that sends no `backdrop_urls` keeps the one backdrop.
    let mut single = wire.clone();
    single.as_object_mut().unwrap().remove("backdrop_urls");
    assert_eq!(
        backdrop_urls(&detail(&single, true)),
        [artwork_url("backdrop-0")]
    );

    // Seasons and episodes carry none of it; stray fields are ignored.
    let mut episode = wire.clone();
    episode["type"] = "episode".into();
    let episode = detail(&episode, true);
    assert_eq!(backdrop_urls(&episode), [artwork_url("backdrop-0")]);
    assert_eq!(episode.artwork.thumb, None);

    // The plain item mapping stays without it.
    assert_eq!(backdrop_urls(&item(&wire)).len(), 1);
}

// Untyped season cards map as seasons numbered by `season_number`.
#[test]
fn untyped_season_cards_map_as_seasons() {
    let season = item(&json!({
        "content_id": "season:2", "season_number": 2, "title": "Season 2", "episode_count": 3,
    }));
    assert_eq!(season.media_type, MediaType::Season);
    assert_eq!(season.index_number, Some(2));
}

// watchlistRequestsUseMembershipRoutes, notInterestedRequestsAndCapabilityParse,
// becauseWatchedAndRatingRequestsParse and homeDismissalRequestsCarryTheirAnchor: the item halves
#[test]
fn item_details_carry_the_viewer_state() {
    let user_state = |state: Value| {
        item(&json!({"content_id": "movie:w", "type": "movie", "title": "Wanted", "user_state": state}))
            .user_state
    };
    let marked = user_state(
        json!({"played": false, "is_favorite": false, "in_watchlist": true, "not_interested": false}),
    );
    assert!(marked.in_watchlist);
    assert!(!marked.not_interested);
    assert!(user_state(json!({"not_interested": true})).not_interested);

    let heat = json!({"content_id": "movie:heat-1995", "type": "movie", "title": "Heat"});
    let mut rated = heat.clone();
    rated["user_rating"] = 4.into();
    assert_eq!(item(&rated).user_state.user_rating, 4);
    assert_eq!(item(&heat).user_state.user_rating, 0);

    // Cards carry their progress stamp verbatim for the dismissal body.
    let mut card = heat.clone();
    card["position_seconds"] = 600.into();
    card["progress_updated_at"] = "2026-10-30T20:15:00.000Z".into();
    assert_eq!(item(&card).progress_updated_at, "2026-10-30T20:15:00.000Z");
    assert_eq!(item(&heat).progress_updated_at, "");
}

// siloCanonicalIdentityVersionsMultipartAndStateUseMilliseconds
#[test]
fn canonical_identity_versions_multipart_and_state_use_milliseconds() {
    let version = json!({
        "file_id": "file-99",
        "file_name": "movie.mkv",
        "duration": 123.456,
        "edition_raw": "Director's Cut",
        "presentation_part_index": 1,
        "presentation_part_total": 2,
        "chapters": [{"index": 3, "title": "Arrival", "start_seconds": 1.25, "end_seconds": 4.75}],
    });
    let mapped = item(&json!({
        "content_id": "content-42",
        "file_id": "wrong-item-identity",
        "type": "movie",
        "title": "Example",
        "provider_ids": {"imdb_id": "tt1234567", "Tmdb": "7654"},
        "user_data": {
            "played": false, "is_favorite": true, "position_seconds": 12.345,
            "duration_seconds": 123.456, "is_in_progress": true,
        },
        "versions": [version],
        "playback_variants": [{
            "variant_id": "variant-main",
            "part_count": 2,
            "total_duration": 246.912,
            "default_file_id": "file-99",
            "parts": [{
                "part_index": 1, "default_file_id": "file-99", "total_duration": 123.456,
                "versions": [version],
            }],
        }],
    }));
    assert_eq!(mapped.item_id(), "content-42");
    assert_eq!(mapped.provider_ids["Imdb"], "tt1234567");
    assert_eq!(mapped.provider_ids["Tmdb"], "7654");
    assert_eq!(mapped.user_state.position_ms, 12_345);
    assert_eq!(mapped.duration_ms, 123_456);
    assert!(mapped.user_state.favorite);
    assert!(mapped.is_in_progress);

    let [version] = &mapped.versions[..] else {
        panic!("one version")
    };
    assert_eq!(version.file_id, "file-99");
    assert_eq!(version.duration_ms, 123_456);
    assert_eq!(version.presentation_part_index, Some(1));
    assert_eq!(version.presentation_part_total, Some(2));
    let chapters = serde_json::to_value(&version.chapters).unwrap();
    assert_eq!(chapters.as_array().unwrap().len(), 1);
    assert_eq!(chapters[0]["fileId"], "file-99");
    assert_eq!(chapters[0]["name"], "Arrival");
    assert_eq!(chapters[0]["index"], 3);
    assert_eq!(chapters[0]["startMs"], 1250);
    assert_eq!(chapters[0]["endMs"], 4750);

    let [variant] = &mapped.playback_variants[..] else {
        panic!("one variant")
    };
    assert_eq!(variant.default_file_id, "file-99");
    assert_eq!(variant.part_count, 2);
    assert_eq!(variant.total_duration_ms, 246_912);
    let [part] = &variant.parts[..] else {
        panic!("one part")
    };
    assert_eq!(part.part_index, 1);
    assert_eq!(part.default_file_id, "file-99");
    assert_eq!(part.versions.len(), 1);
    assert_eq!(part.versions[0].file_id, "file-99");

    let state = SiloProviderAdapter::new()
        .map_native_state(
            &json!({"content_id": "content-42", "user_state": {
                "played": true, "position_seconds": 98.765, "duration_seconds": 123.456,
                "last_file_id": "file-99",
            }}),
            "silo",
        )
        .unwrap();
    assert_eq!(state.item_id, "content-42");
    assert_eq!(state.last_file_id, "file-99");
    assert_eq!(state.user_state.position_ms, 98_765);
    assert_eq!(state.duration_ms, 123_456);
    assert!(state.user_state.watched);
}

// siloTrackIndicesAndMultipartFallbackStayContiguous
#[test]
fn track_indices_and_multipart_fallback_stay_contiguous() {
    let version = json!({
        "file_id": "file-1",
        "audio_tracks": [
            "malformed",
            {"index": 7, "language": "eng", "codec": "truehd", "profile": "Dolby Atmos",
             "sample_rate": 48000, "bit_depth": 24, "channels": 8, "bitrate": 5_000_000},
            {"language": "deu"},
        ],
    });
    let wire = json!({
        "content_id": "content-1",
        "type": "movie",
        "title": "Example",
        "versions": [version],
        "playback_variants": [{
            "variant_id": "variant-1",
            "part_count": 2,
            "parts": ["malformed", {"versions": [version]}, {"versions": [{"file_id": "file-2"}]}],
        }],
    });
    let mapped = item(&wire);
    let indices: Vec<_> = mapped.versions[0]
        .audio_tracks
        .iter()
        .map(|track| track.index)
        .collect();
    assert_eq!(indices, [7, 2]);
    let parts: Vec<_> = mapped.playback_variants[0]
        .parts
        .iter()
        .map(|part| part.part_index)
        .collect();
    assert_eq!(parts, [1, 2]);

    let adapter = SiloProviderAdapter::new();
    let playback = adapter.map_playback_info(&wire);
    assert_eq!(playback.media_sources.len(), 2);
    let streams = &playback.media_sources[0].media_streams;
    assert_eq!(streams.len(), 2);
    assert_eq!((streams[0].index, streams[1].index), (7, 2));
    assert_eq!(streams[0].sample_rate, 48_000);
    assert_eq!(streams[0].bit_depth, 24);
    assert!(streams[0].atmos);

    for capability in [
        ProviderCapability::Catalog,
        ProviderCapability::NativeState,
        ProviderCapability::Playback,
        ProviderCapability::PlaybackReporting,
    ] {
        assert!(adapter.supports_capability(capability), "{capability:?}");
    }
}

// CanonicalModelsTest::jellyfinAndSiloAudioMetadataShareAudioPolicyPlan: the Silo half
#[test]
fn audio_metadata_reaches_the_source() {
    let playback = SiloProviderAdapter::new().map_playback_info(&json!({
        "media_sources": [{"file_id": "silo-source", "audio_tracks": [{
            "index": 0, "codec": "truehd", "profile": "Dolby Atmos", "title": "Dolby Atmos",
            "channels": 8, "layout": "7.1", "sample_rate": 48000, "bit_depth": 24,
            "bitrate": 5_000_000,
        }]}],
    }));
    let stream = &playback.media_sources[0].media_streams[0];
    assert_eq!(stream.codec, "truehd");
    assert_eq!(stream.channels, 8);
    assert_eq!(stream.channel_layout, "7.1");
    assert_eq!(stream.sample_rate, 48_000);
    assert_eq!(stream.bit_depth, 24);
    assert_eq!(stream.bit_rate, 5_000_000);
    assert!(stream.atmos);
}

#[test]
fn only_a_flagged_subtitle_is_the_default() {
    let defaults = |audio: Value, subtitles: Value| {
        let wire = json!({"versions": [{"file_id": "f", "audio_tracks": audio, "subtitle_tracks": subtitles}]});
        let source = SiloProviderAdapter::new().map_playback_info(&wire).media_sources.remove(0);
        (source.default_audio_stream_index, source.default_subtitle_stream_index)
    };
    let external = json!([{"index": 0, "language": "eng", "external": true}]);
    assert_eq!(defaults(json!([{"index": 1}, {"index": 2}]), external), (Some(1), None));
    let flagged = json!([{"index": 3}, {"index": 4, "default": true}]);
    assert_eq!(defaults(json!([{"index": 1}, {"index": 2, "default": true}]), flagged), (Some(2), Some(4)));
}

#[test]
fn a_file_without_a_length_leaves_the_runtime_to_the_title() {
    let wire = json!({"content_id": "m", "type": "movie", "runtime": 100, "versions": [{"file_id": "f"}]});
    assert_eq!(item(&wire).duration_ms, 6_000_000);
}

// siloPlaybackFallbacksAndExternalSubtitleMetadata
#[test]
fn playback_fallbacks_and_external_subtitle_metadata() {
    let version = json!({
        "file_id": "file-subtitles",
        "audio_tracks": [{"url": "https://audio.invalid"}],
        "subtitle_tracks": [],
        "subtitles": [
            {"language": "eng", "downloaded_url": "https://subtitles.invalid/downloaded.vtt"},
            {"language": "deu", "external_url": "https://subtitles.invalid/external.vtt"},
        ],
        "stream_url": "",
        "download_url": "https://media.invalid/download",
    });
    let mapped = item(&json!({"content_id": "item", "type": "movie", "versions": [version]}));
    let [mapped] = &mapped.versions[..] else {
        panic!("one version")
    };
    assert_eq!(mapped.audio_tracks[0].external_url, "");
    let external: Vec<_> = mapped
        .subtitle_tracks
        .iter()
        .map(|track| track.external_url.as_str())
        .collect();
    assert_eq!(
        external,
        [
            "https://subtitles.invalid/downloaded.vtt",
            "https://subtitles.invalid/external.vtt"
        ]
    );

    let source = |wire: Value| {
        let playback = SiloProviderAdapter::new().map_playback_info(&wire);
        let [source] = &playback.media_sources[..] else {
            panic!("one source")
        };
        source.clone()
    };
    let nested = source(json!({"media_sources": [], "playback_info": {"versions": [version]}}));
    assert_eq!(nested.id, "file-subtitles");
    assert_eq!(nested.direct_stream_url, "https://media.invalid/download");

    let variants =
        json!([{"variant_id": "variant", "parts": [{"versions": [{"file_id": "file-variant"}]}]}]);
    let root = source(json!({"media_sources": [], "playback_variants": variants}));
    assert_eq!(root.id, "file-variant");
    let nested =
        source(json!({"media_sources": [], "playback_info": {"playback_variants": variants}}));
    assert_eq!(nested.id, "file-variant");
    let files = source(json!({"media_sources": [], "files": [{"file_id": "file-fallback"}]}));
    assert_eq!(files.id, "file-fallback");
}

// siloEpisodeParentAndBoundedTimes
#[test]
fn episode_parent_and_bounded_times() {
    let episode = json!({
        "content_id": "episode-1", "type": "episode", "series_id": "series-1",
        "season_id": "season-1",
    });
    assert_eq!(item(&episode).parent_id, "season-1");
    let without_season =
        json!({"content_id": "episode-2", "type": "episode", "series_id": "series-1"});
    assert_eq!(item(&without_season).parent_id, "series-1");

    let chapters = |chapter: Value| {
        let wire = json!({
            "content_id": "episode-1", "type": "episode",
            "versions": [{"file_id": "file-1", "chapters": [chapter]}],
        });
        serde_json::to_value(&item(&wire).versions[0].chapters).unwrap()
    };
    let zero = chapters(json!({"start_seconds": 0.0, "end_seconds": 0.0}));
    assert_eq!(zero[0]["startMs"], 0);
    assert_eq!(zero[0]["endMs"], 0);
    assert_eq!(chapters(json!({"start_seconds": f64::MAX})), json!([]));

    let segments = |end_seconds: f64| {
        SiloProviderAdapter::new()
            .map_media_segments(
                "episode-1",
                &json!({"file_id": "file-1", "intro": {"start_seconds": 0.0, "end_seconds": end_seconds}}),
            )
            .unwrap()
    };
    let valid = segments(1.0);
    assert_eq!(valid.len(), 1);
    assert_eq!(valid[0].start_ms, 0);
    assert!(segments(f64::MAX).is_empty());
}

// markerSegmentsKeepRepeatedRanges
#[test]
fn marker_segments_keep_repeated_ranges() {
    let segments = |wire: Value| {
        SiloProviderAdapter::new()
            .map_media_segments("episode-1", &wire)
            .unwrap()
    };
    // `marker_segments` lists every occurrence; the singular fields keep one per kind and their
    // provenance.
    let repeated = segments(json!({
        "file_id": "file-1",
        "intro": {"start_seconds": 60, "end_seconds": 90, "source": "scanner", "confidence": 0.9},
        "credits": {"start_seconds": 2400, "end_seconds": 2500, "source": "online"},
        "recap": null,
        "preview": null,
        "marker_segments": [
            {"kind": "recap", "start_seconds": 0, "end_seconds": 30},
            {"kind": "intro", "start_seconds": 60, "end_seconds": 90},
            {"kind": "intro", "start_seconds": 1300, "end_seconds": 1330},
            {"kind": "credits", "start_seconds": 2400, "end_seconds": 2500},
            {"kind": "bogus", "start_seconds": 2600, "end_seconds": 2700},
            {"kind": "intro", "start_seconds": 1500, "end_seconds": 1400},
        ],
    }));
    let summary: Vec<_> = repeated
        .iter()
        .map(|segment| {
            (
                segment.segment_type.clone(),
                segment.start_ms,
                segment.end_ms,
                segment.source.as_str(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            (MediaSegmentType::Recap, 0, 30_000, ""),
            (MediaSegmentType::Intro, 60_000, 90_000, "scanner"),
            (MediaSegmentType::Intro, 1_300_000, 1_330_000, ""),
            (MediaSegmentType::Outro, 2_400_000, 2_500_000, "online"),
        ]
    );
    assert_eq!(repeated[1].id, "file-1:intro");
    assert_eq!(repeated[2].id, "file-1:intro:1");

    // Without occurrences the singular fields stand.
    let singular = segments(json!({
        "file_id": "file-1", "intro": {"start_seconds": 5, "end_seconds": 35},
        "credits": null, "recap": null, "preview": null, "marker_segments": [],
    }));
    assert_eq!(singular.len(), 1);
    assert_eq!(singular[0].segment_type, MediaSegmentType::Intro);
    assert_eq!(singular[0].id, "file-1:intro");
}

// serverRatingsFollowServerOrder
#[test]
fn server_ratings_follow_server_order() {
    let summary = |item: &MediaItem| {
        item.server_ratings
            .iter()
            .map(|rating| (rating.source.clone(), rating.score, rating.display.clone()))
            .collect::<Vec<_>>()
    };
    let expected = |ratings: &[(&str, f64, &str)]| {
        ratings
            .iter()
            .map(|(source, score, display)| ((*source).to_owned(), *score, (*display).to_owned()))
            .collect::<Vec<_>>()
    };
    // The detail's list is authoritative and keeps its order.
    let detail = item(&json!({
        "content_id": "movie:heat", "type": "movie", "title": "Heat",
        "rating_imdb": 8.3, "rating_tmdb": 7.9, "rating_rt_critic": 83,
        "ratings": [
            {"source": "rt_critic", "name": "Rotten Tomatoes", "score": 83, "display": "83%"},
            {"source": "imdb", "name": "IMDb", "score": 83, "display": "8.3"},
            {"source": "letterboxd", "name": "Letterboxd", "score": 82, "display": "4.1"},
            {"source": "broken", "name": "Broken", "display": "?"},
        ],
    }));
    assert_eq!(
        summary(&detail),
        expected(&[
            ("rottenTomatoesCritic", 83.0, "83%"),
            ("imdb", 83.0, "8.3"),
            ("letterboxd", 82.0, "4.1"),
        ])
    );
    assert_eq!(detail.server_ratings[2].name, "Letterboxd");
    // The fixed fields still feed poster badges.
    assert_eq!(detail.ratings.rotten_tomatoes_critic, 83.0);

    // Without the list (cards, older servers) the fixed fields stand in.
    let card = item(&json!({
        "content_id": "movie:heat", "type": "movie", "title": "Heat",
        "rating_imdb": 8.3, "rating_tmdb": 0, "rating_rt_audience": 94,
    }));
    assert_eq!(
        summary(&card),
        expected(&[
            ("imdb", 83.0, "8.3"),
            ("rottenTomatoesAudience", 94.0, "94%"),
        ])
    );

    // An empty list means the server shows none.
    let none = item(&json!({
        "content_id": "movie:heat", "type": "movie", "title": "Heat", "rating_imdb": 8.3,
        "ratings": [],
    }));
    assert!(none.server_ratings.is_empty());
}

// upcomingAiringsReadTheViewerCalendar: the mapping
#[test]
fn airings_map_from_the_calendar_and_cards() {
    let calendar = parsed(
        Op::UpcomingAirings,
        &json!({"events": [
            {"date": "2026-11-05", "items": [
                {"content_id": "movie:dune-3", "type": "movie", "title": "Dune",
                 "air_date": "2026-11-05", "local_air_date": "2026-11-05", "watched": false, "badges": []},
                {"content_id": "episode:sev-s02e05", "type": "episode", "title": "Severance",
                 "series_id": "series:severance", "season_number": 2, "episode_number": 5,
                 "episode_title": "Trojan Horse", "air_date": "2026-11-05", "air_time": "21:00",
                 "air_timezone": "America/New_York", "air_at": "2026-11-06T02:00:00Z",
                 "local_air_date": "2026-11-05", "watched": false, "badges": ["finale"],
                 "poster_url": "/images/posters/sev.jpg?sig=abc"}]},
            {"date": "2026-11-07", "items": [
                {"content_id": "season:sev-s03", "type": "season_premiere", "title": "Severance",
                 "series_id": "series:severance", "season_number": 3, "air_date": "2026-11-07",
                 "air_time": "20:00", "watched": true, "badges": ["season_premiere"],
                 "poster_url": "/images/posters/sev-s3.jpg"}]},
        ]})
        .to_string(),
    );
    let adapter = SiloProviderAdapter::new();
    let airings = adapter.map_airings(&calendar.raw_items, "connection-1");
    let [episode, premiere] = &airings[..] else {
        panic!("two airings")
    };
    assert_eq!(episode.connection_id, "connection-1");
    assert_eq!(episode.series_name, "Severance");
    assert_eq!(episode.series_id, "series:severance");
    assert_eq!(episode.item_id, "episode:sev-s02e05");
    assert_eq!(episode.airing_type, AiringType::Episode);
    assert_eq!(episode.season_number, Some(2));
    assert_eq!(episode.episode_number, Some(5));
    assert_eq!(episode.episode_title, "Trojan Horse");
    assert_eq!(episode.air_date, "2026-11-05");
    assert_eq!(episode.air_at, "2026-11-06T02:00:00Z");
    assert_eq!(episode.air_time, "");
    assert_eq!(episode.badges, [AiringBadge::Finale]);
    assert!(!episode.watched);
    // The poster is the series', owned by the series.
    let poster = episode.artwork.series_primary.as_ref().unwrap();
    assert_eq!(poster.item_id, "series:severance");
    assert_eq!(poster.connection_id, "connection-1");
    assert_eq!(episode.artwork.all.len(), 1);

    // A season premiere has no episode, and its poster is the season's.
    assert_eq!(premiere.airing_type, AiringType::SeasonPremiere);
    assert_eq!(premiere.air_date, "2026-11-07");
    assert_eq!(premiere.season_number, Some(3));
    assert_eq!(premiere.episode_number, None);
    assert_eq!(premiere.air_at, "");
    // A time without its zone stays the network's wall clock.
    assert_eq!(premiere.air_time, "20:00");
    assert!(premiere.watched);
    assert_eq!(
        premiere.artwork.series_primary.as_ref().unwrap().item_id,
        "season:sev-s03"
    );
    assert!(!adapter.airing_calendar_needs_probe());

    // A card's `upcoming_event` has no zone, so it maps without an instant.
    let next = item(&json!({
        "content_id": "series:severance", "type": "series", "title": "Severance",
        "upcoming_event": {"type": "episode", "air_date": "2026-11-05", "air_time": "21:00",
                           "season_number": 2, "episode_number": 5, "badges": []},
    }))
    .next_airing
    .unwrap();
    assert_eq!(next.air_date, "2026-11-05");
    assert_eq!(next.season_number, Some(2));
    assert_eq!(next.air_at, "");
}

// siloExtrasMapFromCatalogItemDetail
#[test]
fn extras_map_from_catalog_item_detail() {
    let query = Query {
        item_id: "movie-1".into(),
        ..Query::default()
    };
    // Extras arrive with the detail; there is no separate extras read.
    refused(Op::SpecialFeatures, &query);
    refused(Op::LocalTrailers, &query);
    assert!(
        request(Op::Item, &query)
            .relative_endpoint
            .contains("still_width=1280")
    );

    let extras = item(&json!({
        "content_id": "movie-1",
        "type": "movie",
        "extras": [
            {"content_id": "x-trailer", "kind": "trailer", "title": " Official Trailer ",
             "duration_seconds": 151, "file_id": 42, "still_thumbhash": "hash-1",
             "still_url": "https://s3.example/local/extras/x-trailer/still/original.a.webp?X-Amz-Signature=1"},
            {"content_id": "x-teaser", "kind": "teaser"},
            {"content_id": "x-bts", "kind": "behind_the_scenes"},
            {"content_id": "x-deleted", "kind": "deleted_scene"},
            {"content_id": "x-bloopers", "kind": "bloopers"},
            {"content_id": "x-new", "kind": "making_of"},
            {"kind": "featurette"},
        ],
    }))
    .extras
    .unwrap();
    let kinds: Vec<_> = extras.iter().map(|extra| extra.extra_kind).collect();
    // An extra without an ID cannot play and is dropped; an unknown kind folds to other.
    assert_eq!(
        kinds,
        [
            ExtraKind::Trailer,
            ExtraKind::Teaser,
            ExtraKind::BehindTheScenes,
            ExtraKind::DeletedScene,
            ExtraKind::Bloopers,
            ExtraKind::Other,
        ]
    );

    let trailer = &extras[0];
    assert_eq!(trailer.media.item_id, "x-trailer");
    assert_eq!(trailer.media.connection_id, "silo");
    assert_eq!(trailer.parent_id, "movie-1");
    assert_eq!(trailer.name, "Official Trailer");
    assert_eq!(trailer.duration_ms, 151_000);
    assert_eq!(trailer.file_id, "42");
    // The parent owns the still.
    let still = trailer.artwork.primary.as_ref().unwrap();
    assert_eq!(still.item_id, "movie-1");
    assert_eq!(still.owner_kind, ArtworkOwnerKind::Extra);
    assert_eq!(still.index, 0);
    assert_eq!(trailer.artwork.thumbhashes.poster, "hash-1");

    // Missing title, runtime and still stay empty.
    assert_eq!(extras[1].name, "");
    assert_eq!(extras[1].duration_ms, 0);
    assert_eq!(extras[1].artwork.primary, None);

    // Cards carry no extras. A detail always does, empty when Silo sends an empty list or omits
    // `extras`, so it replaces those cached from an earlier one.
    let adapter = SiloProviderAdapter::new();
    let cards =
        adapter.map_media_items(&[json!({"content_id": "movie-1", "type": "movie"})], "silo");
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].extras, None);
    for wire in [
        json!({"content_id": "movie-1", "extras": []}),
        json!({"content_id": "movie-1"}),
    ] {
        assert_eq!(item(&wire).extras, Some(Vec::new()));
    }
}
