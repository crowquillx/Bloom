use bloom_jellyfin::{JellyfinAdapter, JellyfinArtwork, requests};
use bloom_models::airing::AiringBadge;
use bloom_models::artwork::{ArtworkKind, ArtworkRef};
use bloom_models::audio::{AudioFidelity, AudioSourceMetadata};
use bloom_models::collection::CollectionKind;
use bloom_models::hero_backdrops;
use bloom_models::media::{MediaItem, MediaType};
use bloom_models::provider::{ArtworkProvider, ProviderAdapter, ProviderRequestContext};
use bloom_models::secret::Secret;
use bloom_models::segments::MediaSegmentType;
use bloom_models::sessions::RemoteSession;
use serde_json::{Value, json};

use crate::CONNECTION;

fn item(wire: Value) -> MediaItem {
    JellyfinAdapter.map_media_item(&wire, CONNECTION).unwrap()
}

#[track_caller]
fn is_artwork(artwork: &Option<ArtworkRef>, item_id: &str, kind: ArtworkKind, tag: &str) {
    let artwork = artwork.as_ref().unwrap();
    assert_eq!(
        (artwork.item_id.as_str(), artwork.kind, artwork.tag.as_str()),
        (item_id, kind, tag)
    );
}

#[test]
fn a_movie_maps_to_the_canonical_item() {
    let movie = item(json!({
        "Id": "movie-1", "Name": "Example", "SortName": "Example, The", "Type": "Movie",
        "ParentId": "parent-1", "ParentPrimaryImageItemId": "parent-image-owner", "SeriesId": "series-1",
        "ParentPrimaryImageTag": "parent-primary-tag", "SeriesPrimaryImageTag": "series-primary-tag",
        "SeriesThumbImageTag": "series-thumb-tag", "ParentThumbItemId": "parent-thumb-owner",
        "ParentThumbImageTag": "parent-thumb-tag", "Overview": "A sample overview", "ProductionYear": 2024,
        "PremiereDate": "2024-01-15T00:00:00.000Z", "OfficialRating": "PG-13", "CommunityRating": 8.5,
        "RunTimeTicks": 72_000_000_000_i64, "Genres": ["Action", "Sci-Fi"],
        "ImageTags": {"Primary": "primary-tag", "Logo": "logo-tag"}, "BackdropImageTags": ["backdrop-tag"],
        "ProviderIds": {"Imdb": "tt123", "Tmdb": "42"},
        "People": [{"Id": "person-1", "Name": "Ada", "Role": "Director", "Type": "Director", "PrimaryImageTag": "person-tag"}],
        "UserData": {"Played": true, "IsFavorite": true, "PlaybackPositionTicks": 15_000_000}
    }));
    assert_eq!(
        (
            movie.media.connection_id.as_str(),
            movie.media.item_id.as_str()
        ),
        (CONNECTION, "movie-1")
    );
    assert_eq!(
        (movie.name.as_str(), movie.sort_name.as_str()),
        ("Example", "Example, The")
    );
    assert_eq!(movie.media_type, MediaType::Movie);
    assert_eq!(movie.overview, "A sample overview");
    assert_eq!(movie.production_year, 2024);
    assert_eq!(movie.premiere_date, "2024-01-15T00:00:00.000Z");
    assert_eq!(movie.official_rating, "PG-13");
    assert_eq!(movie.community_rating, 8.5);
    assert_eq!(
        (movie.duration_ms, movie.user_state.position_ms),
        (7_200_000, 1500)
    );
    assert!(movie.user_state.watched && movie.user_state.favorite);
    assert_eq!(movie.genres, ["Action", "Sci-Fi"]);
    assert_eq!(
        (
            movie.provider_ids["Imdb"].as_str(),
            movie.provider_ids["Tmdb"].as_str()
        ),
        ("tt123", "42")
    );

    let artwork = &movie.artwork;
    is_artwork(
        &artwork.primary,
        "movie-1",
        ArtworkKind::Primary,
        "primary-tag",
    );
    is_artwork(&artwork.logo, "movie-1", ArtworkKind::Logo, "logo-tag");
    is_artwork(
        &artwork.backdrop,
        "movie-1",
        ArtworkKind::Backdrop,
        "backdrop-tag",
    );
    is_artwork(
        &artwork.parent_primary,
        "parent-image-owner",
        ArtworkKind::Primary,
        "parent-primary-tag",
    );
    is_artwork(
        &artwork.series_primary,
        "series-1",
        ArtworkKind::Primary,
        "series-primary-tag",
    );
    is_artwork(
        &artwork.series_thumb,
        "series-1",
        ArtworkKind::Thumb,
        "series-thumb-tag",
    );
    is_artwork(
        &artwork.parent_thumb,
        "parent-thumb-owner",
        ArtworkKind::Thumb,
        "parent-thumb-tag",
    );

    assert_eq!(movie.people.len(), 1);
    let person = &movie.people[0];
    assert_eq!(
        (
            person.name.as_str(),
            person.role.as_str(),
            person.media.item_id.as_str()
        ),
        ("Ada", "Director", "person-1")
    );
    is_artwork(
        &person.artwork,
        "person-1",
        ArtworkKind::Person,
        "person-tag",
    );

    let json = serde_json::to_value(&movie).unwrap();
    for wire_key in [
        "Id",
        "RunTimeTicks",
        "ImageTags",
        "BackdropImageTags",
        "UserData",
        "ProviderIds",
    ] {
        assert_eq!(json.get(wire_key), None);
    }
}

#[test]
fn parent_images_fall_back_to_the_parent() {
    let episode = item(json!({"Id": "episode-2", "ParentId": "season-2",
        "ParentThumbImageTag": "thumb", "ParentPrimaryImageTag": "primary"}));
    is_artwork(
        &episode.artwork.parent_thumb,
        "season-2",
        ArtworkKind::Thumb,
        "thumb",
    );
    is_artwork(
        &episode.artwork.parent_primary,
        "season-2",
        ArtworkKind::Primary,
        "primary",
    );
    let episode = item(json!({"Id": "episode-1", "ParentBackdropItemId": "",
        "ParentBackdropImageItemId": "series-1", "ParentBackdropImageTags": ["series-backdrop-tag"]}));
    is_artwork(
        &episode.artwork.backdrop,
        "series-1",
        ArtworkKind::Backdrop,
        "series-backdrop-tag",
    );
}

#[test]
fn an_item_without_an_id_is_dropped() {
    assert_eq!(
        JellyfinAdapter.map_media_item(&json!({"Name": "Lost"}), CONNECTION),
        None
    );
    assert_eq!(
        JellyfinAdapter.map_media_item(&json!([1]), CONNECTION),
        None
    );
}

#[test]
fn episode_fields_and_chapters() {
    let episode = item(
        json!({"Id": "episode-1", "Type": "Episode", "RecursiveItemCount": 48, "Status": "Continuing",
        "DisplayOrder": "altdvd", "AirsBeforeSeasonNumber": 2, "AirsAfterSeasonNumber": 1, "AirsBeforeEpisodeNumber": 4}),
    );
    assert_eq!(episode.recursive_item_count, 48);
    assert_eq!(
        (episode.status.as_str(), episode.episode_order.as_str()),
        ("Continuing", "altdvd")
    );
    assert_eq!(episode.airs_before_season_number, Some(2));
    assert_eq!(episode.airs_after_season_number, Some(1));
    assert_eq!(episode.airs_before_episode_number, Some(4));

    let wire = json!({"Chapters": [
        {"Name": "Cold Open", "StartPositionTicks": 125_000_000, "ImagePath": "/Items/episode-1/Images/Chapter/0"}, {}, {}]});
    let chapters = JellyfinAdapter.map_chapters_from_item(&wire, CONNECTION, "episode-1");
    assert_eq!(
        (chapters[0].name.as_str(), chapters[0].start_ms),
        ("Cold Open", 12_500)
    );
    let artwork = chapters[0].artwork.as_ref().unwrap();
    assert_eq!(
        (artwork.connection_id.as_str(), artwork.item_id.as_str()),
        (CONNECTION, "episode-1")
    );
    assert_eq!((artwork.kind, artwork.index), (ArtworkKind::Chapter, 0));
    assert_eq!(chapters[2].name, "Chapter 3");
}

fn artwork_url(artwork: &ArtworkRef) -> String {
    let provider = JellyfinArtwork::new(|connection| {
        (connection == CONNECTION).then(|| ProviderRequestContext {
            base_url: "https://jf.example/base".into(),
            access_token: Secret::new("secret-token"),
            ..Default::default()
        })
    });
    let request = provider.resolve_artwork(artwork).unwrap();
    // The header carries the token; the address, which the image cache may log, never does.
    assert!(
        request
            .headers
            .get("Authorization")
            .unwrap()
            .contains("secret-token")
    );
    assert!(!format!("{request:?}").contains("secret-token"));
    request.url.into()
}

#[test]
fn every_backdrop_and_extended_image() {
    let movie = item(json!({"Id": "movie-1", "Name": "Example", "Type": "Movie",
        "ImageTags": {"Primary": "primary-tag", "Thumb": "thumb-tag", "Banner": "banner-tag", "Art": "art-tag", "Disc": "disc-tag"},
        "BackdropImageTags": ["b0", "b1", "b2"]}));
    let backdrops = hero_backdrops::refs(&movie.artwork, 10);
    let found: Vec<_> = backdrops
        .iter()
        .map(|backdrop| (backdrop.tag.as_str(), backdrop.index))
        .collect();
    assert_eq!(found, [("b0", 0), ("b1", 1), ("b2", 2)]);
    assert!(
        artwork_url(&backdrops[2])
            .starts_with("https://jf.example/base/Items/movie-1/Images/Backdrop/2?")
    );

    let artwork = &movie.artwork;
    for (image, kind, tag, name) in [
        (&artwork.thumb, ArtworkKind::Thumb, "thumb-tag", "Thumb"),
        (&artwork.banner, ArtworkKind::Banner, "banner-tag", "Banner"),
        (&artwork.clear_art, ArtworkKind::ClearArt, "art-tag", "Art"),
        (&artwork.disc, ArtworkKind::Disc, "disc-tag", "Disc"),
    ] {
        is_artwork(image, "movie-1", kind, tag);
        let url = artwork_url(image.as_ref().unwrap());
        assert!(
            url.starts_with(&format!(
                "https://jf.example/base/Items/movie-1/Images/{name}?"
            )),
            "{url}"
        );
    }
}

#[test]
fn an_artwork_address_has_no_credential() {
    let artwork: ArtworkRef =
        serde_json::from_value(json!({"connectionId": CONNECTION, "itemId": "episode-1",
        "kind": "chapter", "index": 3, "tag": "chapter-tag", "requestedWidth": 480}))
        .unwrap();
    let url = artwork_url(&artwork);
    assert!(
        url.starts_with("https://jf.example/base/Items/episode-1/Images/Chapter/3?"),
        "{url}"
    );
    assert!(url.contains("maxWidth=480") && url.contains("tag=chapter-tag"));
    assert!(!url.to_lowercase().contains("api_key") && !url.to_lowercase().contains("token"));

    let unknown = JellyfinArtwork::new(|_| None);
    assert_eq!(unknown.resolve_artwork(&artwork), None);
}

#[test]
fn structured_audio_fields_decide_atmos_and_fidelity() {
    let info = JellyfinAdapter.map_playback_info(&json!({"MediaSources": [{"Id": "jf-source", "MediaStreams": [
        {"Index": 0, "Type": "Audio", "Codec": "truehd", "Profile": "Dolby Atmos", "AudioSpatialFormat": "DolbyAtmos",
         "Channels": 8, "ChannelLayout": "7.1", "SampleRate": 48000, "BitDepth": 24, "BitRate": 5_000_000}]}]}));
    let audio = AudioSourceMetadata::from_stream(&info.media_sources[0].media_streams[0]);
    assert!(audio.atmos);
    assert_eq!(audio.fidelity, AudioFidelity::Lossless);
    assert_eq!(
        (
            audio.channels,
            audio.sample_rate,
            audio.bit_depth,
            audio.bit_rate
        ),
        (8, 48000, 24, 5_000_000)
    );
    assert_eq!(
        (audio.codec.as_str(), audio.channel_layout.as_str()),
        ("truehd", "7.1")
    );
}

#[test]
fn playback_info_is_in_milliseconds() {
    let info = JellyfinAdapter.map_playback_info(&json!({"PlaySessionId": "session-1", "MediaSources": [
        {"Id": "source-1", "RunTimeTicks": 20_000_000, "MediaStreams": [
            {"Index": 3, "Type": "Audio", "DisplayTitle": "English", "CodecTag": 4_294_967_295_u32}]}]}));
    assert_eq!(
        (info.play_session_id.as_str(), info.media_sources.len()),
        ("session-1", 1)
    );
    let source = &info.media_sources[0];
    assert_eq!(source.duration_ms, 2000);
    assert_eq!(
        (
            source.media_streams[0].index,
            source.media_streams[0].codec_tag.as_str()
        ),
        (3, "4294967295")
    );

    let body = br#"{"Items":[{"Id":"movie-1"}],"TotalRecordCount":3}"#;
    let items = JellyfinAdapter.parse_items_response(body).unwrap();
    assert_eq!((items.items.len(), items.total_record_count), (1, 3));
    assert!(JellyfinAdapter.parse_items_response(b"nope").is_none());
}

#[test]
fn trickplay_counts_thumbnails_from_the_runtime() {
    let trickplay = JellyfinAdapter.map_trickplay_info(&json!({"RunTimeTicks": 50_000_000, "Trickplay": {"source-1": {
        "320": {"Width": 320, "Height": 180, "TileWidth": 10, "TileHeight": 10, "ThumbnailCount": 2, "Interval": 1000,
            "Bandwidth": 8000}}}}));
    assert_eq!(trickplay.len(), 1);
    let sheet = trickplay[&320];
    assert_eq!(
        (sheet.height, sheet.thumbnail_count, sheet.interval),
        (180, 5, 1000)
    );
}

#[test]
fn segments_from_the_plugin_and_the_server() {
    let intro = JellyfinAdapter.map_intro_skipper_segments(
        "episode-1",
        &json!({"Introduction": {"Valid": true, "EpisodeId": "episode-1", "Start": 1.25, "End": 8.5},
            "Credits": {"Valid": false, "Start": 10.0, "End": 20.0}}),
    );
    let server = JellyfinAdapter.map_media_segments(
        "episode-1",
        &json!({"Items": [
            {"Id": "segment-1", "ItemId": "episode-1", "Type": "Intro", "StartTicks": 12_500_000, "EndTicks": 85_000_000},
            {"Type": "Outro", "StartTicks": 90_000_000, "EndTicks": 80_000_000}]}),
    );
    let server = server.unwrap();
    assert_eq!((intro.len(), server.len()), (1, 1));
    assert_eq!(server[0].id, "segment-1");
    for segment in [&intro[0], &server[0]] {
        assert_eq!(
            (segment.item_id.as_str(), segment.source.as_str()),
            ("episode-1", "jellyfin")
        );
        assert_eq!(segment.segment_type, MediaSegmentType::Intro);
        assert_eq!((segment.start_ms, segment.end_ms), (1250, 8500));
    }
}

#[test]
fn remote_sessions() {
    let wire = [
        json!({"Id": "session-1", "DeviceId": "device-1", "DeviceName": "Living Room", "Client": "Bloom",
        "ApplicationVersion": "1.2.3", "UserId": "user-1", "UserName": "Ada", "LastActivityDate": "2026-01-02T03:04:05Z",
        "IsRemoteSession": true, "SupportsRemoteControl": true, "PlayState": {"PlayMethod": "DirectPlay"}}),
    ];
    let sessions = JellyfinAdapter.map_remote_sessions(&wire, CONNECTION);
    let expected = RemoteSession {
        connection_id: CONNECTION.into(),
        id: "session-1".into(),
        device_id: "device-1".into(),
        device_name: "Living Room".into(),
        client: "Bloom".into(),
        client_version: "1.2.3".into(),
        user_id: "user-1".into(),
        user_name: "Ada".into(),
        last_activity_date: Some("2026-01-02T03:04:05Z".parse().unwrap()),
        last_playback_check_in: None,
        is_remote_session: true,
        supports_remote_control: true,
        play_state: "DirectPlay".into(),
        has_custom_device_name: false,
    };
    assert_eq!(sessions, [expected]);
}

#[test]
fn library_ids_filters_and_names() {
    let ancestors = [
        json!({"Id": "series-1", "Type": "Series"}),
        json!({"Id": "library-1", "Type": "CollectionFolder", "CollectionType": "tvshows"}),
    ];
    assert_eq!(
        JellyfinAdapter
            .map_library_id_from_ancestors(&ancestors)
            .as_deref(),
        Some("library-1")
    );
    let filters =
        JellyfinAdapter.map_filter_options(&json!({"Genres": ["Drama"], "Tags": ["Favorite"]}));
    assert_eq!(
        (filters.genres, filters.tags),
        (vec!["Drama".to_owned()], vec!["Favorite".to_owned()])
    );
    assert_eq!(
        JellyfinAdapter.map_named_items(&json!({"Items": [{"Name": "Studio A"}]})),
        ["Studio A"]
    );
}

#[test]
fn views_are_libraries_with_their_artwork() {
    let wire = [
        json!({"Id": "l1", "Name": "Shows", "SortName": "shows", "Type": "CollectionFolder",
            "CollectionType": "tvshows", "ImageTags": {"Primary": "t"}}),
        json!({"Name": "No ID", "CollectionType": "movies"}),
    ];
    let libraries = JellyfinAdapter.map_libraries(&wire, CONNECTION);
    assert_eq!(libraries.len(), 1);
    let shows = &libraries[0];
    assert_eq!(
        (
            shows.media.connection_id.as_str(),
            shows.media.item_id.as_str()
        ),
        (CONNECTION, "l1")
    );
    assert_eq!(
        (shows.name.as_str(), shows.sort_name.as_str()),
        ("Shows", "shows")
    );
    assert_eq!(shows.collection_type, "tvshows");
    is_artwork(&shows.artwork.primary, "l1", ArtworkKind::Primary, "t");
}

#[test]
fn a_person_with_dates_as_days() {
    let wire = json!({"Id": "p1", "Name": "Al Pacino", "Type": "Person", "Overview": "Actor.",
        "PremiereDate": "1940-04-25T00:00:00.0000000Z", "EndDate": "2099-01-02T00:00:00.0000000Z",
        "ProductionLocations": ["New York City, New York, USA"],
        "ProviderIds": {"Imdb": "nm0000199", "Tmdb": "1158"}, "ImageTags": {"Primary": "tag-1"}});
    let person = JellyfinAdapter.map_person(&wire, CONNECTION).unwrap();
    assert_eq!(
        (
            person.media.connection_id.as_str(),
            person.media.item_id.as_str()
        ),
        (CONNECTION, "p1")
    );
    assert_eq!(
        (person.name.as_str(), person.overview.as_str()),
        ("Al Pacino", "Actor.")
    );
    assert_eq!(
        (person.birth_date.as_str(), person.death_date.as_str()),
        ("1940-04-25", "2099-01-02")
    );
    assert_eq!(person.birthplace, "New York City, New York, USA");
    assert_eq!(person.provider_ids["Imdb"], "nm0000199");
    is_artwork(&person.artwork, "p1", ArtworkKind::Person, "tag-1");
}

#[test]
fn airings_are_calendar_dates() {
    let wire = [
        json!({"Id": "ep-1", "Name": "Pilot", "Type": "Episode", "SeriesId": "series-a", "SeriesName": "Andor",
            "ParentIndexNumber": 1, "IndexNumber": 1, "PremiereDate": "2026-11-05T00:00:00.0000000Z",
            "SeriesPrimaryImageTag": "tag-a"}),
        json!({"Id": "ep-2", "Name": "Live", "Type": "Episode", "SeriesId": "series-b", "SeriesName": "News",
            "ParentIndexNumber": 4, "IndexNumber": 7, "PremiereDate": "2026-11-06T05:00:00.0000000Z"}),
        json!({"Id": "ep-6", "Name": "East", "Type": "Episode", "SeriesId": "series-e", "SeriesName": "Bluey",
            "ParentIndexNumber": 3, "IndexNumber": 2, "PremiereDate": "2026-11-06T14:00:00.0000000Z"}),
        json!({"Id": "ep-3", "Name": "Untitled", "Type": "Episode", "SeriesId": "series-c",
            "ParentIndexNumber": 2, "IndexNumber": 1, "PremiereDate": "2026-11-08T00:00:00Z"}),
        json!({"Id": "m1", "Name": "Heat", "Type": "Movie", "PremiereDate": "2026-11-05T00:00:00Z"}),
        json!({"Id": "ep-4", "Name": "No date", "Type": "Episode", "SeriesId": "series-d"}),
        json!({"Id": "ep-5", "Name": "Orphan", "Type": "Episode", "PremiereDate": "2026-11-05T00:00:00Z"}),
    ];
    let airings = JellyfinAdapter.map_airings(&wire, CONNECTION);
    // Only dated episodes of a series. TMDb stores the server's local midnight in UTC, so 05:00Z is
    // a UTC-5 server's November 6, and 14:00Z the day before a UTC+10 server's November 7.
    let days: Vec<_> = airings
        .iter()
        .map(|airing| airing.air_date.as_str())
        .collect();
    assert_eq!(
        days,
        ["2026-11-05", "2026-11-06", "2026-11-07", "2026-11-08"]
    );
    assert!(airings.iter().all(|airing| airing.air_at.is_empty()));
    let badges: Vec<_> = airings
        .iter()
        .map(|airing| airing.badges.as_slice())
        .collect();
    assert_eq!(
        badges,
        [
            &[AiringBadge::SeriesPremiere][..],
            &[],
            &[],
            &[AiringBadge::SeasonPremiere]
        ]
    );

    let pilot = &airings[0];
    assert_eq!(
        (pilot.connection_id.as_str(), pilot.item_id.as_str()),
        (CONNECTION, "ep-1")
    );
    assert_eq!(
        (pilot.series_id.as_str(), pilot.series_name.as_str()),
        ("series-a", "Andor")
    );
    assert_eq!(pilot.episode_title, "Pilot");
    assert_eq!(
        (pilot.season_number, pilot.episode_number),
        (Some(1), Some(1))
    );
    is_artwork(
        &pilot.artwork.series_primary,
        "series-a",
        ArtworkKind::Primary,
        "tag-a",
    );
    assert_eq!(airings[1].artwork.series_primary, None);
    // The calendar is offered only after a probe finds an airing.
    assert!(JellyfinAdapter.airing_calendar_needs_probe());
}

#[test]
fn box_sets_are_collections() {
    let wire = [
        json!({"Id": "b1", "Name": "Alien Collection", "Type": "BoxSet", "Overview": "Six films.", "ChildCount": 6,
            "ImageTags": {"Primary": "p1"}, "BackdropImageTags": ["d1"]}),
        json!({"Id": "b1", "Name": "Alien Collection", "Type": "BoxSet"}),
        json!({"Id": "b2", "Name": "No Count", "Type": "BoxSet"}),
        json!({"Id": "f1", "Name": "A Folder", "Type": "Folder"}),
        json!({"Name": "No ID", "Type": "BoxSet"}),
    ];
    let collections = JellyfinAdapter.map_collections(&wire, CONNECTION);
    assert_eq!(collections.len(), 2);
    let alien = &collections[0];
    assert_eq!(
        (alien.media.item_id.as_str(), alien.collection_kind),
        ("b1", CollectionKind::BoxSet)
    );
    assert_eq!(
        (alien.name.as_str(), alien.overview.as_str()),
        ("Alien Collection", "Six films.")
    );
    assert_eq!(
        (alien.item_count, collections[1].item_count),
        (Some(6), None)
    );
    is_artwork(&alien.artwork.primary, "b1", ArtworkKind::Primary, "p1");
    is_artwork(&alien.artwork.backdrop, "b1", ArtworkKind::Backdrop, "d1");
}

#[test]
fn extras_have_kinds() {
    let extra = |id: &str, kind: Value| json!({"Id": id, "Name": id, "ExtraType": kind});
    let mut featurette = extra("featurette", "Featurette".into());
    featurette["RunTimeTicks"] = 1_234_567_890.into();
    featurette["ImageTags"] = json!({"Primary": "tag-1"});
    let wire = [
        featurette,
        extra("bts", "BehindTheScenes".into()),
        extra("deleted", "DeletedScene".into()),
        extra("interview", "Interview".into()),
        extra("scene", "Scene".into()),
        extra("short", "Short".into()),
        extra("clip", "Clip".into()),
        extra("unknown", "Unknown".into()),
        extra("untyped", Value::Null),
        extra("theme-song", "ThemeSong".into()),
        extra("theme-video", "ThemeVideo".into()),
        extra("sample", "Sample".into()),
        json!({"ExtraType": "Clip"}),
    ];
    let extras = JellyfinAdapter.map_extras(&wire, CONNECTION, "movie 1");
    let kinds: Vec<_> = extras
        .iter()
        .map(|extra| (extra.media.item_id.as_str(), extra.extra_kind.as_str()))
        .collect();
    let expected = [
        ("featurette", "featurette"),
        ("bts", "behindTheScenes"),
        ("deleted", "deletedScene"),
        ("interview", "interview"),
        ("scene", "scene"),
        ("short", "short"),
        ("clip", "clip"),
        ("unknown", "other"),
        ("untyped", "other"),
    ];
    assert_eq!(kinds, expected);
    let first = &extras[0];
    assert_eq!(
        (first.parent_id.as_str(), first.name.as_str()),
        ("movie 1", "featurette")
    );
    assert_eq!(
        (first.media.connection_id.as_str(), first.duration_ms),
        (CONNECTION, 123_456)
    );
    is_artwork(
        &first.artwork.primary,
        "featurette",
        ArtworkKind::Primary,
        "tag-1",
    );
}

#[test]
fn an_answer_by_id_is_a_list_or_the_item() {
    let item = json!({"Id": "a"});
    assert_eq!(requests::first_item(&json!({"Items": [item]})), &item);
    assert_eq!(requests::first_item(&item), &item);
    assert_eq!(requests::server_major_version("12.0.1"), Some(12));
    assert_eq!(requests::server_major_version(" 10.11.3 "), Some(10));
    assert_eq!(requests::server_major_version("unstable"), None);
}

#[test]
fn an_unknown_child_count_is_not_none_at_all() {
    let count = |wire: Value| item(json!({"Id": "s1", "Type": "Series", "ChildCount": wire})).child_count;
    assert_eq!((count(Value::Null), count(json!(0)), count(json!(3))), (None, Some(0), Some(3)));
}
