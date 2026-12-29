//! Which tracks play, and what is remembered of the viewer's choice.

use bloom_config::config::TrackSelection;
use bloom_config::track_preferences::{TitleKind, TrackPick, TrackPreference};
use bloom_models::provider::{PlaybackReplanOperation, TrackPreferenceKind};
use bloom_models::{MediaItem, MediaSource, PlaybackDescriptor, PlaybackMethod};
use bloom_mpv::BackendEvent;
use bloom_policy::tracks::TrackKind;
use serde_json::json;

use super::rig::*;
use crate::PlaybackRequest;
use crate::state::{PlaybackState, PlayerEvent};

const ME: &str = "server|account|profile-1";

fn saved(rig: &Rig, season: &str) -> (TrackPreference, TrackPreference) {
    let saved = rig.tracks.get(TitleKind::Season, season);
    (saved.audio, saved.subtitle)
}
fn saved_audio(rig: &Rig, season: &str) -> TrackPick { saved(rig, season).0.pick }

/// What the server was told, as kind, title and track.
fn written(rig: &mut Rig) -> Vec<(TrackPreferenceKind, String, Option<i32>)> {
    rig.pass(2);
    rig.server.take_writes().into_iter().map(|write| (write.kind, write.content_id, write.stream_index)).collect()
}

/// `source` as a server that prefers English gives it.
fn english_by_default(mut source: MediaSource, index: i32) -> MediaSource {
    source.server_track_preferences.audio_stream_index = Some(index);
    source
}

fn languages(id: &str, languages: &[&str]) -> MediaSource {
    let streams = languages.iter().zip(0..).map(|(language, index)| audio(index, language));
    source(id, [video()].into_iter().chain(streams).collect())
}

fn asked_tracks(rig: &Rig) -> (Option<i32>, Option<i32>) {
    let selection = rig.server.last_descriptor().selection;
    (selection.audio_track, selection.subtitle_track)
}

#[test]
fn picks_are_saved_for_the_season_and_written_for_the_series() {
    let mut rig = Rig::new();
    rig.server.edit(|library| library.identity = Some(ME.into()));
    rig.watch(episode_request("episode-1"));
    // Stepping through a menu sends only the last pick of each kind.
    rig.act(|player| { player.set_subtitle_track(None); player.set_audio_track(Some(2)); player.set_subtitle_track(Some(4)); });
    assert!(rig.server.take_writes().is_empty());
    let mut writes = written(&mut rig);
    writes.sort_by_key(|(_, _, index)| *index);
    assert_eq!(writes, [(TrackPreferenceKind::Audio, "series-1".into(), Some(2)), (TrackPreferenceKind::Subtitle, "series-1".into(), Some(4))]);
    let (audio, subtitle) = saved(&rig, "season-1");
    assert_eq!((audio.pick, audio.language.as_str()), (TrackPick::Explicit(Some(2)), "jpn"));
    assert_eq!((subtitle.pick, subtitle.title.as_str()), (TrackPick::Explicit(Some(4)), "Signs"));

    // On a season page, before playback.
    rig.act(|player| player.choose_track(TitleKind::Season, "season-1", "series-1", TrackKind::Subtitle, plain_source("file-1"), None));
    assert_eq!(written(&mut rig), [(TrackPreferenceKind::Subtitle, "series-1".into(), None)]);
    assert_eq!(saved(&rig, "season-1").1.pick, TrackPick::Off);

    // Kept here only when the server's preferences are not used.
    rig.config.set_use_server_track_preferences(false);
    rig.act(|player| player.set_audio_track(Some(1)));
    assert!(written(&mut rig).is_empty());
    assert_eq!(saved_audio(&rig, "season-1"), TrackPick::Explicit(Some(1)));
    rig.config.set_use_server_track_preferences(true);

    // A movie keeps its own.
    rig.watch(movie_request("movie-1"));
    rig.act(|player| player.set_audio_track(Some(2)));
    assert_eq!(written(&mut rig), [(TrackPreferenceKind::Audio, "movie-1".into(), Some(2))]);
    assert_eq!(rig.tracks.get(TitleKind::Movie, "movie-1").audio.pick, TrackPick::Explicit(Some(2)));
    rig.act(|player| player.choose_track(TitleKind::Movie, "movie-2", "", TrackKind::Subtitle, plain_source("file-2"), Some(3)));
    assert_eq!(written(&mut rig), [(TrackPreferenceKind::Subtitle, "movie-2".into(), Some(3))]);
}

#[test]
fn writes_belong_to_the_account_that_picked() {
    let mut rig = Rig::new();
    let choose = |rig: &mut Rig, season: &'static str, series: &'static str, kind, index| {
        rig.act(|player| player.choose_track(TitleKind::Season, season, series, kind, plain_source("file-1"), index));
    };
    rig.server.edit(|library| library.identity = Some(ME.into()));
    choose(&mut rig, "season-1", "series-1", TrackKind::Audio, Some(1));
    rig.server.edit(|library| library.identity = Some("server|account|profile-2".into()));
    assert!(written(&mut rig).is_empty());
    assert_eq!(saved_audio(&rig, "season-1"), TrackPick::Explicit(Some(1)));
    // Turning the server's preferences off drops what waits.
    choose(&mut rig, "season-1", "series-1", TrackKind::Audio, Some(2));
    rig.config.set_use_server_track_preferences(false);
    rig.pump();
    rig.config.set_use_server_track_preferences(true);
    assert!(written(&mut rig).is_empty());
    // One per series and kind.
    choose(&mut rig, "season-1", "series-1", TrackKind::Audio, Some(2));
    choose(&mut rig, "season-9", "series-9", TrackKind::Audio, Some(1));
    choose(&mut rig, "season-1", "series-1", TrackKind::Subtitle, None);
    choose(&mut rig, "season-1", "series-1", TrackKind::Audio, Some(1));
    let mut writes: Vec<_> = written(&mut rig).into_iter().map(|(kind, id, index)| format!("{kind:?} {id} {index:?}")).collect();
    writes.sort();
    assert_eq!(writes, ["Audio series-1 Some(1)", "Audio series-9 Some(1)", "Subtitle series-1 None"]);
}

#[test]
fn a_pick_holds_in_other_files_and_after_a_stop() {
    let mut rig = Rig::new();
    rig.watch(episode_request("episode-1"));
    rig.act(|player| { player.set_audio_track(Some(2)); player.set_subtitle_track(Some(4)); player.stop(); });
    rig.play(episode_request("episode-1"));
    assert_eq!(asked_tracks(&rig), (Some(2), Some(4)));
    // The next file numbers its tracks otherwise, and its server prefers English.
    let next = source("file-2", vec![video(), audio(0, "jpn"), audio(5, "eng"), subtitle(6, "eng", "Signs"), subtitle(7, "eng", "Full")]);
    rig.server.set_info("episode-2", vec![english_by_default(next, 5)]);
    rig.play(episode_request("episode-2"));
    assert_eq!(asked_tracks(&rig), (Some(0), Some(6)));
    // Bloom choosing by itself is no pick.
    assert!(rig.tracks.get(TitleKind::Season, "season-7").is_empty());
}

#[test]
fn a_pick_goes_along_into_the_next_season_once_it_plays() {
    let mut rig = Rig::new();
    rig.server.set_info("s1e1", vec![languages("one", &["eng", "fre", "jpn"])]);
    rig.server.set_info("s2e1", vec![english_by_default(languages("two", &["jpn", "eng"]), 1)]);
    rig.server.edit(|library| library.next = Ok(Some(episode("s2e1", "season-2", 2, 1))));
    let carry = |rig: &Rig| rig.events().into_iter().find_map(|event| match event { PlayerEvent::UpNext { carry_season_id, .. } => Some(carry_season_id), _ => None }).unwrap();

    // Without a pick nothing is carried.
    rig.watch_to_end(episode_request("s1e1"));
    assert_eq!(carry(&rig), "");
    rig.watch(episode_request("s1e1"));
    rig.act(|player| player.set_audio_track(Some(2)));
    rig.at(99.0);
    rig.end(bloom_mpv::EndFileReason::Eof);
    assert_eq!(carry(&rig), "season-1");
    // The detail page and Up Next show the same tracks as playback will use.
    let shown = rig.player.resolve_tracks(&languages("two", &["jpn", "eng"]), TitleKind::Season, "season-2", "season-1", Default::default());
    assert_eq!(shown.audio.index, Some(0));
    rig.act(|player| player.play_next_episode(episode("s2e1", "season-2", 2, 1), "series-1", true));
    assert_eq!(asked_tracks(&rig).0, Some(0), "Japanese, by what it is");
    assert_eq!(saved_audio(&rig, "season-2"), TrackPick::Unset, "not before it plays");
    rig.start_pictures();
    assert_eq!(saved(&rig, "season-2").0, saved(&rig, "season-1").0);

    // A season with picks of its own keeps them.
    rig.act(|player| player.set_audio_track(Some(1)));
    rig.watch(episode_request("s1e1"));
    rig.at(99.0);
    rig.end(bloom_mpv::EndFileReason::Eof);
    rig.act(|player| player.play_next_episode(episode("s2e1", "season-2", 2, 1), "series-1", true));
    assert_eq!(asked_tracks(&rig).0, Some(1));
    // Within one season nothing has to be carried.
    rig.server.edit(|library| library.next = Ok(Some(episode("s1e2", "season-1", 1, 2))));
    rig.events();
    rig.watch_to_end(episode_request("s1e1"));
    assert_eq!(carry(&rig), "");
}

#[test]
fn only_what_a_season_lacks_is_carried() {
    let rig = Rig::new();
    let choose = |season: &str, kind: TrackKind, index: Option<i32>| {
        let mut saved = rig.tracks.get(TitleKind::Season, season);
        let preference = index.map_or(TrackPreference { pick: TrackPick::Off, ..TrackPreference::default() }, TrackPreference::explicit);
        match kind { TrackKind::Audio => saved.audio = preference, TrackKind::Subtitle => saved.subtitle = preference }
        rig.tracks.set(TitleKind::Season, season, saved);
    };
    choose("season-1", TrackKind::Audio, Some(2));
    choose("season-1", TrackKind::Subtitle, Some(4));
    choose("season-2", TrackKind::Audio, Some(1));
    let resolve = |season: &str| {
        let resolved = rig.player.resolve_tracks(&plain_source("file"), TitleKind::Season, season, "season-1", Default::default());
        (resolved.audio.index, resolved.subtitle.index)
    };
    assert_eq!(resolve("season-2"), (Some(1), Some(4)));
    assert_eq!(resolve("season-3"), (Some(2), Some(4)));
    choose("season-1", TrackKind::Subtitle, None);
    assert_eq!(resolve("season-3"), (Some(2), None), "off is a choice, too");
    choose("season-1", TrackKind::Subtitle, Some(4));
    choose("season-2", TrackKind::Subtitle, None);
    assert_eq!(resolve("season-2"), (Some(1), None), "and one that a carried pick does not replace");
    // A movie has no season before it.
    let movie = rig.player.resolve_tracks(&plain_source("file"), TitleKind::Movie, "season-3", "season-1", Default::default());
    assert_eq!(movie.audio.index, Some(1));
}

#[test]
fn an_episode_without_a_season_finds_it() {
    let mut rig = Rig::new();
    rig.server.edit(|library| library.seasons = Ok(vec![season("season-1", 1), season("season-2", 2)]));
    let file = || vec![english_by_default(languages("file", &["jpn", "eng"]), 1)];
    for id in ["s2e3", "s2e4", "s1e2", "s9e1", "jf"] { rig.server.set_info(id, file()); }
    rig.act(|player| player.choose_track(TitleKind::Season, "season-2", "series-1", TrackKind::Audio, languages("file", &["jpn", "eng"]), Some(0)));

    // A Silo card: its season is the series.
    rig.server.hold("seasons");
    let card = |id: &str, number| PlaybackRequest { season_id: "series-1".into(), season_number: number, ..episode_request(id) };
    rig.play(card("s2e3", Some(2)));
    assert!(rig.server.descriptors().is_empty(), "playback waits for the season");
    rig.server.stop_holding("seasons");
    rig.release("seasons");
    assert_eq!((rig.state().season_id.as_str(), asked_tracks(&rig).0), ("season-2", Some(0)));
    // Read once for a series. (Previous and Next ask for themselves.)
    let lookups = rig.server.calls("seasons").len();
    rig.server.hold("descriptor");
    rig.play(card("s2e4", Some(2)));
    assert_eq!((rig.server.calls("seasons").len(), asked_tracks(&rig).0), (lookups, Some(0)));
    // Without a number the episode's details have it.
    rig.server.edit(|library| library.items.insert("s1e2".into(), MediaItem { season_id: String::new(), parent_id: "series-1".into(), ..episode("s1e2", "", 1, 2) }));
    rig.play(card("s1e2", None));
    assert_eq!((rig.server.calls("item"), asked_tracks(&rig).0), (vec!["s1e2".to_owned()], Some(1)));
    // Not found: played without a season's choices, and never with the series'.
    rig.play(card("s9e1", None));
    assert_eq!(rig.server.last_descriptor().item_id, "s9e1");
    assert!(rig.tracks.get(TitleKind::Season, "series-1").is_empty());
    // A Jellyfin card names its season.
    rig.play(PlaybackRequest { season_number: Some(1), ..episode_request("jf") });
    assert_eq!((rig.server.calls("item").len(), rig.server.calls("seasons").len()), (2, lookups));
}

#[test]
fn lookups_that_never_answer_do_not_hold_playback() {
    let mut rig = Rig::new();
    rig.server.edit(|library| library.seasons = Ok(vec![season("season-2", 2)]));
    rig.server.hold("seasons");
    rig.server.hold("library_of");
    let request = || PlaybackRequest { season_id: String::new(), library_id: String::new(), season_number: Some(2), ..episode_request("s2e1") };
    rig.play(request());
    assert_eq!((rig.server.calls("seasons").len(), rig.server.calls("library_of").len()), (1, 1));
    rig.pass(7);
    assert_eq!(rig.mpv.starts(), 0);
    rig.pass(1);
    assert_eq!((rig.mpv.starts(), rig.state().season_id.as_str()), (1, ""));
    // The next playback asks again.
    rig.server.stop_holding("seasons");
    rig.server.stop_holding("library_of");
    rig.play(request());
    assert_eq!((rig.mpv.starts(), rig.state().season_id.as_str()), (2, "season-2"));
}

#[test]
fn choices_once_kept_for_the_series_move_to_the_season() {
    let mut rig = Rig::new();
    let source = languages("file", &["jpn", "eng"]);
    rig.act(|player| player.choose_track(TitleKind::Season, "series-1", "series-1", TrackKind::Audio, source.clone(), Some(0)));
    let mut old = rig.tracks.get(TitleKind::Season, "series-1");
    old.subtitle = TrackPreference::explicit(6);
    rig.tracks.set(TitleKind::Season, "series-1", old.clone());
    let mut own = rig.tracks.get(TitleKind::Season, "season-2");
    own.subtitle = TrackPreference::explicit(3);
    rig.tracks.set(TitleKind::Season, "season-2", own.clone());
    rig.server.edit(|library| library.seasons = Ok(vec![season("season-2", 2)]));
    rig.server.set_info("s2e1", vec![english_by_default(source, 1)]);
    rig.play(PlaybackRequest { season_id: "series-1".into(), season_number: Some(2), ..episode_request("s2e1") });
    assert_eq!(saved(&rig, "season-2"), (old.audio, own.subtitle));
    assert!(rig.tracks.get(TitleKind::Season, "series-1").is_empty());
    assert_eq!(asked_tracks(&rig).0, Some(0));
}

#[test]
fn mpv_gets_its_own_track_numbers() {
    let mut rig = Rig::new();
    let file = source("file", vec![video(), audio(5, "eng"), audio(7, "jpn"), subtitle(8, "eng", ""), subtitle(10, "fre", ""), subtitle(11, "ger", ""), subtitle(14, "spa", "")]);
    rig.server.set_info("episode-1", vec![file]);
    let mut own = rig.tracks.get(TitleKind::Season, "season-1");
    (own.audio, own.subtitle) = (TrackPreference::explicit(7), TrackPreference::explicit(11));
    rig.tracks.set(TitleKind::Season, "season-1", own);
    rig.play(episode_request("episode-1"));
    // mpv's own first choices mean nothing.
    rig.emit(BackendEvent::AudioTrack(Some(1)));
    rig.at(0.0);
    assert!(rig.mpv.was_set("aid", json!(2)) && rig.mpv.was_set("sid", json!(3)));
    rig.emit(BackendEvent::PausedForCache(false));
    rig.mpv.take_commands();
    rig.act(|player| { player.set_audio_track(Some(5)); player.set_subtitle_track(Some(14)); player.set_subtitle_track(None); });
    assert!(rig.mpv.was_set("aid", json!(1)) && rig.mpv.was_set("sid", json!(4)) && rig.mpv.was_set("sid", json!("no")));
    assert_eq!((saved_audio(&rig, "season-1"), saved(&rig, "season-1").1.pick), (TrackPick::Explicit(Some(5)), TrackPick::Off));

    // Cycling happens in mpv, which reports what came of it.
    rig.act(|player| { player.cycle_audio_track(); player.cycle_subtitle_track(); });
    assert!(rig.mpv.was_told(&json!(["cycle", "audio"])) && rig.mpv.was_told(&json!(["cycle", "sub"])));
    rig.emit(BackendEvent::AudioTrack(Some(2)));
    rig.emit(BackendEvent::SubtitleTrack(Some(2)));
    assert_eq!((rig.state().audio_track, rig.state().subtitle_track), (Some(7), Some(10)));
    assert_eq!((saved_audio(&rig, "season-1"), saved(&rig, "season-1").1.pick), (TrackPick::Explicit(Some(7)), TrackPick::Explicit(Some(10))));
}

#[test]
fn the_viewers_defaults_apply_without_a_pick() {
    let mut rig = Rig::new();
    rig.config.set_default_audio_track(TrackSelection::Language("jpn"));
    rig.config.set_default_subtitle_track(TrackSelection::Language("eng"));
    rig.play(episode_request("episode-1"));
    assert_eq!(asked_tracks(&rig), (Some(2), Some(3)));
    rig.act(|player| player.choose_track(TitleKind::Season, "season-1", "series-1", TrackKind::Audio, plain_source("file-1"), Some(1)));
    rig.play(episode_request("episode-1"));
    assert_eq!(asked_tracks(&rig), (Some(1), Some(3)));
}

#[test]
fn subtitle_timing_is_kept_for_the_season() {
    let mut rig = Rig::new();
    rig.watch(episode_request("episode-1"));
    rig.act(|player| player.set_subtitle_delay(-42));
    assert_eq!(rig.state().subtitle_delay_ms, -42);
    assert!(rig.mpv.was_set("sub-delay", json!(-0.042)));
    assert_eq!(rig.tracks.get(TitleKind::Season, "season-1").subtitle_delay_ms, -42);
    rig.mpv.take_commands();
    rig.watch(episode_request("episode-2"));
    assert!(rig.mpv.was_set("sub-delay", json!(-0.042)));
    rig.act(|player| player.reset_subtitle_delay());
    assert!(rig.mpv.was_set("sub-delay", json!(0.0)));
    assert!(rig.tracks.get(TitleKind::Season, "season-1").is_empty());
}

// --- Streams that carry one audio track ---

/// A stream of `file` with only `track` in it.
fn pinned(track: i32) -> PlaybackDescriptor {
    let mut descriptor = PlaybackDescriptor { playback_session_id: "session-episode-1".into(), duration_ms: 100_000, selected_audio_track_id: track.to_string(), ..Default::default() };
    descriptor.stream.url = format!("https://silo.example.test/episode-1/{track}.m3u8").parse().ok();
    descriptor.stream.method = PlaybackMethod::DirectStream;
    descriptor.stream.pins_audio_track = true;
    descriptor.stream.pinned_audio_track_id = track.to_string();
    descriptor
}

fn watching_pinned(track: i32) -> Rig {
    let mut rig = Rig::new();
    rig.server.set_info("episode-1", vec![english_by_default(languages("file-1", &["eng", "jpn", "fre", "ger"]), track)]);
    rig.server.edit(|library| {
        library.identity = Some(ME.into());
        library.describe = Some(Box::new(move |_| Ok(pinned(track))));
        library.replan = Some(Err(offline()));
    });
    rig.server.hold("replan");
    rig.watch(episode_request("episode-1"));
    assert_eq!(rig.state().audio_track, Some(track));
    rig
}

fn audio_writes(rig: &mut Rig) -> Vec<Option<i32>> { written(rig).into_iter().map(|(_, _, index)| index).collect() }

impl Rig {
    /// The server answers the oldest change of streams, and mpv opens what it gave.
    fn grant(&mut self, track: i32) {
        self.server.edit(|library| library.replan = Some(Ok(pinned(track))));
        self.release("replan");
        self.emit(BackendEvent::FileLoaded);
    }
    fn refuse(&mut self) {
        self.server.edit(|library| library.replan = Some(Err(offline())));
        self.release("replan");
    }
}

#[test]
fn a_pick_that_needs_a_new_stream_is_written_when_it_plays() {
    let mut rig = watching_pinned(0);
    rig.act(|player| player.set_audio_track(Some(2)));
    let asked = rig.server.replans().pop().unwrap();
    assert_eq!((asked.operation, asked.audio_track_index), (PlaybackReplanOperation::TrackChange, Some(2)));
    assert!(audio_writes(&mut rig).is_empty());
    assert_eq!(saved_audio(&rig, "season-1"), TrackPick::Explicit(Some(2)));
    rig.grant(2);
    assert!(rig.mpv.url() == "https://silo.example.test/episode-1/0.m3u8" && rig.mpv.starts() == 1);
    assert_eq!(rig.mpv.named("loadfile")[0][1], "https://silo.example.test/episode-1/2.m3u8");
    assert_eq!(audio_writes(&mut rig), [Some(2)]);

    // One the server refuses never reaches it, and the one before holds.
    rig.act(|player| player.set_audio_track(Some(3)));
    assert!(audio_writes(&mut rig).is_empty());
    rig.refuse();
    assert_eq!((rig.state().audio_track, saved_audio(&rig, "season-1")), (Some(2), TrackPick::Explicit(Some(2))));
    assert!(audio_writes(&mut rig).is_empty());
}

#[test]
fn what_replaces_a_refused_pick_is_what_plays() {
    // Bloom's own choice is not turned into a pick.
    let mut rig = watching_pinned(0);
    rig.act(|player| player.set_audio_track(Some(2)));
    rig.refuse();
    assert_eq!((rig.state().audio_track, saved_audio(&rig, "season-1")), (Some(0), TrackPick::Unset));
    // Granted, but with the old track: the same.
    rig.act(|player| player.set_audio_track(Some(2)));
    rig.grant(0);
    assert_eq!((rig.state().audio_track, saved_audio(&rig, "season-1")), (Some(0), TrackPick::Unset));
    assert!(audio_writes(&mut rig).is_empty());
    // With yet another one: that is what the season keeps, and nothing the server has to hear.
    rig.act(|player| player.set_audio_track(Some(2)));
    rig.grant(1);
    assert_eq!((rig.state().audio_track, saved(&rig, "season-1").0.language.as_str()), (Some(1), "jpn"));
    assert!(audio_writes(&mut rig).is_empty());
}

#[test]
fn a_second_pick_waits_for_the_first() {
    let mut rig = watching_pinned(0);
    rig.act(|player| { player.set_audio_track(Some(2)); player.set_audio_track(Some(3)); });
    assert_eq!(rig.server.replans().len(), 1);
    rig.grant(2);
    assert_eq!((rig.server.replans().len(), rig.state().audio_track), (2, Some(3)));
    rig.refuse();
    assert_eq!((rig.state().audio_track, saved_audio(&rig, "season-1")), (Some(2), TrackPick::Explicit(Some(2))));
    assert_eq!(audio_writes(&mut rig), [Some(2)]);
}

#[test]
fn an_answer_does_not_undo_a_later_choice() {
    let mut rig = watching_pinned(3);
    rig.act(|player| { player.set_audio_track(Some(1)); player.set_audio_track(None); });
    rig.refuse();
    assert_eq!(rig.state().audio_track, None);
}

#[test]
fn a_pick_still_waiting_when_playback_ends_was_never_confirmed() {
    let mut rig = watching_pinned(0);
    rig.act(|player| { player.set_audio_track(Some(2)); player.stop(); });
    rig.grant(2);
    assert_eq!(rig.playback(), PlaybackState::Idle);
    assert!(audio_writes(&mut rig).is_empty());
    assert!(rig.mpv.named("loadfile").is_empty());
}
