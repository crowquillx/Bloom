//! From a request to mpv's first picture.

use bloom_config::config::{MpvProfile, StartupBufferingMode, VersionPreference};
use bloom_models::MediaSource;
use bloom_mpv::{BackendEvent, EndFileReason, PlayerBackend};
use bloom_policy::sleep_timer::PlaybackStart;
use serde_json::json;

use super::rig::*;
use crate::controller::events::{BUFFERING_TIMED_OUT, LOADING_TIMED_OUT};
use crate::state::{Overlay, PlaybackState, PlayerEvent};
use crate::PlaybackRequest;

fn picture(id: &str, width: i32, height: i32, codec: &str) -> MediaSource {
    let mut source = plain_source(id);
    let stream = &mut source.media_streams[0];
    (stream.width, stream.height, stream.codec) = (width, height, codec.into());
    source.path = format!("/library/{id}/film.mkv");
    source.bit_rate = i64::from(width) * 4000;
    source
}

fn two_versions() -> Vec<MediaSource> { vec![picture("source-1080p", 1920, 1080, "h264"), picture("source-4k", 3840, 2160, "hevc")] }

fn errors(rig: &Rig) -> Vec<(String, bool)> {
    let failed = |event| if let PlayerEvent::Error { message, can_retry } = event { Some((message, can_retry)) } else { None };
    rig.events().into_iter().filter_map(failed).collect()
}

#[test]
fn a_title_starts_where_it_was_left() {
    let mut rig = Rig::new();
    let overlay = Overlay { title: "Heat".into(), subtitle: "1995".into(), ..Overlay::default() };
    rig.play(PlaybackRequest { start_ms: 30_000, overlay: overlay.clone(), ..movie_request("movie-1") });
    assert_eq!(rig.server.last_descriptor().selection.start_position_ms, 30_000);
    let state = rig.state();
    assert_eq!((state.playback, state.is_startup_buffering, state.duration_seconds), (PlaybackState::Loading, true, 100.0));
    assert_eq!((*state.overlay).clone(), overlay);
    assert!(rig.mpv.named("seek").is_empty(), "mpv has no file yet");
    rig.at(0.0);
    assert_eq!(rig.mpv.named("seek"), [json!(["seek", 30.0, "absolute"])]);
    // Pictures move on: it plays.
    rig.at(30.0);
    assert_eq!(rig.playback(), PlaybackState::Playing);
    assert_eq!(rig.state().position_seconds, 30.0);
    assert!(!rig.state().is_startup_buffering);
}

#[test]
fn a_version_is_chosen_or_asked_for() {
    for (preference, expected) in [(VersionPreference::HighestQuality, Some("source-4k")), (VersionPreference::Smallest, Some("source-1080p")), (VersionPreference::Ask, None)] {
        let mut rig = Rig::new();
        rig.config.set_version_preference(preference);
        rig.server.set_info("episode-1", two_versions());
        rig.play(PlaybackRequest { allow_version_prompt: true, overlay: Overlay { title: "Show".into(), ..Overlay::default() }, ..episode_request("episode-1") });
        let asked: Vec<_> = rig.events().into_iter().filter_map(|event| match event {
            PlayerEvent::ChooseVersion { request_id, title, options } => Some((request_id, title, options)),
            _ => None,
        }).collect();
        if let Some(expected) = expected {
            assert!(asked.is_empty());
            assert_eq!(rig.server.last_descriptor().source.id, expected);
            continue;
        }
        let [(id, title, options)] = &asked[..] else { panic!("{asked:?}") };
        assert_eq!((title.as_str(), options.iter().map(|option| option.id.as_str()).collect::<Vec<_>>()), ("Show", vec!["source-1080p", "source-4k"]));
        assert!(rig.server.descriptors().is_empty());
        let id = *id;
        rig.act(|player| player.confirm_version(id, "source-1080p"));
        assert_eq!(rig.server.last_descriptor().source.id, "source-1080p");
        assert_eq!(rig.playback(), PlaybackState::Loading);
        // Autoplay never asks.
        rig.play(episode_request("episode-1"));
        assert!(!rig.events().iter().any(|event| matches!(event, PlayerEvent::ChooseVersion { .. })));
    }
}

#[test]
fn the_next_episode_plays_the_same_kind_of_version() {
    let mut rig = Rig::new();
    let named = |id: &str, folder: &str, height| MediaSource { path: format!("/library/show/{folder}/{id}.mkv"), ..picture(id, height * 16 / 9, height, "h264") };
    rig.server.set_info("episode-1", vec![named("one-hd", "1080p", 1080), named("one-uhd", "4k", 2160)]);
    rig.server.set_info("episode-2", vec![named("two-hd", "1080p", 1080), named("two-uhd", "4k", 2160)]);
    rig.watch(PlaybackRequest { media_source_id: "one-hd".into(), ..episode_request("episode-1") });
    rig.act(|player| player.play_next_episode(episode("episode-2", "season-1", 1, 2), "series-1", true));
    assert_eq!(rig.server.last_descriptor().source.id, "two-hd");
}

#[test]
fn another_version_starts_at_the_same_place() {
    let mut rig = Rig::new();
    rig.server.set_info("movie-1", two_versions());
    rig.watch(PlaybackRequest { library_id: "library-1".into(), start: PlaybackStart::New, ..movie_request("movie-1") });
    rig.at(42.5);
    let versions = rig.state().versions;
    assert_eq!(versions.iter().map(|version| (version.id.as_str(), version.selected)).collect::<Vec<_>>(), [("source-1080p", false), ("source-4k", true)]);
    // The playing one, and one that does not exist.
    rig.act(|player| { player.switch_version("source-4k"); player.switch_version("unknown"); });
    assert_eq!(rig.server.descriptors().len(), 1);
    rig.act(|player| player.switch_version("source-1080p"));
    let asked = rig.server.last_descriptor();
    assert_eq!((asked.item_id.as_str(), asked.source.id.as_str(), asked.selection.start_position_ms), ("movie-1", "source-1080p", 42_500));
    assert!(rig.state().is_movie);

    // Still loading a title that resumes: where it was going.
    rig.play(PlaybackRequest { start_ms: 60_000, ..movie_request("movie-1") });
    rig.act(|player| player.switch_version("source-1080p"));
    assert_eq!(rig.server.last_descriptor().selection.start_position_ms, 60_000);
    rig.at(0.0);
    rig.act(|player| player.switch_version("source-4k"));
    assert_eq!(rig.server.last_descriptor().source.id, "source-4k");
}

#[test]
fn a_title_in_parts_plays_through() {
    let mut rig = Rig::new();
    rig.server.edit(|library| library.parts = Ok(vec![item("part-2", bloom_models::MediaType::Video)]));
    rig.server.set_info("movie-1", vec![MediaSource { path: "/hd/one.mkv".into(), ..plain_source("hd") }, MediaSource { path: "/uhd/one.mkv".into(), ..plain_source("uhd") }]);
    rig.server.set_info("part-2", vec![MediaSource { path: "/hd/two.mkv".into(), ..plain_source("hd-2") }, MediaSource { path: "/uhd/two.mkv".into(), ..plain_source("uhd-2") }]);
    rig.watch(movie_request("movie-1"));
    assert_eq!(rig.mpv.appended(), ["https://example.invalid/part-2"]);
    assert!(rig.state().versions.is_empty(), "another version would lose the place");
    assert_eq!(rig.state().duration_seconds, 200.0);

    // The first part's end is not the title's.
    rig.at(99.5);
    rig.end(EndFileReason::Eof);
    assert_eq!(rig.playback(), PlaybackState::Playing);
    rig.server.take_reports();
    rig.emit(BackendEvent::PlaylistPosition(1));
    rig.at(10.0);
    assert_eq!((rig.state().position_seconds, rig.state().play_session_id.as_str()), (110.0, "session-part-2"));
    use bloom_models::provider::PlaybackReportEvent as Report;
    let reports = rig.server.take_reports();
    assert_eq!(reports.iter().map(|report| (report.event, report.media.item_id.as_str(), report.position_ms)).collect::<Vec<_>>(),
        [(Report::Stop, "movie-1", Some(100_000)), (Report::Start, "part-2", None)]);
    // The same position again changes nothing.
    rig.emit(BackendEvent::PlaylistPosition(1));
    assert!(rig.server.take_reports().is_empty());
    rig.mpv.take_commands();
    rig.act(|player| player.seek(150.0));
    assert_eq!(rig.mpv.named("seek"), [json!(["seek", 50.0, "absolute"])]);

    // Stopping reports the part.
    rig.act(|player| player.stop());
    let stop = rig.server.reports(Report::Stop);
    assert_eq!((stop[0].media.item_id.as_str(), stop[0].position_ms, stop[0].playback_session_id.as_str()), ("part-2", Some(10_000), "session-part-2"));
}

#[test]
fn a_later_part_opens_its_session_only_shortly_before() {
    let mut rig = Rig::new();
    rig.server.edit(|library| { library.sessions_expire = true; library.parts = Ok(vec![item("part-2", bloom_models::MediaType::Video)]); });
    rig.watch(movie_request("movie-1"));
    rig.at(10.0);
    assert_eq!(rig.server.descriptors().len(), 1);
    assert!(rig.mpv.appended().is_empty());
    rig.at(80.0);
    assert_eq!(rig.server.last_descriptor().item_id, "part-2");
    assert_eq!(rig.mpv.appended(), ["https://example.invalid/part-2"]);
    rig.at(81.0);
    assert_eq!((rig.server.descriptors().len(), rig.mpv.appended().len()), (2, 1));
}

#[test]
fn a_server_without_the_later_part_for_now_is_asked_again() {
    let mut rig = Rig::new();
    rig.server.edit(|library| {
        library.sessions_expire = true;
        library.parts = Ok(vec![item("part-2", bloom_models::MediaType::Video)]);
        library.describe = Some(Box::new(|request| if request.item_id == "part-2" { Err(offline()) } else { Ok(describe(request)) }));
    });
    rig.watch(movie_request("movie-1"));
    rig.at(85.0);
    rig.at(85.2);
    assert_eq!(rig.server.descriptors().len(), 2, "not with every position");
    rig.server.edit(|library| library.describe = None);
    rig.pass(3);
    rig.at(88.0);
    assert_eq!(rig.mpv.appended(), ["https://example.invalid/part-2"]);
}

#[test]
fn missing_parts_do_not_stop_the_first() {
    for failure in ["parts", "info"] {
        let mut rig = Rig::new();
        rig.server.edit(|library| if failure == "parts" {
            library.parts = Err(offline());
        } else {
            library.parts = Ok(vec![item("part-2", bloom_models::MediaType::Video)]);
            library.infos.insert("part-2".into(), Err(offline()));
        });
        rig.play(movie_request("movie-1"));
        assert_eq!((rig.mpv.url().as_str(), rig.mpv.appended().len()), ("https://example.invalid/movie-1", 0), "{failure}");
    }
}

#[test]
fn a_title_the_server_does_not_give_shows_why() {
    let mut rig = Rig::new();
    rig.server.edit(|library| library.infos.insert("movie-1".into(), Err(offline())));
    rig.play(movie_request("movie-1"));
    assert_eq!((rig.playback(), rig.state().error.as_str(), rig.mpv.starts()), (PlaybackState::Error, "offline", 0));
    assert_eq!(errors(&rig), [("offline".to_owned(), true)]);
    // Trying again works once the server does.
    rig.server.edit(|library| library.infos.clear());
    rig.act(|player| player.retry());
    assert_eq!((rig.playback(), rig.state().error.as_str()), (PlaybackState::Loading, ""));

    // No file, and a stream without an address.
    rig.server.set_info("movie-2", vec![]);
    rig.server.edit(|library| library.describe = Some(Box::new(|_| Ok(Default::default()))));
    rig.start_pictures();
    rig.play(movie_request("movie-2"));
    assert_eq!(errors(&rig), [("No playable media sources found.".to_owned(), false)]);
    rig.play(movie_request("movie-3"));
    assert_eq!(errors(&rig), [("Unable to resolve playback stream.".to_owned(), false)]);
    assert_eq!((rig.playback(), rig.state().media.item_id.as_str()), (PlaybackState::Playing, "movie-1"), "what plays goes on");
}

#[test]
fn only_the_latest_request_counts() {
    let mut rig = Rig::new();
    rig.server.hold("playback_info");
    rig.play(movie_request("movie-1"));
    rig.play(movie_request("movie-2"));
    rig.release("playback_info");
    assert_eq!(rig.mpv.starts(), 0);
    rig.release("playback_info");
    assert_eq!((rig.mpv.starts(), rig.mpv.url().as_str()), (1, "https://example.invalid/movie-2"));
    // A request for a server that is no longer the active one is dropped.
    rig.play(movie_request("movie-3"));
    rig.server.edit(|library| library.connection = "connection-2".into());
    rig.release("playback_info");
    assert_eq!(rig.mpv.starts(), 1);
}

fn with_profiles() -> Rig {
    let rig = Rig::new();
    for (name, arg) in [("Library", "--test-library=yes"), ("Default", "--test-default=yes"), ("Series", "--test-series=yes")] {
        rig.config.set_mpv_profile(&MpvProfile { extra_args: vec![arg.into()], ..MpvProfile::new(name) });
    }
    rig.config.set_default_mpv_profile("Default");
    rig.config.set_library_mpv_profile("library-1", Some("Library"));
    rig
}

#[test]
fn the_librarys_profile_is_waited_for() {
    let without_library = || PlaybackRequest { library_id: String::new(), ..episode_request("episode-1") };
    let mut rig = with_profiles();
    rig.server.hold("library_of");
    rig.play(without_library());
    assert_eq!((rig.server.calls("library_of"), rig.mpv.starts()), (vec!["series-1".to_owned()], 0));
    rig.release("library_of");
    assert!(rig.mpv.has_arg("--test-library=yes") && !rig.mpv.has_arg("--test-default=yes"));
    // Known from now on.
    rig.play(without_library());
    assert_eq!((rig.server.calls("library_of").len(), rig.mpv.starts()), (1, 2));
    // The series' own profile comes first.
    rig.config.set_series_mpv_profile("series-1", Some("Series"));
    rig.play(without_library());
    assert!(rig.mpv.has_arg("--test-series=yes") && !rig.mpv.has_arg("--test-library=yes"));

    // Without an answer it plays with the default.
    let mut rig = with_profiles();
    rig.server.edit(|library| library.library = Err(offline()));
    rig.play(without_library());
    assert!(rig.mpv.has_arg("--test-default=yes") && !rig.mpv.has_arg("--test-library=yes"));
    let mut rig = with_profiles();
    rig.server.hold("library_of");
    rig.play(without_library());
    rig.pass(7);
    assert_eq!(rig.mpv.starts(), 0);
    rig.pass(1);
    assert!(rig.mpv.has_arg("--test-default=yes"));
}

#[test]
fn a_slow_mount_reads_ahead_first() {
    let mut rig = Rig::new();
    rig.config.set_library_startup_buffering_mode("library-1", Some(StartupBufferingMode::RemoteMount));
    rig.play(episode_request("episode-1"));
    for arg in ["--pause=yes", "--cache-pause-initial=yes", "--cache-pause-wait=60", "--cache-secs=120", "--demuxer-readahead-secs=60",
        "--demuxer-max-bytes=2048M", "--demuxer-max-back-bytes=512M", "--stream-buffer-size=4MiB"] {
        assert!(rig.mpv.has_arg(arg), "{arg}");
    }
    let resumed = json!(["set_property", "pause", false]);
    rig.at(0.0);
    assert_eq!(rig.playback(), PlaybackState::Buffering);
    rig.emit(BackendEvent::CacheEnd(59.0));
    assert!(rig.state().is_startup_buffering && !rig.mpv.was_told(&resumed));
    rig.emit(BackendEvent::CacheEnd(60.0));
    assert_eq!((rig.playback(), rig.state().is_startup_buffering), (PlaybackState::Playing, false));
    assert!(rig.mpv.was_told(&resumed));

    // mpv had enough before there was a position.
    rig.act(|player| player.stop());
    rig.mpv.take_commands();
    rig.play(episode_request("episode-1"));
    rig.emit(BackendEvent::PausedForCache(false));
    assert!(rig.mpv.was_told(&resumed));
    assert_eq!(rig.playback(), PlaybackState::Loading);

    // It gets five minutes, and then plays with what there is.
    rig.act(|player| player.stop());
    rig.play(episode_request("episode-1"));
    rig.at(0.0);
    rig.pass(299);
    assert_eq!(rig.playback(), PlaybackState::Buffering);
    rig.pass(1);
    assert_eq!(rig.playback(), PlaybackState::Playing);
}

#[test]
fn loading_and_buffering_give_up_in_the_end() {
    let mut rig = Rig::new();
    rig.config.set_auto_recover_playback(false);
    rig.play(movie_request("movie-1"));
    rig.pass(30);
    assert_eq!((rig.playback(), rig.state().error.as_str(), rig.mpv.stops()), (PlaybackState::Error, LOADING_TIMED_OUT, 1));
    rig.act(|player| player.retry());
    rig.at(0.0);
    rig.pass(59);
    assert_eq!(rig.playback(), PlaybackState::Buffering);
    // As long as mpv answers it is not stuck.
    rig.at(0.1);
    assert_eq!(rig.state().buffering_percent, 99);
    rig.pass(59);
    assert_eq!(rig.playback(), PlaybackState::Buffering);
    rig.pass(1);
    assert_eq!((rig.playback(), rig.state().error.as_str()), (PlaybackState::Error, BUFFERING_TIMED_OUT));
}

#[test]
fn an_embedded_player_that_cannot_draw_is_replaced_once() {
    let mut rig = Rig::with(Setup { mpv: FakeMpv::new(bloom_mpv::LINUX_LIBMPV).slow(), ..Setup::default() });
    let cannot_draw = || BackendEvent::Error { kind: bloom_mpv::ErrorKind::RenderUnavailable, message: "test".into() };
    rig.play(movie_request("movie-1"));
    rig.emit(cannot_draw());
    rig.emit(cannot_draw());
    assert_eq!((rig.mpv.stops(), rig.spare.starts(), rig.playback()), (1, 0, PlaybackState::Loading));
    rig.finish_mpv();
    assert_eq!((rig.c.backend.name(), rig.playback()), ("spare", PlaybackState::Loading));
    assert_eq!(rig.spare.url(), "https://example.invalid/movie-1");
    rig.spare.events().emit(BackendEvent::Position(0.0));
    rig.pump();
    assert_eq!(rig.playback(), PlaybackState::Buffering);
}

#[test]
fn an_unreadable_file_fails_at_once() {
    let mut rig = Rig::new();
    rig.config.set_auto_recover_playback(false);
    let broken = |detail: &str| BackendEvent::PlaybackEnded { reason: EndFileReason::Error, detail: detail.into() };
    rig.play(movie_request("movie-1"));
    rig.emit(broken("loading failed"));
    assert_eq!((rig.playback(), rig.mpv.stops()), (PlaybackState::Error, 1));
    assert!(rig.state().error.contains("loading failed"));
    assert_eq!(errors(&rig).len(), 1);
    // Near the end of an episode it is still no natural end, and nothing follows.
    rig.watch(episode_request("episode-1"));
    rig.server.edit(|library| library.calls.clear());
    rig.server.hold("next_episode");
    rig.at(95.0);
    rig.emit(broken("unrecognized file format"));
    assert_eq!((rig.playback(), rig.state().awaiting_next_episode), (PlaybackState::Error, false));
    assert_eq!(rig.server.calls("next_episode").len(), 1, "only the lookup from before");
    // Not even between two parts.
    rig.server.edit(|library| library.parts = Ok(vec![item("part-2", bloom_models::MediaType::Video)]));
    rig.watch(movie_request("movie-1"));
    rig.emit(broken("https://example.invalid/movie-1?api_key=secret failed"));
    assert_eq!(rig.playback(), PlaybackState::Error);
    assert!(!rig.state().error.contains("secret"), "{}", rig.state().error);
}

#[test]
fn credentials_go_to_mpv_and_nowhere_else() {
    let mut rig = Rig::new();
    rig.server.edit(|library| library.describe = Some(Box::new(|request| {
        let mut descriptor = describe(request);
        descriptor.stream.headers.insert("Authorization", "Bearer secret");
        descriptor.stream.url = "https://example.invalid/movie?api_key=secret".parse().ok();
        Ok(descriptor)
    })));
    rig.watch(movie_request("movie-1"));
    assert!(rig.mpv.has_arg("--http-header-fields-append=Authorization: Bearer secret"));
    let launch = rig.mpv.edit(|log| log.starts[0].clone());
    for text in [format!("{:?}", rig.state()), format!("{launch:?}"), format!("{:?}", rig.events())] { assert!(!text.contains("secret"), "{text}"); }
}
