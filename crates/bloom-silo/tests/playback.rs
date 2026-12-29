//! Ports of `tests/SiloPlaybackProviderTest.cpp` and the Silo parsing cases of
//! `tests/SubtitleSearchTest.cpp`.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, LazyLock};

use bloom_models::HttpMethod;
use bloom_models::media::MediaRef;
use bloom_models::playback::PlaybackMethod;
use bloom_models::provider::{
    PlaybackProvider, PlaybackProviderContext, PlaybackReplan, PlaybackReplanOperation,
    PlaybackReport, PlaybackReportEvent, PlaybackSelection, PlaybackSessionLoss,
    StoredTrackPreference, SubtitleDownload, SubtitleSearchTarget, TrackPreferenceKind,
    TrackPreferenceWrite,
};
use bloom_models::server_tracks::ServerSubtitleMode;
use bloom_models::streams::{MediaSource, MediaStream, MediaStreamKind, PlaybackInfo};
use bloom_models::subtitle_sync::SubtitleSyncStatus;
use bloom_silo::SiloPlaybackProvider;
use jiff::Timestamp;
use serde_json::{Value, json};

fn context() -> PlaybackProviderContext {
    PlaybackProviderContext {
        server_url: "https://silo.example.test/base".parse().unwrap(),
        access_token: "account-token".into(),
        account_id: "account-1".into(),
        profile_id: "profile-7".into(),
        profile_token: "".into(),
        client_name: String::new(),
        client_version: String::new(),
        device_id: String::new(),
        device_name: String::new(),
        device_platform: String::new(),
        playback_attempt_id: "attempt-0001".into(),
    }
}

fn media() -> MediaRef {
    MediaRef::new("connection-1", "item-42")
}

fn capability() -> Value {
    json!({
        "state": "available",
        "allowed": true,
        "installation_id": "installation-1",
        "protocol_versions": [3],
        "features": ["playback_plan_v3"],
        "deliveries": ["original_http"],
        "future_field": true,
    })
}

fn source() -> MediaSource {
    MediaSource {
        id: "opaque/file-42".into(),
        duration_ms: 120_000,
        ..MediaSource::default()
    }
}

fn decision() -> Value {
    json!({
        "protocol_version": 3,
        "outcome": "playable",
        "session_id": "session-42",
        "playback_plan": {
            "protocol_version": 3,
            "plan_id": "plan:00000001",
            "plan_attempt_key": "v3:00000001",
            "session_id": "session-42",
            "delivery": "original_http",
            "requested_media_file_id": "opaque/file-42",
            "effective_media_file_id": "opaque/file-42",
            "stream": {
                "url": "/api/v2/stream/session-42?st=opaque%2Bvalue",
                "protocol": "http_progressive",
                "headers": {},
                "header_refresh": "none",
            },
            "timeline": {
                "source_start_seconds": 12.345,
                "player_start_seconds": 12.345,
                "stream_origin_seconds": 0,
                "timeline_offset_seconds": 0,
                "can_seek_anywhere": true,
            },
            "source": { "media_file_id": "opaque/file-42", "duration_seconds": 123.456 },
            "selected_tracks": { "audio": { "id": "file:opaque/file-42:audio:0", "index": 0 } },
            "subtitle": { "mode": "off", "inventory": [] },
            "future_field": 1,
        },
        "future_field": 2,
    })
}

fn stream(kind: MediaStreamKind, index: i32, language: &str) -> MediaStream {
    MediaStream {
        index,
        kind,
        language: language.into(),
        ..MediaStream::default()
    }
}

fn external(stream: MediaStream) -> MediaStream {
    MediaStream {
        is_external: true,
        ..stream
    }
}

use MediaStreamKind::{Audio, Subtitle, Video};

/// In `/watch` order: embedded subtitles by FFmpeg index, then external files.
fn source_with_subtitles() -> MediaSource {
    MediaSource {
        media_streams: vec![
            stream(Video, 0, ""),
            stream(Audio, 0, "eng"),
            stream(Subtitle, 2, "eng"),
            stream(Subtitle, 3, "spa"),
            stream(Subtitle, 4, "fre"),
            external(stream(Subtitle, 5, "eng")),
            external(stream(Subtitle, 6, "ger")),
        ],
        ..source()
    }
}

fn inventory_entry(combined_index: i32, source: &str, language: &str) -> Value {
    json!({
        "track_id": format!("file:opaque/file-42:subtitle:{combined_index}"),
        "combined_index": combined_index,
        "source": source,
        "language": language,
        "codec": "subrip",
        "forced": false,
        "default": false,
        "hearing_impaired": false,
        "delivery": "sidecar",
        "url": format!("/api/v2/stream/session-42/subtitles/{combined_index}.vtt"),
    })
}

fn audio_replan(audio: i32, position_ms: i64) -> PlaybackReplan {
    PlaybackReplan {
        audio_track_index: Some(audio),
        position_ms,
        ..PlaybackReplan::default()
    }
}

macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!(
            "../../../tests/contracts/silo-playback-v3/",
            $name
        )))
        .unwrap()
    };
}

/// The protocol fixture's features with the `/api/v2` capability envelope.
fn fixture_capability() -> Value {
    let mut result = capability();
    result["features"] = fixture!("capability_response.json")["features"].clone();
    result
}

/// `/watch` for the fixture's file 42: embedded subtitles at FFmpeg indexes 3 to 5 (combined
/// ordinals 1 to 3) after one external file (index 6, ordinal 0).
fn fixture_source() -> MediaSource {
    MediaSource {
        id: "42".into(),
        media_streams: vec![
            stream(Video, 0, ""),
            stream(Audio, 0, "eng"),
            stream(Subtitle, 3, "eng"),
            stream(Subtitle, 4, "jpn"),
            stream(Subtitle, 5, "fre"),
            external(stream(Subtitle, 6, "eng")),
        ],
        ..source()
    }
}

fn accepted(capability: &Value) -> SiloPlaybackProvider {
    let provider = SiloPlaybackProvider::new();
    assert!(provider.accept_capabilities(&context(), capability));
    provider
}

fn primed() -> SiloPlaybackProvider {
    let provider = accepted(&capability());
    provider
        .parse_playback_start_response(&context(), &media(), &decision(), &source())
        .unwrap();
    provider
}

fn selection(audio: i32, subtitle: Option<i32>, start_position_ms: i64) -> PlaybackSelection {
    PlaybackSelection {
        audio_track: Some(audio),
        subtitle_track: subtitle,
        start_position_ms,
    }
}

fn start_body(
    provider: &SiloPlaybackProvider,
    source: &MediaSource,
    selection: PlaybackSelection,
) -> Value {
    provider
        .create_playback_start_request(&context(), &media(), source, selection)
        .unwrap()
        .body
        .unwrap()
}

fn has(list: &Value, text: &str) -> bool {
    list.as_array()
        .unwrap()
        .iter()
        .any(|value| value.as_str() == Some(text))
}

#[test]
fn gates_start_on_capabilities_and_profile() {
    let provider = SiloPlaybackProvider::new();
    let starts = |context: &PlaybackProviderContext| {
        provider
            .create_playback_start_request(context, &media(), &source(), selection(0, None, 0))
            .is_some()
    };
    assert!(!starts(&context()));
    for state in ["disabled", "future_state"] {
        let mut wire = capability();
        wire["state"] = state.into();
        assert!(!provider.accept_capabilities(&context(), &wire));
    }
    let mut wire = capability();
    wire["allowed"] = false.into();
    assert!(!provider.accept_capabilities(&context(), &wire));
    assert!(provider.accept_capabilities(&context(), &capability()));
    assert!(starts(&context()));
    assert!(!starts(&PlaybackProviderContext {
        profile_id: String::new(),
        ..context()
    }));
    let mut wire = capability();
    wire["protocol_versions"] = json!([4]);
    assert!(!provider.accept_capabilities(&context(), &wire));
    assert!(!starts(&context()));
}

#[test]
fn creates_v3_start_with_opaque_identity() {
    let provider = accepted(&capability());
    let request = provider
        .create_playback_start_request(&context(), &media(), &source(), selection(2, None, 12345))
        .unwrap();
    assert_eq!(request.endpoint, "/api/v2/playback/start");
    assert_eq!(request.method, HttpMethod::Post);
    assert!(request.replay_safe);
    let body = request.body.unwrap();
    assert_eq!(body["file_id"], "opaque/file-42");
    assert_eq!(body["protocol_version"], 3);
    assert_eq!(body["installation_id"], "installation-1");
    assert_eq!(body["playback_attempt_id"], "attempt-0001");
    assert_eq!(body["start_position"], 12.345);
    assert_eq!(body["audio_track_index"], 2);
    assert!(body.get("subtitle_track_index").is_none());
    let caps = &body["client_capabilities"];
    assert_eq!(caps["video_evidence"], "declared");
    assert!(has(&caps["codecs_video"], "hevc"));
    for codec in ["wmav2", "wmapro", "mlp", "pcm_bluray"] {
        assert!(has(&caps["codecs_audio"], codec), "{codec}");
    }
    assert!(body["client_playback_context"]["deliveries"]["original_http"].is_object());
    assert_eq!(body["allow_alternate_versions"], false);
}

#[test]
fn parses_decision_and_opaque_stream() {
    let provider = accepted(&capability());
    let descriptor = provider
        .parse_playback_start_response(&context(), &media(), &decision(), &source())
        .unwrap();
    assert_eq!(descriptor.media_version_id, "opaque/file-42");
    assert_eq!(descriptor.playback_session_id, "session-42");
    assert_eq!(descriptor.duration_ms, 123_456);
    assert_eq!(descriptor.start_position_ms, 12345);
    assert_eq!(descriptor.stream.method, PlaybackMethod::DirectPlay);
    assert_eq!(
        descriptor.stream.url.as_ref().unwrap().as_str(),
        "https://silo.example.test/api/v2/stream/session-42?st=opaque%2Bvalue&token=account-token"
    );
    assert!(descriptor.reporting.progress);
    assert!(!descriptor.reporting.start);
    // The token reaches mpv only: no log and no view model sees it.
    assert!(!format!("{descriptor:?}").contains("account-token"));
    assert!(
        !serde_json::to_string(&descriptor)
            .unwrap()
            .contains("account-token")
    );
}

#[test]
fn rejects_unknown_and_unsafe_plans() {
    let provider = accepted(&capability());
    let refused = |wire: Value| {
        provider
            .parse_playback_start_response(&context(), &media(), &wire, &source())
            .is_err()
    };
    let mut wire = decision();
    wire["outcome"] = "future_outcome".into();
    assert!(refused(wire));
    let mut wire = decision();
    wire["playback_plan"]["delivery"] = "future_delivery".into();
    assert!(refused(wire));
    let mut wire = decision();
    wire["playback_plan"]["stream"]["url"] = "file:///etc/passwd".into();
    assert!(refused(wire));
    let mut wire = decision();
    wire["playback_plan"]["timeline"]["timeline_offset_seconds"] = 12.into();
    assert!(refused(wire));
    assert!(refused(json!({ "stream_url": "https://example.test" })));
}

fn watch(provider: &SiloPlaybackProvider, wire: Value) -> PlaybackInfo {
    provider
        .parse_playback_info_response(&context(), &media(), &wire, None)
        .unwrap()
}

#[test]
fn maps_watch_state_and_seconds() {
    let provider = SiloPlaybackProvider::new();
    assert_eq!(
        provider
            .create_playback_info_request(&context(), &media(), None)
            .unwrap()
            .endpoint,
        "/api/v2/watch/item-42"
    );
    let info = watch(
        &provider,
        json!({ "versions": [{
            "file_id": "file-1",
            "duration_seconds": 123,
            "audio_tracks": [{ "codec": "aac", "default": true }],
        }] }),
    );
    assert_eq!(info.media_sources[0].id, "file-1");
    assert_eq!(info.media_sources[0].duration_ms, 123_000);
    assert!(
        provider
            .parse_playback_info_response(&context(), &media(), &json!({ "versions": [] }), None)
            .is_err()
    );
}

#[test]
fn maps_server_track_preferences() {
    let provider = SiloPlaybackProvider::new();
    let audio = json!([
        { "codec": "truehd", "language": "en", "default": true, "title": "TrueHD 7.1",
          "embedded_title": "Main" },
        { "codec": "aac", "language": "ja", "default": false, "title": "AAC Stereo" },
    ]);
    let version = |effective_audio: i32| {
        json!({
            "file_id": "file-1",
            "audio_tracks": audio,
            "subtitle_tracks": [{ "index": 3, "language": "en", "codec": "subrip",
                                  "forced": false, "hearing_impaired": false }],
            "effective_audio_track_index": effective_audio,
            "effective_audio_language": "ja",
        })
    };
    let info = watch(
        &provider,
        json!({
            "versions": [version(1)],
            "effective_subtitle_mode": "always",
            "effective_subtitle_language": "en",
            "effective_show_forced_subtitles": false,
            "effective_subtitle_track_signature": {
                "source": "embedded", "language": "en", "codec": "subrip", "label": "English",
                "forced": false, "hearing_impaired": true,
            },
        }),
    );
    let source = &info.media_sources[0];
    let server = &source.server_track_preferences;
    // The ordinal into audio_tracks is Bloom's Silo audio stream index.
    assert_eq!(server.audio_stream_index, Some(1));
    assert_eq!(server.subtitle_mode, Some(ServerSubtitleMode::Always));
    assert_eq!(server.subtitle_language, "en");
    assert_eq!(server.show_forced_subtitles, Some(false));
    assert_eq!(server.subtitle_signature.label, "English");
    assert!(server.subtitle_signature.hearing_impaired);
    assert_eq!(source.media_streams[0].embedded_title, "Main");
    assert_eq!(source.media_streams[0].title, "TrueHD 7.1");
    let mapped = serde_json::to_value(source).unwrap();
    assert_eq!(mapped["serverTrackPreferences"]["audioStreamIndex"], 1);
    assert_eq!(mapped["serverTrackPreferences"]["subtitleMode"], "always");

    // Silo resolves the file's default track even without a preference: no server choice then,
    // and no stored subtitle preference either.
    let info = watch(&provider, json!({ "versions": [version(0)] }));
    assert!(info.media_sources[0].server_track_preferences.is_empty());
    let mapped = serde_json::to_value(&info.media_sources[0]).unwrap();
    assert!(mapped.get("serverTrackPreferences").is_none());

    // A track FFmpeg cannot decode is not Silo's fallback.
    let mut undecodable = version(1);
    undecodable["audio_tracks"][0] = json!({ "codec": "unknown", "default": true });
    let info = watch(&provider, json!({ "versions": [undecodable] }));
    let server = &info.media_sources[0].server_track_preferences;
    assert_eq!(server.audio_stream_index, None);
    // The track Silo resolved is kept aside for the stored-preference read.
    assert_eq!(server.resolved_audio_stream_index, Some(1));

    // A stored language without a mode follows Silo's default mode, auto.
    let info = watch(
        &provider,
        json!({ "versions": [version(0)], "effective_subtitle_language": "fr" }),
    );
    assert_eq!(
        info.media_sources[0].server_track_preferences.subtitle_mode,
        Some(ServerSubtitleMode::Auto)
    );
}

#[test]
fn writes_track_preferences_with_silo_identities() {
    let provider = SiloPlaybackProvider::new();
    let mut source = source_with_subtitles();
    source.media_streams[1] = MediaStream {
        title: "TrueHD 7.1".into(),
        embedded_title: "Main".into(),
        codec: "truehd".into(),
        channel_layout: "7.1".into(),
        channels: 8,
        ..stream(Audio, 0, "en")
    };
    source.media_streams.insert(
        2,
        MediaStream {
            codec: "aac".into(),
            ..stream(Audio, 1, "und")
        },
    );
    let request = |kind, content_id: &str, stream_index| {
        provider.create_track_preference_write_request(&TrackPreferenceWrite {
            kind,
            content_id: content_id.into(),
            request_identity: String::new(),
            media_source: source.clone(),
            stream_index,
        })
    };
    use TrackPreferenceKind as Kind;

    let written = request(Kind::Audio, "series/7", Some(0)).unwrap();
    assert_eq!(written.method, HttpMethod::Put);
    assert_eq!(written.endpoint, "/api/v2/audio-prefs/series%2F7");
    assert!(written.replay_safe);
    assert_eq!(
        written.body.unwrap(),
        json!({
            "audio_track_index": 0,
            "audio_language": "en",
            "track_signature": {
                "language": "en", "title": "TrueHD 7.1", "embedded_title": "Main",
                "codec": "truehd", "layout": "7.1", "channels": 8,
            },
        })
    );

    // An undetermined language is no preference; the ordinal still counts.
    let body = request(Kind::Audio, "series/7", Some(1))
        .unwrap()
        .body
        .unwrap();
    assert_eq!(body["audio_track_index"], 1);
    assert!(body.get("audio_language").is_none());

    // Subtitles use Silo's combined ordinal: external files, then embedded.
    let written = request(Kind::Subtitle, "series/7", Some(6)).unwrap();
    assert_eq!(written.endpoint, "/api/v2/subtitle-prefs/series%2F7");
    let body = written.body.unwrap();
    assert_eq!(body["subtitle_track_index"], 1);
    assert_eq!(body["subtitle_mode"], "always");
    assert_eq!(body["subtitle_language"], "ger");
    assert_eq!(body["track_signature"]["source"], "external");
    assert!(body.get("show_forced_subtitles").is_none());
    let body = request(Kind::Subtitle, "series/7", Some(2))
        .unwrap()
        .body
        .unwrap();
    assert_eq!(body["subtitle_track_index"], 2);
    assert_eq!(body["track_signature"]["source"], "embedded");

    let body = request(Kind::Subtitle, "series/7", None)
        .unwrap()
        .body
        .unwrap();
    assert_eq!(
        body,
        json!({ "subtitle_track_index": -1, "subtitle_mode": "off" })
    );

    // Tracks Silo does not know, and items outside a series, are not written.
    assert_eq!(request(Kind::Subtitle, "series/7", Some(9)), None);
    assert_eq!(request(Kind::Subtitle, "", Some(2)), None);

    // A movie's preference lives under the movie's own content ID.
    for (kind, index, route) in [(Kind::Subtitle, 2, "subtitle"), (Kind::Audio, 0, "audio")] {
        assert_eq!(
            request(kind, "movie:heat-1995", Some(index))
                .unwrap()
                .endpoint,
            format!("/api/v2/{route}-prefs/movie%3Aheat-1995")
        );
    }
}

/// The audio pick of `info` once the stored row was read.
fn applied(
    provider: &SiloPlaybackProvider,
    info: &PlaybackInfo,
    row: Option<Value>,
) -> Option<i32> {
    let mut info = info.clone();
    let body = row.map(|row| row.to_string());
    let stored = body
        .as_deref()
        .map_or(StoredTrackPreference::Missing, |body| {
            StoredTrackPreference::Stored(body.as_bytes())
        });
    provider.apply_track_preference_read(&mut info, stored);
    info.media_sources[0]
        .server_track_preferences
        .audio_stream_index
}

#[test]
fn stored_audio_preference_trusts_the_resolved_track() {
    let provider = SiloPlaybackProvider::new();
    let answer = |effective_audio: i32, mut item: Value| {
        item["versions"] = json!([{
            "file_id": "file-1",
            "audio_tracks": [
                { "codec": "truehd", "language": "en", "default": true },
                { "codec": "aac", "language": "ja", "default": false },
            ],
            "effective_audio_track_index": effective_audio,
        }]);
        watch(&provider, item)
    };
    let episode = json!({ "content_id": "episode-2", "type": "episode", "series_id": "series-1" });
    let read = |info: &PlaybackInfo| provider.create_track_preference_read_request(info);

    // On season 1 the user picked the English track, which is also the file's default. On season
    // 2 (or another device) Silo resolves to it again, and the watch response alone cannot tell
    // it from no preference.
    let info = answer(0, episode.clone());
    assert_eq!(info.track_preference_content_id, "series-1");
    assert_eq!(
        info.media_sources[0]
            .server_track_preferences
            .audio_stream_index,
        None
    );
    let request = read(&info).unwrap();
    assert_eq!(request.method, HttpMethod::Get);
    assert_eq!(request.endpoint, "/api/v2/audio-prefs/series-1");

    // The stored row names that track, so the resolved track is the profile's choice.
    let row = json!({ "audio_track_index": 0, "audio_language": "en" });
    assert_eq!(applied(&provider, &info, Some(row)), Some(0));
    // No row (404): the file default stays no preference.
    assert_eq!(applied(&provider, &info, None), None);
    // The row picked a track this file lacks: Silo resolved past it to the default, which is no
    // choice of the profile's.
    let row = json!({ "audio_track_index": 0, "audio_language": "fr",
                      "track_signature": { "language": "fr", "codec": "ac3" } });
    assert_eq!(applied(&provider, &info, Some(row)), None);
    // A row without a language counts only by its exact track signature.
    let row = json!({ "audio_track_index": 3,
                      "track_signature": { "language": "en-US", "codec": "TrueHD" } });
    assert_eq!(applied(&provider, &info, Some(row)), Some(0));
    let row = json!({ "audio_track_index": 0 });
    assert_eq!(applied(&provider, &info, Some(row)), None);

    // A track other than the fallback is the server's choice already (a profile-wide language),
    // so nothing needs reading.
    let info = answer(1, episode);
    assert_eq!(
        info.media_sources[0]
            .server_track_preferences
            .audio_stream_index,
        Some(1)
    );
    assert_eq!(read(&info), None);

    // A movie reads its own row; extras keep none.
    let info = answer(
        0,
        json!({ "content_id": "movie:heat-1995", "type": "movie" }),
    );
    assert_eq!(
        read(&info).unwrap().endpoint,
        "/api/v2/audio-prefs/movie%3Aheat-1995"
    );
    let info = answer(0, json!({ "content_id": "extra-1", "type": "extra" }));
    assert_eq!(read(&info), None);
}

#[test]
fn audio_signature_keeps_silo_titles() {
    // Silo sends no title for the first track, only its container title. Bloom shows the
    // container title, but the signature written back must name the track exactly as Silo does.
    let provider = SiloPlaybackProvider::new();
    let info = watch(
        &provider,
        json!({
            "content_id": "episode-2",
            "type": "episode",
            "series_id": "series-1",
            "versions": [{
                "file_id": "file-1",
                "audio_tracks": [
                    { "codec": "truehd", "language": "en", "default": true,
                      "embedded_title": "Main", "layout": "7.1", "channels": 8 },
                    { "codec": "ac3", "language": "en", "default": false,
                      "title": "Commentary", "embedded_title": "Director" },
                ],
                "effective_audio_track_index": 0,
            }],
        }),
    );
    let source = &info.media_sources[0];
    assert_eq!(source.media_streams[0].title, "Main");
    assert!(source.media_streams[0].title_from_embedded_title);
    assert!(!source.media_streams[1].title_from_embedded_title);

    let signature = |stream: usize| {
        let write = TrackPreferenceWrite {
            kind: TrackPreferenceKind::Audio,
            content_id: "series-1".into(),
            request_identity: String::new(),
            media_source: source.clone(),
            stream_index: Some(source.media_streams[stream].index),
        };
        let request = provider.create_track_preference_write_request(&write);
        request.unwrap().body.unwrap()["track_signature"].clone()
    };
    let main = signature(0);
    assert_eq!(
        main,
        json!({ "language": "en", "embedded_title": "Main", "codec": "truehd", "layout": "7.1",
                "channels": 8 })
    );
    // A track with both titles sends both.
    assert_eq!(signature(1)["title"], "Commentary");
    assert_eq!(signature(1)["embedded_title"], "Director");

    // The stored row Silo hands back with that signature names the track.
    let row = json!({ "audio_track_index": 0, "track_signature": main });
    assert_eq!(applied(&provider, &info, Some(row.clone())), Some(0));
    // A signature carrying the display title is not Silo's track.
    let mut display_title = row;
    display_title["track_signature"]["title"] = "Main".into();
    assert_eq!(applied(&provider, &info, Some(display_title)), None);
}

#[test]
fn replans_audio_with_durable_request_identity() {
    let provider = primed();
    let request = provider
        .create_replan_request(&context(), "session-42", &audio_replan(2, 23456))
        .unwrap();
    assert_eq!(request.endpoint, "/api/v2/playback/session-42/replan");
    assert_eq!(request.method, HttpMethod::Post);
    assert!(request.replay_safe);
    let body = request.body.unwrap();
    assert_eq!(body["operation"], "track_change");
    assert_eq!(body["playback_attempt_id"], "attempt-0001");
    assert!(!body["replan_request_id"].as_str().unwrap().is_empty());
    assert_eq!(body["position_seconds"], 23.456);
    assert_eq!(body["selected_tracks"]["audio"]["index"], 2);
    provider
        .parse_replan_response(&context(), &decision())
        .unwrap();
    assert_eq!(
        provider.create_replan_request(&context(), "unknown-session", &audio_replan(2, 0)),
        None
    );
}

fn report(event: PlaybackReportEvent, session: &str, position_ms: Option<i64>) -> PlaybackReport {
    PlaybackReport {
        event,
        media: media(),
        position_ms,
        playback_session_id: session.into(),
        ..PlaybackReport::default()
    }
}

#[test]
fn sequences_reports_and_finalizes_stop() {
    let provider = primed();
    let send = |event| provider.create_report_request(&report(event, "session-42", Some(12345)));
    let progress = send(PlaybackReportEvent::Progress).unwrap();
    assert_eq!(
        progress.request.endpoint,
        "/api/v2/playback/session-42/progress"
    );
    assert!(progress.defer_session_expiry);
    assert_eq!(
        progress.request.body.unwrap(),
        json!({ "installation_id": "installation-1", "sequence": 1, "position": 12.345,
                "is_paused": false })
    );
    let paused = send(PlaybackReportEvent::Pause)
        .unwrap()
        .request
        .body
        .unwrap();
    assert_eq!(paused["sequence"], 2);
    assert_eq!(paused["is_paused"], true);
    let stop = send(PlaybackReportEvent::Stop).unwrap();
    assert_eq!(stop.request.method, HttpMethod::Delete);
    assert_eq!(stop.request.endpoint, "/api/v2/playback/session-42");
    assert!(!stop.defer_session_expiry);
    let body = stop.request.body.unwrap();
    assert_eq!(body["sequence"], 3);
    assert!(!body["stop_id"].as_str().unwrap().is_empty());
    assert_eq!(send(PlaybackReportEvent::Stop), None);
}

#[test]
fn isolates_accounts_and_connections() {
    let provider = primed();
    let other = PlaybackProviderContext {
        account_id: "another-account".into(),
        ..context()
    };
    assert_eq!(
        provider.create_replan_request(&other, "session-42", &audio_replan(0, 0)),
        None
    );
    let mut elsewhere = report(PlaybackReportEvent::Progress, "session-42", Some(0));
    elsewhere.media.connection_id = "another-connection".into();
    assert_eq!(provider.create_report_request(&elsewhere), None);
}

#[test]
fn maps_trickplay_with_version_and_expiry_guards() {
    static NOW: LazyLock<Timestamp> = LazyLock::new(|| "2026-11-01T10:00:00Z".parse().unwrap());
    let elapsed = Arc::new(AtomicI64::new(0));
    let clock = elapsed.clone();
    let provider = SiloPlaybackProvider::with_clock(Arc::new(move || {
        *NOW + jiff::SignedDuration::from_secs(clock.load(Ordering::Relaxed))
    }));
    let mut caps = capability();
    caps["features"] = json!(["playback_plan_v3", "trickplay_v1"]);
    assert!(provider.accept_capabilities(&context(), &caps));
    let files = watch(
        &provider,
        json!({ "versions": [
            { "file_id": "opaque/file-1", "trickplay_available": true },
            { "file_id": "file-2", "trickplay_available": false },
        ] }),
    )
    .media_sources;
    let request = |id: &str| {
        let file = files.iter().find(|file| file.id == id).unwrap();
        provider.create_trickplay_info_request(&context(), &media(), file)
    };
    assert_eq!(
        request("opaque/file-1").unwrap().endpoint,
        "/api/v2/watch/item-42/trickplay?file_id=opaque/file-1"
    );
    assert_eq!(request("file-2"), None);

    let mut previews = json!({
        "file_id": "opaque/file-1",
        "interval_ms": 10000,
        "thumbnail_width": 300,
        "thumbnail_height": 169,
        "tile_columns": 10,
        "tile_rows": 10,
        "thumbnail_count": 120,
        "expires_at": "2026-11-01T10:01:00.000Z",
        "sheets": [
            { "index": 1, "url": "/sheet-1.jpg?token=opaque%2Bvalue" },
            { "index": 0, "url": "/sheet-0.jpg?token=opaque%2Fvalue" },
        ],
    });
    let parse = |previews: &Value, file| {
        provider.parse_trickplay_info_response(&context(), &media(), previews, file)
    };
    let tile = |context: &PlaybackProviderContext, index| {
        provider
            .create_trickplay_tile_url(context, "item-42", 300, index)
            .map(String::from)
    };
    let mapped = parse(&previews, "opaque/file-1");
    assert_eq!(mapped.len(), 1);
    assert_eq!(mapped[&300].width, 300);
    assert_eq!(mapped[&300].interval, 10000);
    assert_eq!(mapped[&300].tile_index(101), Some(1));
    assert_eq!(
        tile(&context(), 0).unwrap(),
        "https://silo.example.test/sheet-0.jpg?token=opaque%2Fvalue"
    );
    assert_eq!(tile(&context(), 2), None);
    let other = PlaybackProviderContext {
        account_id: "another-account".into(),
        ..context()
    };
    assert_eq!(tile(&other, 0), None);
    // The signed sheets run out.
    elapsed.store(60, Ordering::Relaxed);
    assert_eq!(tile(&context(), 0), None);
    elapsed.store(0, Ordering::Relaxed);

    assert!(parse(&previews, "file-2").is_empty());
    previews["tile_columns"] = i32::MAX.into();
    assert!(parse(&previews, "opaque/file-1").is_empty());
    assert_eq!(tile(&context(), 0), None);
    previews["tile_columns"] = 10.into();
    previews["expires_at"] = "2026-11-01T09:59:59.000Z".into();
    assert!(parse(&previews, "opaque/file-1").is_empty());
    // Every sheet is there once.
    previews["expires_at"] = "2026-11-01T10:01:00.000Z".into();
    assert_eq!(parse(&previews, "opaque/file-1").len(), 1);
    previews["sheets"][0]["index"] = 0.into();
    assert!(parse(&previews, "opaque/file-1").is_empty());
}

#[test]
fn start_body_matches_pinned_v2_schema() {
    let manifest: Value = serde_json::from_str(include_str!(
        "../../../tests/contracts/silo-v2-openapi-manifest.json"
    ))
    .unwrap();
    let schemas = &manifest["schemas"];
    let verify = |object: &Value, name: &str| {
        let schema = &schemas[name];
        let object = object.as_object().unwrap();
        for key in schema["required"].as_array().into_iter().flatten() {
            let key = key.as_str().unwrap();
            assert!(object.contains_key(key), "{name} lacks {key}");
        }
        for key in object.keys() {
            assert!(
                schema["properties"].get(key).is_some(),
                "{name} has no {key}"
            );
        }
    };
    let provider = accepted(&capability());
    let body = start_body(&provider, &source(), selection(0, None, 1000));
    verify(&body, "PlaybackStartBody");
    verify(&body["client_capabilities"], "ClientCodecCapabilitiesV3");
    let playback = &body["client_playback_context"];
    verify(playback, "ClientPlaybackContextV3");
    let direct = &playback["deliveries"]["original_http"];
    verify(direct, "DeliveryCapabilityV3");
    verify(&direct["subtitles"], "DeliverySubtitleCapabilitiesV3");
    for native in direct["subtitles"]["native_embedded"].as_array().unwrap() {
        verify(native, "NativeEmbeddedSubtitleCapabilityV3");
    }
    let hls = &playback["deliveries"]["hls"];
    verify(hls, "DeliveryCapabilityV3");
    verify(&hls["subtitles"], "DeliverySubtitleCapabilitiesV3");
    verify(&hls["hdr_details"], "HDRCapabilitiesV3");

    // Replans carry the same capability bodies plus their own envelope.
    provider
        .parse_playback_start_response(&context(), &media(), &decision(), &source())
        .unwrap();
    let replan = PlaybackReplan {
        operation: PlaybackReplanOperation::SeekReanchor,
        ..PlaybackReplan::default()
    };
    let request = provider
        .create_replan_request(&context(), "session-42", &replan)
        .unwrap();
    verify(&request.body.unwrap(), "PlaybackReplanBody");
    assert_eq!(
        schemas["PlaybackStartBody"]["properties"]["file_id"]["type"],
        "string"
    );
    assert!(body["file_id"].is_string());
}

#[test]
fn media_authorization_stays_on_its_origin_and_rejected_plans_stop() {
    let provider = accepted(&capability());
    let mut wire = decision();
    wire["playback_plan"]["stream"]["url"] =
        "https://proxy.example.test/opaque?st=signed%2Bvalue".into();
    let external = provider
        .parse_playback_start_response(&context(), &media(), &wire, &source())
        .unwrap();
    assert_eq!(
        external.stream.url.unwrap().as_str(),
        "https://proxy.example.test/opaque?st=signed%2Bvalue"
    );

    // Bloom refuses the stream, but the server opened the session, so it is stopped.
    let mut wire = decision();
    wire["playback_plan"]["delivery"] = "future_delivery".into();
    assert!(
        provider
            .parse_playback_start_response(&context(), &media(), &wire, &source())
            .is_err()
    );
    let session = provider.started_session_id(&wire).unwrap();
    assert_eq!(session, "session-42");
    let cleanup = provider
        .create_report_request(&report(PlaybackReportEvent::Stop, &session, None))
        .unwrap()
        .request;
    assert!(cleanup.replay_safe);
    let body = cleanup.body.unwrap();
    assert!(body.get("position").is_none());
    assert!(body.get("sequence").is_none());
    assert_eq!(provider.started_session_id(&wire), None);
}

#[test]
fn sends_subtitle_selection_as_combined_ordinal() {
    let provider = accepted(&capability());
    let ordinal = |index: Option<i32>| {
        start_body(&provider, &source_with_subtitles(), selection(0, index, 0))
            .get("subtitle_track_index")
            .and_then(Value::as_i64)
    };
    // Silo counts external files first: 5 -> 0, 6 -> 1, then embedded 2 -> 2.
    assert_eq!(ordinal(Some(5)), Some(0));
    assert_eq!(ordinal(Some(6)), Some(1));
    assert_eq!(ordinal(Some(2)), Some(2));
    assert_eq!(ordinal(Some(4)), Some(4));
    assert_eq!(ordinal(Some(9)), None);
    assert_eq!(ordinal(None), None);
}

#[test]
fn claims_native_embedded_subtitles() {
    let provider = accepted(&capability());
    let body = start_body(&provider, &source(), selection(0, None, 0));
    assert!(has(&body["client_features"], "embedded_subtitles_v1"));
    let native = body["client_playback_context"]["deliveries"]["original_http"]["subtitles"]
        ["native_embedded"]
        .as_array()
        .unwrap();
    assert!((1..=16).contains(&native.len()));
    for capability in native {
        assert_eq!(capability["track_identity"], "ffmpeg_stream_index");
        assert!(has(&capability["codecs"], "hdmv_pgs_subtitle"));
        assert!(has(&capability["codecs"], "ass"));
    }
    for container in ["mkv", "mp4"] {
        assert!(native.iter().any(|entry| entry["container"] == container));
    }
    assert!(has(&body["client_capabilities"]["containers"], "m2ts"));
}

#[test]
fn keeps_embedded_subtitles_in_the_original_stream() {
    let provider = accepted(&capability());
    let mut wire = decision();
    let plan = &mut wire["playback_plan"];
    plan["selected_tracks"] =
        json!({ "subtitle": { "id": "file:opaque/file-42:subtitle:1", "index": 1 } });
    plan["subtitle"] = json!({
        "mode": "render",
        "track_id": "file:opaque/file-42:subtitle:1",
        "inventory": [
            inventory_entry(0, "external", "eng"), inventory_entry(1, "external", "ger"),
            inventory_entry(2, "embedded", "eng"), inventory_entry(3, "embedded", "spa"),
            inventory_entry(4, "embedded", "fre"), inventory_entry(5, "downloaded", "ita"),
        ],
    });
    let descriptor = provider
        .parse_playback_start_response(&context(), &media(), &wire, &source_with_subtitles())
        .unwrap();
    let tracks = &descriptor.subtitle_tracks;
    assert!(tracks.iter().all(|track| track.is_external));
    let indexes: Vec<_> = tracks.iter().map(|track| track.source_index).collect();
    assert_eq!(indexes, [Some(5), Some(6), None]);
    assert_eq!(tracks[2].language, "ita");
    assert_eq!(descriptor.selected_subtitle_track_id, "1");
}

#[test]
fn evicts_oldest_session_instead_of_refusing_starts() {
    let provider = accepted(&capability());
    for index in 0..70 {
        let mut wire = decision();
        let id = format!("session-{index}");
        wire["playback_plan"]["session_id"] = id.clone().into();
        wire["session_id"] = id.into();
        provider
            .parse_playback_start_response(&context(), &media(), &wire, &source())
            .unwrap();
    }
    start_body(&provider, &source(), selection(0, None, 0));
    let progress = |session| {
        provider.create_report_request(&report(PlaybackReportEvent::Progress, session, Some(1000)))
    };
    assert_eq!(progress("session-0"), None);
    assert!(progress("session-69").is_some());
}

#[test]
fn classifies_lost_sessions_and_surfaces_terminals() {
    let provider = accepted(&capability());
    assert!(provider.queued_sessions_expire());
    use PlaybackReportEvent as Event;
    for (event, status, loss) in [
        (Event::Progress, 404, PlaybackSessionLoss::Expired),
        (Event::Progress, 410, PlaybackSessionLoss::Ended),
        (Event::Progress, 500, PlaybackSessionLoss::None),
        (Event::Pause, 410, PlaybackSessionLoss::Ended),
        (Event::Stop, 404, PlaybackSessionLoss::None),
    ] {
        let report = report(event, "", None);
        assert_eq!(provider.classify_report_failure(&report, status), loss);
    }

    let terminal = json!({
        "protocol_version": 3,
        "outcome": "terminal",
        "terminal": {
            "reason": "subtitle_codec_unsupported",
            "message": "Subtitle format arib_caption has no route.",
            "retryable": false,
        },
    });
    let refused = provider
        .parse_playback_start_response(&context(), &media(), &terminal, &source())
        .unwrap_err();
    assert_eq!(refused.0, "Subtitle format arib_caption has no route.");
}

#[test]
fn negotiates_hls_after_the_original() {
    let provider = accepted(&capability());
    let body = start_body(&provider, &source(), selection(0, None, 0));
    let deliveries = body["client_playback_context"]["deliveries"]
        .as_object()
        .unwrap();
    let mut names: Vec<_> = deliveries.keys().collect();
    names.sort();
    assert_eq!(names, ["hls", "original_http"]);
    let hls = &deliveries["hls"];
    assert_eq!(hls["enabled"], true);
    assert_eq!(hls["supported_on_device"], true);
    assert_eq!(hls["hdr_details"]["hdr10"], true);
    assert_eq!(hls["subtitles"]["font_attachments"], false);
    assert!(!has(&body["client_features"], "hls_subtitle_renditions_v1"));

    // Renditions are requested only from a server that offers them.
    let mut caps = capability();
    caps["features"] = json!([
        "playback_plan_v3",
        "hls_subtitle_renditions_v1",
        "hls_remux_subtitle_renditions_v1"
    ]);
    assert!(provider.accept_capabilities(&context(), &caps));
    let body = start_body(&provider, &source(), selection(0, None, 0));
    assert!(has(&body["client_features"], "hls_subtitle_renditions_v1"));
    assert!(has(
        &body["client_features"],
        "hls_remux_subtitle_renditions_v1"
    ));
}

#[test]
fn accepts_transcode_with_subtitle_rendition() {
    let provider = accepted(&fixture_capability());
    let watched = MediaSource {
        media_streams: vec![
            stream(Video, 0, ""),
            stream(Audio, 0, "eng"),
            stream(Subtitle, 3, "eng"),
        ],
        ..source()
    };
    let descriptor = provider
        .parse_playback_start_response(
            &context(),
            &media(),
            &fixture!("hls-subtitle-rendition-decision_response.json"),
            &watched,
        )
        .unwrap();
    let stream = &descriptor.stream;
    assert_eq!(stream.method, PlaybackMethod::Transcode);
    assert_eq!(
        stream.url.as_ref().unwrap().as_str(),
        "https://silo.example.test/playback/transcode/11111111-1111-4111-8111-111111111111/\
         master.m3u8?token=account-token"
    );
    // Long playlists carry their query through EXT-X-DEFINE, which FFmpeg does not expand; mpv
    // sends the bearer with every playlist and segment.
    assert_eq!(
        stream.headers.get("Authorization"),
        Some("Bearer account-token")
    );
    assert_eq!(descriptor.media_version_id, "42");
    assert_eq!(descriptor.start_position_ms, 12500);
    assert_eq!(stream.timeline_offset_ms, 0);
    assert!(!stream.seek_requires_reanchor);
    assert!(!stream.carries_source_tracks);
    assert_eq!(stream.delivered_audio_tracks, [0]);
    assert!(stream.pins_audio_track);
    assert_eq!(stream.pinned_audio_track_id, "0");
    // The embedded track rides in the HLS stream as its only subtitle.
    assert_eq!(stream.delivered_subtitle_tracks, [3]);
    assert_eq!(descriptor.subtitle_tracks.len(), 1);
    let track = &descriptor.subtitle_tracks[0];
    assert!(!track.is_external);
    assert!(!track.requires_replan);
    assert_eq!(track.source_index, Some(3));
    assert_eq!(descriptor.selected_subtitle_track_id, "0");

    let plain = provider
        .parse_playback_start_response(
            &context(),
            &media(),
            &fixture!("learned-limit-decision_response.json"),
            &watched,
        )
        .unwrap();
    assert!(plain.stream.delivered_subtitle_tracks.is_empty());
    assert_eq!(plain.selected_subtitle_track_id, "");
}

#[test]
fn anchors_remux_timeline_and_routes_subtitles() {
    let provider = accepted(&capability());
    let mut wire = fixture!("decision_response.json");
    let plan = &mut wire["playback_plan"];
    plan["delivery"] = "server_remux_hls".into();
    plan["stream"]["url"] =
        "/playback/transcode/11111111-1111-4111-8111-111111111111/master.m3u8".into();
    plan["stream"]["protocol"] = "hls".into();
    // A copy remux resumed at 312.5 s starts at the preceding keyframe, 300 s.
    plan["timeline"] = json!({
        "source_start_seconds": 312.5, "stream_origin_seconds": 300, "player_start_seconds": 12.5,
        "timeline_offset_seconds": 300, "seek_window_start_seconds": 300,
        "can_seek_anywhere": false, "seek_restoration": "source_position",
    });
    let parse = |wire: &Value| {
        provider.parse_playback_start_response(&context(), &media(), wire, &fixture_source())
    };
    assert!(parse(&wire).unwrap_err().0.contains("server_remux_hls"));

    assert!(provider.accept_capabilities(&context(), &fixture_capability()));
    let descriptor = parse(&wire).unwrap();
    assert_eq!(descriptor.stream.method, PlaybackMethod::DirectStream);
    assert_eq!(descriptor.stream.timeline_offset_ms, 300_000);
    assert!(descriptor.stream.seek_requires_reanchor);
    assert_eq!(descriptor.start_position_ms, 312_500);
    assert_eq!(descriptor.duration_ms, 7_200_000);
    // External and downloaded sidecars play locally; embedded tracks, which the stream lacks, are
    // asked for; nothing is selected under "off".
    let tracks: Vec<_> = descriptor
        .subtitle_tracks
        .iter()
        .map(|track| {
            (
                track.track_id.as_str(),
                track.source_index,
                track.is_external,
                track.requires_replan,
            )
        })
        .collect();
    assert_eq!(
        tracks,
        [
            ("0", Some(6), true, false),
            ("1", Some(3), false, true),
            ("2", Some(4), false, true),
            ("3", Some(5), false, true),
            ("4", None, true, false),
        ]
    );
    assert_eq!(descriptor.selected_subtitle_track_id, "");

    // Burn-in pins the track; any other subtitle needs a new stream.
    let plan = &mut wire["playback_plan"];
    plan["subtitle"]["mode"] = "burn_in".into();
    plan["subtitle"]["track_id"] = "file:42:subtitle:3".into();
    plan["selected_tracks"] = json!({
        "audio": { "id": "file:42:audio:0", "index": 0 },
        "subtitle": { "id": "file:42:subtitle:3", "index": 3 },
    });
    let burned = parse(&wire).unwrap();
    assert!(burned.stream.subtitle_burned_in);
    assert!(burned.stream.pins_subtitle_track);
    assert_eq!(burned.stream.pinned_subtitle_track_id, "5");
    assert_eq!(burned.selected_subtitle_track_id, "3");

    // An extracted embedded track arrives as the plan's sidecar artifact.
    let plan = &mut wire["playback_plan"];
    plan["subtitle"]["mode"] = "render".into();
    plan["subtitle"]["track_id"] = "file:42:subtitle:1".into();
    plan["subtitle"]["artifact"] = json!({
        "url": "/stream/session/subtitles/1.ass?file_id=42", "mime_type": "text/x-ssa",
        "format": "ass", "timing_origin_seconds": 0,
    });
    let extracted = parse(&wire).unwrap();
    let selected = &extracted.subtitle_tracks[1];
    assert!(selected.is_external);
    assert!(!selected.requires_replan);
    assert_eq!(selected.source_index, Some(3));
    let url = selected.external_url.as_ref().unwrap();
    assert!(url.path().ends_with("/subtitles/1.ass"));
    assert!(!extracted.stream.subtitle_burned_in);

    // Bloom never asks for progressive remux, so it never plays one.
    let plan = &mut wire["playback_plan"];
    plan["delivery"] = "server_remux_progressive".into();
    plan["stream"]["protocol"] = "http_progressive".into();
    assert!(
        parse(&wire)
            .unwrap_err()
            .0
            .contains("server_remux_progressive")
    );
}

#[test]
fn replans_seeks_and_track_changes() {
    let provider = accepted(&fixture_capability());
    let mut wire = fixture!("decision_response.json");
    let plan = &mut wire["playback_plan"];
    plan["selected_tracks"] = json!({
        "audio": { "id": "file:42:audio:0", "index": 0 },
        "subtitle": { "id": "file:42:subtitle:0", "index": 0 },
    });
    let plan = plan.clone();
    provider
        .parse_playback_start_response(&context(), &media(), &wire, &fixture_source())
        .unwrap();
    let session = "11111111-1111-4111-8111-111111111111";
    let body = |replan: &PlaybackReplan| {
        provider
            .create_replan_request(&context(), session, replan)
            .unwrap()
            .body
            .unwrap()
    };

    let seek = PlaybackReplan {
        operation: PlaybackReplanOperation::SeekReanchor,
        position_ms: 1_234_500,
        ..PlaybackReplan::default()
    };
    let sent = body(&seek);
    assert_eq!(sent["operation"], "seek_reanchor");
    assert_eq!(sent["position_seconds"], 1234.5);
    assert_eq!(sent["failed_plan_id"], plan["plan_id"]);
    // A reanchor keeps the server's tracks.
    assert_eq!(sent["selected_tracks"], plan["selected_tracks"]);

    let change = |index, id: &str| {
        body(&PlaybackReplan {
            subtitle_track_index: index,
            subtitle_track_id: id.into(),
            position_ms: 60_000,
            ..PlaybackReplan::default()
        })
    };
    // An embedded PGS track, combined ordinal 2.
    let sent = change(Some(4), "");
    assert_eq!(sent["operation"], "track_change");
    assert_eq!(sent["selected_tracks"]["audio"]["index"], 0);
    assert_eq!(
        sent["selected_tracks"]["subtitle"],
        json!({ "id": "file:42:subtitle:2", "index": 2 })
    );
    // A downloaded track, which the source lacks.
    assert_eq!(
        change(None, "4")["selected_tracks"]["subtitle"],
        json!({ "id": "file:42:subtitle:4", "index": 4 })
    );
    assert!(
        change(None, "")["selected_tracks"]
            .get("subtitle")
            .is_none()
    );

    // The replacement plan becomes the one the next replan replaces.
    let mut replacement = fixture!("hls-subtitle-rendition-decision_response.json");
    replacement["playback_plan"]["plan_id"] = "plan:replacement".into();
    let descriptor = provider
        .parse_replan_response(&context(), &replacement)
        .unwrap();
    assert_eq!(descriptor.stream.method, PlaybackMethod::Transcode);
    assert_eq!(body(&seek)["failed_plan_id"], "plan:replacement");

    let terminal = json!({
        "protocol_version": 3,
        "outcome": "adaptation_unavailable",
        "session_id": session,
        "terminal": { "reason": "adaptation_exhausted", "message": "No route remains.",
                      "retryable": false },
    });
    let refused = provider
        .parse_replan_response(&context(), &terminal)
        .unwrap_err();
    assert_eq!(refused.0, "No route remains.");
}

#[test]
fn maps_subtitle_sync_keys() {
    let provider = accepted(&capability());
    let external_key = format!("external-{}", "a".repeat(64));
    let entry = |index, source: &str, key: &str| {
        let mut entry = inventory_entry(index, source, "eng");
        if !key.is_empty() {
            entry["sync_key"] = key.into();
        }
        entry
    };
    let mut wire = decision();
    wire["playback_plan"]["subtitle"] = json!({
        "mode": "off",
        "inventory": [
            entry(0, "external", &external_key), entry(1, "external", "external-NOTHEX"),
            entry(2, "embedded", "stored-9"), entry(3, "embedded", ""), entry(4, "embedded", ""),
            entry(5, "downloaded", "stored-17"), entry(6, "downloaded", "stored-0"),
        ],
    });
    let descriptor = provider
        .parse_playback_start_response(&context(), &media(), &wire, &source_with_subtitles())
        .unwrap();
    // A key the path pattern refuses is dropped; embedded tracks never get one.
    let keys: Vec<_> = descriptor
        .subtitle_tracks
        .iter()
        .map(|track| track.sync_key.as_str())
        .collect();
    assert_eq!(keys, [external_key.as_str(), "", "stored-17", ""]);
    let mapped = serde_json::to_value(&descriptor.subtitle_tracks[0]).unwrap();
    assert_eq!(mapped["syncKey"], external_key);
}

#[test]
fn builds_subtitle_sync_requests() {
    let provider = SiloPlaybackProvider::new();
    assert!(provider.supports_subtitle_sync());
    let status = provider.create_subtitle_sync_status_request().unwrap();
    assert_eq!(status.endpoint, "/api/v2/subtitles/sync/status");
    assert_eq!(status.method, HttpMethod::Get);
    assert!(status.replay_safe);
    let flags = |document: Value| {
        let parsed = provider.parse_subtitle_sync_status(document.to_string().as_bytes());
        (parsed.available, parsed.auto_sync, parsed.external)
    };
    let document = |auto: bool, external: bool, state: &str, allowed: bool| {
        json!({ "auto_sync": auto, "external": external, "revision": "r1", "state": state,
                "allowed": allowed })
    };
    assert_eq!(
        flags(document(false, true, "available", true)),
        (true, false, true)
    );
    assert_eq!(
        flags(document(true, false, "available", true)),
        (true, true, false)
    );
    let none = (false, false, false);
    assert_eq!(flags(document(true, true, "available", false)), none);
    assert_eq!(flags(document(false, true, "not_configured", true)), none);
    assert!(!provider.parse_subtitle_sync_status(b"not json").available);

    let read = provider
        .create_subtitle_sync_read_request("opaque/file-42", "stored-17")
        .unwrap();
    assert_eq!(
        read.endpoint,
        "/api/v2/subtitles/opaque%2Ffile-42/sync/stored-17"
    );
    assert_eq!(read.method, HttpMethod::Get);
    assert!(read.replay_safe);
    assert_eq!(read.if_match, None);

    // A start is coalescing: a replay joins the active job.
    let start = provider
        .create_subtitle_sync_start_request("42", "stored-17")
        .unwrap();
    assert_eq!(start.endpoint, "/api/v2/subtitles/42/sync/stored-17");
    assert_eq!(start.method, HttpMethod::Post);
    assert!(start.replay_safe);
    assert_eq!(start.body, None);

    let reset = provider
        .create_subtitle_timing_reset_request("42", "stored-17", "\"etag-1\"")
        .unwrap();
    assert_eq!(reset.endpoint, "/api/v2/subtitles/42/sync/stored-17/timing");
    assert_eq!(reset.method, HttpMethod::Put);
    assert_eq!(reset.if_match.as_deref(), Some("\"etag-1\""));
    assert_eq!(reset.body, Some(json!({ "offset_ms": 0, "scale": 1 })));
    assert!(reset.replay_safe);

    // No validator, no file, or a key outside the path pattern: no request.
    assert_eq!(
        provider.create_subtitle_timing_reset_request("42", "stored-17", ""),
        None
    );
    assert_eq!(
        provider.create_subtitle_sync_read_request("", "stored-17"),
        None
    );
    for key in ["stored-17/../x", ""] {
        assert_eq!(provider.create_subtitle_sync_start_request("42", key), None);
    }
}

#[test]
fn parses_subtitle_sync_state() {
    let provider = SiloPlaybackProvider::new();
    let parse = |subtitle: Value| {
        provider.parse_subtitle_sync_state(json!({ "subtitle": subtitle }).to_string().as_bytes())
    };
    let running = parse(json!({
        "key": "stored-17", "media_file_id": "42", "source": "downloaded", "language": "it",
        "format": "srt", "label": "Release", "stored_subtitle_id": "17",
        "timing": { "offset_ms": 0, "scale": 1 },
        "sync": { "id": "9", "status": "running", "trigger": "manual", "phase": "analyzing",
                  "progress": 0.42, "confidence": null },
    }))
    .unwrap();
    assert_eq!(running.key, "stored-17");
    assert_eq!(running.media_file_id, "42");
    assert!(running.timing.is_identity());
    assert_eq!(running.job.id, "9");
    assert_eq!(running.job.status, SubtitleSyncStatus::Running);
    assert_eq!(running.job.phase, "analyzing");
    assert_eq!(running.job.progress, 0.42);
    assert!(running.is_active());
    let mapped = serde_json::to_value(&running).unwrap();
    assert_eq!(mapped["job"]["status"], "running");

    let synced = parse(json!({
        "key": "stored-17", "media_file_id": "42",
        "timing": { "offset_ms": -2300, "scale": 1.0427 },
        "sync": { "id": "9", "status": "synced", "confidence": 0.93,
                  "result": { "offset_ms": -2300, "scale": 1.0427 } },
    }))
    .unwrap();
    assert_eq!(synced.timing.offset_ms, -2300);
    assert_eq!(synced.timing.scale, 1.0427);
    assert_eq!(synced.job.status, SubtitleSyncStatus::Synced);
    assert!(!synced.is_active());

    let failed = parse(json!({
        "key": "stored-17", "timing": { "offset_ms": 0, "scale": 1 },
        "sync": { "id": "10", "status": "failed", "failure": "no_audio" },
    }))
    .unwrap();
    assert_eq!(failed.job.status, SubtitleSyncStatus::Failed);
    assert_eq!(failed.job.failure, "noAudio");

    // Never synced: no job.
    let fresh = parse(json!({ "key": "stored-17", "timing": { "offset_ms": 0, "scale": 1 } }));
    assert_eq!(fresh.unwrap().job.status, SubtitleSyncStatus::None);
    assert_eq!(parse(json!({ "key": "stored-17" })), None);
    assert_eq!(parse(json!({ "key": "bogus", "timing": {} })), None);
}

#[test]
fn searches_and_downloads_subtitles() {
    let provider = SiloPlaybackProvider::new();
    assert!(provider.supports_subtitle_search());
    let context = PlaybackProviderContext {
        server_url: "https://silo.example.test".parse().unwrap(),
        ..context()
    };
    let status = provider
        .create_subtitle_search_status_request(&context)
        .unwrap();
    assert_eq!(status.endpoint, "/api/v2/subtitles/providers/status");
    assert_eq!(status.method, HttpMethod::Get);
    assert!(status.replay_safe);
    let status_of = |enabled: bool, state: &str, allowed: bool| {
        let document = json!({ "enabled": enabled, "providers": ["opensubtitles"], "state": state,
                               "allowed": allowed });
        provider
            .parse_subtitle_search_status(document.to_string().as_bytes())
            .unwrap()
    };
    let available = status_of(true, "available", true);
    assert!(available.available);
    assert_eq!(available.providers, ["opensubtitles"]);
    assert!(!status_of(true, "not_configured", true).available);
    assert!(!status_of(true, "available", false).available);
    assert!(!status_of(false, "available", true).available);
    assert_eq!(provider.parse_subtitle_search_status(b"not json"), None);

    // The picker's ISO 639-2 code goes out as a BCP 47 tag.
    let target = SubtitleSearchTarget {
        media: media(),
        media_version_id: "42".into(),
        playback_session_id: "session-1".into(),
        ..SubtitleSearchTarget::default()
    };
    let search = |target: &SubtitleSearchTarget, language| {
        provider.create_subtitle_search_request(&context, target, language)
    };
    let request = search(&target, "fre").unwrap();
    assert_eq!(request.endpoint, "/api/v2/subtitles/search");
    assert_eq!(request.method, HttpMethod::Post);
    assert!(request.replay_safe);
    assert_eq!(
        request.body.unwrap(),
        json!({ "media_file_id": "42", "languages": ["fr"] })
    );
    let english = search(&target, "eng").unwrap().body.unwrap();
    assert_eq!(english["languages"], json!(["en"]));
    let no_file = SubtitleSearchTarget {
        media_version_id: String::new(),
        ..target.clone()
    };
    assert_eq!(search(&no_file, "eng"), None);

    let answer = json!({
        "results": [
            { "id": "9001", "provider": "opensubtitles", "language": "en",
              "release_name": "Movie.2020.1080p", "format": "SRT", "score": 8.5,
              "downloads": 1200, "hearing_impaired": true,
              "upload_date": "2024-01-02T03:04:05.000Z" },
            { "provider": "x" },
        ],
        "warnings": [" opensubtitles timed out ", " "],
    });
    let found = provider
        .parse_subtitle_search_response(answer.to_string().as_bytes())
        .unwrap();
    assert_eq!(found.warnings, ["opensubtitles timed out"]);
    assert_eq!(found.results.len(), 1);
    let first = &found.results[0];
    assert_eq!(first.id, "9001");
    assert_eq!(first.provider, "opensubtitles");
    assert_eq!(first.language, "en");
    assert_eq!(first.title, "Movie.2020.1080p");
    assert_eq!(first.format, "srt");
    assert_eq!(first.score, 8.5);
    assert_eq!(first.downloads, 1200);
    assert!(first.hearing_impaired);
    assert!(!first.hash_match);
    assert!(first.uploaded_at.is_some());
    assert!(provider.parse_subtitle_search_response(b"[]").is_err());

    // The result goes back exactly as the search sent it; sent once.
    let download = provider
        .create_subtitle_download_request(&context, &target, first)
        .unwrap();
    assert_eq!(download.endpoint, "/api/v2/subtitles/download");
    assert_eq!(download.method, HttpMethod::Post);
    assert!(!download.replay_safe);
    assert_eq!(
        download.body.unwrap(),
        json!({ "media_file_id": "42", "provider": "opensubtitles", "subtitle_id": "9001",
                "language": "en", "release_name": "Movie.2020.1080p", "score": 8.5,
                "hearing_impaired": true })
    );

    // The stored subtitle is served by the session's sidecar route pinned to its identity, with
    // the account token mpv needs.
    let downloaded = |target: &SubtitleSearchTarget, format: &str| {
        let body = json!({ "subtitle": {
            "id": "7", "media_file_id": "42", "provider": "opensubtitles", "language": "en",
            "format": format, "release_name": "Movie.2020.1080p", "hearing_impaired": true,
        } });
        let answer = provider.parse_subtitle_download_response(
            &context,
            target,
            first,
            body.to_string().as_bytes(),
        );
        match answer.unwrap() {
            SubtitleDownload::Ready(subtitle) => subtitle,
            SubtitleDownload::NeedsPlaybackInfo => panic!("Silo answers the stored copy"),
        }
    };
    let subtitle = downloaded(&target, "srt");
    assert_eq!(subtitle.source_index, None);
    assert_eq!(subtitle.stored_id, "7");
    assert_eq!(subtitle.sync_key, "stored-7");
    assert_eq!(
        subtitle.url.unwrap().as_str(),
        "https://silo.example.test/api/v2/stream/session-1/subtitles/0.vtt?file_id=42\
         &downloaded_subtitle_id=7&token=account-token"
    );
    let styled = downloaded(&target, "ASS").url.unwrap();
    assert!(styled.path().ends_with("/subtitles/0.ass"));
    // Without a session nothing serves it yet.
    let no_session = SubtitleSearchTarget {
        playback_session_id: String::new(),
        ..target.clone()
    };
    assert_eq!(downloaded(&no_session, "srt").url, None);
    let empty = provider.parse_subtitle_download_response(&context, &target, first, b"{}");
    assert!(empty.is_err());
}
