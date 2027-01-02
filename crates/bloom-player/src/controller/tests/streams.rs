//! Streams the server makes: they have a clock and tracks of their own, and are replaced while
//! the title plays.

use bloom_models::provider::PlaybackReplanOperation;
use bloom_models::{MediaItem, MediaType, PlaybackDescriptor, PlaybackMethod, PlaybackTrack};
use bloom_mpv::{BackendEvent, EndFileReason};
use serde_json::{Value, json};
use url::Url;

use super::rig::*;
use crate::state::{PlaybackState, PlayerEvent};
use crate::PlaybackRequest;

fn url(text: &str) -> Url { text.parse().unwrap() }

/// A copy of the title from `offset` on. It carries audio 0 and subtitle 3, offers subtitle 2
/// through a new stream, and cannot deliver 4.
fn packaged(offset_ms: i64, start_ms: i64) -> PlaybackDescriptor {
    let mut descriptor = PlaybackDescriptor {
        playback_session_id: "session-item".into(),
        duration_ms: 600_000,
        start_position_ms: start_ms,
        selected_audio_track_id: "0".into(),
        selected_subtitle_track_id: "2".into(),
        subtitle_tracks: vec![
            PlaybackTrack { track_id: "0".into(), language: "ger".into(), is_external: true, external_url: Some(url("https://example.invalid/0.vtt")), ..Default::default() },
            PlaybackTrack { track_id: "1".into(), source_index: Some(2), requires_replan: true, ..Default::default() },
            PlaybackTrack { track_id: "2".into(), source_index: Some(3), ..Default::default() },
        ],
        ..Default::default()
    };
    let stream = &mut descriptor.stream;
    stream.url = Some(url("https://example.invalid/master.m3u8"));
    stream.method = PlaybackMethod::DirectStream;
    stream.carries_source_tracks = false;
    stream.seek_requires_reanchor = true;
    stream.timeline_offset_ms = offset_ms;
    stream.delivered_audio_tracks = vec![0];
    stream.delivered_subtitle_tracks = vec![3];
    stream.pins_audio_track = true;
    stream.pinned_audio_track_id = "0".into();
    descriptor
}

/// Watches the packaged stream; replans wait for the test.
fn watching_packaged(offset_ms: i64, start_ms: i64) -> Rig {
    let mut rig = Rig::new();
    rig.server.set_info("item", vec![source("file", vec![video(), audio(0, "eng"), audio(1, "jpn"), subtitle(2, "eng", ""), subtitle(3, "fre", ""), subtitle(4, "spa", "")])]);
    rig.server.edit(|library| {
        library.describe = Some(Box::new(move |_| Ok(packaged(offset_ms, start_ms))));
        library.replan = Some(Err(offline()));
    });
    rig.server.hold("replan");
    rig.watch(PlaybackRequest { start_ms, ..movie_request("item") });
    rig
}

impl Rig {
    fn answer_replan(&mut self, descriptor: PlaybackDescriptor) {
        self.server.edit(|library| library.replan = Some(Ok(descriptor)));
        self.release("replan");
    }
    fn refuse_replan(&mut self) {
        self.server.edit(|library| library.replan = Some(Err(offline())));
        self.release("replan");
    }
    fn sent(&mut self, action: impl FnOnce(&crate::Player)) -> Vec<Value> {
        self.mpv.take_commands();
        self.act(action);
        self.mpv.take_commands()
    }
}

#[test]
fn a_server_streams_clock_is_not_the_titles() {
    let mut rig = watching_packaged(30_000, 100_000);
    // The menu has what the server can deliver.
    let state = rig.state();
    assert_eq!((state.audio_track, state.subtitle_track), (Some(0), Some(3)));
    let menu: Vec<_> = state.subtitle_tracks.iter().map(|track| (track.index, track.is_external, track.requires_replan)).collect();
    assert_eq!(menu, [(2, false, true), (3, false, false), (-1000, true, false)]);
    // mpv numbers what the stream carries.
    assert!(rig.mpv.was_set("aid", json!(1)) && rig.mpv.was_set("sid", json!(1)));

    // mpv's clock starts where the stream does; Bloom's timeline and reports do not.
    rig.at(10.0);
    assert_eq!(rig.state().position_seconds, 40.0);
    rig.server.take_reports();
    rig.pass(10);
    assert_eq!(rig.server.take_reports().last().unwrap().position_ms, Some(40_000));
    rig.emit(BackendEvent::CacheEnd(20.0));
    assert_eq!(rig.state().cache_end_seconds, 50.0);
    // A server stream says how much it has produced, not how long the title is.
    rig.emit(BackendEvent::Duration(20.0));
    assert_eq!(rig.state().duration_seconds, 600.0);

    // Within what the server has produced, mpv seeks by itself.
    assert_eq!(rig.sent(|player| player.seek(45.0)), [json!(["seek", 15.0, "absolute"])]);
    assert!(rig.server.replans().is_empty());
    // Elsewhere the server starts the stream again, one seek at a time.
    rig.act(|player| player.seek(500.0));
    let asked = rig.server.replans();
    assert_eq!((asked.len(), asked[0].operation, asked[0].position_ms), (1, PlaybackReplanOperation::SeekReanchor, 500_000));
    rig.act(|player| player.seek(520.0));
    assert_eq!(rig.server.replans().len(), 1);
    rig.mpv.take_commands();
    rig.answer_replan(packaged(498_000, 500_000));
    assert!(rig.mpv.was_told(&json!(["loadfile", "https://example.invalid/master.m3u8", "replace", -1, "start=2.000"])));
    assert!(rig.mpv.was_told(&json!(["change-list", "demuxer-lavf-o", "append", "live_start_index=0"])));
    let asked = rig.server.replans();
    assert_eq!((asked.len(), asked[1].position_ms), (2, 520_000));

    // Replacing the file ends the old one, which is not the end of playback, and until the new
    // one is open the clock is the old one's.
    rig.end(EndFileReason::Eof);
    rig.at(400.0);
    assert_eq!((rig.playback(), rig.state().position_seconds), (PlaybackState::Playing, 40.0));
    rig.mpv.take_commands();
    rig.emit(BackendEvent::FileLoaded);
    assert!(rig.mpv.was_set("sid", json!(1)));
    rig.at(3.0);
    assert_eq!(rig.state().position_seconds, 501.0);
    rig.refuse_replan();
    assert_eq!((rig.playback(), rig.state().subtitle_track), (PlaybackState::Playing, Some(3)));
}

#[test]
fn a_track_the_stream_lacks_is_asked_for() {
    let mut rig = watching_packaged(498_000, 500_000);
    rig.at(3.0);
    // The cues of a file beside the stream follow the title's clock: they move onto mpv's.
    rig.act(|player| player.set_subtitle_track(Some(-1000)));
    rig.emit(BackendEvent::SubtitleTrack(Some(2)));
    assert_eq!(rig.mpv.named("set_property").pop().unwrap(), json!(["set_property", "sub-delay", -498.0]));

    rig.act(|player| player.set_subtitle_track(Some(2)));
    let asked = rig.server.replans().pop().unwrap();
    assert_eq!((asked.operation, asked.subtitle_track_id.as_str(), asked.position_ms), (PlaybackReplanOperation::TrackChange, "1", 501_000));
    assert_eq!(rig.state().subtitle_track, Some(2));
    // A refusal goes back to what plays; a pick made meanwhile runs after it.
    rig.act(|player| player.set_audio_track(Some(1)));
    assert_eq!(rig.server.replans().len(), 1);
    rig.refuse_replan();
    assert_eq!(rig.state().subtitle_track, Some(-1000));
    let asked = rig.server.replans();
    assert_eq!((asked.len(), asked[1].operation, asked[1].audio_track_index), (2, PlaybackReplanOperation::TrackChange, Some(1)));

    // Audio 1 is granted, and by then the viewer wants audio 0 again.
    rig.act(|player| player.set_audio_track(Some(0)));
    assert_eq!(rig.server.replans().len(), 2);
    let mut granted = packaged(500_000, 501_000);
    granted.selected_audio_track_id = "1".into();
    granted.stream.pinned_audio_track_id = "1".into();
    granted.stream.delivered_audio_tracks = vec![1];
    rig.answer_replan(granted);
    let asked = rig.server.replans();
    assert_eq!((asked.len(), asked[2].audio_track_index, rig.state().audio_track), (3, Some(0), Some(0)));
    // Refused: what the stream carries now holds, not the older pick.
    rig.refuse_replan();
    assert_eq!(rig.state().audio_track, Some(1));
}

#[test]
fn a_new_stream_brings_its_own_credentials_and_keeps_the_later_parts() {
    let mut rig = Rig::new();
    rig.server.set_info("a", vec![source("a", vec![video(), audio(1, "eng"), audio(2, "jpn")])]);
    for part in ["b", "c"] { rig.server.set_info(part, vec![source(part, vec![video(), audio(1, "eng"), audio(2, "jpn")])]); }
    rig.server.edit(|library| {
        library.parts = Ok(["b", "c"].map(|id| MediaItem { ..item(id, MediaType::Movie) }).to_vec());
        library.describe = Some(Box::new(|request| {
            let mut descriptor = describe(request);
            descriptor.stream.url = Some(url(&format!("https://silo.example.test/{}", request.item_id)));
            descriptor.stream.pins_audio_track = true;
            Ok(descriptor)
        }));
        let mut replacement = PlaybackDescriptor { playback_session_id: "session-b".into(), duration_ms: 100_000, ..Default::default() };
        replacement.stream.url = Some(url("https://silo.example.test/b/master.m3u8"));
        replacement.stream.method = PlaybackMethod::DirectStream;
        replacement.stream.headers = [("Authorization", "Bearer token")].into_iter().collect();
        library.replan = Some(Ok(replacement));
    });
    rig.watch(movie_request("a"));
    assert_eq!(rig.mpv.appended(), ["https://silo.example.test/b", "https://silo.example.test/c"]);
    rig.emit(BackendEvent::PlaylistPosition(1));
    assert_eq!(rig.state().play_session_id, "session-b");
    rig.mpv.edit(|log| { log.appended.clear(); log.commands.clear(); });
    rig.act(|player| player.set_audio_track(Some(2)));
    // Entry by entry, which every backend applies.
    assert!(rig.mpv.was_told(&json!(["change-list", "http-header-fields", "clr", ""])));
    assert!(rig.mpv.was_told(&json!(["change-list", "http-header-fields", "append", "Authorization: Bearer token"])));

    // mpv's new playlist starts at the replaced part, and the last one follows it.
    rig.emit(BackendEvent::PlaylistPosition(0));
    assert_eq!(rig.state().play_session_id, "session-b");
    rig.emit(BackendEvent::FileLoaded);
    assert_eq!(rig.mpv.appended(), ["https://silo.example.test/c"]);
    rig.emit(BackendEvent::PlaylistPosition(0));
    assert_eq!(rig.state().play_session_id, "session-b");

    // Credentials never go along to another server.
    assert!(rig.sent(|player| player.add_external_subtitle(url("https://elsewhere.example.test/x.vtt"), "Other", "eng")).is_empty());
    let sent = rig.sent(|player| player.add_external_subtitle(url("https://silo.example.test/y.vtt"), "Same", "eng"));
    assert_eq!(sent, [json!(["sub-add", "https://silo.example.test/y.vtt", "select", "Same", "eng"])]);

    rig.emit(BackendEvent::PlaylistPosition(1));
    assert_eq!(rig.state().play_session_id, "session-c");
    rig.end(EndFileReason::Eof);
    assert_eq!(rig.playback(), PlaybackState::Idle);
    assert!(!rig.events().iter().any(|event| matches!(event, PlayerEvent::Error { .. })));
}

#[test]
fn a_seek_within_the_stream_outlives_the_one_that_was_asked_for() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(10.0);
    rig.emit(BackendEvent::CacheEnd(20.0));
    rig.act(|player| player.seek(500.0));
    // Back to what mpv has: it goes there at once, and so does the new stream once it came.
    assert_eq!(rig.sent(|player| player.seek(45.0)), [json!(["seek", 15.0, "absolute"])]);
    assert_eq!(rig.server.replans().len(), 1);
    rig.at(15.0);
    rig.answer_replan(packaged(498_000, 500_000));
    let asked = rig.server.replans();
    assert_eq!((asked.len(), asked[1].operation, asked[1].position_ms), (2, PlaybackReplanOperation::SeekReanchor, 45_000));
    rig.answer_replan(packaged(43_000, 45_000));
    rig.emit(BackendEvent::FileLoaded);
    rig.emit(BackendEvent::FileLoaded);
    rig.at(2.0);
    assert_eq!(rig.state().position_seconds, 45.0);

    // A refusal leaves the stream that is there already, so nothing more is asked for.
    rig.emit(BackendEvent::CacheEnd(10.0));
    rig.act(|player| player.seek(500.0));
    assert_eq!(rig.sent(|player| player.seek(50.0)), [json!(["seek", 7.0, "absolute"])]);
    rig.mpv.take_commands();
    rig.refuse_replan();
    assert_eq!((rig.server.replans().len(), rig.mpv.named("seek").len()), (3, 0));
}

#[test]
fn steps_before_mpv_moved_add_up_during_a_change_of_tracks() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(70.0);
    rig.at(10.0);
    rig.emit(BackendEvent::CacheEnd(60.0));
    rig.act(|player| player.set_subtitle_track(Some(2)));
    rig.act(|player| player.seek_relative(10.0));
    rig.act(|player| player.seek_relative(10.0));
    let mut whole = packaged(0, 40_000);
    whole.stream.seek_requires_reanchor = false;
    rig.answer_replan(whole);
    rig.mpv.take_commands();
    rig.emit(BackendEvent::FileLoaded);
    assert_eq!(rig.mpv.named("seek"), [json!(["seek", 60.0, "absolute"])]);
}

#[test]
fn a_step_counts_from_the_last_one_and_not_from_the_one_mpv_is_at() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(70.0);
    rig.at(10.0);
    rig.emit(BackendEvent::CacheEnd(60.0));
    rig.act(|player| player.set_subtitle_track(Some(2)));
    rig.act(|player| player.seek_relative(10.0));
    rig.act(|player| player.seek_relative(10.0));
    rig.at(20.0);
    rig.mpv.take_commands();
    rig.act(|player| player.seek_relative(10.0));
    assert_eq!(rig.mpv.named("seek"), [json!(["seek", 40.0, "absolute"])]);
}

#[test]
fn a_step_after_a_refused_seek_counts_from_where_playback_is() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(10.0);
    rig.emit(BackendEvent::CacheEnd(60.0));
    rig.act(|player| player.seek(500.0));
    rig.act(|player| player.set_subtitle_track(Some(2)));
    rig.refuse_replan();
    rig.mpv.take_commands();
    rig.act(|player| player.seek_relative(10.0));
    assert_eq!(rig.mpv.named("seek"), [json!(["seek", 20.0, "absolute"])]);
}

#[test]
fn a_seek_refused_while_mpv_opens_a_stream_is_not_where_the_viewer_stopped() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(10.0);
    rig.act(|player| player.set_subtitle_track(Some(2)));
    rig.answer_replan(packaged(30_000, 40_000));
    rig.act(|player| player.seek(500.0));
    rig.refuse_replan();
    rig.server.take_reports();
    rig.act(|player| player.stop());
    let stops = rig.server.reports(bloom_models::provider::PlaybackReportEvent::Stop);
    assert_eq!(stops.last().and_then(|report| report.position_ms), Some(40_000));
}

#[test]
fn a_seek_refused_after_the_stream_opened_is_not_where_the_viewer_stopped() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(10.0);
    rig.act(|player| player.set_subtitle_track(Some(2)));
    rig.answer_replan(packaged(30_000, 40_000));
    rig.act(|player| player.seek(500.0));
    rig.emit(BackendEvent::FileLoaded);
    rig.refuse_replan();
    rig.server.take_reports();
    rig.act(|player| player.stop());
    let stops = rig.server.reports(bloom_models::provider::PlaybackReportEvent::Stop);
    assert_eq!(stops.last().and_then(|report| report.position_ms), Some(40_000));
}

#[test]
fn a_seek_refused_along_with_a_track_is_forgotten() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(10.0);
    rig.emit(BackendEvent::CacheEnd(60.0));
    rig.act(|player| player.set_subtitle_track(Some(2)));
    rig.act(|player| player.set_audio_track(Some(1)));
    rig.act(|player| player.seek(500.0));
    rig.refuse_replan();
    rig.refuse_replan();
    rig.mpv.take_commands();
    rig.act(|player| player.seek_relative(10.0));
    assert_eq!(rig.mpv.named("seek"), [json!(["seek", 20.0, "absolute"])]);
}

#[test]
fn a_refused_seek_does_not_undo_the_one_mpv_is_on() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(10.0);
    rig.emit(BackendEvent::CacheEnd(60.0));
    rig.act(|player| player.seek(500.0));
    rig.act(|player| player.seek(60.0));
    rig.refuse_replan();
    rig.mpv.take_commands();
    rig.act(|player| player.seek_relative(10.0));
    assert_eq!(rig.mpv.named("seek"), [json!(["seek", 40.0, "absolute"])]);
}

#[test]
fn a_seek_outlives_a_change_of_tracks() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(10.0);
    rig.emit(BackendEvent::CacheEnd(20.0));
    rig.act(|player| player.set_subtitle_track(Some(2)));
    rig.act(|player| player.seek(45.0));
    // The new stream is a whole file, in which mpv seeks by itself.
    let mut whole = packaged(0, 40_000);
    whole.stream.seek_requires_reanchor = false;
    rig.answer_replan(whole);
    rig.mpv.take_commands();
    rig.emit(BackendEvent::FileLoaded);
    assert_eq!(rig.mpv.named("seek"), [json!(["seek", 45.0, "absolute"])]);
    assert_eq!(rig.server.replans().len(), 1);
}

#[test]
fn what_was_read_of_the_old_stream_says_nothing_about_the_new_one() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(10.0);
    rig.emit(BackendEvent::CacheEnd(60.0));
    rig.act(|player| player.seek(500.0));
    rig.answer_replan(packaged(498_000, 500_000));
    // mpv still has the old file.
    rig.emit(BackendEvent::CacheEnd(61.0));
    rig.act(|player| player.seek(520.0));
    assert_eq!(rig.server.replans().iter().map(|replan| replan.position_ms).collect::<Vec<_>>(), [500_000, 520_000]);
}

#[test]
fn a_seek_in_a_stream_that_was_replaced_can_be_refused() {
    let mut rig = watching_packaged(30_000, 100_000);
    rig.at(10.0);
    rig.emit(BackendEvent::CacheEnd(60.0));
    rig.act(|player| player.seek(500.0));
    rig.act(|player| player.seek(60.0));
    rig.answer_replan(packaged(498_000, 500_000));
    rig.refuse_replan();
    rig.emit(BackendEvent::FileLoaded);
    rig.at(2.0);
    rig.act(|player| player.seek_relative(10.0));
    assert_eq!(rig.server.replans().last().map(|replan| replan.position_ms), Some(510_000));
}

#[test]
fn an_answer_without_a_stream_puts_the_choice_back() {
    let mut rig = watching_packaged(0, 0);
    rig.at(10.0);
    let before = rig.state().audio_track;
    rig.act(|player| player.set_audio_track(Some(1)));
    assert_ne!(rig.state().audio_track, before);
    rig.answer_replan(PlaybackDescriptor::default());
    assert!(rig.mpv.named("loadfile").is_empty(), "the old stream plays on");
    assert_eq!(rig.state().audio_track, before);
}
