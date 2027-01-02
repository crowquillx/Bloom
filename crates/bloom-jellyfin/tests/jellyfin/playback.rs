use std::collections::HashMap;

use bloom_jellyfin::{JellyfinAdapter, JellyfinPlayback, requests};
use bloom_models::http::HttpMethod;
use bloom_models::media::MediaRef;
use bloom_models::playback::{PlaybackDescriptor, PlaybackMethod};
use bloom_models::provider::*;
use bloom_models::secret::Secret;
use bloom_models::streams::{MediaSource, PlaybackInfo};
use bloom_models::subtitle_search::SubtitleSearchResult;
use serde_json::{Value, json};
use url::Url;

use crate::CONNECTION;

pub fn context() -> PlaybackProviderContext {
    PlaybackProviderContext {
        server_url: Url::parse("https://media.example.test/base/").unwrap(),
        access_token: Secret::new("secret-token"),
        account_id: "user-1".into(),
        profile_id: "user-1".into(),
        profile_token: Secret::default(),
        client_name: String::new(),
        client_version: String::new(),
        device_id: String::new(),
        device_name: String::new(),
        device_platform: String::new(),
        playback_attempt_id: String::new(),
    }
}

pub fn target() -> SubtitleSearchTarget {
    SubtitleSearchTarget {
        media: movie(),
        media_version_id: "42".into(),
        playback_session_id: "session-1".into(),
        ..Default::default()
    }
}

fn movie() -> MediaRef {
    MediaRef::new(CONNECTION, "movie-1")
}

fn info(source: Value) -> PlaybackInfo {
    JellyfinAdapter.map_playback_info(&json!({"MediaSources": [source]}))
}

fn source(source: Value) -> MediaSource {
    info(source).media_sources.remove(0)
}

fn describe(source: &MediaSource, selection: PlaybackSelection) -> Option<PlaybackDescriptor> {
    JellyfinPlayback.create_descriptor(&context(), &movie(), source, selection, "session-1")
}

fn with_subtitle(track: i32) -> PlaybackSelection {
    PlaybackSelection {
        subtitle_track: Some(track),
        ..Default::default()
    }
}

fn query(url: &Url) -> HashMap<String, String> {
    url.query_pairs().into_owned().collect()
}

fn stream_url(descriptor: &PlaybackDescriptor) -> &Url {
    descriptor.stream.url.as_ref().unwrap()
}

#[test]
fn a_descriptor_has_a_finished_stream() {
    let wire = json!({"Id": "source-1", "RunTimeTicks": 20_000_000,
        "DirectStreamUrl": "/Videos/movie-1/stream?api_key=legacy-token&deviceProfileId=obsolete",
        "MediaStreams": [{"Type": "Audio", "Index": 2, "Language": "eng"},
            {"Type": "Subtitle", "Index": 4, "IsExternal": true}]});
    let selection = PlaybackSelection {
        audio_track: Some(2),
        subtitle_track: Some(4),
        start_position_ms: 500,
    };
    let descriptor = describe(&source(wire.clone()), selection).unwrap();
    assert_eq!(
        (descriptor.duration_ms, descriptor.start_position_ms),
        (2000, 500)
    );
    assert_eq!(descriptor.playback_session_id, "session-1");
    assert_eq!(
        (
            descriptor.audio_tracks.len(),
            descriptor.subtitle_tracks.len()
        ),
        (1, 1)
    );
    let stream = &descriptor.stream;
    assert_eq!(stream.method, PlaybackMethod::DirectStream);
    assert!(stream.pins_audio_track && stream.pins_subtitle_track);
    assert_eq!(
        (
            stream.pinned_audio_track_id.as_str(),
            stream.pinned_subtitle_track_id.as_str()
        ),
        ("2", "4")
    );

    let url = stream_url(&descriptor);
    assert_eq!(
        (url.host_str(), url.path()),
        (Some("media.example.test"), "/base/Videos/movie-1/stream")
    );
    let expected = [
        ("ApiKey", "secret-token"),
        ("MediaSourceId", "source-1"),
        ("AudioStreamIndex", "2"),
        ("SubtitleStreamIndex", "4"),
    ];
    assert_eq!(
        query(url),
        expected
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .into()
    );

    let mut fallback = wire.clone();
    fallback["DirectStreamUrl"] = Value::Null;
    fallback["SupportsDirectPlay"] = true.into();
    let fallback = describe(&source(fallback), Default::default()).unwrap();
    assert_eq!(fallback.stream.method, PlaybackMethod::DirectPlay);
    assert_eq!(stream_url(&fallback).path(), "/base/Videos/movie-1/stream");

    // A path that already has the server's base path does not get it twice.
    let mut prefixed = wire;
    prefixed["DirectStreamUrl"] = "/base/Videos/movie-1/stream".into();
    let prefixed = describe(&source(prefixed), Default::default()).unwrap();
    assert_eq!(stream_url(&prefixed).path(), "/base/Videos/movie-1/stream");
}

fn subtitle(index: i32, codec: &str, extra: Value) -> Value {
    let mut wire = json!({"Index": index, "Type": "Subtitle", "Codec": codec, "Language": "eng",
        "DisplayTitle": format!("English - {codec}")});
    wire.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    wire
}

fn sidecar(url: Option<&str>, elsewhere: bool) -> Value {
    json!({"IsExternal": true, "DeliveryMethod": "External", "DeliveryUrl": url, "IsExternalUrl": elsewhere})
}

fn source_with_sidecars(id: &str) -> MediaSource {
    let own = |rest: &str| format!("/Videos/movie-1/source-1/Subtitles/{rest}");
    let own = |rest: &str| sidecar(Some(&own(rest)), false);
    source(
        json!({"Id": id, "DirectStreamUrl": "/Videos/movie-1/stream?Static=true", "MediaStreams": [
            subtitle(2, "subrip", json!({"DeliveryMethod": "Embed", "DeliveryUrl": "/ignored.srt"})),
            subtitle(3, "subrip", own("3/0/Stream.subrip?ApiKey=server-token&sig=a%2Bb%3D&x=1+2")),
            subtitle(4, "ass", own("4/0/Stream.ass")),
            subtitle(5, "webvtt", sidecar(Some("https://subs.example.org/remote.vtt?token=foreign"), false)),
            subtitle(6, "ssa", sidecar(None, false)),
            subtitle(7, "pgssub", sidecar(None, false)),
            subtitle(8, "srt", sidecar(Some("file:///srv/sub.srt"), false)),
            // A .strm item's sidecar: Jellyfin sends the server's disk path.
            subtitle(9, "subrip", sidecar(Some("/mnt/media/Movie.en.srt"), true)),
            subtitle(10, "webvtt", own("10/0/Stream.vtt?api_key=old&v=2")),
            subtitle(11, "subrip", sidecar(Some("https://cdn.example.org/m.srt?api_key=cdn"), true)),
        ]}),
    )
}

#[test]
fn a_mapped_sidecar_has_no_credential() {
    let source = source_with_sidecars("source-1");
    let external = |index| {
        source
            .media_streams
            .iter()
            .find(|s| s.index == index)
            .unwrap()
            .external_url
            .as_str()
    };
    // Embedded streams keep no location, even if the server sent one.
    assert_eq!(external(2), "");
    assert_eq!(
        external(3),
        "/Videos/movie-1/source-1/Subtitles/3/0/Stream.subrip?sig=a%2Bb%3D&x=1+2"
    );
    assert_eq!(external(6), "");
    // A server disk path is not an address mpv can load.
    assert_eq!(external(9), "");
    assert_eq!(
        external(10),
        "/Videos/movie-1/source-1/Subtitles/10/0/Stream.vtt?v=2"
    );
    // An address elsewhere on the web is used as sent.
    assert_eq!(external(11), "https://cdn.example.org/m.srt?api_key=cdn");
}

#[test]
fn sidecar_urls_reach_the_descriptor() {
    let source = source_with_sidecars("source-1");
    let descriptor = describe(&source, with_subtitle(3)).unwrap();
    assert_eq!(descriptor.subtitle_tracks.len(), 10);
    let track = |index| {
        descriptor
            .subtitle_tracks
            .iter()
            .find(|track| track.source_index == Some(index))
            .unwrap()
    };
    let url = |index| track(index).external_url.as_ref().map(Url::as_str);
    let own = |rest: &str| {
        Some(format!(
            "https://media.example.test/base/Videos/movie-1/source-1/Subtitles/{rest}"
        ))
    };

    assert_eq!((track(2).track_id.as_str(), url(2)), ("2", None));
    assert!(track(3).is_external);
    assert_eq!(
        (track(3).language.as_str(), track(3).display_title.as_str()),
        ("eng", "English - subrip")
    );
    // The rest of the query is untouched, with exactly one credential: this session's.
    assert_eq!(
        url(3),
        own("3/0/Stream.subrip?sig=a%2Bb%3D&x=1+2&ApiKey=secret-token").as_deref()
    );
    assert_eq!(url(4), own("4/0/Stream.ass?ApiKey=secret-token").as_deref());
    // Another origin never sees the token.
    assert_eq!(
        url(5),
        Some("https://subs.example.org/remote.vtt?token=foreign")
    );
    // Without a usable address: the current GetSubtitle route, in the file's own format.
    assert_eq!(url(6), own("6/Stream.ssa?ApiKey=secret-token").as_deref());
    // Graphical sidecars without one stay unselectable.
    assert!(track(7).is_external);
    assert_eq!(url(7), None);
    assert_eq!(url(8), own("8/Stream.srt?ApiKey=secret-token").as_deref());
    assert_eq!(
        url(9),
        own("9/Stream.subrip?ApiKey=secret-token").as_deref()
    );
    assert_eq!(
        url(10),
        own("10/0/Stream.vtt?v=2&ApiKey=secret-token").as_deref()
    );
    assert_eq!(url(11), Some("https://cdn.example.org/m.srt?api_key=cdn"));

    // mpv shows the sidecar itself, so the stream is not asked to burn it in.
    assert!(!query(stream_url(&descriptor)).contains_key("SubtitleStreamIndex"));
    assert!(!descriptor.stream.pins_subtitle_track);
    assert_eq!(descriptor.selected_subtitle_track_id, "3");
    let embedded = describe(&source, with_subtitle(2)).unwrap();
    assert_eq!(query(stream_url(&embedded))["SubtitleStreamIndex"], "2");

    // GetSubtitle needs the source's ID.
    let anonymous = describe(&source_with_sidecars(""), Default::default()).unwrap();
    let track = anonymous
        .subtitle_tracks
        .iter()
        .find(|track| track.source_index == Some(6))
        .unwrap();
    assert_eq!(track.external_url, None);
}

#[test]
fn a_descriptor_never_shows_its_token() {
    let source = source_with_sidecars("source-1");
    let descriptor = describe(&source, with_subtitle(3)).unwrap();
    assert!(stream_url(&descriptor).as_str().contains("secret-token"));
    let shown = [
        format!("{descriptor:?}"),
        serde_json::to_string(&descriptor).unwrap(),
        format!("{source:?}"),
        serde_json::to_string(&source).unwrap(),
        format!("{:?}", context()),
    ];
    for text in shown {
        assert!(
            !text.contains("secret-token") && !text.contains("server-token"),
            "{text}"
        );
    }
}

#[test]
fn direct_play_support_chooses_the_stream() {
    let described = |wire| describe(&source(wire), Default::default());
    let transcoding = "/Videos/movie-1/master.m3u8";
    let url = |descriptor: &PlaybackDescriptor| stream_url(descriptor).clone();

    let supported =
        json!({"Id": "source-1", "SupportsDirectPlay": true, "TranscodingUrl": transcoding});
    assert_eq!(source(supported.clone()).direct_play_available, Some(true));
    let direct = described(supported).unwrap();
    assert_eq!(direct.stream.method, PlaybackMethod::DirectPlay);
    assert_eq!(url(&direct).path(), "/base/Videos/movie-1/stream");
    assert_eq!(query(&url(&direct))["Static"], "true");

    let transcoded = described(
        json!({"Id": "source-1", "SupportsDirectPlay": false, "TranscodingUrl": transcoding}),
    )
    .unwrap();
    assert_eq!(transcoded.stream.method, PlaybackMethod::Transcode);
    assert_eq!(url(&transcoded).path(), "/base/Videos/movie-1/master.m3u8");
    assert_eq!(
        described(json!({"Id": "source-1", "SupportsDirectPlay": false})),
        None
    );

    // The server did not say.
    let unknown = json!({"Id": "source-1", "TranscodingUrl": transcoding});
    assert_eq!(source(unknown.clone()).direct_play_available, None);
    assert_eq!(
        described(unknown).unwrap().stream.method,
        PlaybackMethod::Transcode
    );
    let original = described(json!({"Id": "source-1"})).unwrap();
    assert_eq!(original.stream.method, PlaybackMethod::DirectPlay);
    assert_eq!(query(&url(&original))["Static"], "true");
}

/// A theme song has no media source; its own file is played.
#[test]
fn an_empty_source_plays_the_original_file() {
    let descriptor = describe(&MediaSource::default(), Default::default()).unwrap();
    let url = stream_url(&descriptor).as_str();
    let query = "Container=mp4,mkv&Static=true&ApiKey=secret-token";
    assert_eq!(
        url,
        format!("https://media.example.test/base/Videos/movie-1/stream?{query}")
    );
}

#[test]
fn trickplay_tiles() {
    let tile = |item, width, index| {
        JellyfinPlayback.create_trickplay_tile_url(&context(), item, width, index)
    };
    let expected =
        "https://media.example.test/base/Videos/movie-1/Trickplay/320/4.jpg?ApiKey=secret-token";
    assert_eq!(tile("movie-1", 320, 4).unwrap().as_str(), expected);
    for missing in [
        tile("", 320, 4),
        tile("movie-1", 0, 4),
        tile("movie-1", 320, -1),
    ] {
        assert_eq!(missing, None);
    }
}

#[test]
fn the_playback_info_request_describes_mpv() {
    let media = MediaRef::new(CONNECTION, "item/1");
    let request = JellyfinPlayback
        .create_playback_info_request(&context(), &media, None)
        .unwrap();
    assert_eq!(
        (request.method, request.endpoint.as_str()),
        (HttpMethod::Post, "/Items/item%2F1/PlaybackInfo")
    );
    let body = request.body.unwrap();
    assert_eq!(body["UserId"], "user-1");
    // Without a limit, Jellyfin's default of 8 Mbps transcodes ordinary sources on the local network.
    assert!(body["MaxStreamingBitrate"].as_i64().unwrap() > 8_000_000);
    let profile = &body["DeviceProfile"];
    assert_eq!(profile["MaxStreamingBitrate"], body["MaxStreamingBitrate"]);

    let [direct] = profile["DirectPlayProfiles"].as_array().unwrap().as_slice() else {
        panic!()
    };
    assert_eq!(direct["Type"], "Video");
    assert!(direct.get("Container").is_none() && direct.get("VideoCodec").is_none());
    let decoded: Vec<_> = direct["AudioCodec"].as_str().unwrap().split(',').collect();
    for codec in ["wmav2", "wmapro", "mlp", "pcm_bluray"] {
        assert!(decoded.contains(&codec));
    }

    let [fallback] = profile["TranscodingProfiles"]
        .as_array()
        .unwrap()
        .as_slice()
    else {
        panic!()
    };
    for (key, value) in [
        ("Type", "Video"),
        ("Context", "Streaming"),
        ("Container", "mkv"),
        ("Protocol", "http"),
    ] {
        assert_eq!(fallback[key], value);
    }
    assert!(fallback.get("VideoCodec").is_none() && fallback.get("MaxAudioChannels").is_none());
    // Jellyfin repeats this in the transcoding URL and refuses more than 40 characters.
    let codecs = fallback["AudioCodec"].as_str().unwrap();
    assert!(codecs.len() <= 40 && codecs.starts_with("flac,"));
    assert!(codecs.split(',').all(|codec| decoded.contains(&codec)));

    let formats = |method: &str| -> Vec<&str> {
        let profiles = profile["SubtitleProfiles"].as_array().unwrap().iter();
        profiles
            .filter(|p| p["Method"] == method)
            .map(|p| p["Format"].as_str().unwrap())
            .collect()
    };
    let (embedded, external) = (formats("Embed"), formats("External"));
    // Encode would burn subtitles in, and Hls needs a stream Bloom never asks for.
    assert_eq!(
        embedded.len() + external.len(),
        profile["SubtitleProfiles"].as_array().unwrap().len()
    );
    for format in ["ass", "subrip", "pgssub"] {
        assert!(embedded.contains(&format));
    }
    for format in ["srt", "subrip", "ass", "ssa", "vtt", "webvtt"] {
        assert!(external.contains(&format));
    }
    // The server must never extract graphical formats.
    for format in ["pgssub", "dvdsub", "dvbsub", "mov_text"] {
        assert!(!external.contains(&format));
    }

    let parsed =
        |body| JellyfinPlayback.parse_playback_info_response(&context(), &media, &body, None);
    assert_eq!(
        parsed(json!({"MediaSources": [{"Id": "source-1"}]}))
            .unwrap()
            .media_sources
            .len(),
        1
    );
    assert!(parsed(json!({"MediaSources": []})).is_err());
}

#[test]
fn playback_reports() {
    let report = PlaybackReport {
        event: PlaybackReportEvent::Progress,
        media: movie(),
        position_ms: Some(1234),
        media_version_id: "source-1".into(),
        audio_track_id: "2".into(),
        subtitle_track_id: "4".into(),
        playback_session_id: "session-1".into(),
        is_muted: true,
        method: PlaybackMethod::DirectStream,
        ..Default::default()
    };
    let sent = |report: &PlaybackReport| {
        let sent = JellyfinPlayback.create_report_request(report).unwrap();
        assert_eq!(
            (sent.request.method, sent.request.replay_safe),
            (HttpMethod::Post, false)
        );
        (
            sent.request.endpoint,
            sent.request.body.unwrap(),
            sent.defer_session_expiry,
        )
    };
    let (endpoint, body, deferred) = sent(&report);
    assert_eq!(
        (endpoint.as_str(), deferred),
        ("/Sessions/Playing/Progress", true)
    );
    let expected = json!({"ItemId": "movie-1", "PositionTicks": 12_340_000, "MediaSourceId": "source-1",
        "AudioStreamIndex": 2, "SubtitleStreamIndex": 4, "PlaySessionId": "session-1", "PlayMethod": "DirectStream",
        "CanSeek": true, "IsPaused": false, "IsMuted": true, "RepeatMode": "RepeatNone", "PlaybackOrder": "Default"});
    assert_eq!(body, expected);

    let (endpoint, body, _) = sent(&PlaybackReport {
        event: PlaybackReportEvent::Start,
        position_ms: None,
        ..report.clone()
    });
    assert_eq!(
        (endpoint.as_str(), body.get("PositionTicks")),
        ("/Sessions/Playing", None)
    );

    let (endpoint, body, deferred) = sent(&PlaybackReport {
        event: PlaybackReportEvent::Stop,
        position_ms: Some(4321),
        ..report
    });
    assert_eq!(
        (endpoint.as_str(), deferred),
        ("/Sessions/Playing/Stopped", false)
    );
    let expected = json!({"ItemId": "movie-1", "PositionTicks": 43_210_000, "MediaSourceId": "source-1",
        "PlaySessionId": "session-1"});
    assert_eq!(body, expected);
}

#[test]
fn subtitle_search_and_download() {
    let provider = JellyfinPlayback;
    assert!(provider.supports_subtitle_search());
    // No status document: always offered.
    assert_eq!(
        provider.create_subtitle_search_status_request(&context()),
        None
    );
    let search = provider
        .create_subtitle_search_request(&context(), &target(), "ENG")
        .unwrap();
    let endpoint = "/Items/movie-1/RemoteSearch/Subtitles/eng";
    assert_eq!(
        search,
        PlaybackRequest {
            replay_safe: true,
            ..PlaybackRequest::get(endpoint)
        }
    );

    let body = json!([{"Id": "os-1", "ProviderName": "Open Subtitles", "ThreeLetterISOLanguageName": "eng",
        "Name": "Movie.2020", "Format": "SRT", "DownloadCount": 40, "CommunityRating": 7.5, "IsHashMatch": true,
        "HearingImpaired": false, "Forced": true, "MachineTranslated": true, "AiTranslated": false,
        "DateCreated": "2024-02-03T04:05:06.000Z"}, {"Name": "no id"}]);
    let found = provider
        .parse_subtitle_search_response(body.to_string().as_bytes())
        .unwrap()
        .results;
    let expected = SubtitleSearchResult {
        id: "os-1".into(),
        provider: "Open Subtitles".into(),
        language: "eng".into(),
        title: "Movie.2020".into(),
        format: "srt".into(),
        downloads: 40,
        score: 7.5,
        hearing_impaired: false,
        forced: true,
        machine_translated: true,
        ai_translated: false,
        hash_match: true,
        uploaded_at: Some("2024-02-03T04:05:06Z".parse().unwrap()),
    };
    assert_eq!(found, [expected]);
    assert!(provider.parse_subtitle_search_response(b"{}").is_err());

    // Not safe to replay: a second download could spend the viewer's quota.
    let download = provider
        .create_subtitle_download_request(&context(), &target(), &found[0])
        .unwrap();
    assert_eq!(
        download,
        PlaybackRequest::post("/Items/movie-1/RemoteSearch/Subtitles/os-1", None)
    );
    let downloaded =
        provider.parse_subtitle_download_response(&context(), &target(), &found[0], b"");
    assert_eq!(downloaded, Ok(SubtitleDownload::NeedsPlaybackInfo));
}

#[test]
fn reads_and_writes_without_a_provider_operation() {
    let get = |endpoint: &str| PlaybackRequest::get(endpoint);
    let safe = |endpoint: &str| PlaybackRequest {
        replay_safe: true,
        ..PlaybackRequest::get(endpoint)
    };
    assert_eq!(
        requests::additional_parts("a b", "u"),
        safe("/Videos/a%20b/AdditionalParts?UserId=u")
    );
    assert_eq!(requests::media_segments("i"), get("/MediaSegments/i"));
    let fields = "/Items?UserId=u&Ids=i&Fields=";
    assert_eq!(
        requests::segment_lookup("i", "u"),
        get(&format!("{fields}ProviderIds,SpecialEpisodeNumbers"))
    );
    assert_eq!(
        requests::segment_series_lookup("i", "u"),
        get(&format!("{fields}ProviderIds"))
    );
    assert_eq!(
        requests::trickplay("i", "u"),
        safe(&format!("{fields}Trickplay"))
    );
    assert_eq!(requests::sessions(), safe("/Sessions"));
    let played = PlaybackRequest::post("/UserPlayedItems/i?UserId=u", Some(json!({})));
    assert_eq!(requests::mark_played("i", "u"), played);
    let removed = PlaybackRequest {
        method: HttpMethod::Delete,
        ..get("/Devices?id=d%261")
    };
    assert_eq!(requests::remove_device("d&1"), removed);
}

#[test]
fn a_stream_on_another_host_never_gets_the_token() {
    let wire = json!({"Id": "source-1", "DirectStreamUrl": "https://cdn.example.org/v.mkv?sig=1"});
    let descriptor = describe(&source(wire), PlaybackSelection::default()).unwrap();
    let url = stream_url(&descriptor);
    assert_eq!(url.host_str(), Some("cdn.example.org"));
    let query = query(url);
    assert_eq!(query.get("sig").map(String::as_str), Some("1"));
    assert!(!query.contains_key("ApiKey"), "the token stays with its server");
}

#[test]
fn only_the_web_is_streamed() {
    for key in ["DirectStreamUrl", "TranscodingUrl"] {
        for target in ["file:///etc/passwd", "smb://host.example/share/v.mkv", "edl://%11%/etc/passwd", "ytdl://v"] {
            let wire = json!({"Id": "source-1", key: target});
            assert_eq!(describe(&source(wire), PlaybackSelection::default()), None, "{target}");
        }
    }
}
