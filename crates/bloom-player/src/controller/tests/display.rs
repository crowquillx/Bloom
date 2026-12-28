//! The display's HDR and refresh rate around a title.
#![cfg(unix)]

use bloom_config::config::{DolbyVisionFallback, HdrOutputMode};
use bloom_config::Config;
use bloom_models::MediaSource;
use bloom_mpv::{BackendEvent, EndFileReason};

use super::rig::*;
use crate::controller::Lane;
use crate::state::PlaybackState;
use crate::PlaybackRequest;

/// An HDR film at 23.976 fps.
fn hdr_source(id: &str) -> MediaSource {
    let mut source = plain_source(id);
    let picture = &mut source.media_streams[0];
    picture.codec = "hevc".into();
    picture.video_range = "HDR".into();
    picture.video_range_type = "HDR10".into();
    picture.real_frame_rate = 23.976;
    source
}

/// A display that writes down what it is told. `hdr` and `rate` run after the note.
fn with_display(hdr: &str, rate: &str) -> Rig {
    let mut rig = Rig::new();
    let log = rig.directory.path().join("display.txt");
    let command = |note: &str, then: &str| format!("/bin/sh -c \"echo {note} >> {}; {then}\"", log.display());
    let config: &Config = &rig.config;
    config.set_hdr_enabled(true);
    config.set_hdr_output_mode(HdrOutputMode::MatchContent);
    config.set_framerate_matching_enabled(true);
    config.set_framerate_match_delay(0);
    config.set_linux_hdr_command(&command("hdr {STATE}", hdr));
    config.set_linux_refresh_rate_command(&command("rate {RATE}", rate));
    rig.pump();
    for item in ["movie-1", "episode-1", "episode-2"] { rig.server.set_info(item, vec![hdr_source("file-1")]); }
    rig.server.edit(|library| library.next = Ok(Some(episode("episode-2", "season-1", 1, 2))));
    rig
}

impl Rig {
    /// What the display was told since the last look.
    fn told(&self) -> Vec<String> {
        let path = self.directory.path().join("display.txt");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let _ = std::fs::remove_file(path);
        text.lines().map(str::to_owned).collect()
    }
}

const BACK: [&str; 2] = ["hdr off", "rate 60"];

#[test]
fn hdr_goes_on_before_the_rate_and_off_before_it() {
    let mut rig = with_display("true", "true");
    rig.play(movie_request("movie-1"));
    assert_eq!(rig.told(), ["hdr on", "rate 23.976"]);
    assert_eq!(rig.mpv.starts(), 1);
    assert!(rig.display.needs_hdr_restore() && rig.display.needs_refresh_restore());
    rig.start_pictures();
    rig.at(20.0);
    rig.act(|player| player.stop());
    // The display gets a moment between leaving HDR and the next mode.
    assert_eq!(rig.told(), ["hdr off"]);
    rig.pass_ms(300);
    assert_eq!(rig.told(), ["rate 60"]);
    assert!(!rig.display.needs_hdr_restore() && !rig.display.needs_refresh_restore());
}

#[test]
fn playback_waits_for_the_display_but_the_player_does_not() {
    let mut rig = with_display("true", "true");
    rig.hold_lane(Lane::Display);
    rig.play(movie_request("movie-1"));
    assert_eq!((rig.playback(), rig.mpv.starts()), (PlaybackState::Loading, 0));
    rig.run_lane(Lane::Display);
    assert_eq!(rig.mpv.starts(), 1);

    // Stopped before the display was ready: nothing starts, and it still goes back.
    rig.act(|player| player.stop());
    rig.pass_ms(300);
    rig.told();
    rig.hold_lane(Lane::Display);
    rig.play(movie_request("movie-1"));
    rig.act(|player| player.stop());
    rig.run_lane(Lane::Display);
    assert_eq!((rig.playback(), rig.mpv.starts()), (PlaybackState::Idle, 1));
    rig.pass(1);
    assert!(!rig.told().iter().any(|line| line.starts_with("hdr")), "HDR never came on");
}

#[test]
fn a_display_that_fails_does_not_stop_playback() {
    let mut rig = with_display("exit 1", "exit 1");
    rig.play(movie_request("movie-1"));
    assert_eq!(rig.mpv.starts(), 1);
}

#[test]
fn a_changed_rate_gets_time_to_settle() {
    let mut rig = with_display("true", "true");
    rig.config.set_framerate_match_delay(2);
    rig.play(movie_request("movie-1"));
    assert_eq!(rig.mpv.starts(), 0);
    rig.pass(2);
    assert_eq!(rig.mpv.starts(), 1);
}

#[test]
fn hdr_that_is_shown_as_sdr_leaves_the_display_alone() {
    let mut rig = with_display("true", "true");
    rig.config.set_framerate_matching_enabled(false);
    rig.config.set_hdr_output_mode(HdrOutputMode::ToneMapToSdr);
    rig.play(movie_request("movie-1"));
    assert!(rig.told().is_empty());
    // Dolby Vision without a compatible picture beneath it is tone-mapped, one with it is HDR.
    rig.config.set_hdr_output_mode(HdrOutputMode::MatchContent);
    rig.config.set_dolby_vision_fallback(DolbyVisionFallback::PreferCompatibleHdr);
    let mut plain = hdr_source("file-1");
    plain.media_streams[0].video_range_type = "DOVI".into();
    plain.media_streams[0].dolby_vision_profile = 5;
    rig.server.set_info("movie-1", vec![plain.clone()]);
    rig.play(movie_request("movie-1"));
    assert!(rig.told().is_empty());
    plain.media_streams[0].video_range_type = "HDR10".into();
    rig.server.set_info("movie-1", vec![plain]);
    rig.play(movie_request("movie-1"));
    // Leaving SDR may have changed the mode, so the rate from before is set again.
    assert_eq!(rig.told(), ["hdr on", "rate 60"]);
}

#[test]
fn up_next_keeps_the_display_until_it_is_left() {
    let mut rig = with_display("true", "true");
    rig.watch_to_end(episode_request("episode-1"));
    rig.pass(30);
    assert_eq!(rig.told(), ["hdr on", "rate 23.976"], "nothing went back");
    rig.act(|player| player.release_up_next_display());
    rig.pass(1);
    assert_eq!(rig.told(), BACK);
    // Once is enough.
    rig.act(|player| player.release_up_next_display());
    rig.pass(1);
    assert!(rig.told().is_empty());

    // The next episode takes it over as it is.
    rig.watch_to_end(episode_request("episode-1"));
    rig.told();
    rig.act(|player| player.play_next_episode(episode("episode-2", "season-1", 1, 2), "series-1", true));
    // The screen closes behind the title it started.
    rig.act(|player| player.release_up_next_display());
    assert_eq!(rig.mpv.starts(), 3);
    assert!(!rig.told().iter().any(|line| line == "hdr off"));
}

#[test]
fn a_lookup_that_fails_gives_the_display_back() {
    let mut rig = with_display("true", "true");
    rig.server.edit(|library| library.next = Err(offline()));
    rig.watch_to_end(episode_request("episode-1"));
    rig.pass(1);
    assert_eq!(rig.told(), ["hdr on", "rate 23.976", "hdr off", "rate 60"]);
}

#[test]
fn the_after_movie_screen_holds_the_display_for_a_while() {
    let mut rig = with_display("true", "true");
    rig.watch_to_end(movie_request("movie-1"));
    let attempt = rig.state().attempt_id;
    rig.told();
    // Only its own screen lets go.
    rig.act(|player| { player.release_after_movie(attempt + 1); player.release_after_movie(0); player.release_up_next_display(); });
    rig.pass(1);
    assert!(rig.told().is_empty());
    rig.act(|player| player.release_after_movie(attempt));
    rig.pass(1);
    assert_eq!(rig.told(), BACK);

    // Left open, it lets go by itself.
    rig.watch_to_end(movie_request("movie-1"));
    rig.told();
    rig.pass(5 * 60 - 1);
    assert!(rig.told().is_empty());
    rig.pass(2);
    assert_eq!(rig.told(), BACK);

    // A screen still open beneath a later title touches neither what is held for Up Next nor the
    // sleep timer.
    rig.watch(episode_request("episode-1"));
    rig.act(|player| player.set_sleep_timer(bloom_policy::sleep_timer::SleepTimer::Minutes(30)));
    rig.at(99.0);
    rig.end(EndFileReason::Eof);
    rig.told();
    rig.act(|player| player.release_after_movie(attempt));
    rig.pass(1);
    assert!(rig.told().is_empty());
    assert_ne!(rig.state().sleep_timer.choice, bloom_policy::sleep_timer::SleepTimer::Off);
    rig.act(|player| player.release_up_next_display());
    rig.pass(1);
    assert_eq!(rig.told(), BACK);
    assert_eq!(rig.state().sleep_timer.choice, bloom_policy::sleep_timer::SleepTimer::Off);
}

#[test]
fn a_title_that_does_not_start_gives_the_display_back() {
    let mut rig = with_display("true", "true");
    rig.watch_to_end(movie_request("movie-1"));
    rig.told();
    rig.server.edit(|library| library.infos.insert("movie-2".into(), Err(offline())));
    rig.play(movie_request("movie-2"));
    rig.pass(1);
    assert_eq!((rig.playback(), rig.told()), (PlaybackState::Error, BACK.map(String::from).to_vec()));

    // Called off in the version dialog: the same.
    rig.act(|player| player.clear_error());
    rig.watch_to_end(episode_request("episode-1"));
    rig.told();
    rig.config.set_version_preference(bloom_config::config::VersionPreference::Ask);
    rig.server.set_info("movie-3", vec![plain_source("small"), plain_source("large")]);
    rig.play(PlaybackRequest { allow_version_prompt: true, ..movie_request("movie-3") });
    rig.act(|player| player.release_up_next_display());
    let id = rig.events().iter().find_map(|event| match event { crate::PlayerEvent::ChooseVersion { request_id, .. } => Some(*request_id), _ => None }).unwrap();
    rig.act(|player| player.cancel_request(id));
    rig.pass(1);
    assert_eq!(rig.told(), BACK);
}

#[test]
fn replacing_a_title_does_not_flicker() {
    let mut rig = with_display("true", "true");
    rig.watch(movie_request("movie-1"));
    rig.told();
    rig.play(episode_request("episode-1"));
    assert!(!rig.told().iter().any(|line| line == "hdr off"));
    // An SDR title after an HDR one turns HDR off before it starts.
    rig.start_pictures();
    rig.play(movie_request("movie-sdr"));
    assert_eq!(rig.told(), ["hdr off", "rate 60"]);
    assert_eq!(rig.playback(), PlaybackState::Loading);
    rig.emit(BackendEvent::Position(0.0));
    assert_eq!(rig.playback(), PlaybackState::Buffering);
}

#[test]
fn quitting_puts_the_display_back() {
    let mut rig = with_display("true", "true");
    rig.watch(movie_request("movie-1"));
    rig.told();
    let (done, finished) = std::sync::mpsc::channel();
    rig.c.close(Box::new(move || done.send(()).unwrap()));
    rig.pump();
    assert!(finished.try_recv().is_err());
    rig.pass(1);
    assert!(finished.try_recv().is_ok());
    assert_eq!(rig.told(), BACK);
    // Also what a screen still held.
    let mut rig = with_display("true", "true");
    rig.watch_to_end(movie_request("movie-1"));
    rig.told();
    let (done, finished) = std::sync::mpsc::channel();
    rig.c.close(Box::new(move || done.send(()).unwrap()));
    rig.pump();
    rig.pass(1);
    assert!(finished.try_recv().is_ok());
    assert_eq!(rig.told(), BACK);
}
