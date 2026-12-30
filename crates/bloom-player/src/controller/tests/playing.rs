//! What happens while a title plays: skipping, chapters, previews, the menus' small switches,
//! episode navigation, reports, and going on after the connection broke.

use std::path::Path;

use bloom_models::provider::{PlaybackReportEvent as Report, PlaybackSessionLoss};
use bloom_models::{Chapter, MediaItem, MediaSegment, MediaSegmentType, MediaSource, MediaType, PlaybackDescriptor, SubtitleAppearancePatch, SubtitleBackground, SubtitleColor, TrickplayTileInfo};
use bloom_mpv::{BackendEvent, ErrorKind};
use serde_json::{Value, json};

use super::rig::*;
use crate::api::Reachability;
use crate::controller::Lane;
use crate::state::{PlaybackState, PlayerEvent};
use crate::{PlaybackRequest, PreviewFrame};

/// 30 minutes of episode.
fn long(id: &str) -> MediaSource { MediaSource { duration_ms: 1_800_000, ..plain_source(id) } }

fn watching_long() -> Rig {
    let mut rig = Rig::new();
    rig.server.set_info("episode-1", vec![long("file-1")]);
    rig.watch(episode_request("episode-1"));
    rig
}

fn seeks(rig: &Rig) -> Vec<f64> { rig.mpv.named("seek").iter().map(|command| command[1].as_f64().unwrap()).collect() }

// --- Skipping ---

fn segment(segment_type: MediaSegmentType, start_ms: i64, end_ms: i64) -> MediaSegment {
    MediaSegment { segment_type, start_ms, end_ms, ..MediaSegment::default() }
}

#[test]
fn every_intro_is_skipped_once() {
    use MediaSegmentType::{Intro, Outro};
    let mut rig = Rig::new();
    rig.config.set_auto_skip_intro(true);
    rig.server.set_info("episode-1", vec![long("file-1")]);
    // Two back to back count as one; a third comes midway.
    rig.server.edit(|library| library.segments = vec![
        segment(Intro, 60_000, 90_000), segment(Intro, 90_000, 120_000), segment(Intro, 1_300_000, 1_330_000), segment(Outro, 1_700_000, 1_780_000),
    ]);
    rig.watch(episode_request("episode-1"));
    rig.at(61.0);
    assert_eq!(seeks(&rig), [120.0]);
    rig.at(120.0);
    assert!(!rig.state().in_intro);
    rig.at(1300.5);
    assert_eq!(seeks(&rig), [120.0, 1330.0]);
    // Going back into a skipped one leaves it playing.
    rig.at(70.0);
    assert!(rig.state().in_intro);
    assert_eq!(seeks(&rig).len(), 2);
    // Between intros there is nothing to skip, unless one is about to start.
    rig.at(500.0);
    rig.act(|player| player.skip_intro());
    assert_eq!(seeks(&rig).len(), 2);
    rig.at(1299.0);
    rig.act(|player| player.skip_intro());
    assert_eq!(seeks(&rig), [120.0, 1330.0, 1330.0]);
    // Credits are the viewer's to skip here.
    rig.at(1701.0);
    assert!(rig.state().in_outro && seeks(&rig).len() == 3);
    rig.act(|player| player.skip_active_segment());
    assert_eq!(seeks(&rig).last(), Some(&1780.0));
}

#[test]
fn an_intro_at_the_very_start_is_skipped_before_mpv_can_seek() {
    let mut rig = Rig::new();
    rig.config.set_auto_skip_intro(true);
    rig.server.edit(|library| library.segments = vec![segment(MediaSegmentType::Intro, 0, 20_000)]);
    rig.play(episode_request("episode-1"));
    assert!(seeks(&rig).is_empty());
    rig.at(0.0);
    assert_eq!(seeks(&rig), [20.0]);
}

#[test]
fn chapters_can_be_jumped_to() {
    let mut rig = Rig::new();
    let chapter = |name: &str, start_ms| Chapter { name: name.into(), start_ms, ..Chapter::default() };
    rig.server.edit(|library| library.chapters = vec![chapter("Start", 0), chapter("Middle", 40_000), chapter("End", 80_000)]);
    rig.watch(movie_request("movie-1"));
    rig.at(41.0);
    let state = rig.state();
    assert_eq!((state.chapters.len(), state.chapters[1].name.as_str(), state.chapter_index), (3, "Middle", Some(1)));
    rig.act(|player| { player.seek_to_chapter(2); player.seek_to_chapter(9); });
    assert_eq!(seeks(&rig), [80.0]);
}

#[test]
fn next_and_previous_go_through_the_chapters_on_screen() {
    let mut rig = Rig::new();
    let chapter = |start_ms| Chapter { start_ms, ..Chapter::default() };
    rig.server.edit(|library| library.chapters = vec![chapter(0), chapter(40_000), chapter(80_000)]);
    rig.watch(movie_request("movie-1"));
    rig.at(20.0);
    rig.act(|player| { player.next_chapter(); player.next_chapter(); player.next_chapter(); });
    assert_eq!(seeks(&rig), [40.0, 80.0], "there is none after the last");
    rig.at(80.0);
    rig.at(95.0);
    rig.act(|player| { player.previous_chapter(); player.previous_chapter(); });
    assert_eq!(seeks(&rig)[2..], [80.0, 40.0], "to the start of this one, then to the one before");
    assert!(rig.mpv.named("add").is_empty(), "a stream the server makes has no chapters");
}

#[test]
fn chapters_only_mpv_knows_are_left_to_it() {
    let mut rig = Rig::new();
    rig.watch(movie_request("movie-1"));
    rig.act(|player| { player.next_chapter(); player.previous_chapter(); });
    assert_eq!(rig.mpv.named("add"), [json!(["add", "chapter", "1"]), json!(["add", "chapter", "-1"])]);
}

// --- Previews ---

/// One grey pixel block per ten seconds.
fn tiles() -> bloom_models::TrickplayInfo {
    [(2, TrickplayTileInfo { width: 2, height: 2, interval: 10_000, thumbnail_count: 1, tile_width: 1, tile_height: 1, bandwidth: 0 })].into()
}

#[test]
fn the_servers_previews_are_read_when_somebody_looks() {
    let mut rig = Rig::new();
    rig.server.edit(|library| {
        library.trickplay = Ok(tiles());
        library.tile = Ok(include_bytes!("tile.png").to_vec());
        library.parts = Ok(vec![MediaItem { ..item("movie-1b", MediaType::Movie) }]);
    });
    rig.watch(movie_request("movie-1"));
    assert_eq!((rig.state().has_previews, rig.state().preview_interval_ms), (true, 10_000));
    let revision = rig.state().preview_revision;
    assert_eq!(rig.player.preview_at(0.0), None);
    rig.pump();
    assert!(rig.state().preview_revision > revision);
    let Some(PreviewFrame::Bgra { width: 2, height: 2, pixels }) = rig.player.preview_at(9.0) else { panic!("no frame") };
    assert_eq!(pixels[..4], [30, 20, 10, 255]);
    assert_eq!(rig.player.preview_at(10.0), None, "there is only one");
    // The next part has frames of its own, at its place in the title.
    rig.emit(BackendEvent::PlaylistPosition(1));
    assert_eq!(rig.server.calls("trickplay_info"), ["movie-1 file-1", "movie-1b file-1"]);
    assert_eq!((rig.player.preview_at(0.0), rig.player.preview_at(105.0)), (None, None));
    rig.pump();
    assert!(rig.player.preview_at(105.0).is_some() && rig.player.preview_at(5.0).is_none());
    rig.act(|player| player.stop());
    assert!(!rig.state().has_previews);
}

#[test]
fn the_server_is_not_asked_for_previews_when_they_are_off() {
    let mut rig = Rig::new();
    rig.config.set_server_trickplay_enabled(false);
    rig.server.edit(|library| library.trickplay = Ok(tiles()));
    rig.watch(movie_request("movie-1"));
    assert!(rig.server.calls("trickplay_info").is_empty() && !rig.state().has_previews);
}

/// A helper that "makes" every frame it is asked for by copying one picture.
#[cfg(unix)]
fn with_local_previews() -> Rig {
    let script = r#"order=$(sed -n 's/.*"order":\[\([0-9,]*\)\].*/\1/p' | tr , ' ')
for i in $order; do echo "begin $i"; cp "$0" "$1/frame-$i.jpg"; echo "ready $i"; done"#;
    let picture = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/controller/tests/frame.jpg");
    Rig::with(Setup {
        preview_helper: vec!["/bin/sh".into(), "-c".into(), script.into(), picture.into()],
        configure: Box::new(|config| config.set_local_seek_previews_enabled(true)),
        ..Setup::default()
    })
}

#[cfg(unix)]
#[test]
fn bloom_makes_previews_when_the_server_has_none() {
    let mut rig = with_local_previews();
    rig.watch(movie_request("movie-1"));
    assert_eq!((rig.state().has_previews, rig.state().preview_interval_ms), (true, 10_000));
    // Playback needs the connection first, and nothing is made that nobody looks at.
    assert!(rig.seek_previews.is_suspended());
    rig.pass(5);
    assert!(!rig.seek_previews.is_suspended() && !rig.seek_previews.is_running());
    assert_eq!(rig.player.preview_at(15.0), None);
    rig.pass(1);
    rig.wait_for("a frame", |rig| rig.player.preview_at(15.0).is_some());
    let Some(PreviewFrame::File(file)) = rig.player.preview_at(15.0) else { panic!("not a file") };
    assert!(file.exists());

    // It rests while playback buffers and works while it is paused.
    rig.emit(BackendEvent::PausedForCache(true));
    assert!(rig.seek_previews.is_suspended());
    rig.emit(BackendEvent::PausedForCache(false));
    rig.emit(BackendEvent::Paused(true));
    rig.pass(5);
    assert!(!rig.seek_previews.is_suspended());

    // The same file from another address keeps its frames.
    rig.server.edit(|library| {
        let mut again = PlaybackDescriptor { duration_ms: 100_000, playback_session_id: "session-movie-1".into(), ..PlaybackDescriptor::default() };
        again.stream.url = "https://example.invalid/again".parse().ok();
        again.stream.method = bloom_models::PlaybackMethod::DirectPlay;
        library.replan = Some(Ok(again));
    });
    rig.c.request_track_replan();
    rig.pump();
    rig.emit(BackendEvent::FileLoaded);
    assert_eq!(rig.player.preview_at(15.0), Some(PreviewFrame::File(file)));
    rig.act(|player| player.stop());
    assert!(!rig.state().has_previews && !rig.seek_previews.is_available());
}

#[cfg(unix)]
#[test]
fn the_servers_previews_come_first() {
    let mut rig = with_local_previews();
    rig.server.edit(|library| { library.trickplay = Ok(tiles()); library.tile = Ok(include_bytes!("tile.png").to_vec()); });
    rig.hold_lane(Lane::Previews);
    rig.watch(movie_request("movie-1"));
    assert!(!rig.state().has_previews && !rig.seek_previews.is_available());
    rig.run_lane(Lane::Previews);
    assert!(rig.state().has_previews && !rig.seek_previews.is_available());
    // Tiles that cannot be fetched are as good as none.
    rig.server.edit(|library| library.tile = Err(offline()));
    rig.watch(movie_request("movie-2"));
    assert!(rig.state().has_previews && rig.seek_previews.is_available());
}

// --- Small switches ---

#[test]
fn switches_go_straight_to_mpv() {
    let mut rig = Rig::new();
    rig.watch(movie_request("movie-1"));
    rig.mpv.take_commands();
    rig.act(|player| {
        player.toggle_ass_override();
        player.toggle_deband();
        player.toggle_pause();
        player.show_stats();
        player.toggle_stats();
        player.show_stats_page(2);
        player.send_key("i");
    });
    assert_eq!(rig.mpv.take_commands(), [
        json!(["cycle-values", "sub-ass-override", "no", "yes"]), json!(["cycle-values", "deband", "no", "yes"]), json!(["cycle", "pause"]),
        json!(["script-binding", "stats/display-stats"]), json!(["script-binding", "stats/display-stats-toggle"]),
        json!(["script-binding", "stats/display-page-2"]), json!(["keypress", "i"]),
    ]);
    rig.act(|player| player.set_audio_delay(-150));
    assert!(rig.mpv.was_set("audio-delay", json!(-0.15)) && rig.state().audio_delay_ms == -150);
    rig.act(|player| { player.pause(); player.resume(); });
    assert_eq!(rig.mpv.named("set"), [json!(["set", "pause", "yes"])], "it is not paused until mpv says so");
    rig.emit(BackendEvent::Paused(true));
    rig.act(|player| player.resume());
    assert_eq!(rig.mpv.named("set").len(), 2);
}

#[test]
fn volume_is_kept_for_the_next_title() {
    let mut rig = Rig::new();
    rig.act(|player| { player.set_volume(500); player.toggle_mute(); });
    assert!(rig.state().volume == 200 && rig.state().is_muted);
    rig.watch(movie_request("movie-1"));
    assert!(rig.mpv.was_set("volume", json!(200)) && rig.mpv.was_set("mute", json!(true)));
    // Turning it up is wanting to hear something.
    rig.act(|player| player.adjust_volume(-150));
    assert!(rig.state().volume == 50 && !rig.state().is_muted && rig.mpv.was_set("mute", json!(false)));
    // mpv's own keys count as well.
    rig.emit(BackendEvent::Volume(70));
    rig.emit(BackendEvent::Muted(true));
    rig.pass(1);
    assert_eq!((rig.config.playback_volume(), rig.config.playback_muted()), (70, true));
}

/// What mpv was told about the look of subtitles since the last time.
fn looks(rig: &Rig) -> Vec<(String, Value)> {
    rig.mpv.take_commands().into_iter().filter(|command| command[0] == "set_property")
        .map(|command| (command[1].as_str().unwrap().to_owned(), command[2].clone()))
        .filter(|(name, _)| name.starts_with("sub-") && name != "sub-delay").collect()
}

#[test]
fn the_look_of_subtitles_applies_at_once() {
    let mut rig = Rig::configured(|config| config.edit_subtitle_appearance(&SubtitleAppearancePatch { size_percent: Some(150), ..Default::default() }));
    let edit = |rig: &mut Rig, patch: SubtitleAppearancePatch| { rig.config.edit_subtitle_appearance(&patch); rig.pump(); };
    let size = |percent| SubtitleAppearancePatch { size_percent: Some(percent), ..Default::default() };
    edit(&mut rig, SubtitleAppearancePatch { text_color: SubtitleColor::parse("#FACC15"), ..Default::default() });
    assert!(rig.mpv.commands().is_empty());
    rig.watch(episode_request("episode-1"));
    let args = rig.mpv.args();
    assert!(rig.mpv.has_arg("--sub-color=#FACC15") && !rig.mpv.has_arg("--sub-ass-override=force"));
    // After the profile's own options.
    assert_eq!(args.iter().rfind(|arg| arg.starts_with("--sub-scale=")).unwrap(), "--sub-scale=1.50");

    // The switch for styled subtitles changes mpv only; a later change sends what changed and
    // leaves that switch alone.
    rig.act(|player| player.toggle_ass_override());
    looks(&rig);
    let one = |name: &str, value: &str| (name.to_owned(), json!(value));
    edit(&mut rig, size(120));
    assert_eq!(looks(&rig), [one("sub-scale", "1.20")]);
    rig.act(|player| player.adjust_subtitle_size(1));
    assert_eq!((rig.state().subtitle_size_percent, looks(&rig)), (125, vec![one("sub-scale", "1.25")]));
    let step = |rig: &mut Rig, argument: &str| rig.emit(BackendEvent::ScriptMessage { name: "bloom-subtitle-size".into(), args: vec![argument.into()] });
    step(&mut rig, "-");
    assert_eq!((rig.state().subtitle_size_percent, looks(&rig)), (120, vec![one("sub-scale", "1.20")]));
    // Past the largest nothing changes, but there is an answer.
    edit(&mut rig, size(200));
    rig.mpv.take_commands();
    step(&mut rig, "+");
    assert_eq!(rig.mpv.take_commands(), [json!(["show-text", "Subtitle size 200% (largest)", 1500])]);

    edit(&mut rig, size(120));
    looks(&rig);
    edit(&mut rig, SubtitleAppearancePatch { background: Some(SubtitleBackground::Box), ..Default::default() });
    let mut boxed = looks(&rig);
    boxed.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(boxed, [one("sub-border-color", "#BF000000"), one("sub-border-size", "4"), one("sub-border-style", "opaque-box")]);
    // Back to what the profile or mpv has.
    rig.act(|player| player.reset_subtitle_size());
    rig.config.reset_subtitle_appearance();
    rig.pump();
    let restored = looks(&rig);
    for property in [one("sub-scale", "1"), one("sub-border-style", "outline-and-shadow"), one("sub-color", "#FFFFFFFF")] {
        assert!(restored.contains(&property), "{property:?} in {restored:?}");
    }
    assert_eq!(rig.state().subtitle_size_percent, 100);
}

// --- Previous and Next ---

#[test]
fn next_goes_on_into_the_next_season() {
    let mut rig = Rig::new();
    rig.server.set_info("s1e2", vec![source("one", vec![video(), audio(1, "eng"), audio(3, "jpn")])]);
    rig.server.edit(|library| {
        library.seasons = Ok(vec![season("specials", 0), season("season-1", 1), season("season-2", 2)]);
        library.episodes.insert("season-1".into(), vec![episode("s1e1", "season-1", 1, 1), episode("s1e2", "season-1", 1, 2)]);
        library.episodes.insert("season-2".into(), vec![episode("s2e1", "season-2", 2, 1), episode("s2e2", "season-2", 2, 2)]);
    });
    rig.server.hold("episodes");
    rig.watch(episode_request("s1e2"));
    let ids = |rig: &Rig| { let state = rig.state(); [state.previous_episode, state.next_episode].map(|episode| episode.map(|episode| episode.item_id().to_owned())) };
    assert!(rig.state().has_episode_navigation && !rig.state().can_skip_next);
    assert_eq!(ids(&rig), [None, None]);
    rig.release("episodes");
    assert_eq!(ids(&rig), [Some("s1e1".into()), None]);
    rig.release("episodes");
    assert_eq!(ids(&rig), [Some("s1e1".into()), Some("s2e1".into())]);
    assert!(rig.state().can_skip_next);
    assert_eq!(rig.server.calls("episodes"), ["season-1", "season-2"]);
    rig.server.stop_holding("episodes");

    rig.server.set_info("s2e1", vec![source("two", vec![video(), audio(1, "eng"), audio(3, "jpn")])]);
    rig.act(|player| player.set_audio_track(Some(3)));
    rig.act(|player| player.skip_to_next_episode());
    let state = rig.state();
    assert_eq!((state.media.item_id.as_str(), state.series_id.as_str(), state.season_id.as_str()), ("s2e1", "series-1", "season-2"));
    assert_eq!((state.overlay.title.as_str(), state.overlay.subtitle.as_str(), state.audio_track), ("Show", "S2 E1 - Episode s2e1", Some(3)));
    // A movie has no neighbours.
    let asked = rig.server.calls("episodes").len();
    rig.watch(movie_request("movie-1"));
    assert!(!rig.state().has_episode_navigation && !rig.state().can_skip_next);
    assert_eq!(rig.server.calls("episodes").len(), asked);
}

#[test]
fn up_next_offers_what_was_looked_up_for_this_episode() {
    // A special between two seasons is the server's choice and stays.
    let mut rig = watching_long();
    rig.server.edit(|library| library.next = Ok(Some(episode("special-1", "season-0", 0, 1))));
    rig.at(1750.0);
    assert_eq!(rig.server.calls("next_episode"), ["series-1 episode-1"]);
    rig.server.edit(|library| library.next = Ok(Some(episode("s2e1", "season-2", 2, 1))));
    rig.end(bloom_mpv::EndFileReason::Eof);
    let next = rig.events().into_iter().find_map(|event| match event { PlayerEvent::UpNext { next, series_id, .. } => Some((next.unwrap().item_id().to_owned(), series_id)), _ => None });
    assert_eq!(next, Some(("special-1".into(), "series-1".into())));
}

// --- Reports, and losing the connection ---

#[test]
fn a_paused_title_reports_once_a_minute() {
    let mut rig = watching_long();
    rig.emit(BackendEvent::Paused(true));
    assert!(rig.server.reports(Report::Pause)[0].is_paused);
    rig.server.take_reports();
    rig.pass(50);
    assert!(rig.server.take_reports().is_empty());
    rig.pass(10);
    let reports = rig.server.take_reports();
    assert!(reports.len() == 1 && reports[0].event == Report::Progress && reports[0].is_paused);
    rig.emit(BackendEvent::Paused(false));
    rig.server.take_reports();
    rig.pass(20);
    assert_eq!(rig.server.take_reports().len(), 2);
}

#[test]
fn a_slow_server_gets_the_latest_position() {
    let mut rig = watching_long();
    rig.server.take_reports();
    rig.server.hold("report");
    for position in [10.0, 20.0, 30.0] { rig.at(position); rig.pass(10); }
    assert_eq!(rig.server.reports(Report::Progress).len(), 1);
    rig.server.stop_holding("report");
    rig.release("report");
    let positions: Vec<_> = rig.server.take_reports().iter().map(|report| report.position_ms).collect();
    assert_eq!(positions, [Some(10_000), Some(30_000)]);
}

fn drop_connection(rig: &mut Rig) { rig.emit(BackendEvent::Error { kind: ErrorKind::RecoverableStreamEnd, message: "[error][ffmpeg] http: Stream ends prematurely".into() }); }

#[test]
fn a_lost_session_starts_again_and_an_ended_one_does_not() {
    let mut rig = watching_long();
    rig.at(30.0);
    let descriptors = rig.server.descriptors().len();
    rig.server.edit(|library| library.loss = PlaybackSessionLoss::Expired);
    rig.pass(10);
    assert_eq!(rig.server.descriptors().len(), descriptors + 1);
    assert_eq!((rig.playback(), rig.server.last_descriptor().selection.start_position_ms), (PlaybackState::Loading, 30_000));
    let messages = |rig: &Rig| rig.events().into_iter().filter_map(|event| match event { PlayerEvent::Error { message, .. } => Some(message), _ => None }).collect::<Vec<_>>();
    assert!(!messages(&rig).is_empty());

    rig.start_pictures();
    rig.server.edit(|library| library.loss = PlaybackSessionLoss::Ended);
    rig.pass(10);
    assert_eq!((rig.playback(), rig.state().error.as_str(), rig.state().is_recovering), (PlaybackState::Error, "The server ended this playback.", false));
    assert_eq!(messages(&rig), ["The server ended this playback."]);
}

#[test]
fn news_of_an_earlier_session_is_no_news() {
    let mut rig = watching_long();
    rig.server.hold("report");
    rig.pass(10);
    rig.server.edit(|library| library.loss = PlaybackSessionLoss::Ended);
    rig.server.set_info("movie-1", vec![plain_source("other")]);
    rig.watch(movie_request("movie-1"));
    rig.server.stop_holding("report");
    rig.release("report");
    assert_eq!(rig.playback(), PlaybackState::Playing);
}

#[test]
fn a_broken_stream_goes_on_when_the_server_answers() {
    let mut rig = watching_long();
    rig.act(|player| { player.set_audio_track(Some(2)); player.set_subtitle_track(None); });
    rig.at(5.75);
    rig.server.edit(|library| library.reachability = Reachability::Unreachable);
    drop_connection(&mut rig);
    let state = rig.state();
    assert!(state.playback == PlaybackState::Error && state.is_active && state.is_recovering);
    assert_eq!((state.recovery_attempts, state.error.as_str()), (1, "Connection lost. Attempting to reconnect..."));
    rig.pass(5);
    assert_eq!(rig.state().recovery_attempts, 2);
    rig.server.edit(|library| library.reachability = Reachability::Reachable);
    let infos = rig.server.calls("playback_info").len();
    rig.pass(5);
    // The files are looked up again: the old address may be gone.
    assert_eq!(rig.server.calls("playback_info").len(), infos + 1);
    let request = rig.server.last_descriptor();
    assert_eq!((request.source.id.as_str(), request.selection.start_position_ms), ("file-1", 5750));
    assert_eq!((request.selection.audio_track, request.selection.subtitle_track), (Some(2), None));
    assert!(!rig.state().is_recovering);
}

#[test]
fn a_retry_looks_the_files_up_again() {
    let mut rig = Rig::new();
    rig.config.set_auto_recover_playback(false);
    rig.server.set_info("episode-1", vec![long("old")]);
    rig.watch(episode_request("episode-1"));
    rig.at(120.0);
    drop_connection(&mut rig);
    assert!(rig.playback() == PlaybackState::Error && !rig.state().is_active);
    assert!(matches!(rig.events().last(), Some(PlayerEvent::Error { can_retry: true, .. })));
    rig.server.set_info("episode-1", vec![long("fresh")]);
    rig.act(|player| player.retry());
    let request = rig.server.last_descriptor();
    assert_eq!((request.source.id.as_str(), request.selection.start_position_ms), ("fresh", 120_000));
    assert_eq!(rig.playback(), PlaybackState::Loading);
}

#[test]
fn a_stream_error_after_mpv_went_away_is_still_one() {
    // The process ends first and says why afterwards.
    let mut rig = watching_long();
    rig.server.hold("ping");
    rig.at(5.75);
    rig.mpv.finish();
    rig.queue(BackendEvent::Error { kind: ErrorKind::RecoverableStreamEnd, message: String::new() });
    rig.pump();
    assert!(rig.playback() == PlaybackState::Error && rig.state().is_recovering && rig.state().is_active);
    // Without a reason it was the viewer.
    let mut rig = watching_long();
    rig.finish_mpv();
    assert!(rig.playback() == PlaybackState::Idle && !rig.state().is_active);
}

#[test]
fn an_expired_login_ends_the_wait() {
    let mut rig = watching_long();
    rig.server.edit(|library| library.reachability = Reachability::SessionExpired);
    drop_connection(&mut rig);
    let state = rig.state();
    assert_eq!((state.playback, state.is_recovering, state.error.as_str()), (PlaybackState::Error, false, "Session expired. Please log in again."));
    rig.act(|player| player.clear_error());
    assert_eq!((rig.playback(), rig.state().error.as_str()), (PlaybackState::Idle, ""));
}

#[test]
fn leaving_ends_the_wait_for_the_server() {
    let mut rig = watching_long();
    rig.server.edit(|library| library.reachability = Reachability::Unreachable);
    drop_connection(&mut rig);
    rig.act(|player| player.clear_error());
    let pings = rig.server.calls("ping").len();
    rig.pass(30);
    assert_eq!((rig.server.calls("ping").len(), rig.playback()), (pings, PlaybackState::Idle));
    // So does playing something else.
    rig.watch(PlaybackRequest { start_ms: 0, ..episode_request("episode-1") });
    drop_connection(&mut rig);
    rig.watch(movie_request("movie-1"));
    let pings = rig.server.calls("ping").len();
    rig.pass(30);
    assert_eq!((rig.server.calls("ping").len(), rig.state().media.item_id.as_str()), (pings, "movie-1"));
}
