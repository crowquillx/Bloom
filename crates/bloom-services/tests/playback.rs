//! Starting streams, reporting on them, and reading what surrounds them.

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bloom_http::testing::Reply;
use bloom_http::{CancelToken, Method, Request};
use bloom_models::provider::{
    PlaybackReplan, PlaybackReport, PlaybackReportEvent, PlaybackSelection, ProviderKind, TrackPreferenceKind,
    TrackPreferenceWrite,
};
use bloom_models::{MediaRef, MediaSegment, MediaSegmentType, MediaSource, PlaybackDescriptor};
use bloom_services::auth::SignIn;
use bloom_services::{Playback, PlaybackEvent, PlaybackService, ServiceError};
use serde_json::json;
use support::*;

const LIMIT: Duration = Duration::from_secs(5);

fn file(id: &str) -> MediaSource {
    MediaSource { id: id.into(), ..MediaSource::default() }
}

fn start(playback: &Playback, cancel: &CancelToken) -> Result<PlaybackDescriptor, ServiceError> {
    playback.start("item-1", &file("file-1"), PlaybackSelection::default(), "", cancel)
}

fn report(event: PlaybackReportEvent, session: &str, position_ms: i64) -> PlaybackReport {
    PlaybackReport {
        event,
        media: MediaRef::new("", "item-1"),
        position_ms: Some(position_ms),
        playback_session_id: session.into(),
        ..PlaybackReport::default()
    }
}

/// Signed in to Silo with a session `session-1` started.
fn playing() -> (Queue, App, PlaybackService, Playback) {
    let (queue, app) = silo_app();
    let service = PlaybackService::new(app.auth.clone());
    let playback = service.active().unwrap();
    queue.reply(200, SILO_CAPABILITIES).reply(201, silo_decision("session-1").to_string());
    // The fresh token does not last for a movie, but half its lifetime is enough.
    start(&playback, &CancelToken::new()).unwrap();
    queue.http.clear_requests();
    (queue, app, service, playback)
}

fn sent(request: &Request) -> (Method, String) {
    (request.method, path_of(request))
}

#[test]
fn a_start_survives_a_token_renewal_during_the_capability_read() {
    let (queue, app) = silo_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    queue
        .reply(401, problem(401, "invalid_token"))
        .reply(200, r#"{"access_token":"access-2","refresh_token":"refresh-2","expires_in":900}"#)
        .reply(200, SILO_CAPABILITIES)
        .reply(201, silo_decision("session-1").to_string());
    let descriptor = start(&playback, &CancelToken::new()).unwrap();
    // The stream carries the renewed token, and what the server signed stays as it is.
    let url = descriptor.stream.url.as_ref().unwrap();
    assert!(url.as_str().ends_with("st=opaque%2Bvalue&token=access-2"), "the stream URL");
    assert_eq!(header_of(&queue.last(), "Authorization"), "Bearer access-2");
    assert_eq!(descriptor.media.connection_id, playback.connection_id());
    assert_eq!(descriptor.playback_session_id, "session-1");
    assert_eq!(queue.left(), 0);
}

#[test]
fn a_start_renews_only_aging_tokens() {
    let (queue, app) = silo_app();
    // A fresh token lasts. One that is asked for more than half its lifetime is not renewed for
    // every start either.
    let session = app.auth.active().unwrap();
    for hours in [4, 24] {
        session.ensure_token_valid_for(Duration::from_secs(hours * 60 * 60));
    }
    assert_eq!(queue.requests(), []);
}

#[test]
fn a_profile_that_may_not_play_is_refused() {
    let (queue, app) = silo_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    let refused = Err(ServiceError::Refused("Playback is unavailable for this profile.".into()));
    queue.reply(200, SILO_CAPABILITIES.replace(r#""allowed":true"#, r#""allowed":false"#));
    assert_eq!(start(&playback, &CancelToken::new()), refused);
    queue.reply(404, NOT_FOUND);
    assert_eq!(start(&playback, &CancelToken::new()), refused);
    // One that is away is no refusal.
    for _ in 0..8 { queue.reply(503, ""); }
    assert_eq!(start(&playback, &CancelToken::new()).unwrap_err().http_status(), Some(503));
    assert_eq!(queue.count("/api/v2/playback/start"), 0);
}

#[test]
fn the_capability_document_is_revalidated() {
    let (queue, app) = silo_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    let decision = silo_decision("session-1").to_string();
    queue.push(answer(200, SILO_CAPABILITIES).header("ETag", "\"c1\"")).reply(201, decision.clone());
    start(&playback, &CancelToken::new()).unwrap();
    queue.reply(304, "").reply(201, decision);
    start(&playback, &CancelToken::new()).unwrap();
    let requests = queue.requests();
    assert_eq!(header_of(&requests[0], "If-None-Match"), "");
    assert_eq!(header_of(&requests[2], "If-None-Match"), "\"c1\"");
}

#[test]
fn a_refused_start_stops_the_session_it_opened() {
    let (queue, app) = silo_app();
    let service = PlaybackService::new(app.auth.clone());
    let mut decision = silo_decision("session-9");
    decision["playback_plan"]["delivery"] = "smoke_signals".into();
    queue.reply(200, SILO_CAPABILITIES).reply(201, decision.to_string()).reply(204, "");
    let refused = start(&service.active().unwrap(), &CancelToken::new());
    assert!(matches!(&refused, Err(ServiceError::Refused(reason)) if !reason.is_empty()), "{refused:?}");
    assert!(service.finish_reports(LIMIT));
    assert_eq!(sent(&queue.last()), (Method::Delete, "/api/v2/playback/session-9".into()));
    // It never played, so there is no position to store.
    assert_eq!(body_of(&queue.last()).get("position"), None);
}

#[test]
fn a_replaced_start_stops_the_session_it_opened() {
    let (queue, app) = silo_app();
    let service = PlaybackService::new(app.auth.clone());
    let replaced = CancelToken::new();
    let cancel = replaced.clone();
    queue
        .reply(200, SILO_CAPABILITIES)
        .during(move || cancel.cancel(), answer(201, silo_decision("session-1").to_string()))
        .reply(204, "");
    assert_eq!(start(&service.active().unwrap(), &replaced), Err(ServiceError::SessionChanged));
    assert!(service.finish_reports(LIMIT));
    assert_eq!(sent(&queue.last()), (Method::Delete, "/api/v2/playback/session-1".into()));

    // Replaced before it was sent: nothing to stop.
    queue.http.clear_requests();
    assert_eq!(start(&service.active().unwrap(), &replaced), Err(ServiceError::SessionChanged));
    assert_eq!(queue.count("/api/v2/playback/start"), 0);
}

#[test]
fn a_start_is_repeated_only_as_the_same_attempt() {
    let (queue, app) = silo_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    queue.reply(200, SILO_CAPABILITIES).push(unreachable()).reply(201, silo_decision("session-1").to_string());
    start(&playback, &CancelToken::new()).unwrap();
    let requests = queue.requests();
    let attempt = |request: &Request| body_of(request)["playback_attempt_id"].clone();
    assert_eq!(requests.len(), 3);
    assert!(attempt(&requests[1]).is_string());
    assert_eq!(attempt(&requests[1]), attempt(&requests[2]));
}

#[test]
fn jellyfin_describes_the_stream_itself() {
    let (queue, app) = jellyfin_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    let source = MediaSource { container: "mkv".into(), ..file("source-1") };
    let descriptor = playback.start("item-1", &source, PlaybackSelection::default(), "play-1", &CancelToken::new());
    let descriptor = descriptor.unwrap();
    assert_eq!(descriptor.playback_session_id, "play-1");
    assert_eq!(descriptor.stream.url.unwrap().host_str(), Some("jellyfin.example.test"));
    let refused = playback.start("", &source, PlaybackSelection::default(), "play-1", &CancelToken::new());
    assert_eq!(refused, Err(ServiceError::Refused("The playback provider returned an invalid stream request.".into())));
    assert_eq!(queue.requests(), []);
}

#[test]
fn a_running_stream_is_replanned_on_its_session() {
    let (queue, _app, _service, playback) = playing();
    let replan = PlaybackReplan { audio_track_index: Some(1), position_ms: 60_000, ..PlaybackReplan::default() };
    queue.reply(200, silo_decision("session-1").to_string());
    assert!(playback.replan("session-1", &replan).unwrap().is_valid());
    assert_eq!(sent(&queue.last()), (Method::Post, "/api/v2/playback/session-1/replan".into()));

    queue.reply(200, r#"{"protocol_version":3,"outcome":"refused"}"#);
    assert!(matches!(playback.replan("session-1", &replan), Err(ServiceError::Refused(_))));
    let sent = queue.requests().len();
    assert_eq!(
        playback.replan("unknown", &replan),
        Err(ServiceError::Refused("The server cannot change this stream.".into()))
    );
    assert_eq!(queue.requests().len(), sent);
}

#[test]
fn a_stop_waits_for_the_progress_before_it() {
    let (queue, _app, service, playback) = playing();
    let gate = Gate::default();
    let hold = gate.clone();
    queue.during(move || hold.pass(), Reply::new(204, "")).reply(204, "");
    playback.report(report(PlaybackReportEvent::Progress, "session-1", 1000));
    queue.http.wait_for_requests(1);
    // Both wait; the stop makes the second progress pointless.
    playback.report(report(PlaybackReportEvent::Progress, "session-1", 2000));
    playback.report(report(PlaybackReportEvent::Stop, "session-1", 3000));
    assert_eq!(queue.requests().len(), 1);
    gate.open();
    assert!(service.finish_reports(LIMIT));
    let requests = queue.requests();
    assert_eq!(
        requests.iter().map(sent).collect::<Vec<_>>(),
        [
            (Method::Post, "/api/v2/playback/session-1/progress".into()),
            (Method::Delete, "/api/v2/playback/session-1".into()),
        ]
    );
    assert_eq!(body_of(&requests[1])["position"], 3.0);
}

#[test]
fn quitting_gives_up_a_hanging_progress_for_the_stop() {
    let (queue, _app, service, playback) = playing();
    queue.push(Reply::hang()).reply(204, "");
    playback.report(report(PlaybackReportEvent::Progress, "session-1", 1000));
    queue.http.wait_for_requests(1);
    playback.report(report(PlaybackReportEvent::Stop, "session-1", 3000));
    assert!(service.finish_reports(Duration::from_millis(400)));
    assert_eq!(sent(&queue.last()), (Method::Delete, "/api/v2/playback/session-1".into()));

    // The wait has an end when the server does not answer at all.
    let (queue, _app, service, playback) = playing();
    queue.push(Reply::hang());
    playback.report(report(PlaybackReportEvent::Stop, "session-1", 3000));
    assert!(!service.finish_reports(Duration::from_millis(20)));
}

#[test]
fn a_stop_never_reaches_another_account() {
    let (queue, app, service, playback) = playing();
    let gate = Gate::default();
    let hold = gate.clone();
    queue.route_with("/api/v2/playback/session-1/progress", move || {
        hold.pass();
        Reply::new(204, "")
    });
    playback.report(report(PlaybackReportEvent::Progress, "session-1", 1000));
    queue.http.wait_for_requests(1);
    playback.report(report(PlaybackReportEvent::Stop, "session-1", 3000));
    replace_silo_account(&queue, &app);
    gate.open();
    assert!(service.finish_reports(LIMIT));
    assert_eq!(queue.count("/api/v2/playback/session-1"), 0);
}

#[test]
fn a_lost_session_is_announced() {
    for (status, ended_by_server) in [(404, false), (410, true)] {
        let (queue, _app, service, playback) = playing();
        let events = playback_events(&service);
        queue.reply(status, format!(r#"{{"status":{status}}}"#));
        playback.report(report(PlaybackReportEvent::Progress, "session-1", 1000));
        assert!(service.finish_reports(LIMIT));
        let lost = PlaybackEvent::SessionLost {
            connection_id: playback.connection_id().into(),
            session_id: "session-1".into(),
            ended_by_server,
        };
        assert_eq!(*lock(&events), [lost]);
    }
    // No answer says nothing about the session.
    let (queue, _app, service, playback) = playing();
    let events = playback_events(&service);
    for _ in 0..3 {
        queue.push(unreachable());
    }
    playback.report(report(PlaybackReportEvent::Progress, "session-1", 1000));
    assert!(service.finish_reports(LIMIT));
    assert_eq!(queue.requests().len(), 3);
    assert_eq!(*lock(&events), []);
    assert!(playback.queued_sessions_expire());
}

#[test]
fn jellyfin_reports_are_sent_once() {
    let (queue, app) = jellyfin_app();
    let service = PlaybackService::new(app.auth.clone());
    let playback = service.active().unwrap();
    queue.reply(204, "").reply(500, "").reply(204, "");
    for event in [PlaybackReportEvent::Start, PlaybackReportEvent::Progress, PlaybackReportEvent::Stop] {
        playback.report(report(event, "play-1", 5000));
        assert!(service.finish_reports(LIMIT));
    }
    assert_eq!(queue.paths(0), ["/Sessions/Playing", "/Sessions/Playing/Progress", "/Sessions/Playing/Stopped"]);
    assert_eq!(body_of(&queue.last())["PositionTicks"], 50_000_000);
}

fn audio_choice(identity: &str, stream: i32) -> TrackPreferenceWrite {
    let source: MediaSource = serde_json::from_value(json!({
        "id": "file-1",
        "mediaStreams": [
            {"index": 0, "type": "Audio", "language": "en", "codec": "truehd"},
            {"index": 1, "type": "Audio", "language": "ja", "codec": "aac"},
            {"index": 2, "type": "Audio", "language": "de", "codec": "ac3"},
        ],
    }))
    .unwrap();
    TrackPreferenceWrite {
        kind: TrackPreferenceKind::Audio,
        content_id: "series-1".into(),
        request_identity: identity.into(),
        media_source: source,
        stream_index: Some(stream),
    }
}

#[test]
fn only_the_last_of_several_track_choices_follows_the_one_on_its_way() {
    let (queue, app) = silo_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    let gate = Gate::default();
    let hold = gate.clone();
    queue.during(move || hold.pass(), Reply::new(204, "")).reply(204, "");
    let identity = playback.identity();
    playback.save_track_preference(&audio_choice(&identity, 0));
    queue.http.wait_for_requests(1);
    playback.save_track_preference(&audio_choice(&identity, 1));
    playback.save_track_preference(&audio_choice(&identity, 2));
    gate.open();
    queue.http.wait_for_requests(2);
    eventually("the last choice", || queue.left() == 0);
    let requests = queue.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(sent(&requests[1]), (Method::Put, "/api/v2/audio-prefs/series-1".into()));
    assert_eq!(body_of(&requests[0])["audio_language"], "en");
    assert_eq!(body_of(&requests[1])["audio_language"], "de");
}

#[test]
fn a_track_choice_of_another_profile_is_dropped() {
    let (queue, app) = silo_app();
    let service = PlaybackService::new(app.auth.clone());
    let picked_as = service.active().unwrap().identity();
    replace_silo_account(&queue, &app);
    queue.http.clear_requests();
    let playback = service.active().unwrap();
    assert_ne!(playback.identity(), picked_as);
    playback.save_track_preference(&audio_choice(&picked_as, 1));
    // A choice that goes out proves that the other one did not.
    queue.reply(204, "");
    playback.save_track_preference(&audio_choice(&playback.identity(), 2));
    queue.http.wait_for_requests(1);
    eventually("the write", || queue.left() == 0);
    assert_eq!(queue.requests().len(), 1);
    assert_eq!(body_of(&queue.last())["audio_language"], "de");
}

/// Two audio tracks, of which Silo resolves the file's default: maybe a choice, maybe not.
const UNDECIDED: &str = r#"{"content_id":"episode-2","type":"episode","series_id":"series-1","versions":[{"file_id":"file-1","trickplay_available":true,"audio_tracks":[{"codec":"truehd","language":"en","default":true},{"codec":"aac","language":"ja","default":false}],"effective_audio_track_index":0}]}"#;

#[test]
fn playback_info_adds_the_stored_track_choice() {
    let (queue, app) = silo_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    let audio = |playback: &Playback| {
        let info = playback.info("episode-2").unwrap();
        info.media_sources[0].server_track_preferences.audio_stream_index
    };
    queue.reply(200, UNDECIDED).reply(200, r#"{"audio_track_index":0,"audio_language":"en"}"#);
    assert_eq!(audio(&playback), Some(0));
    assert_eq!(queue.paths(0), ["/api/v2/watch/episode-2", "/api/v2/audio-prefs/series-1"]);

    // Nothing stored, and an answer that does not come: the file's default is no choice.
    queue.reply(200, UNDECIDED).reply(404, NOT_FOUND);
    assert_eq!(audio(&playback), None);
    queue.http.clear_requests();
    queue.reply(200, UNDECIDED).push(unreachable()).push(unreachable());
    assert_eq!(audio(&playback), None);
    assert_eq!(queue.requests().len(), 3, "one repeat at most, because playback waits");

    app.config.set_use_server_track_preferences(false);
    queue.http.clear_requests();
    queue.reply(200, UNDECIDED);
    assert_eq!(audio(&playback), None);
    assert_eq!(queue.requests().len(), 1);
}

#[test]
fn playback_info_without_files_is_an_error() {
    let (queue, app) = silo_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    queue.reply(200, r#"{"versions":[]}"#);
    assert_eq!(playback.info("item-1"), Err(ServiceError::Refused("Silo watch state has no playable files".into())));
    queue.reply(404, NOT_FOUND);
    assert_eq!(playback.info("item-1").unwrap_err().http_status(), Some(404));
}

#[test]
fn jellyfin_info_falls_back_to_the_accounts_track_defaults() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    let saved = connection(ProviderKind::Jellyfin, "connection-jellyfin", "jellyfin.example.test", "user-1");
    app.save(&saved, "token-1", "", true);
    queue.reply(
        200,
        r#"{"Id":"user-1","Name":"Alice","Configuration":{"SubtitleMode":"Always","SubtitleLanguagePreference":"ger"}}"#,
    );
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
    queue.reply(200, r#"{"PlaySessionId":"play-1","MediaSources":[{"Id":"42","MediaStreams":[]}]}"#);
    let info = PlaybackService::new(app.auth.clone()).active().unwrap().info("movie-1").unwrap();
    assert_eq!(info.play_session_id, "play-1");
    assert_eq!(info.media_sources[0].server_track_preferences.subtitle_language, "ger");
    assert_eq!(sent(&queue.last()), (Method::Post, "/Items/movie-1/PlaybackInfo".into()));
}

#[test]
fn additional_parts_are_a_jellyfin_read() {
    let (queue, app) = jellyfin_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    queue.reply(200, jellyfin_items(r#"{"Id":"part-2","Name":"Part 2","Type":"Movie"}"#, 1, 0));
    assert_eq!(ids(&playback.additional_parts("movie-1").unwrap()), ["part-2"]);
    assert_eq!(path_of(&queue.last()), "/Videos/movie-1/AdditionalParts");
    assert_eq!(query_of(&queue.last(), "UserId").as_deref(), Some("user-1"));

    let (queue, app) = silo_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    assert_eq!(playback.additional_parts("movie-1"), Ok(Vec::new()));
    assert_eq!(queue.requests(), []);
}

#[test]
fn finished_titles_are_marked_once() {
    let (queue, app) = jellyfin_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    queue.reply(500, "");
    assert!(playback.mark_played("movie-1").is_err());
    assert_eq!(queue.requests().len(), 1);
    assert_eq!(sent(&queue.last()), (Method::Post, "/UserPlayedItems/movie-1".into()));

    let (queue, app) = silo_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    queue.reply(204, "");
    assert_eq!(playback.mark_played("movie-1"), Ok(()));
    assert!(path_of(&queue.last()).contains("movie-1"));
    assert_ne!(queue.last().method, Method::Get);
}

#[test]
fn a_connection_besides_the_active_one_plays_too() {
    let (queue, app) = silo_app();
    let other = connection(ProviderKind::Jellyfin, "other", "other.example.test", "user-2");
    app.save(&other, "token-2", "", false);
    let service = PlaybackService::new(app.auth.clone());
    assert!(service.loaded("other").is_none());
    let playback = service.of(Some("other")).unwrap();
    assert_eq!(service.loaded("other").unwrap().identity(), playback.identity());
    queue.reply(200, r#"{"PlaySessionId":"play-1","MediaSources":[{"Id":"42"}]}"#);
    playback.info("movie-1").unwrap();
    assert_eq!(url_of(&queue.last()).host_str(), Some("other.example.test"));
    assert_eq!(token_of(&queue.last()), "token-2");
    assert_eq!(service.active().unwrap().session().adapter().provider_kind(), ProviderKind::Silo);
}

// Seek previews

const SHEETS: &str = r#"{"file_id":"file-1","interval_ms":10000,"thumbnail_width":300,"thumbnail_height":169,"tile_columns":10,"tile_rows":10,"thumbnail_count":90,"expires_at":"2999-01-01T00:00:00.000Z","sheets":[{"index":0,"url":"/sheet-0.jpg?token=opaque%2Fvalue"}]}"#;

#[test]
fn silo_previews_are_looked_up_through_the_watch_state() {
    let (queue, app) = silo_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    queue.reply(200, SILO_CAPABILITIES).reply(200, UNDECIDED).reply(200, SHEETS);
    let previews = playback.trickplay("episode-2", "file-1");
    assert_eq!(previews.keys().copied().collect::<Vec<_>>(), [300]);
    assert_eq!(
        queue.paths(0),
        ["/api/v2/playback/capabilities", "/api/v2/watch/episode-2", "/api/v2/watch/episode-2/trickplay"]
    );
    let tile = playback.trickplay_tile_url("episode-2", 300, 0).unwrap();
    assert_eq!(tile.as_str(), "https://silo.example.test/sheet-0.jpg?token=opaque%2Fvalue");
    assert_eq!(playback.trickplay_tile_url("episode-2", 300, 1), None);

    // No failure is worth reporting, and a file without previews is not asked for.
    queue.http.clear_requests();
    queue.reply(200, SILO_CAPABILITIES).reply(200, UNDECIDED);
    assert!(playback.trickplay("episode-2", "file-2").is_empty());
    assert_eq!(queue.requests().len(), 2);
    queue.reply(404, NOT_FOUND);
    assert!(playback.trickplay("episode-2", "file-1").is_empty());
}

#[test]
fn jellyfin_previews_come_with_the_item() {
    let (queue, app) = jellyfin_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    let item = r#"{"Id":"movie-1","Trickplay":{"source-1":{"320":{"Width":320,"Height":180,"TileWidth":10,"TileHeight":10,"ThumbnailCount":50,"Interval":10000}}}}"#;
    queue.reply(200, jellyfin_items(item, 1, 0));
    assert_eq!(playback.trickplay("movie-1", "").keys().copied().collect::<Vec<_>>(), [320]);
    assert_eq!(query_of(&queue.last(), "Fields").as_deref(), Some("Trickplay"));
    assert!(playback.trickplay_tile_url("movie-1", 320, 0).is_some());
    queue.reply(200, jellyfin_items("", 0, 0));
    assert!(playback.trickplay("movie-1", "").is_empty());
}

// Segments

fn segments_of(playback: &Playback, item_id: &str) -> (Vec<MediaSegment>, Vec<Vec<MediaSegment>>) {
    let early = Arc::new(Mutex::new(Vec::new()));
    let seen = early.clone();
    let segments = playback.media_segments(item_id, "", move |segments| lock(&seen).push(segments.to_vec()));
    let early = lock(&early).clone();
    (segments, early)
}

const EXTERNAL: &str =
    r#"{"tvdb_id":81189,"type":"tv","season":0,"episode":1,"intro":[{"start_ms":1000,"end_ms":60000}]}"#;

#[test]
fn external_segments_use_the_series_identity_and_order() {
    let jellyfin_episode = r#"{"Items":[{"Id":"episode-1","Type":"Episode","SeriesId":"series-1","ParentIndexNumber":0,"IndexNumber":1,"RunTimeTicks":36000000000,"ProviderIds":{"Tvdb":"999999","Tmdb":"999999","Imdb":"tt9999999"}}]}"#;
    let jellyfin_series = r#"{"Items":[{"Id":"series-1","Type":"Series","DisplayOrder":"altdvd","ProviderIds":{"Tvdb":"81189","Tmdb":"1396","Imdb":"tt0903747"}}]}"#;
    let silo_episode = r#"{"content_id":"episode-1","type":"episode","series_id":"series-1","season_number":0,"episode_number":1,"tvdb_id":"999999","tmdb_id":"999999","imdb_id":"tt9999999","duration_seconds":3600}"#;
    let silo_series =
        r#"{"content_id":"series-1","type":"series","tvdb_id":"81189","tmdb_id":"1396","imdb_id":"tt0903747"}"#;
    for silo in [false, true] {
        for series_available in [true, false] {
            let (queue, app) = if silo { silo_app() } else { jellyfin_app() };
            app.config.set_segment_provider_order(&["theintrodb".into()]);
            let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
            let (episode, series) =
                if silo { (silo_episode, silo_series) } else { (jellyfin_episode, jellyfin_series) };
            queue.reply(200, r#"{"Items":[]}"#).reply(200, episode);
            if series_available {
                queue.reply(200, series).reply(200, EXTERNAL);
            } else {
                queue.reply(404, r#"{"error":"not found"}"#);
            }
            let (segments, early) = segments_of(&playback, "episode-1");
            assert!(early.is_empty(), "the server had none");
            let requests = queue.requests();
            if !series_available {
                // The episode's own IDs would name something else.
                assert_eq!((requests.len(), segments), (3, Vec::new()));
                continue;
            }
            assert_eq!(requests.len(), 4);
            if silo {
                assert!(path_of(&requests[2]).contains("series-1"));
            } else {
                assert_eq!(query_of(&requests[2], "Ids").as_deref(), Some("series-1"));
            }
            assert_eq!(url_of(&requests[3]).host_str(), Some("api.theintrodb.org"));
            let query = |name| query_of(&requests[3], name);
            assert_eq!(query("tvdb_id").as_deref(), Some("81189"));
            assert_eq!(query("season").as_deref(), Some("0"));
            assert_eq!(query("episode").as_deref(), Some("1"));
            assert_eq!(query("mapping").as_deref(), if silo { None } else { Some("altdvd") });
            assert_eq!(query("duration_ms").as_deref(), Some("3600000"));
            assert_eq!(header_of(&requests[3], "Authorization"), "");
            assert_eq!(segments.len(), 1);
            assert_eq!(segments[0].item_id, "episode-1");
        }
    }
}

#[test]
fn the_servers_segments_come_first_and_stay() {
    let (queue, app) = jellyfin_app();
    app.config.set_segment_provider_order(&["theintrodb".into()]);
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    let own = r#"{"Items":[{"Id":"s1","ItemId":"movie-1","Type":"Intro","StartTicks":50000000,"EndTicks":600000000}]}"#;
    let movie = r#"{"Items":[{"Id":"movie-1","Type":"Movie","ProviderIds":{"Tmdb":"949"}}]}"#;
    let external = r#"{"intro":[{"start_ms":0,"end_ms":1000}],"credits":[{"start_ms":9000,"end_ms":10000}]}"#;
    queue.reply(200, own).reply(200, movie).reply(200, external);
    let (segments, early) = segments_of(&playback, "movie-1");
    assert_eq!(early.len(), 1);
    assert_eq!(early[0], segments[..1]);
    let ranges: Vec<_> = segments.iter().map(|segment| (segment.segment_type.clone(), segment.start_ms)).collect();
    assert_eq!(ranges, [(MediaSegmentType::Intro, 5000), (MediaSegmentType::Outro, 9000)]);
    assert_eq!(query_of(&queue.last(), "tmdb_id").as_deref(), Some("949"));

    // Turned off, the server's are all there is.
    app.config.set_external_segment_providers_enabled(false);
    queue.http.clear_requests();
    queue.reply(200, own);
    let (segments, early) = segments_of(&playback, "movie-1");
    assert_eq!((segments.len(), early.len(), queue.requests().len()), (1, 0, 1));
}

#[test]
fn segments_end_with_the_sign_in() {
    let (queue, app) = jellyfin_app();
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    queue.reply(401, "");
    assert_eq!(segments_of(&playback, "movie-1").0, []);
    assert_eq!(queue.requests().len(), 1, "no external service is asked");
    // Playback goes on; the sign-in is asked for afterwards.
    app.auth.check_pending_expiry();
    assert!(app.events().contains(&bloom_services::AuthEvent::SessionExpired { after_playback: true }));
}

#[test]
fn silo_markers_keep_repeated_ranges() {
    let (queue, app) = silo_app();
    app.config.set_external_segment_providers_enabled(false);
    let playback = PlaybackService::new(app.auth.clone()).active().unwrap();
    queue.reply(
        200,
        r#"{"file_id":"file-1","intro":{"start_seconds":60,"end_seconds":90},"marker_segments":[{"kind":"intro","start_seconds":60,"end_seconds":90},{"kind":"intro","start_seconds":1300,"end_seconds":1330}]}"#,
    );
    let segments = playback.media_segments("episode-1", "file-1", |_| ());
    assert_eq!(path_of(&queue.last()), "/api/v2/markers/files/file-1");
    assert_eq!(segments.iter().map(|segment| segment.start_ms).collect::<Vec<_>>(), [60_000, 1_300_000]);
}
