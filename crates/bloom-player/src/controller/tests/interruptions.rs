//! What happens between the moments: before the first picture, while mpv waits for data, across
//! the parts of a title, and when a stream keeps breaking.

use bloom_models::provider::PlaybackReportEvent as Report;
use bloom_models::{MediaSegment, MediaSegmentType, MediaSource, MediaType};
use bloom_mpv::{BackendEvent, EndFileReason, ErrorKind};
use bloom_policy::sleep_timer::{GRACE_SECONDS, SleepTimer};
use bloom_rt::Notifier;
use serde_json::json;

use super::rig::*;
use crate::PlaybackRequest;
use crate::api::Reachability;
use crate::controller::recovery::KEEPS_FAILING;
use crate::screensaver::{Screensaver, ScreensaverDebug};
use crate::state::{PlaybackState, PlayerEvent};

const HOUR_MS: i64 = 3_600_000;

fn with_long_movie() -> Rig {
    let rig = Rig::new();
    rig.server.set_info("movie-1", vec![MediaSource { duration_ms: 2 * HOUR_MS, ..plain_source("file-1") }]);
    rig
}

fn watching_long_movie() -> Rig {
    let mut rig = with_long_movie();
    rig.watch(movie_request("movie-1"));
    rig
}

fn seeks(rig: &Rig) -> Vec<f64> { rig.mpv.named("seek").iter().map(|command| command[1].as_f64().unwrap()).collect() }

fn positions(rig: &Rig) -> Vec<(Report, String, Option<i64>)> {
    rig.server.take_reports().into_iter().map(|report| (report.event, report.media.item_id, report.position_ms)).collect()
}

fn paused(is: bool) -> BackendEvent { BackendEvent::Paused(is) }
fn waits_for_data(is: bool) -> BackendEvent { BackendEvent::PausedForCache(is) }

// --- Before the title reached its start ---

#[test]
fn a_title_that_never_started_keeps_its_resume_point() {
    let resumed = || PlaybackRequest { start_ms: HOUR_MS, ..movie_request("movie-1") };
    let kept = |id: &str| [(Report::Progress, id.to_owned(), Some(HOUR_MS)), (Report::Stop, id.to_owned(), Some(HOUR_MS))];
    let mut rig = with_long_movie();
    rig.config.set_auto_recover_playback(false);
    rig.play(resumed());
    rig.act(|player| player.stop());
    assert_eq!(positions(&rig), kept("movie-1"), "stopped while it loaded");

    rig.play(resumed());
    rig.pass(30);
    assert_eq!(rig.playback(), PlaybackState::Error);
    assert_eq!(positions(&rig), kept("movie-1"), "loading took too long");

    rig.play(resumed());
    rig.play(movie_request("movie-2"));
    assert_eq!(positions(&rig), kept("movie-1"), "another title was chosen");

    // mpv opened the file at its beginning, and the seek is still under way.
    rig.play(resumed());
    positions(&rig);
    rig.at(0.0);
    rig.at(0.04);
    rig.act(|player| player.stop());
    assert_eq!(positions(&rig), kept("movie-1"), "the seek had not arrived");

    // From its start on the real position counts, also one before it.
    rig.play(resumed());
    rig.at(0.0);
    rig.at(3600.0);
    rig.at(3601.0);
    rig.at(20.0);
    positions(&rig);
    rig.act(|player| player.stop());
    assert_eq!(positions(&rig), [(Report::Progress, "movie-1".into(), Some(20_000)), (Report::Stop, "movie-1".into(), Some(20_000))]);
}

#[test]
fn a_file_that_cannot_seek_reports_where_it_is() {
    let mut rig = with_long_movie();
    rig.watch(PlaybackRequest { start_ms: HOUR_MS, ..movie_request("movie-1") });
    for second in 1..=8 { rig.at(f64::from(second)); }
    positions(&rig);
    rig.act(|player| player.stop());
    assert_eq!(positions(&rig)[1], (Report::Stop, "movie-1".into(), Some(8_000)));
}

// --- Seeking while mpv waits for data ---

#[test]
fn a_seek_while_mpv_waits_for_data_goes_out_at_once_and_only_once() {
    let mut rig = watching_long_movie();
    rig.at(100.0);
    rig.emit(waits_for_data(true));
    assert_eq!(rig.playback(), PlaybackState::Buffering);
    rig.act(|player| player.seek(600.0));
    assert_eq!(seeks(&rig), [600.0]);
    rig.act(|player| player.seek_relative(10.0));
    assert_eq!(rig.mpv.named("seek")[1], json!(["seek", 10.0, "relative"]));
    rig.emit(waits_for_data(false));
    rig.at(610.0);
    rig.at(3000.0);
    rig.emit(waits_for_data(true));
    rig.emit(waits_for_data(false));
    assert_eq!(rig.mpv.named("seek").len(), 2, "nothing fires later");
}

#[test]
fn a_seek_while_the_file_opens_waits_for_it() {
    let mut rig = with_long_movie();
    rig.play(PlaybackRequest { start_ms: HOUR_MS, ..movie_request("movie-1") });
    rig.act(|player| player.seek(600.0));
    assert!(seeks(&rig).is_empty());
    rig.at(0.0);
    assert_eq!(seeks(&rig), [600.0]);
    // The file is open, so the next one needs no queue.
    rig.act(|player| player.seek(700.0));
    assert_eq!(seeks(&rig), [600.0, 700.0]);
    rig.emit(waits_for_data(false));
    rig.emit(waits_for_data(true));
    assert_eq!(seeks(&rig), [600.0, 700.0]);
}

#[test]
fn an_intro_learnt_of_during_the_first_buffering_is_skipped() {
    let mut rig = Rig::new();
    rig.config.set_auto_skip_intro(true);
    rig.server.edit(|library| library.segments = vec![MediaSegment { segment_type: MediaSegmentType::Intro, end_ms: 20_000, ..MediaSegment::default() }]);
    rig.server.hold("media_segments");
    rig.play(episode_request("episode-1"));
    rig.at(0.0);
    assert_eq!(rig.playback(), PlaybackState::Buffering);
    rig.release("media_segments");
    assert_eq!(seeks(&rig), [20.0]);
    rig.emit(waits_for_data(false));
    rig.at(20.0);
    assert_eq!((seeks(&rig), rig.state().in_intro), (vec![20.0], false));
}

#[test]
fn an_intro_at_the_beginning_does_not_undo_the_resume_point() {
    for is_known_early in [true, false] {
        let mut rig = Rig::new();
        rig.config.set_auto_skip_intro(true);
        rig.server.edit(|library| library.segments = vec![MediaSegment { segment_type: MediaSegmentType::Intro, end_ms: 20_000, ..MediaSegment::default() }]);
        rig.server.hold("media_segments");
        rig.play(PlaybackRequest { start_ms: 60_000, ..episode_request("episode-1") });
        if is_known_early { rig.release("media_segments"); }
        rig.at(0.0);
        if !is_known_early { rig.release("media_segments"); }
        rig.at(0.04);
        rig.emit(waits_for_data(false));
        rig.at(60.0);
        assert_eq!(seeks(&rig), [60.0]);
        // Going back there later is watching it for the first time.
        rig.at(5.0);
        assert_eq!(seeks(&rig), [60.0, 20.0]);
    }
}

#[test]
fn a_track_picked_while_mpv_waits_for_data_applies_at_once() {
    let mut rig = watching_long_movie();
    rig.emit(waits_for_data(true));
    rig.mpv.take_commands();
    rig.act(|player| { player.set_audio_track(Some(2)); player.set_subtitle_track(Some(4)); });
    assert!(rig.mpv.was_set("aid", json!(2)) && rig.mpv.was_set("sid", json!(2)));
}

// --- Pausing while mpv waits for data ---

#[test]
fn a_pause_while_mpv_waits_for_data_is_one() {
    let mut rig = watching_long_movie();
    rig.at(100.0);
    rig.emit(waits_for_data(true));
    rig.server.take_reports();
    rig.act(|player| player.pause());
    rig.emit(paused(true));
    assert_eq!(rig.playback(), PlaybackState::Paused);
    let reports = rig.server.take_reports();
    assert_eq!(reports.iter().map(|report| (report.event, report.is_paused)).collect::<Vec<_>>(), [(Report::Pause, true)]);
    // The data arrives, and it stays paused.
    rig.emit(waits_for_data(false));
    assert_eq!(rig.playback(), PlaybackState::Paused);
    rig.pass(60);
    assert!(rig.server.take_reports().iter().all(|report| report.is_paused));
    rig.mpv.take_commands();
    rig.act(|player| player.resume());
    assert_eq!(rig.mpv.take_commands(), [json!(["set", "pause", "no"])]);
    rig.emit(paused(false));
    assert_eq!(rig.playback(), PlaybackState::Playing);

    // Resumed before the data arrived: it waits again, and gives up in the end.
    rig.config.set_auto_recover_playback(false);
    rig.emit(waits_for_data(true));
    rig.emit(paused(true));
    rig.pass(300);
    assert_eq!(rig.playback(), PlaybackState::Paused, "nobody waits for data while it is paused");
    rig.emit(paused(false));
    assert_eq!(rig.playback(), PlaybackState::Buffering);
    rig.emit(waits_for_data(false));
    assert_eq!(rig.playback(), PlaybackState::Playing);
    rig.emit(waits_for_data(true));
    rig.pass(60);
    assert_eq!(rig.playback(), PlaybackState::Error);
}

#[test]
fn a_title_that_opens_paused_is_paused() {
    // `--pause` in a profile, or the pause key in mpv's window before the first picture.
    let mut rig = with_long_movie();
    rig.play(PlaybackRequest { start_ms: HOUR_MS, ..movie_request("movie-1") });
    rig.emit(paused(true));
    assert_eq!(rig.playback(), PlaybackState::Loading);
    rig.at(0.0);
    assert_eq!((rig.playback(), seeks(&rig)), (PlaybackState::Paused, vec![3600.0]));
    assert_eq!(positions(&rig), [(Report::Start, "movie-1".into(), None), (Report::Pause, "movie-1".into(), Some(HOUR_MS))]);
    rig.pass(120);
    assert_eq!(rig.playback(), PlaybackState::Paused);
    rig.emit(paused(false));
    assert_eq!(rig.playback(), PlaybackState::Playing);
    assert_eq!(rig.server.reports(Report::Start).len(), 0, "it was told once");
}

#[test]
fn the_sleep_timer_and_the_screensaver_see_that_pause() {
    let mut rig = watching_long_movie();
    let saver = Screensaver::new(rig.config.clone(), rig.timers.clone(), Notifier::new(), ScreensaverDebug::parse(Some("1"), Some("1000")));
    saver.set_signed_in(true);
    rig.act(|player| player.set_sleep_timer(SleepTimer::Minutes(15)));
    rig.emit(waits_for_data(true));
    saver.set_player(&rig.state());
    rig.pass(30);
    assert!(!saver.state().get().is_active);
    rig.emit(paused(true));
    rig.emit(waits_for_data(false));
    let left = rig.state().sleep_timer.remaining_seconds;
    saver.set_player(&rig.state());
    rig.pass(30);
    assert_eq!(rig.state().sleep_timer.remaining_seconds, left, "only playing time counts");
    assert!(saver.state().get().is_active);

    // The timer's own pause arrives while mpv waits for data: it is no sign of a viewer.
    rig.emit(paused(false));
    rig.pass(u64::from(left) - 1);
    rig.emit(waits_for_data(true));
    rig.emit(waits_for_data(false));
    rig.pass(1);
    assert_eq!(rig.state().sleep_timer.grace_remaining_seconds, Some(GRACE_SECONDS));
    rig.emit(waits_for_data(true));
    rig.emit(paused(true));
    assert_eq!((rig.playback(), rig.state().sleep_timer.grace_remaining_seconds), (PlaybackState::Paused, Some(GRACE_SECONDS)));
}

// --- A stream that keeps breaking ---

fn refuse_stream(rig: &mut Rig) { rig.emit(BackendEvent::PlaybackEnded { reason: EndFileReason::Error, detail: "HTTP error 500 Internal Server Error".into() }); }

#[test]
fn a_stream_that_keeps_failing_is_not_started_for_ever() {
    let mut rig = watching_long_movie();
    rig.at(100.0);
    let (starts, sessions) = (rig.mpv.starts(), rig.server.descriptors().len());
    refuse_stream(&mut rig);
    assert_eq!((rig.playback(), rig.mpv.starts() - starts), (PlaybackState::Loading, 1), "the first time at once");
    for restart in 2..=5 {
        refuse_stream(&mut rig);
        assert!(rig.state().is_recovering && rig.state().is_active);
        rig.pass(4);
        assert_eq!(rig.mpv.starts() - starts, restart - 1);
        rig.pass(1);
        assert_eq!((rig.playback(), rig.mpv.starts() - starts), (PlaybackState::Loading, restart));
        assert_eq!(rig.server.last_descriptor().selection.start_position_ms, 100_000);
    }
    rig.events();
    refuse_stream(&mut rig);
    rig.pass(60);
    let state = rig.state();
    assert_eq!((state.playback, state.is_active, state.is_recovering, state.error.as_str()), (PlaybackState::Error, false, false, KEEPS_FAILING));
    assert_eq!((rig.mpv.starts() - starts, rig.server.descriptors().len() - sessions), (5, 5));
    assert_eq!(rig.events(), [PlayerEvent::Error { message: KEEPS_FAILING.into(), can_retry: true }]);

    // The viewer's Retry begins anew, at the same place.
    rig.act(|player| player.retry());
    assert_eq!((rig.playback(), rig.server.last_descriptor().selection.start_position_ms), (PlaybackState::Loading, 100_000));
    refuse_stream(&mut rig);
    assert_eq!(rig.playback(), PlaybackState::Loading);
}

#[test]
fn a_stream_that_plays_again_starts_the_count_over() {
    let mut rig = watching_long_movie();
    let mut position = 100.0;
    for _ in 0..12 {
        rig.at(position);
        refuse_stream(&mut rig);
        assert_eq!(rig.playback(), PlaybackState::Loading, "at once, as the last time went well");
        rig.start_pictures();
        for _ in 0..35 { position += 1.0; rig.at(position); }
    }
    // A jump is no progress.
    refuse_stream(&mut rig);
    rig.start_pictures();
    rig.at(position + 1000.0);
    refuse_stream(&mut rig);
    assert_eq!(rig.playback(), PlaybackState::Error);
}

#[test]
fn a_server_that_is_away_is_waited_for_as_long_as_it_takes() {
    let mut rig = watching_long_movie();
    rig.at(100.0);
    rig.server.edit(|library| library.reachability = Reachability::Unreachable);
    refuse_stream(&mut rig);
    rig.pass(3600);
    assert!(rig.state().is_recovering && rig.state().recovery_attempts > 700);
    rig.server.edit(|library| library.reachability = Reachability::Reachable);
    rig.pass(5);
    assert_eq!(rig.playback(), PlaybackState::Loading);
}

// --- Titles in several parts ---

/// Two parts of 100 seconds.
fn in_two_parts(sessions_expire: bool) -> Rig {
    let rig = Rig::new();
    rig.server.edit(|library| { library.parts = Ok(vec![item("part-2", MediaType::Video)]); library.sessions_expire = sessions_expire; });
    rig
}

fn in_part_two(sessions_expire: bool) -> Rig {
    let mut rig = in_two_parts(sessions_expire);
    rig.watch(movie_request("movie-1"));
    rig.at(99.0);
    rig.emit(BackendEvent::PlaylistPosition(1));
    rig.at(40.0);
    assert_eq!(rig.state().position_seconds, 140.0);
    rig
}

fn asked(rig: &Rig) -> Vec<(String, i64)> {
    let asked = rig.server.descriptors().into_iter().map(|asked| (asked.item_id, asked.selection.start_position_ms)).collect();
    rig.server.edit(|library| library.descriptors.clear());
    asked
}

/// The file mpv was told to play instead, and where from.
fn replaced(rig: &Rig) -> Vec<(String, String)> {
    rig.mpv.named("loadfile").iter().map(|command| {
        assert_eq!((&command[2], &command[3]), (&json!("replace"), &json!(-1)));
        (command[1].as_str().unwrap().to_owned(), command[4].as_str().unwrap().to_owned())
    }).collect()
}

fn file(id: &str, start: &str) -> (String, String) { (format!("https://example.invalid/{id}"), format!("start={start}")) }

#[test]
fn recovery_and_retry_return_to_the_same_part() {
    for sessions_expire in [false, true] {
        for recovers in [true, false] {
            let mut rig = in_part_two(sessions_expire);
            rig.config.set_auto_recover_playback(recovers);
            asked(&rig);
            rig.mpv.take_commands();
            rig.emit(BackendEvent::Error { kind: ErrorKind::RecoverableStreamEnd, message: "x".into() });
            if !recovers { rig.act(|player| player.retry()); }
            assert_eq!(asked(&rig), [("part-2".to_owned(), 40_000)]);
            assert_eq!((rig.playback(), rig.mpv.url().as_str()), (PlaybackState::Loading, "https://example.invalid/part-2"));
            rig.at(0.0);
            rig.emit(BackendEvent::PlaylistPosition(0));
            assert_eq!(seeks(&rig), [40.0]);
            rig.emit(waits_for_data(false));
            rig.at(41.0);
            let state = rig.state();
            assert_eq!((state.position_seconds, state.duration_seconds, state.media.item_id.as_str(), state.play_session_id.as_str()), (141.0, 200.0, "movie-1", "session-part-2"));
            // The end of the last part is the title's.
            rig.end(EndFileReason::Eof);
            assert_eq!(rig.playback(), PlaybackState::Idle);
        }
    }
}

#[test]
fn a_seek_crosses_parts_in_both_directions() {
    let mut rig = in_part_two(false);
    rig.mpv.edit(|log| { log.appended.clear(); log.commands.clear(); });
    asked(&rig);
    positions(&rig);
    // Back into the first part: mpv plays that file, with the second one after it again.
    rig.act(|player| player.seek(30.0));
    assert_eq!((asked(&rig), replaced(&rig)), (vec![("movie-1".to_owned(), 30_000)], vec![file("movie-1", "30.000")]));
    assert_eq!(rig.state().position_seconds, 30.0);
    assert_eq!(positions(&rig), [(Report::Stop, "part-2".into(), Some(40_000)), (Report::Start, "movie-1".into(), None)]);
    // The old file's end, its last position, and the new playlist mean nothing.
    rig.end(EndFileReason::Stop);
    rig.at(41.0);
    rig.emit(BackendEvent::PlaylistPosition(0));
    assert_eq!((rig.playback(), rig.state().position_seconds), (PlaybackState::Playing, 30.0));
    rig.emit(BackendEvent::FileLoaded);
    assert_eq!(rig.mpv.appended(), ["https://example.invalid/part-2"]);
    rig.at(31.0);
    assert_eq!((rig.state().position_seconds, rig.state().play_session_id.as_str()), (31.0, "session-movie-1"));
    assert!(seeks(&rig).is_empty());

    // Forward again, this time with the short jump.
    rig.at(95.0);
    rig.mpv.take_commands();
    rig.act(|player| player.seek_relative(10.0));
    assert_eq!(replaced(&rig), [file("part-2", "5.000")]);
    rig.emit(BackendEvent::FileLoaded);
    rig.at(6.0);
    assert_eq!((rig.state().position_seconds, rig.state().play_session_id.as_str()), (106.0, "session-part-2"));
    // Within the part mpv seeks by itself.
    rig.mpv.take_commands();
    rig.act(|player| { player.seek_relative(-3.0); player.seek(120.0); });
    assert_eq!(rig.mpv.named("seek"), [json!(["seek", -3.0, "relative"]), json!(["seek", 20.0, "absolute"])]);
    rig.at(20.0);
    rig.end(EndFileReason::Eof);
    assert_eq!(rig.playback(), PlaybackState::Idle);
}

#[test]
fn a_part_left_behind_gets_a_new_session_where_they_expire() {
    let mut rig = in_part_two(true);
    asked(&rig);
    rig.mpv.edit(|log| { log.appended.clear(); log.commands.clear(); });
    rig.act(|player| player.seek_relative(-60.0));
    assert_eq!((asked(&rig), replaced(&rig)), (vec![("movie-1".to_owned(), 80_000)], vec![file("movie-1", "80.000")]));
    rig.emit(BackendEvent::FileLoaded);
    assert!(rig.mpv.appended().is_empty(), "the second part's session is over");
    rig.at(81.0);
    assert_eq!((asked(&rig), rig.mpv.appended()), (vec![("part-2".to_owned(), 0)], vec!["https://example.invalid/part-2".to_owned()]));
}

#[test]
fn the_last_seek_wins_while_another_part_is_asked_for() {
    let mut rig = in_part_two(false);
    rig.mpv.take_commands();
    rig.server.hold("descriptor");
    rig.act(|player| player.seek(30.0));
    rig.act(|player| player.seek_relative(-10.0));
    rig.release("descriptor");
    assert!(replaced(&rig).is_empty());
    rig.release("descriptor");
    assert_eq!(replaced(&rig), [file("movie-1", "20.000")]);
    rig.emit(BackendEvent::FileLoaded);
    rig.at(20.0);

    // Staying in the part after all.
    rig.mpv.take_commands();
    rig.act(|player| { player.seek(150.0); player.seek(50.0); });
    rig.release("descriptor");
    assert!(replaced(&rig).is_empty() && seeks(&rig) == [50.0]);

    // A server that cannot give the part leaves this one playing, and so does one that answers
    // after the title.
    rig.server.edit(|library| library.describe = Some(Box::new(|_| Err(offline()))));
    rig.act(|player| player.seek(150.0));
    rig.release("descriptor");
    assert_eq!((rig.playback(), replaced(&rig).len()), (PlaybackState::Playing, 0));
    rig.server.edit(|library| library.describe = None);
    rig.act(|player| player.seek(150.0));
    rig.act(|player| player.stop());
    rig.release("descriptor");
    assert_eq!((rig.playback(), replaced(&rig).len()), (PlaybackState::Idle, 0));
}

#[test]
fn a_part_that_cannot_be_opened_is_not_where_the_viewer_stopped() {
    let mut rig = in_two_parts(false);
    rig.act(|player| player.play(movie_request("movie-1")));
    rig.server.edit(|library| library.describe = Some(Box::new(|_| Err(offline()))));
    rig.act(|player| player.seek(150.0));
    rig.at(0.0);
    rig.emit(waits_for_data(false));
    rig.at(2.0);
    positions(&rig);
    rig.act(|player| player.stop());
    assert_eq!(positions(&rig).last(), Some(&(Report::Stop, "movie-1".into(), Some(2_000))));
}

#[test]
fn a_second_jump_that_fails_too_is_not_where_the_viewer_stopped() {
    let mut rig = in_two_parts(false);
    rig.act(|player| player.play(movie_request("movie-1")));
    rig.server.edit(|library| library.describe = Some(Box::new(|_| Err(offline()))));
    rig.server.hold("descriptor");
    rig.act(|player| player.seek(150.0));
    rig.at(0.0);
    rig.emit(waits_for_data(false));
    rig.act(|player| player.seek(160.0));
    rig.release("descriptor");
    rig.release("descriptor");
    rig.at(2.0);
    positions(&rig);
    rig.act(|player| player.stop());
    assert_eq!(positions(&rig).last(), Some(&(Report::Stop, "movie-1".into(), Some(2_000))));
}

#[test]
fn a_seek_while_mpv_opens_another_file_waits_for_it() {
    let mut rig = in_part_two(false);
    rig.mpv.take_commands();
    rig.act(|player| player.seek(30.0));
    // Within the part that is being opened: only the last one matters.
    rig.act(|player| { player.seek(50.0); player.seek_relative(10.0); });
    assert_eq!((replaced(&rig), seeks(&rig), rig.state().position_seconds), (vec![file("movie-1", "30.000")], vec![], 60.0));
    rig.end(EndFileReason::Stop);
    rig.emit(BackendEvent::FileLoaded);
    assert_eq!(seeks(&rig), [60.0]);
    rig.at(30.0);
    rig.at(60.0);
    rig.at(61.0);
    assert_eq!((rig.state().position_seconds, seeks(&rig)), (61.0, vec![60.0]));

    // Into another part again: mpv gets one file at a time, so each end it reports is known.
    rig.mpv.take_commands();
    rig.act(|player| player.seek(150.0));
    rig.act(|player| player.seek(40.0));
    rig.act(|player| player.seek(170.0));
    rig.act(|player| player.seek(180.0));
    assert_eq!(replaced(&rig), [file("part-2", "50.000")]);
    rig.end(EndFileReason::Stop);
    rig.emit(BackendEvent::FileLoaded);
    assert_eq!(replaced(&rig), [file("part-2", "50.000"), file("part-2", "80.000")]);
    rig.end(EndFileReason::Stop);
    rig.emit(BackendEvent::FileLoaded);
    rig.at(80.0);
    assert_eq!((rig.playback(), rig.state().position_seconds, rig.state().play_session_id.as_str()), (PlaybackState::Playing, 180.0, "session-part-2"));
    assert!(seeks(&rig).is_empty());
}

#[test]
fn mpv_hears_of_the_next_part_once_it_opened_the_first() {
    // Told earlier, a busy mpv takes the next part for the one to begin with.
    let mut rig = in_two_parts(false);
    rig.play(movie_request("movie-1"));
    assert!(rig.c.mpv.is_running() && rig.mpv.appended().is_empty());
    rig.start_pictures();
    assert_eq!(rig.mpv.appended(), ["https://example.invalid/part-2"]);
}

#[test]
fn a_later_part_has_its_own_intro() {
    let mut rig = in_two_parts(false);
    rig.server.edit(|library| library.segments = vec![MediaSegment { segment_type: MediaSegmentType::Intro, start_ms: 10_000, end_ms: 20_000, ..MediaSegment::default() }]);
    rig.watch(movie_request("movie-1"));
    rig.at(99.0);
    rig.emit(BackendEvent::PlaylistPosition(1));
    rig.at(12.0);
    let state = rig.state();
    assert_eq!((state.in_intro, state.segments[0].start_ms, state.segments[0].end_ms), (true, 110_000, 120_000));
    rig.act(|player| player.skip_active_segment());
    assert_eq!(seeks(&rig), [20.0]);
}
