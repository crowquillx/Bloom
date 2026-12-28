//! Playing a shuffle from a page, through Up Next and back.

use bloom_models::provider::PlaybackReportEvent;
use bloom_models::{MediaItem, MediaType, ShuffleScope, ShuffleScopeKind};
use bloom_mpv::{BackendEvent, EndFileReason, ErrorKind};
use bloom_policy::sleep_timer::SleepTimer;

use super::rig::*;
use crate::state::{PlaybackState, PlayerEvent};

fn pick(id: &str) -> MediaItem {
    let mut item = if id.starts_with("movie") {
        MediaItem { name: "Heat".into(), production_year: 1995, ..item(id, MediaType::Movie) }
    } else {
        MediaItem { name: "Lies".into(), series_name: "Dark".into(), ..episode(id, "season-2", 2, 3) }
    };
    item.user_state.position_ms = 900_000;
    item
}

fn scope() -> ShuffleScope { ShuffleScope { kind: ShuffleScopeKind::Series, id: "series-1".into(), title: "Dark".into(), connection_id: String::new() } }

fn with_picks(picks: &[&str]) -> Rig {
    let rig = Rig::new();
    rig.server.edit(|library| library.picks = picks.iter().map(|id| pick(id)).collect());
    rig
}

impl Rig {
    /// Starts the shuffle and watches its first pick.
    fn shuffle(&mut self) {
        self.act(|player| player.start_shuffle(scope()));
        self.start_pictures();
        assert!(self.state().is_shuffle);
    }

    fn finish_pick(&mut self) {
        self.at(99.0);
        self.end(EndFileReason::Eof);
    }

    /// The items offered since the last look, and whether they count down.
    fn offers(&self) -> Vec<(String, bool)> {
        let offers = self.events().into_iter().filter_map(|event| match event {
            PlayerEvent::ShuffleUpNext { next, autoplay } => Some((next.item_id().to_owned(), autoplay)),
            PlayerEvent::UpNext { .. } | PlayerEvent::AfterMovie(_) => panic!("a shuffle has its own Up Next"),
            _ => None,
        });
        offers.collect()
    }

    fn playing(&self) -> String { self.state().media.item_id }
    fn next_pick(&self) -> String { self.state().shuffle_next.map(|next| next.item_id().to_owned()).unwrap_or_default() }
}

#[test]
fn a_pick_plays_from_its_beginning_with_its_own_seasons_choices() {
    let mut rig = with_picks(&["episode-4", "movie-7"]);
    rig.server.hold("create_shuffle");
    rig.act(|player| player.start_shuffle(scope()));
    assert!(rig.state().shuffle_starting);
    rig.release("create_shuffle");
    let state = rig.state();
    assert!(state.shuffle_active && !state.shuffle_starting && state.is_shuffle && !state.is_movie);
    assert_eq!((state.media.item_id.as_str(), state.series_id.as_str(), state.season_id.as_str()), ("episode-4", "series-1", "season-2"));
    assert_eq!((state.overlay.title.as_str(), state.overlay.subtitle.as_str()), ("Dark", "S2 E3 - Lies"));
    assert_eq!(rig.server.last_descriptor().selection.start_position_ms, 0);
    assert_eq!(rig.next_pick(), "movie-7");

    // Anything else that plays ends it.
    rig.play(movie_request("movie-1"));
    assert!(!rig.state().shuffle_active);
    assert_eq!(rig.server.calls("delete_shuffle"), ["shuffle-1"]);

    // So does a failure nobody tries to recover from.
    let mut rig = with_picks(&["movie-7", "movie-8"]);
    rig.shuffle();
    assert_eq!((rig.state().overlay.title.as_str(), rig.state().overlay.subtitle.as_str(), rig.state().is_movie), ("Heat", "1995", true));
    rig.config.set_auto_recover_playback(false);
    rig.emit(BackendEvent::Error { kind: ErrorKind::Playback, message: "broken".into() });
    assert!(rig.playback() == PlaybackState::Error && !rig.state().shuffle_active);
}

#[test]
fn the_end_of_a_pick_offers_the_next() {
    let mut rig = with_picks(&["episode-4", "movie-7", "movie-8", "movie-2"]);
    rig.shuffle();
    let state = rig.state();
    assert!(state.has_episode_navigation && state.can_skip_next && state.previous_episode.is_none());
    assert!(rig.server.calls("episodes").is_empty(), "a pick has no neighbours in its season");
    rig.finish_pick();
    assert_eq!((rig.playback(), rig.offers()), (PlaybackState::Idle, vec![("movie-7".into(), true)]));
    assert!(rig.server.calls("next_episode").is_empty() && !rig.state().awaiting_next_episode);
    // The server looks whether that one can still play.
    assert_eq!(rig.server.calls("read_shuffle"), ["shuffle-1"]);
    // "Shuffle Again".
    rig.act(|player| player.skip_shuffle_next());
    assert_eq!((rig.server.calls("skip_shuffle_item"), rig.next_pick()), (vec!["movie-7".into()], "movie-8".into()));
    rig.act(|player| player.play_shuffle_next(false));
    assert_eq!((rig.server.calls("advance_shuffle"), rig.playing()), (vec!["episode-4".into()], "movie-8".into()));
    assert!(rig.state().is_movie && rig.state().series_id.is_empty());

    // Stopping near the end offers the next one as well; closing that screen ends the shuffle.
    rig.start_pictures();
    rig.at(99.0);
    rig.act(|player| player.stop());
    assert_eq!(rig.offers().len(), 1);
    rig.act(|player| player.stop_shuffle());
    assert!(!rig.state().shuffle_active);
    assert_eq!(rig.server.calls("delete_shuffle"), ["shuffle-1"]);
}

#[test]
fn a_pick_left_early_ends_the_shuffle() {
    for stop in [true, false] {
        let mut rig = with_picks(&["movie-1", "movie-2"]);
        rig.shuffle();
        rig.at(20.0);
        if stop { rig.act(|player| player.stop()); } else { rig.end(EndFileReason::Eof); }
        assert!(!rig.state().shuffle_active && !rig.state().awaiting_next_episode && rig.offers().is_empty());
    }
}

#[test]
fn a_broken_connection_keeps_the_shuffle_until_the_viewer_gives_up() {
    let mut rig = with_picks(&["movie-1", "movie-2"]);
    rig.shuffle();
    rig.at(50.0);
    rig.server.hold("ping");
    let breaks = |rig: &mut Rig| rig.emit(BackendEvent::Error { kind: ErrorKind::RecoverableStreamEnd, message: String::new() });
    breaks(&mut rig);
    assert!(rig.state().is_recovering && rig.state().shuffle_active);
    rig.release("ping");
    assert_eq!((rig.playing().as_str(), rig.server.last_descriptor().selection.start_position_ms), ("movie-1", 50_000));
    assert!(rig.state().is_shuffle);
    rig.start_pictures();
    breaks(&mut rig);
    rig.act(|player| player.clear_error());
    assert!(!rig.state().shuffle_active && rig.playback() == PlaybackState::Idle);
}

#[test]
fn next_leaves_a_pick() {
    let mut rig = with_picks(&["movie-1", "episode-2", "movie-3"]);
    rig.shuffle();
    rig.at(10.0);
    rig.server.hold("advance_shuffle");
    rig.act(|player| player.skip_to_next_episode());
    assert!(!rig.state().can_skip_next);
    rig.act(|player| player.skip_to_next_episode());
    assert_eq!(rig.server.calls("advance_shuffle"), ["movie-1"]);
    rig.release("advance_shuffle");
    assert_eq!((rig.playing().as_str(), rig.server.last_descriptor().selection.start_position_ms), ("episode-2", 0));
    assert!(rig.state().is_shuffle);
    rig.start_pictures();
    // There is no way back.
    rig.act(|player| player.skip_to_previous_episode());
    assert_eq!(rig.playing(), "episode-2");
    rig.emit(BackendEvent::ScriptMessage { name: "bloom-next-item".into(), args: vec![] });
    assert_eq!(rig.server.calls("advance_shuffle").len(), 2);
}

#[test]
fn a_shuffle_asks_for_a_sign_of_life_too() {
    let mut rig = with_picks(&["movie-1", "movie-2", "movie-3", "movie-4", "movie-5"]);
    rig.config.set_still_watching_episodes(2);
    rig.shuffle();
    for next in ["movie-2", "movie-3"] {
        rig.finish_pick();
        assert_eq!(rig.offers(), [(next.into(), true)]);
        assert!(!rig.state().still_watching_prompt);
        rig.act(|player| player.play_shuffle_next(true));
        rig.start_pictures();
    }
    rig.finish_pick();
    assert_eq!(rig.offers(), [("movie-4".into(), false)]);
    assert!(rig.state().still_watching_prompt);
    rig.act(|player| player.play_shuffle_next(false));
    assert!(!rig.state().still_watching_prompt);
    rig.start_pictures();
    rig.finish_pick();
    assert_eq!(rig.offers(), [("movie-5".into(), true)]);
}

#[test]
fn the_sleep_timer_ends_a_shuffle_or_runs_on() {
    let mut rig = with_picks(&["movie-1", "movie-2", "movie-3"]);
    rig.shuffle();
    rig.act(|player| player.set_sleep_timer(SleepTimer::EndOfItem));
    rig.finish_pick();
    assert!(rig.offers().is_empty() && !rig.state().shuffle_active);

    rig.shuffle();
    rig.act(|player| player.set_sleep_timer(SleepTimer::Minutes(15)));
    rig.pass(300);
    rig.finish_pick();
    assert_eq!(rig.offers().len(), 1);
    rig.act(|player| player.play_shuffle_next(true));
    let timer = rig.state().sleep_timer;
    assert_eq!((timer.choice, timer.remaining_seconds), (SleepTimer::Minutes(15), 600));
    rig.start_pictures();
    rig.pass(600);
    assert!(rig.state().sleep_timer.grace_remaining_seconds.is_some());
    rig.finish_pick();
    assert!(rig.offers().is_empty() && !rig.state().shuffle_active);
}

#[test]
fn a_pick_keeps_its_old_resume_point_until_it_is_passed() {
    // The server's shuffle and Bloom's own.
    for server in [true, false] {
        let mut rig = with_picks(&["movie-7", "movie-8"]);
        let long = |id: &str| bloom_models::MediaSource { duration_ms: 6_000_000, ..plain_source(id) };
        rig.server.set_info("movie-7", vec![long("seven")]);
        rig.server.edit(|library| library.server_shuffle = server);
        let reported = |rig: &mut Rig, at: f64| {
            rig.at(at);
            rig.server.take_reports();
            rig.pass(10);
            rig.server.take_reports().pop().unwrap().position_ms.unwrap()
        };
        rig.shuffle();
        assert_eq!(rig.playing(), "movie-7");
        // One minute in, the server would forget the 15 minutes.
        assert_eq!(reported(&mut rig, 60.0), 900_000);
        rig.act(|player| player.stop());
        assert_eq!(rig.server.reports(PlaybackReportEvent::Stop)[0].position_ms, Some(900_000));

        rig.shuffle();
        assert_eq!(reported(&mut rig, 1000.0), 1_000_000);
        // Also after going back.
        assert_eq!(reported(&mut rig, 30.0), 30_000);
        rig.at(5900.0);
        rig.server.take_reports();
        rig.act(|player| player.stop());
        assert_eq!(rig.server.reports(PlaybackReportEvent::Stop)[0].position_ms, Some(5_900_000));
        rig.act(|player| player.stop_shuffle());

        // Outside a shuffle nothing is held back.
        rig.watch(movie_request("movie-7"));
        assert_eq!(reported(&mut rig, 60.0), 60_000);
    }
}

#[test]
fn a_shuffle_that_cannot_start_says_nothing() {
    let mut rig = Rig::new();
    assert!(!rig.player.can_shuffle(&scope()));
    rig.act(|player| player.start_shuffle(scope()));
    assert!(!rig.state().shuffle_starting && rig.server.calls("create_shuffle").is_empty());
    // One the server refuses does.
    rig.server.edit(|library| library.picks = vec![pick("movie-1")]);
    rig.act(|player| player.start_shuffle(scope()));
    assert!(matches!(&rig.events()[..], [PlayerEvent::ShuffleEnded { .. }]));
    assert!(!rig.state().shuffle_starting && !rig.state().shuffle_active);
}
