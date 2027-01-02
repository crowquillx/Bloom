//! What happens when a title stops, ends, fails or makes room for another.

use std::time::Duration;

use bloom_config::track_preferences::TitleKind;
use bloom_models::provider::PlaybackReportEvent as Report;
use bloom_mpv::{BackendEvent, EndFileReason, ErrorKind};
use bloom_policy::completion::ContentKind;
use bloom_policy::sleep_timer::SleepTimer;

use super::rig::*;
use crate::state::{Overlay, PlaybackState, PlayerEvent};
use crate::PlaybackRequest;

fn up_next(events: &[PlayerEvent]) -> Vec<(Option<String>, bool)> {
    let next = events.iter().filter_map(|event| match event {
        PlayerEvent::UpNext { next, autoplay, .. } => Some((next.as_ref().map(|next| next.item_id().to_owned()), *autoplay)),
        _ => None,
    });
    next.collect()
}

fn after_movie(events: &[PlayerEvent]) -> usize { events.iter().filter(|event| matches!(event, PlayerEvent::AfterMovie(_))).count() }

fn with_next_episode() -> Rig {
    let rig = Rig::new();
    rig.server.edit(|library| library.next = Ok(Some(episode("episode-2", "season-1", 1, 2))));
    rig
}

#[test]
fn an_episode_that_ends_past_the_threshold_leads_to_up_next() {
    let mut rig = with_next_episode();
    rig.config.set_autoplay_next_episode(false);
    // Asked for near the end already.
    rig.watch(episode_request("episode-1"));
    rig.at(60.0);
    assert!(rig.server.calls("next_episode").is_empty());
    rig.at(95.0);
    assert_eq!(rig.server.calls("next_episode"), ["series-1 episode-1"]);
    rig.at(96.0);
    rig.end(EndFileReason::Eof);
    let events = rig.events();
    assert_eq!(up_next(&events), [(Some("episode-2".into()), false)]);
    assert_eq!(rig.server.calls("next_episode").len(), 1, "the answer from before the end is used");
    assert_eq!(rig.playback(), PlaybackState::Idle);
    assert!(!rig.state().awaiting_next_episode);

    // With autoplay the same end counts down.
    rig.config.set_autoplay_next_episode(true);
    rig.watch_to_end(episode_request("episode-1"));
    assert_eq!(up_next(&rig.events()), [(Some("episode-2".into()), true)]);
}

#[test]
fn stopping_past_the_threshold_leads_to_up_next_as_well() {
    let mut rig = with_next_episode();
    rig.server.hold("next_episode");
    rig.watch(episode_request("episode-1"));
    rig.at(95.0);
    // The lookup from before the end is still under way, so the end asks itself.
    rig.act(|player| player.stop());
    assert_eq!(rig.server.calls("next_episode").len(), 2);
    assert_eq!(rig.playback(), PlaybackState::Idle);
    assert!(rig.state().awaiting_next_episode, "the player surface stays up until Up Next opens");
    assert!(up_next(&rig.events()).is_empty());
    rig.release("next_episode");
    assert!(up_next(&rig.events()).is_empty(), "an answer to the earlier lookup is not this one's");
    rig.release("next_episode");
    assert_eq!(up_next(&rig.events()).len(), 1);
    assert!(!rig.state().awaiting_next_episode);
}

#[test]
fn stopping_early_waits_for_mpv_and_offers_nothing() {
    let mut rig = Rig::slow_to_stop();
    rig.watch(episode_request("episode-1"));
    rig.at(40.0);
    rig.act(|player| player.stop());
    assert_eq!((rig.mpv.stops(), rig.playback()), (1, PlaybackState::Playing));
    rig.act(|player| player.stop());
    assert_eq!(rig.mpv.stops(), 1, "one stop is enough");
    rig.finish_mpv();
    assert_eq!(rig.playback(), PlaybackState::Idle);
    assert!(rig.server.calls("next_episode").is_empty() && up_next(&rig.events()).is_empty());
    assert!(!rig.state().awaiting_next_episode);
}

#[test]
fn a_replacement_waits_until_mpv_let_go() {
    let mut rig = Rig::slow_to_stop();
    // After a stop that is still under way.
    rig.watch(episode_request("episode-1"));
    rig.at(40.0);
    rig.act(|player| player.stop());
    rig.play(movie_request("movie-2"));
    assert_eq!((rig.mpv.stops(), rig.mpv.starts()), (1, 1));
    rig.finish_mpv();
    assert_eq!((rig.playback(), rig.mpv.url().as_str()), (PlaybackState::Loading, "https://example.invalid/movie-2"));
    assert_eq!(rig.state().media.item_id, "movie-2");

    // Straight from one title to the next: no idle in between, and what mpv still reports about
    // the old one is not the new one's.
    rig.start_pictures();
    rig.server.take_reports();
    rig.play(movie_request("movie-3"));
    assert_eq!((rig.mpv.stops(), rig.mpv.starts()), (2, 2));
    assert_eq!(rig.server.reports(Report::Stop).len(), 1);
    rig.at(77.0);
    rig.end(EndFileReason::Stop);
    rig.finish_mpv();
    assert_eq!((rig.playback(), rig.mpv.url().as_str()), (PlaybackState::Loading, "https://example.invalid/movie-3"));
    assert_eq!(rig.state().position_seconds, 0.0);
    assert_eq!(rig.server.reports(Report::Stop).len(), 1);
    assert_eq!(after_movie(&rig.events()), 0);

    // Stopping while mpv makes room cancels the title that was to follow.
    rig.start_pictures();
    rig.play(movie_request("movie-4"));
    rig.act(|player| player.stop());
    rig.finish_mpv();
    assert_eq!((rig.playback(), rig.mpv.starts()), (PlaybackState::Idle, 3));
}

#[test]
fn a_new_title_brings_its_own_ids_and_tracks() {
    let mut rig = Rig::new();
    rig.watch(movie_request("movie-1"));
    rig.at(10.0);
    rig.server.set_info("episode-9", vec![source("file-9", vec![video(), audio(3, "eng"), subtitle(6, "eng", "")])]);
    rig.config.set_default_subtitle_track(bloom_config::config::TrackSelection::Language("eng"));
    rig.play(PlaybackRequest { season_id: "season-9".into(), library_id: "library-9".into(), series_id: "series-9".into(), ..episode_request("episode-9") });
    let state = rig.state();
    assert_eq!((state.media.item_id.as_str(), state.series_id.as_str(), state.season_id.as_str()), ("episode-9", "series-9", "season-9"));
    assert_eq!((state.media_source_id.as_str(), state.play_session_id.as_str()), ("file-9", "session-episode-9"));
    assert_eq!((state.audio_track, state.subtitle_track, state.position_seconds), (Some(3), Some(6), 0.0));
}

#[test]
fn a_stop_is_reported_once_with_the_last_position() {
    let mut rig = Rig::slow_to_stop();
    rig.watch(movie_request("movie-1"));
    rig.act(|player| { player.set_audio_track(Some(2)); player.set_subtitle_track(Some(4)); });
    rig.at(42.5);
    rig.server.take_reports();
    rig.act(|player| player.stop());
    rig.finish_mpv();
    let reports = rig.server.take_reports();
    assert_eq!(reports.iter().map(|report| report.event).collect::<Vec<_>>(), [Report::Progress, Report::Stop]);
    for report in &reports {
        assert_eq!((report.media.item_id.as_str(), report.position_ms), ("movie-1", Some(42_500)));
        assert_eq!((report.media_version_id.as_str(), report.playback_session_id.as_str()), ("file-1", "session-movie-1"));
        assert_eq!((report.audio_track_id.as_str(), report.subtitle_track_id.as_str()), ("2", "4"));
        assert!(report.can_seek && !report.is_paused);
    }
    assert_eq!(rig.playback(), PlaybackState::Idle);

    // A paused title says so.
    rig.watch(movie_request("movie-1"));
    rig.emit(BackendEvent::Paused(true));
    rig.server.take_reports();
    rig.act(|player| player.stop());
    let reports = rig.server.take_reports();
    assert_eq!(reports.len(), 2);
    assert!(reports.iter().all(|report| report.is_paused));
}

#[test]
fn the_end_of_the_file_makes_a_stop_an_ending() {
    // mpv's window was closed in the last second, and the end of the file arrives with it.
    let mut rig = with_next_episode();
    rig.watch(episode_request("episode-1"));
    rig.at(95.0);
    rig.player.stop();
    assert!(rig.step());
    rig.end(EndFileReason::Eof);
    assert_eq!(up_next(&rig.events()).len(), 1);
    assert_eq!(rig.playback(), PlaybackState::Idle);
}

#[test]
fn up_next_opens_before_the_player_surface_goes() {
    let mut rig = with_next_episode();
    rig.server.hold("next_episode");
    rig.watch_to_end(episode_request("episode-1"));
    rig.server.release("next_episode");
    rig.server.release("next_episode");
    let mut seen_with_event = None;
    while rig.step() {
        if !up_next(&rig.events()).is_empty() { seen_with_event = Some(rig.state().awaiting_next_episode); }
    }
    assert_eq!(seen_with_event, Some(true));
    assert!(!rig.state().awaiting_next_episode);
}

#[test]
fn a_failed_lookup_ends_the_wait() {
    let mut rig = Rig::new();
    rig.server.edit(|library| library.next = Err(offline()));
    rig.watch_to_end(episode_request("episode-1"));
    // The first lookup, before the end, failed quietly; the end asked again.
    assert_eq!(rig.server.calls("next_episode").len(), 2);
    assert!(!rig.state().awaiting_next_episode);
    assert!(up_next(&rig.events()).is_empty());

    // An answer from another server is none, and neither is the episode that just ended.
    rig.server.hold("next_episode");
    rig.server.edit(|library| library.next = Ok(Some(episode("episode-2", "season-1", 1, 2))));
    rig.watch_to_end(episode_request("episode-1"));
    rig.server.edit(|library| library.connection = "connection-2".into());
    rig.release("next_episode");
    rig.release("next_episode");
    assert!(up_next(&rig.events()).is_empty() && !rig.state().awaiting_next_episode);
    rig.server.stop_holding("next_episode");
    rig.server.edit(|library| library.next = Ok(Some(episode("episode-1", "season-1", 1, 1))));
    rig.watch_to_end(episode_request("episode-1"));
    assert!(up_next(&rig.events()).is_empty() && !rig.state().awaiting_next_episode);
}

#[test]
fn the_last_episode_opens_up_next_without_one() {
    let mut rig = Rig::new();
    rig.watch_to_end(episode_request("episode-1"));
    assert_eq!(up_next(&rig.events()), [(None, false)]);
}

#[test]
fn leaving_while_the_next_episode_is_looked_up_wins() {
    let mut rig = with_next_episode();
    rig.server.hold("next_episode");
    rig.watch_to_end(episode_request("episode-1"));
    rig.play(movie_request("movie-1"));
    rig.release("next_episode");
    rig.release("next_episode");
    assert!(up_next(&rig.events()).is_empty());
    assert_eq!(rig.state().media.item_id, "movie-1");
}

#[test]
fn a_finished_movie_opens_its_own_screen() {
    let mut rig = Rig::new();
    let overlay = Overlay { title: "Heat".into(), ..Overlay::default() };
    rig.watch(PlaybackRequest { overlay, ..movie_request("movie-1") });
    rig.at(95.0);
    // Stopping past the threshold counts as finishing.
    rig.act(|player| player.stop());
    let events = rig.events();
    let attempt = rig.state().attempt_id;
    assert!(events.iter().any(|event| matches!(event, PlayerEvent::AfterMovie(movie)
        if movie.media.item_id == "movie-1" && movie.name == "Heat" && movie.attempt_id == attempt)), "{events:?}");
    assert_eq!(rig.playback(), PlaybackState::Idle);
    assert!(up_next(&events).is_empty() && !rig.state().awaiting_next_episode);
    assert!(rig.server.calls("next_episode").is_empty());
}

#[test]
fn only_a_finished_movie_opens_that_screen() {
    let mut rig = Rig::new();
    // Stopped early.
    rig.watch(movie_request("movie-1"));
    rig.at(40.0);
    rig.act(|player| player.stop());
    assert_eq!(after_movie(&rig.events()), 0);
    // Failed near the end.
    rig.config.set_auto_recover_playback(false);
    rig.watch(movie_request("movie-1"));
    rig.at(95.0);
    rig.end(EndFileReason::Error);
    assert_eq!((rig.playback(), after_movie(&rig.events())), (PlaybackState::Error, 0));
    // Ended, and then it turned out to be an error.
    rig.watch(movie_request("movie-1"));
    rig.at(95.0);
    rig.queue(BackendEvent::PlaybackEnded { reason: EndFileReason::Eof, detail: String::new() });
    assert!(rig.step());
    rig.emit(BackendEvent::Error { kind: ErrorKind::Playback, message: "broken".into() });
    assert_eq!((rig.playback(), after_movie(&rig.events())), (PlaybackState::Error, 0));
    // A home video, and an extra.
    rig.watch_to_end(PlaybackRequest { is_movie: false, ..movie_request("video-1") });
    rig.watch_to_end(PlaybackRequest { content: ContentKind::Extra, ..movie_request("trailer-1") });
    assert_eq!(after_movie(&rig.events()), 0);
    // Replaced by another title.
    rig.watch(movie_request("movie-1"));
    rig.at(95.0);
    rig.play(movie_request("movie-2"));
    assert_eq!(after_movie(&rig.events()), 0);
}

#[test]
fn the_sleep_timer_ends_a_movie_without_its_screen() {
    let mut rig = Rig::new();
    rig.play(movie_request("movie-1"));
    rig.act(|player| player.set_sleep_timer(SleepTimer::EndOfItem));
    rig.start_pictures();
    rig.at(99.0);
    rig.end(EndFileReason::Eof);
    assert_eq!((after_movie(&rig.events()), rig.state().sleep_timer.choice), (0, SleepTimer::Off));
    // The countdown stopping it past the threshold: the same.
    rig.watch(movie_request("movie-1"));
    rig.at(95.0);
    rig.act(|player| player.set_sleep_timer(SleepTimer::Minutes(15)));
    rig.pass(15 * 60);
    assert!(rig.state().sleep_timer.grace_remaining_seconds.is_some());
    rig.pass(60);
    assert_eq!((rig.playback(), after_movie(&rig.events())), (PlaybackState::Idle, 0));
    // Without it the same end opens the screen.
    rig.watch_to_end(movie_request("movie-1"));
    assert_eq!(after_movie(&rig.events()), 1);
}

#[test]
fn an_extra_stays_off_its_titles_timeline() {
    let mut rig = with_next_episode();
    let extra = PlaybackRequest { content: ContentKind::Extra, start_ms: 60_000, ..episode_request("extra-1") };
    rig.watch(extra);
    let state = rig.state();
    assert!(state.series_id.is_empty() && state.season_id.is_empty());
    assert_eq!(rig.server.last_descriptor().selection.start_position_ms, 0);
    assert_eq!(state.end_of_item_label(), "End of this video");
    rig.act(|player| { player.set_audio_track(Some(2)); player.set_subtitle_track(Some(3)); player.set_subtitle_delay(250); });
    assert_eq!(rig.state().subtitle_delay_ms, 250);
    rig.at(95.0);
    rig.end(EndFileReason::Eof);
    assert!(rig.server.calls("next_episode").is_empty() && up_next(&rig.events()).is_empty());
    assert!(rig.tracks.get(TitleKind::Movie, "extra-1").is_empty());
    // A movie's are kept.
    rig.watch(movie_request("movie-1"));
    rig.act(|player| player.set_audio_track(Some(2)));
    assert!(!rig.tracks.get(TitleKind::Movie, "movie-1").is_empty());
}

#[test]
fn an_extra_stays_one_through_version_change_retry_and_recovery() {
    let mut rig = Rig::new();
    // From before extras kept no choices.
    let mut stale = rig.tracks.get(TitleKind::Movie, "extra-1");
    stale.subtitle_delay_ms = 500;
    rig.tracks.set(TitleKind::Movie, "extra-1", stale);
    rig.server.set_info("extra-1", vec![plain_source("small"), plain_source("large")]);
    rig.watch(PlaybackRequest { content: ContentKind::Extra, start_ms: 60_000, ..movie_request("extra-1") });
    assert_eq!((rig.state().content, rig.state().subtitle_delay_ms), (ContentKind::Extra, 0));
    rig.at(42.5);
    let other = rig.state().versions.iter().find(|version| !version.selected).unwrap().id.clone();
    rig.act(|player| player.switch_version(other.clone()));
    assert_eq!((rig.state().content, rig.state().media_source_id), (ContentKind::Extra, other));
    assert_eq!(rig.server.last_descriptor().selection.start_position_ms, 42_500);
    // Retry.
    rig.config.set_auto_recover_playback(false);
    rig.start_pictures();
    rig.at(12.0);
    rig.end(EndFileReason::Error);
    rig.act(|player| player.retry());
    assert_eq!((rig.state().content, rig.playback()), (ContentKind::Extra, PlaybackState::Loading));
    assert_eq!(rig.server.last_descriptor().selection.start_position_ms, 12_000);
    // Recovery.
    rig.config.set_auto_recover_playback(true);
    rig.start_pictures();
    rig.at(5.75);
    rig.emit(BackendEvent::Error { kind: ErrorKind::RecoverableStreamEnd, message: "http: Stream ends prematurely".into() });
    assert_eq!((rig.state().content, rig.playback()), (ContentKind::Extra, PlaybackState::Loading));
    assert_eq!(rig.server.last_descriptor().selection.start_position_ms, 5_750);
}

#[test]
fn every_active_state_can_end() {
    let mut rig = Rig::new();
    for steps in 0..4 {
        rig.play(movie_request("movie-1"));
        if steps > 0 { rig.at(0.0); }
        if steps > 1 { rig.emit(BackendEvent::PausedForCache(false)); }
        if steps > 2 { rig.emit(BackendEvent::Paused(true)); }
        let expected = [PlaybackState::Loading, PlaybackState::Buffering, PlaybackState::Playing, PlaybackState::Paused][steps];
        assert_eq!(rig.playback(), expected);
        rig.end(EndFileReason::Eof);
        assert_eq!(rig.playback(), PlaybackState::Idle, "from {expected:?}");
        // The loading and buffering timeouts went with it.
        rig.pass(120);
        assert_eq!(rig.playback(), PlaybackState::Idle);
    }
}

#[test]
fn quitting_waits_for_the_last_report() {
    let mut rig = Rig::slow_to_stop();
    rig.watch(movie_request("movie-1"));
    rig.at(20.0);
    rig.act(|player| player.set_volume(70));
    rig.server.hold("report");
    let (done, finished) = std::sync::mpsc::channel();
    rig.c.close(Box::new(move || done.send(()).unwrap()));
    rig.pump();
    assert_eq!(rig.config.playback_volume(), 70, "saved without waiting");
    rig.finish_mpv();
    assert!(finished.try_recv().is_err(), "the server was not told yet");
    rig.release("report");
    assert!(finished.try_recv().is_err());
    rig.release("report");
    assert!(finished.try_recv().is_ok());
    assert!(rig.c.has_left());
    assert_eq!(rig.server.reports(Report::Stop).last().unwrap().position_ms, Some(20_000));
    rig.play(movie_request("movie-2"));
    assert_eq!(rig.mpv.starts(), 1, "nothing starts any more");
}

#[test]
fn quitting_does_not_wait_for_ever() {
    let mut rig = Rig::slow_to_stop();
    rig.watch(movie_request("movie-1"));
    rig.server.hold("report");
    let quitting = std::thread::spawn({ let player = rig.player.clone(); move || player.shutdown(Duration::from_millis(50)) });
    while !quitting.is_finished() {
        rig.pump();
        std::thread::yield_now();
    }
    assert!(!quitting.join().unwrap(), "mpv and the server still owe an answer");
    rig.pump();
    assert!(rig.c.has_left(), "the player's thread ends all the same");
}
