//! The sleep timer, and asking whether somebody still watches.

use bloom_config::config::SleepTimer as SavedSleepTimer;
use bloom_models::provider::PlaybackReportEvent;
use bloom_mpv::{BackendEvent, EndFileReason, ErrorKind};
use bloom_policy::completion::ContentKind;
use bloom_policy::sleep_timer::SleepTimer;
use serde_json::json;

use super::rig::*;
use crate::PlaybackRequest;
use crate::state::{PlaybackState, PlayerEvent, SleepTimerState};

const QUARTER: SleepTimer = SleepTimer::Minutes(15);

fn running(choice: SleepTimer, remaining_seconds: u32) -> SleepTimerState { SleepTimerState { choice, remaining_seconds, grace_remaining_seconds: None } }
const OFF: SleepTimerState = SleepTimerState { choice: SleepTimer::Off, remaining_seconds: 0, grace_remaining_seconds: None };

fn watching(request: PlaybackRequest) -> Rig {
    let mut rig = Rig::new();
    rig.server.edit(|library| library.next = Ok(Some(episode("episode-2", "season-1", 1, 2))));
    rig.watch(request);
    rig
}

impl Rig {
    fn sleep(&self) -> SleepTimerState { self.state().sleep_timer }
    fn grace(&self) -> Option<u32> { self.sleep().grace_remaining_seconds }

    /// Sets the timer and lets it run out.
    fn run_out(&mut self) {
        self.act(|player| player.set_sleep_timer(QUARTER));
        self.pass(15 * 60);
        assert_eq!(self.grace(), Some(30));
        self.emit(BackendEvent::Paused(true));
        assert_eq!((self.playback(), self.grace()), (PlaybackState::Paused, Some(30)), "its own pause is no sign of life");
    }

    /// Whether Up Next was opened since the last look, and whether it counts down.
    fn up_next(&self) -> Option<bool> {
        self.events().into_iter().find_map(|event| match event { PlayerEvent::UpNext { autoplay, .. } => Some(autoplay), _ => None })
    }

    fn osd(&self) -> Vec<String> { self.mpv.named("show-text").iter().map(|command| command[1].as_str().unwrap().to_owned()).collect() }

    fn script(&mut self, name: &str, argument: &str) {
        let args = Some(argument).filter(|argument| !argument.is_empty()).map(str::to_owned).into_iter().collect();
        self.emit(BackendEvent::ScriptMessage { name: name.into(), args });
    }
}

#[test]
fn it_pauses_and_then_stops_unless_somebody_is_there() {
    let mut rig = watching(episode_request("episode-1"));
    rig.at(95.0);
    rig.act(|player| player.set_sleep_timer(QUARTER));
    assert_eq!(rig.sleep(), running(QUARTER, 900));
    // Only playing time counts.
    rig.emit(BackendEvent::Paused(true));
    rig.pass(20);
    assert_eq!(rig.sleep(), running(QUARTER, 900));
    rig.emit(BackendEvent::Paused(false));
    rig.pass(1);
    assert_eq!(rig.sleep(), running(QUARTER, 899));

    rig.pass(898);
    rig.mpv.take_commands();
    rig.pass(1);
    assert_eq!(rig.grace(), Some(30));
    assert!(rig.mpv.was_told(&json!(["set", "pause", "yes"])));
    // mpv's own window shows the countdown.
    assert_eq!(rig.osd(), ["Sleep timer: playback stops in 30 s. Resume to keep watching."]);
    rig.emit(BackendEvent::Paused(true));
    rig.pass(1);
    assert_eq!((rig.playback(), rig.grace()), (PlaybackState::Paused, Some(29)));
    rig.pass(28);
    assert_eq!((rig.grace(), rig.mpv.stops()), (Some(1), 0));
    // It stops and reports, and Up Next stays shut although the episode is nearly over.
    rig.pass(1);
    assert_eq!((rig.playback(), rig.mpv.stops(), rig.sleep()), (PlaybackState::Idle, 1, OFF));
    assert_eq!(rig.server.reports(PlaybackReportEvent::Stop).len(), 1);
    assert!(rig.up_next().is_none() && !rig.state().awaiting_next_episode);
}

#[test]
fn any_input_ends_the_countdown() {
    let mut rig = watching(movie_request("movie-1"));
    rig.run_out();
    // The timer is off, and playback stays paused.
    rig.act(|player| player.note_input());
    assert_eq!((rig.sleep(), rig.playback(), rig.mpv.stops()), (OFF, PlaybackState::Paused, 0));
    assert!(rig.osd().contains(&"Sleep timer cancelled".into()));
    rig.pass(40);
    assert_eq!(rig.mpv.stops(), 0);
    // Resuming in mpv's window.
    rig.emit(BackendEvent::Paused(false));
    rig.run_out();
    rig.emit(BackendEvent::Paused(false));
    assert_eq!((rig.sleep(), rig.playback()), (OFF, PlaybackState::Playing));
    // A key bound to one of Bloom's messages there.
    rig.run_out();
    rig.script("bloom-skip-outro", "");
    assert_eq!((rig.sleep(), rig.mpv.stops()), (OFF, 0));
    rig.emit(BackendEvent::Paused(false));
    // The menu.
    rig.run_out();
    rig.act(|player| player.set_sleep_timer(SleepTimer::Off));
    assert_eq!((rig.sleep(), rig.mpv.stops()), (OFF, 0));
    rig.emit(BackendEvent::Paused(false));
    rig.run_out();
    rig.act(|player| player.stop());
    assert_eq!((rig.sleep(), rig.playback()), (OFF, PlaybackState::Idle));
}

#[test]
fn the_end_of_the_episode_can_be_the_end() {
    let mut rig = watching(episode_request("episode-1"));
    rig.act(|player| player.set_sleep_timer(SleepTimer::EndOfItem));
    rig.at(99.0);
    rig.end(EndFileReason::Eof);
    assert_eq!((rig.up_next(), rig.sleep(), rig.state().awaiting_next_episode), (None, OFF, false));
    assert_eq!(rig.server.reports(PlaybackReportEvent::Stop).len(), 1);
    rig.watch_to_end(episode_request("episode-1"));
    assert_eq!(rig.up_next(), Some(true));
}

#[test]
fn a_countdown_at_the_end_of_the_file_opens_nothing() {
    let mut rig = watching(episode_request("episode-1"));
    rig.at(99.5);
    rig.act(|player| player.set_sleep_timer(QUARTER));
    rig.pass(15 * 60);
    assert_eq!(rig.grace(), Some(30));
    // The file ends before mpv pauses.
    rig.end(EndFileReason::Eof);
    assert_eq!((rig.up_next(), rig.sleep(), rig.playback()), (None, OFF, PlaybackState::Idle));
}

#[test]
fn a_duration_runs_on_into_the_next_episode() {
    let mut rig = watching(episode_request("episode-1"));
    rig.act(|player| player.set_sleep_timer(QUARTER));
    rig.pass(300);
    rig.at(99.0);
    rig.end(EndFileReason::Eof);
    // Nothing plays in Up Next, so nothing counts.
    rig.pass(60);
    assert_eq!(rig.sleep(), running(QUARTER, 600));
    rig.act(|player| player.play_next_episode(episode("episode-2", "season-1", 1, 2), "series-1", true));
    assert_eq!((rig.playback(), rig.sleep()), (PlaybackState::Loading, running(QUARTER, 600)));
    rig.start_pictures();
    rig.pass(10);
    assert_eq!(rig.sleep(), running(QUARTER, 590));
    // An error that is recovered from is no end of the evening.
    rig.server.hold("ping");
    rig.emit(BackendEvent::Error { kind: ErrorKind::RecoverableStreamEnd, message: String::new() });
    assert_eq!((rig.playback(), rig.sleep().choice), (PlaybackState::Error, QUARTER));
    rig.release("ping");
    rig.start_pictures();
    rig.act(|player| player.stop());
    assert_eq!(rig.sleep(), OFF);
}

#[test]
fn an_ending_that_leads_nowhere_ends_the_timer() {
    let set = |rig: &mut Rig| rig.act(|player| player.set_sleep_timer(QUARTER));
    let mut rig = watching(movie_request("movie-1"));
    set(&mut rig);
    rig.at(99.0);
    rig.end(EndFileReason::Eof);
    assert_eq!(rig.sleep(), OFF);
    // Quitting mpv's window is an ending, too.
    rig.watch(episode_request("episode-1"));
    set(&mut rig);
    rig.at(40.0);
    rig.end(EndFileReason::Eof);
    assert_eq!(rig.sleep(), OFF);
    // Up Next keeps it until the viewer leaves without playing.
    rig.watch(episode_request("episode-1"));
    set(&mut rig);
    rig.at(99.0);
    rig.end(EndFileReason::Eof);
    assert_eq!(rig.sleep().choice, QUARTER);
    rig.act(|player| player.release_up_next_display());
    assert_eq!(rig.sleep(), OFF);
}

#[test]
fn skipping_episodes_keeps_the_timer() {
    let mut rig = Rig::slow_to_stop();
    let season = [1, 2, 3].map(|number| episode(&format!("episode-{number}"), "season-1", 1, number)).to_vec();
    rig.server.edit(|library| {
        library.next = Ok(Some(season[1].clone()));
        library.episodes.insert("season-1".into(), season.clone());
    });
    rig.watch(episode_request("episode-1"));
    let skip = |rig: &mut Rig, forward: bool, to: &str| {
        rig.act(|player| if forward { player.skip_to_next_episode() } else { player.skip_to_previous_episode() });
        rig.finish_mpv();
        assert_eq!((rig.state().media.item_id.as_str(), rig.playback()), (to, PlaybackState::Loading));
        rig.start_pictures();
    };
    // "End of this episode" means the one skipped to.
    rig.act(|player| player.set_sleep_timer(SleepTimer::EndOfItem));
    skip(&mut rig, true, "episode-2");
    assert_eq!(rig.sleep().choice, SleepTimer::EndOfItem);
    rig.at(99.0);
    rig.end(EndFileReason::Eof);
    rig.finish_mpv();
    assert_eq!((rig.up_next(), rig.sleep()), (None, OFF));
    rig.watch(episode_request("episode-3"));
    rig.act(|player| player.set_sleep_timer(QUARTER));
    rig.pass(300);
    skip(&mut rig, false, "episode-2");
    assert_eq!(rig.sleep(), running(QUARTER, 600));
}

#[test]
fn every_new_playback_starts_with_the_default() {
    let mut rig = Rig::new();
    rig.config.set_sleep_timer_default(SavedSleepTimer::Minutes(60));
    rig.server.set_info("movie-1", vec![plain_source("one"), plain_source("two")]);
    rig.watch(movie_request("movie-1"));
    assert_eq!(rig.sleep(), running(SleepTimer::Minutes(60), 3600));
    rig.pass(600);
    // Another version is the same evening.
    rig.act(|player| player.switch_version("two"));
    assert_eq!(rig.sleep(), running(SleepTimer::Minutes(60), 3000));
    // "End of this episode" is not the next one's, and off stays off.
    let next = |rig: &mut Rig| rig.act(|player| player.play_next_episode(episode("episode-3", "season-1", 1, 3), "series-1", false));
    rig.act(|player| player.set_sleep_timer(SleepTimer::EndOfItem));
    next(&mut rig);
    assert_eq!(rig.sleep(), OFF);
    next(&mut rig);
    assert_eq!(rig.sleep(), OFF);

    let mut cycled = Vec::new();
    for _ in 0..7 {
        rig.act(|player| player.cycle_sleep_timer());
        cycled.push(rig.sleep().choice);
    }
    assert_eq!(cycled, [15, 30, 45, 60, 90].map(SleepTimer::Minutes).into_iter().chain([SleepTimer::EndOfItem, SleepTimer::Off]).collect::<Vec<_>>());
}

#[test]
fn keys_in_mpvs_window_set_the_timer() {
    let mut rig = watching(episode_request("episode-1"));
    let mut choice = |argument: &str| { rig.script("bloom-sleep-timer", argument); rig.sleep().choice };
    assert_eq!(choice(""), QUARTER);
    assert_eq!(choice(""), SleepTimer::Minutes(30));
    assert_eq!(choice("end"), SleepTimer::EndOfItem);
    assert_eq!(choice("90"), SleepTimer::Minutes(90));
    assert_eq!(choice("20"), SleepTimer::Minutes(90), "no such choice");
    assert_eq!(choice("off"), SleepTimer::Off);
    assert_eq!(rig.osd(), ["Sleep timer: 15 min", "Sleep timer: 30 min", "Sleep timer: End of this episode", "Sleep timer: 90 min", "Sleep timer off"]);
    // Without playback there is nothing to time.
    rig.act(|player| player.stop());
    rig.script("bloom-sleep-timer", "");
    assert_eq!(rig.sleep(), OFF);

    let label = |request| { let mut rig = Rig::new(); rig.watch(request); rig.state().end_of_item_label() };
    assert_eq!(label(movie_request("movie-1")), "End of this movie");
    assert_eq!(label(PlaybackRequest { content: ContentKind::Extra, ..movie_request("extra-1") }), "End of this video");
}

// --- Still watching? ---

/// Plays episode after episode; `config` asks after two without a sign of life.
fn chain() -> Rig {
    let mut rig = Rig::configured(|config| config.set_still_watching_episodes(2));
    rig.watch(episode_request("episode-1"));
    rig
}

impl Rig {
    /// The episode ends. Whether Up Next counts down to the one after.
    fn finish_episode(&mut self, number: i32) -> bool {
        self.server.edit(|library| library.next = Ok(Some(episode(&format!("episode-{}", number + 1), "season-1", 1, number + 1))));
        self.at(99.0);
        self.end(EndFileReason::Eof);
        self.up_next().unwrap()
    }

    fn go_on(&mut self, number: i32, by_autoplay: bool) {
        self.act(|player| player.play_next_episode(episode(&format!("episode-{number}"), "season-1", 1, number), "series-1", by_autoplay));
        self.start_pictures();
    }
}

#[test]
fn after_a_few_episodes_up_next_asks_instead_of_counting_down() {
    let mut rig = chain();
    assert!(rig.finish_episode(1));
    rig.go_on(2, true);
    assert!(rig.finish_episode(2) && !rig.state().still_watching_prompt);
    rig.go_on(3, true);
    assert!(!rig.finish_episode(3) && rig.state().still_watching_prompt);
    // Continue starts over.
    rig.go_on(4, false);
    assert!(!rig.state().still_watching_prompt);
    assert!(rig.finish_episode(4));
    rig.go_on(5, true);
    rig.finish_episode(5);
    rig.go_on(6, true);
    // Another version or a retry is no new start.
    rig.server.hold("ping");
    rig.emit(BackendEvent::Error { kind: ErrorKind::RecoverableStreamEnd, message: String::new() });
    rig.release("ping");
    rig.start_pictures();
    assert!(!rig.finish_episode(6) && rig.state().still_watching_prompt);
    // Leaving ends the question.
    rig.act(|player| player.clear_pending_autoplay());
    assert!(!rig.state().still_watching_prompt);
}

#[test]
fn it_only_asks_when_it_would_count_down() {
    for configure in [|rig: &Rig| rig.config.set_still_watching_episodes(0), |rig: &Rig| rig.config.set_autoplay_next_episode(false)] {
        let mut rig = chain();
        for number in 1..=2 {
            rig.finish_episode(number);
            rig.go_on(number + 1, true);
        }
        configure(&rig);
        assert_eq!(rig.finish_episode(3), rig.config.autoplay_next_episode());
        assert!(!rig.state().still_watching_prompt);
    }
}

#[test]
fn a_sign_of_life_starts_the_count_over() {
    type Sign = fn(&mut Rig);
    let signs: [(&str, Sign, bool); 5] = [
        ("input", |rig| rig.act(|player| player.note_input()), true),
        ("pause in mpv", |rig| { rig.emit(BackendEvent::Paused(true)); rig.emit(BackendEvent::Paused(false)); }, true),
        ("a key in mpv", |rig| rig.script("bloom-skip-intro", ""), true),
        ("another script", |rig| rig.script("uosc-version", "5.0"), false),
        ("nothing", |_| {}, false),
    ];
    for (name, sign, counts) in signs {
        let mut rig = chain();
        for number in 1..=2 {
            rig.finish_episode(number);
            rig.go_on(number + 1, true);
        }
        sign(&mut rig);
        assert_eq!(rig.finish_episode(3), counts, "{name}");
    }
}
