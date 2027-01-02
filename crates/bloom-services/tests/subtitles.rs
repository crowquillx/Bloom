//! Finding, downloading and retiming subtitles through the server.

mod support;

use std::sync::mpsc;
use std::time::Duration;

use bloom_http::{CancelToken, Method, NetworkFailure};
use bloom_models::provider::{ProviderKind, SubtitleSearchTarget};
use bloom_models::{DownloadedSubtitle, MediaRef, MediaStream, MediaStreamKind, SubtitleSearchResult};
use bloom_services::auth::SignIn;
use bloom_services::playback::{DOWNLOAD_READ_INTERVAL, DOWNLOAD_READS};
use bloom_services::{Playback, PlaybackService, ServiceError};
use serde_json::{Value, json};
use support::*;

fn playback(app: &App) -> Playback {
    PlaybackService::new(app.auth.clone()).active().unwrap()
}

fn never() -> CancelToken {
    CancelToken::new()
}

fn target() -> SubtitleSearchTarget {
    SubtitleSearchTarget {
        media: MediaRef::new("connection-1", "movie-1"),
        media_version_id: "42".into(),
        playback_session_id: "session-1".into(),
        known_subtitle_streams: Vec::new(),
    }
}

fn known(index: i32, codec: &str, language: &str, external: bool) -> MediaStream {
    MediaStream {
        index,
        kind: MediaStreamKind::Subtitle,
        codec: codec.into(),
        language: language.into(),
        is_external: external,
        ..MediaStream::default()
    }
}

fn jellyfin_result(language: &str) -> SubtitleSearchResult {
    SubtitleSearchResult {
        id: "os-1".into(),
        provider: "Open Subtitles".into(),
        language: language.into(),
        title: "Movie.2020".into(),
        format: "srt".into(),
        ..SubtitleSearchResult::default()
    }
}

/// An external subtitle as Jellyfin's playback info lists it.
fn external(index: i32, language: &str) -> Value {
    json!({
        "Index": index, "Type": "Subtitle", "Codec": "srt", "Language": language, "IsExternal": true,
        "DeliveryMethod": "External",
        "DeliveryUrl": format!("/Videos/movie-1/42/Subtitles/{index}/0/Stream.srt?ApiKey=stale"),
    })
}

fn playback_info(subtitles: &[Value]) -> String {
    let mut streams = vec![json!({"Index": 0, "Type": "Video", "Codec": "h264"})];
    streams.extend_from_slice(subtitles);
    json!({
        "PlaySessionId": "play-1",
        "MediaSources": [{"Id": "42", "Container": "mkv", "SupportsDirectPlay": true, "MediaStreams": streams}],
    })
    .to_string()
}

fn embedded() -> Value {
    json!({"Index": 1, "Type": "Subtitle", "Codec": "subrip", "Language": "eng", "IsExternal": false})
}

fn english_download() -> Value {
    let mut stream = external(3, "eng");
    stream["DisplayTitle"] = "English - SRT - External".into();
    stream
}

/// Downloads on another thread while this one moves the clock past the waits between the reads.
fn download(
    app: &App,
    playback: &Playback,
    target: &SubtitleSearchTarget,
    result: &SubtitleSearchResult,
) -> Result<DownloadedSubtitle, ServiceError> {
    let (answer, answers) = mpsc::channel();
    let (playback, target, result) = (playback.clone(), target.clone(), result.clone());
    std::thread::spawn(move || {
        let _ = answer.send(playback.download_subtitle(&target, &result, &never()));
    });
    for _ in 0..5000 {
        if let Ok(answer) = answers.recv_timeout(Duration::from_millis(1)) {
            return answer;
        }
        app.timers.advance(DOWNLOAD_READ_INTERVAL);
    }
    panic!("the download has no answer");
}

// Search

#[test]
fn silos_status_gates_the_search() {
    let (queue, app) = silo_app();
    let playback = playback(&app);
    assert!(playback.supports_subtitle_search());
    queue.reply(
        200,
        r#"{"schema_version":1,"enabled":true,"providers":[],"revision":"r","state":"not_configured","allowed":true}"#,
    );
    assert_eq!(playback.can_search_subtitles(&never()), Ok(false));
    assert_eq!(path_of(&queue.last()), "/api/v2/subtitles/providers/status");
    assert_eq!(header_of(&queue.last(), "X-Profile-Id"), "profile-1");
    queue.reply(200, r#"{"schema_version":1,"enabled":true,"providers":["opensubtitles"],"revision":"r","state":"available","allowed":true}"#);
    assert_eq!(playback.can_search_subtitles(&never()), Ok(true));
}

#[test]
fn jellyfins_account_rights_gate_the_search() {
    let rights = |policy: &str| {
        let queue = Queue::new();
        let app = App::new(&queue.http);
        let saved = connection(ProviderKind::Jellyfin, "connection-jellyfin", "jellyfin.example.test", "user-1");
        app.save(&saved, "token-1", "", true);
        queue.reply(200, format!(r#"{{"Id":"user-1","Name":"Alice"{policy}}}"#));
        assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
        queue.http.clear_requests();
        let allowed = playback(&app).can_search_subtitles(&never()).unwrap();
        assert_eq!(queue.requests(), [], "Jellyfin has no document to ask for");
        allowed
    };
    // Unknown: offered, and the server decides.
    assert!(rights(""));
    assert!(rights(r#","Policy":{"EnableSubtitleManagement":true,"IsAdministrator":false}"#));
    assert!(rights(r#","Policy":{"EnableSubtitleManagement":false,"IsAdministrator":true}"#));
    assert!(!rights(r#","Policy":{"EnableSubtitleManagement":false,"IsAdministrator":false}"#));
}

#[test]
fn silo_searches_and_downloads() {
    let (queue, app) = silo_app();
    let playback = playback(&app);
    queue.reply(200, r#"{"results":[{"id":"9001","provider":"opensubtitles","language":"en","release_name":"R","format":"srt","score":1,"downloads":2,"hearing_impaired":false}],"warnings":["One provider timed out"]}"#);
    let found = playback.search_subtitles(&target(), "eng", &never()).unwrap();
    assert_eq!(queue.last().method, Method::Post);
    assert_eq!(body_of(&queue.last())["languages"], json!(["en"]));
    assert_eq!(found.results.iter().map(|result| result.id.as_str()).collect::<Vec<_>>(), ["9001"]);
    assert_eq!(found.warnings.len(), 1);
    let result = &found.results[0];

    // A failed download is not repeated.
    queue.http.clear_requests();
    queue.reply(503, r#"{"status":503}"#);
    let error = playback.download_subtitle(&target(), result, &never()).unwrap_err();
    assert_eq!(error.http_status(), Some(503));
    assert_eq!(error.user_message(), "Subtitle search is not available on this server right now.");
    assert_eq!(queue.requests().len(), 1);

    queue.http.clear_requests();
    queue.reply(200, r#"{"subtitle":{"id":"7","media_file_id":"42","provider":"opensubtitles","language":"en","format":"srt","release_name":"R","score":1,"hearing_impaired":false,"created_at":"2024-01-02T03:04:05.000Z","timing":{"offset_ms":0,"scale":1}}}"#);
    let subtitle = playback.download_subtitle(&target(), result, &never()).unwrap();
    assert_eq!(queue.paths(0), ["/api/v2/subtitles/download"]);
    let url = subtitle.url.unwrap();
    assert!(url.query_pairs().any(|(key, value)| key == "downloaded_subtitle_id" && value == "7"));
}

#[test]
fn search_failures_say_what_to_do() {
    let (queue, app) = jellyfin_app();
    let playback = playback(&app);
    for (status, message) in [
        (403, "This account is not allowed to search for or download subtitles."),
        (404, "The server could not find this file."),
        (504, "The subtitle provider did not answer in time. Try again."),
        (429, "The subtitle provider is busy. Try again in a moment."),
        (501, "Subtitle search is not available on this server right now."),
    ] {
        queue.reply(status, "");
        // A download is never repeated, so one answer is enough.
        let error = playback.download_subtitle(&target(), &jellyfin_result("eng"), &never()).unwrap_err();
        assert_eq!((error.http_status(), error.user_message()), (Some(status), message));
    }
    // Without an answer the network error speaks for itself.
    queue.push(unreachable());
    let error = playback.download_subtitle(&target(), &jellyfin_result("eng"), &never()).unwrap_err();
    assert_eq!(error.network().unwrap().kind, NetworkFailure::Unreachable.kind());
    assert!(!error.user_message().is_empty());
}

#[test]
fn jellyfins_download_is_the_new_stream_of_the_item() {
    let (queue, app) = jellyfin_app();
    let target = SubtitleSearchTarget { known_subtitle_streams: vec![known(1, "subrip", "eng", false)], ..target() };
    // An older subtitle in another language, then the download.
    queue.reply(204, "").reply(200, playback_info(&[embedded(), external(2, "ger"), english_download()]));
    let subtitle = playback(&app).download_subtitle(&target, &jellyfin_result("eng"), &never()).unwrap();
    assert_eq!(queue.paths(0), ["/Items/movie-1/RemoteSearch/Subtitles/os-1", "/Items/movie-1/PlaybackInfo"]);
    assert_eq!(queue.requests()[0].method, Method::Post);
    assert_eq!(subtitle.source_index, Some(3));
    let url = subtitle.url.unwrap();
    assert_eq!(url.path(), "/Videos/movie-1/42/Subtitles/3/0/Stream.srt");
    // The session's credential, not the one the server put there.
    let keys: Vec<_> = url.query_pairs().filter(|(key, _)| key == "ApiKey").map(|(_, key)| key.into_owned()).collect();
    assert_eq!(keys, ["token-1"]);
    assert_eq!(subtitle.title, "English - SRT - External");
    // What the stream is, so that a pick of it is saved by identity.
    assert_eq!((subtitle.language.as_str(), subtitle.codec.as_str()), ("eng", "srt"));
    assert!(!subtitle.is_forced && !subtitle.is_hearing_impaired);
}

#[test]
fn jellyfins_download_waits_for_the_item_to_refresh() {
    let (queue, app) = jellyfin_app();
    let target = SubtitleSearchTarget {
        known_subtitle_streams: vec![known(1, "subrip", "eng", false), known(2, "srt", "ger", true)],
        ..target()
    };
    queue
        .reply(204, "")
        .reply(200, playback_info(&[embedded()]))
        .reply(200, playback_info(&[embedded(), external(2, "ger"), english_download()]));
    let subtitle = download(&app, &playback(&app), &target, &jellyfin_result("eng")).unwrap();
    assert_eq!(queue.requests().len(), 3);
    assert_eq!(subtitle.source_index, Some(3));
}

#[test]
fn jellyfins_download_is_told_apart_by_identity_and_language() {
    let (queue, app) = jellyfin_app();
    // Before: an English file at index 1. The refresh first lists a German one that someone else
    // added, at the old English index. Neither is the French download, so the reads go on.
    let target = SubtitleSearchTarget { known_subtitle_streams: vec![known(1, "srt", "eng", true)], ..target() };
    queue
        .reply(204, "")
        .reply(200, playback_info(&[external(1, "ger"), external(2, "eng")]))
        .reply(200, playback_info(&[external(1, "fre"), external(2, "ger"), external(3, "eng")]));
    let subtitle = download(&app, &playback(&app), &target, &jellyfin_result("fre")).unwrap();
    assert_eq!(queue.requests().len(), 3);
    assert_eq!((subtitle.source_index, subtitle.language.as_str()), (Some(1), "fre"));
    assert_eq!(subtitle.url.unwrap().path(), "/Videos/movie-1/42/Subtitles/1/0/Stream.srt");
}

#[test]
fn a_download_that_never_shows_up_says_so() {
    for (known_language, message) in [
        ("ger", "The subtitle was downloaded and will be listed the next time this plays."),
        (
            "eng",
            "The subtitle was downloaded, but the server lists no new subtitle in that language. It may have replaced a subtitle file of the same name; it will be listed the next time this plays.",
        ),
    ] {
        let (queue, app) = jellyfin_app();
        let known = known(1, "srt", known_language, true);
        let target = SubtitleSearchTarget { known_subtitle_streams: vec![known], ..target() };
        queue.reply(204, "");
        for _ in 0..DOWNLOAD_READS {
            queue.reply(200, playback_info(&[external(1, known_language)]));
        }
        let error = download(&app, &playback(&app), &target, &jellyfin_result("eng")).unwrap_err();
        assert_eq!(error.user_message(), message);
        assert_eq!(queue.left(), 0);
    }
}

#[test]
fn a_canceled_search_has_no_answer() {
    let (queue, app) = jellyfin_app();
    let playback = playback(&app);
    let cancel = never();
    let canceled = cancel.clone();
    queue.during(move || canceled.cancel(), answer(200, "[]"));
    assert_eq!(playback.search_subtitles(&target(), "eng", &cancel), Err(ServiceError::SessionChanged));

    // Nor does a download that waits for the item.
    let cancel = never();
    let canceled = cancel.clone();
    queue.reply(204, "").during(move || canceled.cancel(), answer(200, playback_info(&[])));
    let answer = playback.download_subtitle(&target(), &jellyfin_result("eng"), &cancel);
    assert_eq!(answer, Err(ServiceError::SessionChanged));
}

// Sync

const FILE: &str = "42";
const KEY: &str = "stored-17";

fn sync_state(status: Option<&str>) -> String {
    let job = status.map(|status| {
        json!({
            "id": "9", "status": status, "trigger": "manual", "confidence": null,
            "created_at": "2026-11-01T10:00:00.000Z", "finished_at": null, "progress": 0.0,
        })
    });
    let mut subtitle = json!({
        "key": KEY, "media_file_id": FILE, "source": "downloaded", "language": "en", "format": "srt",
        "label": "Release", "timing": {"offset_ms": 0, "scale": 1},
    });
    if let Some(job) = job {
        subtitle["sync"] = job;
    }
    json!({ "subtitle": subtitle }).to_string()
}

#[test]
fn silo_syncs_subtitles() {
    let (queue, app) = silo_app();
    let playback = playback(&app);
    assert!(playback.supports_subtitle_sync());
    queue.reply(200, r#"{"auto_sync":false,"external":true,"revision":"r","state":"available","allowed":true}"#);
    let offered = playback.subtitle_sync_status(&never()).unwrap();
    assert!(offered.available && offered.external && !offered.auto_sync);
    assert_eq!(path_of(&queue.last()), "/api/v2/subtitles/sync/status");
    assert_eq!(header_of(&queue.last(), "X-Profile-Id"), "profile-1");

    queue.push(answer(200, sync_state(None)).header("ETag", "\"v1\""));
    let read = playback.subtitle_sync(FILE, KEY, &never()).unwrap();
    assert_eq!(queue.last().method, Method::Get);
    assert_eq!(path_of(&queue.last()), "/api/v2/subtitles/42/sync/stored-17");
    assert_eq!((read.state.key.as_str(), read.etag.as_deref()), (KEY, Some("\"v1\"")));

    // A start joins the job that runs, so one whose answer was lost is repeated.
    queue.http.clear_requests();
    queue.reply(503, r#"{"status":503}"#).reply(202, sync_state(Some("pending")));
    let started = playback.start_subtitle_sync(FILE, KEY, &never()).unwrap();
    assert_eq!(queue.requests().len(), 2);
    assert_eq!(queue.last().method, Method::Post);
    assert!(started.state.is_active());

    // The reset is guarded by the ETag, and the caller hears of a refusal.
    queue.http.clear_requests();
    queue.reply(412, r#"{"status":412}"#);
    let refused = playback.reset_subtitle_timing(FILE, KEY, "\"v1\"", &never()).unwrap_err();
    assert_eq!(refused.http_status(), Some(412));
    let requests = queue.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::Put);
    assert_eq!(path_of(&requests[0]), "/api/v2/subtitles/42/sync/stored-17/timing");
    assert_eq!(header_of(&requests[0], "If-Match"), "\"v1\"");
    assert_eq!(body_of(&requests[0])["offset_ms"], 0);
    assert_eq!(body_of(&requests[0])["scale"].as_f64(), Some(1.0));

    // A key the server's path pattern refuses never goes out.
    let refused = playback.start_subtitle_sync(FILE, "embedded-3", &never()).unwrap_err();
    assert_eq!(refused.user_message(), "This subtitle cannot be synced.");
    assert_eq!(queue.requests().len(), 1);

    queue.reply(200, "{}");
    let unreadable = playback.subtitle_sync(FILE, KEY, &never()).unwrap_err();
    assert_eq!(unreadable.user_message(), "The server sent an unreadable subtitle state.");
}

#[test]
fn sync_answers_are_dropped_once_canceled_or_signed_out() {
    let (queue, app) = silo_app();
    let playback = playback(&app);
    let cancel = never();
    let canceled = cancel.clone();
    queue.during(move || canceled.cancel(), answer(200, sync_state(Some("running"))));
    assert_eq!(playback.subtitle_sync(FILE, KEY, &cancel), Err(ServiceError::SessionChanged));

    // Another account: the caller asks again with a new handle, or gives the job up.
    let identity = playback.identity();
    replace_silo_account(&queue, &app);
    queue.http.clear_requests();
    assert_eq!(playback.subtitle_sync(FILE, KEY, &never()), Err(ServiceError::SessionChanged));
    assert_eq!(queue.requests(), []);
    let service = PlaybackService::new(app.auth.clone());
    assert_ne!(service.active().unwrap().identity(), identity);
}

#[test]
fn jellyfin_has_no_subtitle_sync() {
    let (queue, app) = jellyfin_app();
    let playback = playback(&app);
    assert_eq!(playback.subtitle_sync_status(&never()), Ok(Default::default()));
    let error = playback.subtitle_sync(FILE, KEY, &never()).unwrap_err();
    assert_eq!(error, ServiceError::Unsupported("Subtitle sync is not available on this server.".into()));
    assert_eq!(queue.requests(), []);
}
