//! The display's HDR and refresh rate around a title.
#![cfg(unix)]

#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicU64, Ordering};

use bloom_config::config::{DolbyVisionFallback, HdrOutputMode};
use bloom_config::Config;
use bloom_models::MediaSource;
use bloom_mpv::{BackendEvent, EndFileReason};
#[cfg(target_os = "linux")]
use bloom_mpv::{Desktop, Hdr, Mode, Screen};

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

fn match_everything(config: &Config) {
    config.set_hdr_enabled(true);
    config.set_hdr_output_mode(HdrOutputMode::MatchContent);
    config.set_framerate_matching_enabled(true);
    config.set_framerate_match_delay(0);
}

/// A display that writes down what it is told. `hdr` and `rate` run after the note.
fn with_display(hdr: &str, rate: &str) -> Rig {
    let mut rig = Rig::new();
    let log = rig.directory.path().join("display.txt");
    let command = |note: &str, then: &str| format!("/bin/sh -c \"echo {note} >> {}; {then}\"", log.display());
    let config: &Config = &rig.config;
    match_everything(config);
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

/// The display takes nothing back while this file is there.
fn stubborn() -> (Rig, std::path::PathBuf) {
    let mut rig = with_display("true", "true");
    let stuck = rig.directory.path().join("stuck");
    let log = rig.directory.path().join("display.txt");
    let command = |note: &str| format!("/bin/sh -c \"echo {note} >> {}; test ! -e {}\"", log.display(), stuck.display());
    rig.config.set_linux_hdr_command(&command("hdr {STATE}"));
    rig.config.set_linux_refresh_rate_command(&command("rate {RATE}"));
    rig.play(movie_request("movie-1"));
    rig.start_pictures();
    rig.at(20.0);
    std::fs::write(&stuck, "").unwrap();
    rig.told();
    rig.act(|player| player.stop());
    assert_eq!(rig.told(), BACK, "the rate does not wait for HDR");
    (rig, stuck)
}

#[test]
fn a_display_that_did_not_go_back_is_asked_again() {
    let (mut rig, stuck) = stubborn();
    rig.pass(4);
    assert!(rig.told().is_empty());
    rig.pass(1);
    assert_eq!(rig.told(), BACK);
    std::fs::remove_file(stuck).unwrap();
    rig.pass(30);
    rig.pass(1);
    assert_eq!(rig.told(), BACK);
    assert!(!rig.display.needs_hdr_restore() && !rig.display.needs_refresh_restore());
    rig.pass(600);
    assert!(rig.told().is_empty());
}

#[test]
fn a_display_that_never_goes_back_is_not_asked_for_ever() {
    let (mut rig, _stuck) = stubborn();
    for _ in 0..100 { rig.pass(30); }
    assert_eq!(rig.told(), [BACK; 3].concat());
}

#[test]
fn a_new_title_ends_the_tries_to_give_the_display_back() {
    let (mut rig, stuck) = stubborn();
    std::fs::remove_file(stuck).unwrap();
    rig.play(movie_request("movie-1"));
    rig.start_pictures();
    rig.told();
    rig.pass(300);
    assert!(rig.told().is_empty(), "the film keeps its display");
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
    // The setting is only about Dolby Vision without a compatible picture beneath it.
    rig.config.set_hdr_output_mode(HdrOutputMode::MatchContent);
    rig.config.set_dolby_vision_fallback(DolbyVisionFallback::ToneMapUnsupported);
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
fn dolby_vision_without_hdr10_goes_out_as_hdr() {
    for fallback in [DolbyVisionFallback::PreferCompatibleHdr, DolbyVisionFallback::DirectPlay] {
        let mut rig = with_display("true", "true");
        rig.config.set_framerate_matching_enabled(false);
        rig.config.set_dolby_vision_fallback(fallback);
        let mut plain = hdr_source("file-1");
        plain.media_streams[0].video_range_type = "DOVI".into();
        plain.media_streams[0].dolby_vision_profile = 5;
        rig.server.set_info("movie-1", vec![plain]);
        rig.play(movie_request("movie-1"));
        // The rate from before is set again, as the switch may have changed the mode.
        assert_eq!(rig.told(), ["hdr on", "rate 60"], "{fallback:?}");
    }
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

/// A desktop that switches its own screens.
#[cfg(target_os = "linux")]
struct FakeDesktop(std::sync::Mutex<Vec<Screen>>, Delays);

/// How long looking takes, and how long a switch takes to return after it happened; and how often each began.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct Delays { look: AtomicU64, switch: AtomicU64, looks: AtomicU64, switches: AtomicU64 }

#[cfg(target_os = "linux")]
impl Delays {
    fn pause(length: &AtomicU64) { std::thread::sleep(std::time::Duration::from_millis(length.load(Ordering::Acquire))); }
}

#[cfg(target_os = "linux")]
impl FakeDesktop {
    fn rig(name: &'static str, screens: &[(&str, Hdr)]) -> (Rig, std::sync::Arc<Self>) {
        let mode = |refresh| Mode { width: 3840, height: 2160, refresh, id: String::new() };
        let screen = |(name, hdr): &(&str, Hdr)| Screen { name: (*name).into(), modes: vec![mode(60_000), mode(23_976)], mode: Some(mode(60_000)), hdr: *hdr, ..Screen::default() };
        let desktop = std::sync::Arc::new(Self(std::sync::Mutex::new(screens.iter().map(screen).collect()), Delays::default()));
        let mut setup = Setup { mpv: FakeMpv::new(name), configure: Box::new(match_everything), ..Setup::default() };
        setup.display.desktop = Some(desktop.clone());
        let rig = Rig::with(setup);
        rig.server.set_info("movie-1", vec![hdr_source("file-1")]);
        (rig, desktop)
    }
    fn first(&self) -> (Hdr, u32) { let screens = self.0.lock().unwrap(); (screens[0].hdr, screens[0].mode.as_ref().unwrap().refresh) }
    fn change(&self, name: &str, apply: impl FnOnce(&mut Screen)) -> Result<(), String> {
        self.0.lock().unwrap().iter_mut().find(|screen| screen.name == name).map(apply).ok_or_else(|| "gone".into())
    }
}

#[cfg(target_os = "linux")]
impl Desktop for FakeDesktop {
    fn name(&self) -> String { "fake".into() }
    fn screens(&self) -> Result<Vec<Screen>, String> { 
        self.1.looks.fetch_add(1, Ordering::AcqRel);
        Delays::pause(&self.1.look);
        Ok(self.0.lock().unwrap().clone())
    }
    fn set_hdr(&self, name: &str, on: bool) -> Result<(), String> {
        let result = self.change(name, |screen| screen.hdr = if on { Hdr::On } else { Hdr::Off });
        self.1.switches.fetch_add(1, Ordering::AcqRel);
        Delays::pause(&self.1.switch);
        result
    }
    fn set_mode(&self, name: &str, mode: &Mode) -> Result<(), String> { self.change(name, |screen| screen.mode = Some(mode.clone())) }
}

#[cfg(target_os = "linux")]
fn hints(rig: &Rig) -> Vec<String> { rig.mpv.args().into_iter().filter(|arg| arg.starts_with("--target-colorspace-hint") || arg.starts_with("--fs-screen")).collect() }

#[cfg(target_os = "linux")]
#[test]
fn a_desktop_needs_no_commands() {
    let (mut rig, desktop) = FakeDesktop::rig("fake", &[("HDMI-A-1", Hdr::Off)]);
    rig.play(movie_request("movie-1"));
    assert_eq!((rig.mpv.starts(), desktop.first()), (1, (Hdr::On, 23_976)));
    // The desktop tells mpv about the screen, and there is only one.
    assert!(!rig.mpv.has_arg("--target-colorspace-hint=yes") && !hints(&rig).iter().any(|arg| arg.starts_with("--fs-screen")));
    rig.start_pictures();
    rig.act(|player| player.stop());
    rig.pass_ms(300);
    assert_eq!(desktop.first(), (Hdr::Off, 60_000));
}

#[cfg(target_os = "linux")]
#[test]
fn a_tv_that_is_switched_off_after_the_film_goes_back_once_it_is_on() {
    let (mut rig, desktop) = FakeDesktop::rig("fake", &[("HDMI-A-1", Hdr::Off)]);
    rig.play(movie_request("movie-1"));
    rig.start_pictures();
    let tv = desktop.0.lock().unwrap().remove(0);
    rig.act(|player| player.stop());
    for _ in 0..200 { rig.pass(30); }
    assert!(rig.display.needs_hdr_restore() && rig.display.needs_refresh_restore());
    desktop.0.lock().unwrap().push(tv);
    rig.pass(30);
    rig.pass(1);
    assert_eq!(desktop.first(), (Hdr::Off, 60_000));
}

#[cfg(target_os = "linux")]
#[test]
fn the_film_opens_on_the_screen_that_was_switched() {
    let (mut rig, _desktop) = FakeDesktop::rig("fake", &[("DP-2", Hdr::Off), ("HDMI-A-1", Hdr::Off)]);
    rig.play(movie_request("movie-1"));
    assert!(rig.mpv.has_arg("--fs-screen-name=DP-2"));
}

#[cfg(target_os = "linux")]
#[test]
fn mpv_sends_hdr_first_where_the_desktop_waits_for_it() {
    let (mut rig, desktop) = FakeDesktop::rig("fake", &[("DP-2", Hdr::Automatic)]);
    rig.play(movie_request("movie-1"));
    assert_eq!(desktop.first().0, Hdr::Automatic, "left to the desktop");
    assert_eq!(hints(&rig), ["--target-colorspace-hint=yes", "--target-colorspace-hint-mode=source"]);
    // An SDR film must not follow it into HDR.
    rig.play(movie_request("movie-sdr"));
    assert!(!rig.mpv.has_arg("--target-colorspace-hint=yes"));
}

#[cfg(target_os = "linux")]
#[test]
fn hdr_can_be_forced_onto_a_screen_that_denies_it() {
    let (mut rig, _desktop) = FakeDesktop::rig("fake", &[("DP-2", Hdr::Unsupported)]);
    rig.play(movie_request("movie-1"));
    assert_eq!(rig.mpv.starts(), 1);
    assert!(!rig.mpv.has_arg("--target-colorspace-hint=yes"));
    rig.config.set_hdr_output_mode(HdrOutputMode::ForceHdr);
    rig.play(movie_request("movie-1"));
    assert!(rig.mpv.has_arg("--target-colorspace-hint=yes"));
}

#[cfg(target_os = "linux")]
#[test]
fn the_embedded_player_draws_sdr_and_leaves_hdr_off() {
    let (mut rig, desktop) = FakeDesktop::rig(bloom_mpv::LINUX_LIBMPV, &[("DP-2", Hdr::Off)]);
    rig.play(movie_request("movie-1"));
    assert_eq!(desktop.first(), (Hdr::Off, 23_976));
}

#[cfg(target_os = "linux")]
#[test]
fn stopping_while_the_display_switches_leaves_it_as_it_was() {
    let of_look: fn(&Delays) -> (&AtomicU64, &AtomicU64) = |delays| (&delays.look, &delays.looks);
    let of_switch: fn(&Delays) -> (&AtomicU64, &AtomicU64) = |delays| (&delays.switch, &delays.switches);
    for (during, step) in [("the look at the original mode", of_look), ("the HDR switch", of_switch)] {
        let (mut rig, desktop) = FakeDesktop::rig("fake", &[("HDMI-A-1", Hdr::Off)]);
        let (delay, begun) = step(&desktop.1);
        rig.hold_lane(Lane::Display);
        rig.play(movie_request("movie-1"));
        begun.store(0, Ordering::Release);
        delay.store(300, Ordering::Release);
        let jobs = rig.take_lane(Lane::Display);
        let display = std::thread::spawn(move || for job in jobs { job(); });
        rig.wait_for(during, |_| begun.load(Ordering::Acquire) > 0);
        rig.act(|player| player.stop());
        delay.store(0, Ordering::Release);
        display.join().unwrap();
        rig.pump();
        rig.pass(1);
        assert_eq!((desktop.first(), rig.mpv.starts()), ((Hdr::Off, 60_000), 0), "{during}");
        assert!(!rig.display.needs_hdr_restore() && !rig.display.needs_refresh_restore(), "{during}");
    }
}
