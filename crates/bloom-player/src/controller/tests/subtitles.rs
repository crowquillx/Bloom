//! Subtitles beside the stream: finding them, loading them once they are picked, downloads made
//! while watching, and copies the server timed anew.

use std::sync::{Arc, Mutex};

use bloom_config::config::TrackSelection;
use bloom_config::track_preferences::{DelayOverride, TitleKind, TrackPick, TrackPreference};
use bloom_models::provider::PlaybackReplanOperation;
use bloom_models::{DownloadedSubtitle, MediaStream, PlaybackDescriptor, PlaybackMethod, PlaybackTrack};
use bloom_mpv::BackendEvent;
use serde_json::{Value, json};
use url::Url;

use super::rig::*;
use crate::{SubtitleReload, TrackOverrides};
use crate::controller::subtitles::SIDECAR_BASE;
use crate::state::{PlaybackState, PlayerEvent};

const SYNC_KEY: &str = "file-1:external-1";

fn url(text: &str) -> Url { text.parse().unwrap() }

/// A subtitle file beside the stream.
fn file(id: &str, source_index: Option<i32>, language: &str) -> PlaybackTrack {
    PlaybackTrack {
        track_id: id.into(),
        source_index,
        language: language.into(),
        is_external: true,
        external_url: Some(url(&format!("https://example.invalid/{id}.vtt"))),
        ..Default::default()
    }
}

/// An episode with these files beside its stream; `selected` names the one that plays.
fn watching(streams: Vec<MediaStream>, files: Vec<PlaybackTrack>, selected: &str) -> Rig {
    let mut rig = Rig::new();
    let selected = selected.to_owned();
    rig.server.set_info("episode-1", vec![source("source-1", streams)]);
    rig.server.edit(|library| {
        library.describe = Some(Box::new(move |request| Ok(PlaybackDescriptor { subtitle_tracks: files.clone(), selected_subtitle_track_id: selected.clone(), ..describe(request) })));
    });
    rig.watch(episode_request("episode-1"));
    rig
}

fn saved(rig: &Rig) -> TrackPreference { rig.tracks.get(TitleKind::Season, "season-1").subtitle }

impl Rig {
    fn sid(&mut self, sid: Option<i64>) { self.emit(BackendEvent::SubtitleTrack(sid)); }
    fn subtitle(&self) -> Option<i32> { self.state().subtitle_track }
    fn sub_adds(&self) -> Vec<Value> { self.mpv.named("sub-add") }
    fn sub_removes(&self) -> Vec<Value> { self.mpv.named("sub-remove") }

    fn reload(&mut self) -> SubtitleReload {
        let answer = Arc::new(Mutex::new(None));
        self.act({ let answer = answer.clone(); move |player| player.reload_selected_subtitle(move |result| *answer.lock().unwrap() = Some(result)) });
        let result = answer.lock().unwrap().take();
        result.unwrap()
    }

    fn sub_delay(&self) -> f64 {
        self.mpv.named("set_property").iter().rev().find(|command| command[1] == "sub-delay").and_then(|command| command[2].as_f64()).unwrap()
    }
}

// --- Files beside the stream ---

#[test]
fn a_file_keeps_the_entry_of_its_stream() {
    let external = MediaStream { is_external: true, ..subtitle(7, "eng", "") };
    let mut rig = watching(vec![video(), audio(1, "eng"), external, subtitle(2, "eng", ""), subtitle(3, "eng", "")], vec![file("0", Some(7), "eng"), file("5", None, "eng")], "0");
    let state = rig.state();
    let menu: Vec<_> = state.subtitle_tracks.iter().map(|track| (track.index, track.is_external)).collect();
    assert_eq!(menu, [(7, true), (2, false), (3, false), (SIDECAR_BASE, true)]);
    assert_eq!(state.subtitle_tracks[0].external_url, Some(url("https://example.invalid/0.vtt")));
    assert_eq!(state.subtitle_track, Some(7));
    // mpv numbers only the subtitles inside the file.
    rig.act(|player| player.set_subtitle_track(Some(2)));
    assert!(rig.mpv.was_set("sid", json!(1)));
    rig.act(|player| player.set_subtitle_track(Some(3)));
    assert!(rig.mpv.was_set("sid", json!(2)));
}

#[test]
fn only_the_picked_file_is_loaded() {
    let external = |index, language: &str| MediaStream { is_external: true, display_title: format!("{language} - SRT"), ..subtitle(index, language, "") };
    let titled = |id: &str, index, language: &str| PlaybackTrack { display_title: format!("{language} - SRT"), ..file(id, Some(index), language) };
    let mut rig = watching(
        vec![video(), audio(1, "eng"), subtitle(2, "jpn", ""), external(3, "eng"), external(4, "fra")],
        vec![titled("3", 3, "eng"), titled("4", 4, "fra")], "3",
    );
    assert_eq!(rig.state().subtitle_tracks.iter().map(|track| track.index).collect::<Vec<_>>(), [2, 3, 4]);
    let first = json!(["sub-add", "https://example.invalid/3.vtt", "select", "eng - SRT", "eng"]);
    assert_eq!(rig.sub_adds(), std::slice::from_ref(&first));
    rig.sid(Some(2));
    assert_eq!(rig.subtitle(), Some(3));

    rig.mpv.take_commands();
    rig.act(|player| player.set_subtitle_track(Some(4)));
    assert_eq!(rig.sub_adds(), [json!(["sub-add", "https://example.invalid/4.vtt", "select", "fra - SRT", "fra"])]);
    rig.sid(Some(3));
    assert_eq!(rig.subtitle(), Some(4));
    // Loaded once is enough.
    rig.mpv.take_commands();
    rig.act(|player| player.set_subtitle_track(Some(3)));
    assert!(rig.sub_adds().is_empty() && rig.mpv.was_set("sid", json!(2)));
    rig.act(|player| player.set_subtitle_track(Some(2)));
    assert!(rig.mpv.was_set("sid", json!(1)));
}

#[test]
fn a_file_mpv_never_took_is_offered_again() {
    let mut rig = watching(vec![video(), audio(1, "eng"), subtitle(2, "eng", "")], vec![file("0", None, "eng")], "");
    assert!(rig.sub_adds().is_empty());
    let pick = |rig: &mut Rig, index| { rig.mpv.take_commands(); rig.act(|player| player.set_subtitle_track(index)); rig.sub_adds().len() };
    assert_eq!(pick(&mut rig, Some(SIDECAR_BASE)), 1);
    assert_eq!(pick(&mut rig, None), 0);
    assert_eq!(pick(&mut rig, Some(SIDECAR_BASE)), 1);
    // A pick of it is no pick for the season: another episode has no such number.
    assert_eq!(saved(&rig).pick, TrackPick::Off);
}

#[test]
fn an_added_file_shows_at_once() {
    let mut rig = Rig::new();
    rig.act(|player| player.add_external_subtitle(url("https://example.invalid/early.srt"), "", ""));
    rig.watch(episode_request("episode-1"));
    rig.act(|player| player.add_external_subtitle(url("https://example.invalid/mine.srt"), " ", "eng"));
    assert_eq!(rig.sub_adds(), [json!(["sub-add", "https://example.invalid/mine.srt", "select", "External subtitle", "eng"])]);
    rig.sid(Some(3));
    assert_eq!(rig.subtitle(), Some(SIDECAR_BASE));
    assert!(rig.events().contains(&PlayerEvent::ExternalSubtitleLoaded { index: SIDECAR_BASE }));
}

// --- Downloads ---

fn stream_download(index: i32) -> DownloadedSubtitle {
    DownloadedSubtitle {
        url: Some(url(&format!("https://jellyfin.example.test/Subtitles/{index}/Stream.srt"))),
        title: "English - SRT - External".into(),
        language: "eng".into(),
        source_index: Some(index),
        stream_title: "SDH".into(),
        codec: "srt".into(),
        is_hearing_impaired: true,
        ..Default::default()
    }
}

/// One that only the server's list of downloads knows.
fn stored_download(id: &str) -> DownloadedSubtitle {
    DownloadedSubtitle {
        url: Some(url(&format!("https://silo.example.test/subtitles/0.vtt?downloaded_subtitle_id={id}"))),
        title: "Release".into(),
        language: "en".into(),
        format: "vtt".into(),
        stored_id: id.into(),
        sync_key: format!("stored-{id}"),
        ..Default::default()
    }
}

fn outcomes(rig: &Rig) -> Vec<PlayerEvent> {
    rig.events().into_iter().filter(|event| matches!(event, PlayerEvent::DownloadedSubtitleLoaded { .. } | PlayerEvent::DownloadedSubtitleFailed { .. })).collect()
}

fn watching_german() -> Rig {
    let mut rig = watching(vec![video(), audio(0, "jpn"), subtitle(1, "ger", "")], vec![], "");
    rig.act(|player| player.set_subtitle_track(None));
    // As before the viewer picked anything.
    rig.tracks.set(TitleKind::Season, "season-1", Default::default());
    rig.mpv.take_commands();
    rig
}

#[test]
fn a_download_is_saved_once_it_shows() {
    let mut rig = watching_german();
    rig.act(|player| player.add_downloaded_subtitle(stream_download(4), true));
    assert_eq!(rig.sub_adds(), [json!(["sub-add", "https://jellyfin.example.test/Subtitles/4/Stream.srt", "select", "English - SRT - External", "eng"])]);
    let state = rig.state();
    assert_eq!(state.subtitle_track, Some(4));
    assert!(state.subtitle_tracks.iter().any(|track| track.index == 4 && track.is_external && track.is_downloaded));
    assert_eq!((outcomes(&rig), saved(&rig).pick), (vec![], TrackPick::Unset));
    rig.sid(Some(2));
    assert_eq!((outcomes(&rig), rig.subtitle()), (vec![PlayerEvent::DownloadedSubtitleLoaded { index: 4 }], Some(4)));
    let pick = saved(&rig);
    assert_eq!((pick.pick, pick.language.as_str(), pick.title.as_str(), pick.codec.as_str()), (TrackPick::Explicit(Some(4)), "eng", "SDH", "srt"));
    assert!(pick.hearing_impaired && !pick.forced_only);

    // One that is no stream of the file is saved by its language and kind, and never written to
    // the server, which could not find it.
    rig.server.edit(|library| library.identity = Some("server|account|profile".into()));
    rig.act(|player| player.add_downloaded_subtitle(stored_download("7"), true));
    let index = rig.subtitle().unwrap();
    assert!(index <= -2000 && outcomes(&rig).is_empty());
    rig.sid(Some(3));
    assert_eq!(outcomes(&rig), [PlayerEvent::DownloadedSubtitleLoaded { index }]);
    let pick = saved(&rig);
    assert_eq!((pick.pick, pick.language.as_str(), pick.hearing_impaired, pick.forced_only), (TrackPick::Explicit(None), "en", false, false));
    rig.pass(3);
    assert!(rig.server.take_writes().is_empty());

    // Another episode has no download, but an English subtitle of its own.
    let forced = MediaStream { is_forced: true, ..subtitle(2, "eng", "") };
    let next = source("two", vec![video(), audio(1, "jpn"), forced, subtitle(3, "ger", ""), subtitle(4, "eng", "")]);
    let tracks = rig.player.resolve_tracks(&next, TitleKind::Season, "season-1", "", TrackOverrides::default());
    assert_eq!(tracks.subtitle.index, Some(4));
}

#[test]
fn a_download_that_does_not_load_changes_nothing() {
    let mut rig = watching_german();
    rig.act(|player| player.set_subtitle_track(Some(1)));
    rig.tracks.set(TitleKind::Season, "season-1", Default::default());
    rig.act(|player| player.add_downloaded_subtitle(stored_download("3"), true));
    let index = rig.subtitle().unwrap();
    rig.pass(14);
    assert!(outcomes(&rig).is_empty());
    rig.pass(1);
    assert_eq!(outcomes(&rig), [PlayerEvent::DownloadedSubtitleFailed { index, message: "The downloaded subtitle could not be loaded.".into() }]);
    assert_eq!((rig.subtitle(), saved(&rig).pick), (Some(1), TrackPick::Unset));
    // It comes after all.
    rig.sid(Some(4));
    assert_eq!((outcomes(&rig), saved(&rig).pick), (vec![], TrackPick::Unset));
}

#[test]
fn a_pick_made_meanwhile_wins_over_a_download() {
    let mut rig = watching_german();
    rig.act(|player| player.set_subtitle_track(Some(1)));
    let picked = saved(&rig);
    // The server took its time: the file is only listed.
    rig.mpv.take_commands();
    rig.act(|player| player.add_downloaded_subtitle(stream_download(5), false));
    assert!(rig.sub_adds().is_empty() && outcomes(&rig).is_empty());
    assert!(rig.state().subtitle_tracks.iter().any(|track| track.index == 5));
    assert_eq!((rig.subtitle(), saved(&rig)), (Some(1), picked));
    // Or mpv did.
    rig.act(|player| player.add_downloaded_subtitle(stored_download("8"), true));
    let index = rig.subtitle().unwrap();
    rig.act(|player| player.set_subtitle_track(Some(1)));
    assert_eq!(outcomes(&rig), [PlayerEvent::DownloadedSubtitleFailed { index, message: String::new() }]);
    assert_eq!(rig.subtitle(), Some(1));
}

/// Silo's stream after a change: subtitles off, and the download listed at `position`.
fn silo_stream(position: Option<u32>) -> PlaybackDescriptor {
    let mut descriptor = PlaybackDescriptor { playback_session_id: "session-episode-1".into(), duration_ms: 1_000_000, ..Default::default() };
    descriptor.stream.url = Some(url(&format!("https://silo.example.test/stream/{}/master.m3u8", position.unwrap_or(0))));
    descriptor.stream.method = PlaybackMethod::DirectStream;
    descriptor.stream.seek_requires_reanchor = true;
    descriptor.stream.carries_source_tracks = false;
    descriptor.stream.delivered_audio_tracks = vec![0];
    descriptor.stream.pins_audio_track = true;
    descriptor.stream.pinned_audio_track_id = "0".into();
    descriptor.subtitle_tracks = position.into_iter().map(|position| PlaybackTrack {
        track_id: position.to_string(),
        language: "en".into(),
        display_title: "Release".into(),
        is_external: true,
        external_url: Some(url(&format!("https://silo.example.test/subtitles/{position}.vtt?downloaded_subtitle_id=7"))),
        stored_subtitle_id: "7".into(),
        ..Default::default()
    }).collect();
    descriptor
}

#[test]
fn a_download_replaces_a_burned_in_subtitle_and_outlives_new_streams() {
    let mut rig = Rig::new();
    rig.server.set_info("episode-1", vec![source("source-1", vec![video(), audio(0, "jpn"), audio(2, "eng"), subtitle(1, "ger", "")])]);
    rig.server.edit(|library| {
        library.describe = Some(Box::new(|_| {
            let mut descriptor = silo_stream(None);
            descriptor.stream.subtitle_burned_in = true;
            descriptor.stream.pins_subtitle_track = true;
            descriptor.stream.pinned_subtitle_track_id = "1".into();
            descriptor.selected_subtitle_track_id = "0".into();
            descriptor.subtitle_tracks = vec![PlaybackTrack { track_id: "0".into(), source_index: Some(1), ..Default::default() }];
            Ok(descriptor)
        }));
        library.replan = Some(Ok(silo_stream(Some(3))));
    });
    rig.config.set_default_subtitle_track(TrackSelection::Language("ger"));
    rig.server.hold("replan");
    rig.watch(episode_request("episode-1"));
    assert!(rig.state().subtitle_is_burned_in);
    assert_eq!(rig.subtitle(), Some(1));

    // The one in the picture goes first, with a new stream; nothing is drawn over it.
    rig.mpv.take_commands();
    rig.act(|player| player.add_downloaded_subtitle(stored_download("7"), true));
    let index = rig.subtitle().unwrap();
    let asked = rig.server.replans();
    assert_eq!((asked.len(), asked[0].operation), (1, PlaybackReplanOperation::TrackChange));
    assert!(rig.sub_adds().is_empty() && index <= -2000);
    assert_eq!(saved(&rig).pick, TrackPick::Unset);
    // The new stream lists the download by itself; the menu shows it once.
    let listed_once = |rig: &Rig| {
        let state = rig.state();
        let entries: Vec<_> = state.subtitle_tracks.iter().filter(|track| track.stored_subtitle_id == "7").map(|track| track.index).collect();
        assert_eq!((entries, state.subtitle_track), (vec![index], Some(index)));
    };
    rig.release("replan");
    listed_once(&rig);
    let loads = |rig: &mut Rig, position: u32| {
        rig.mpv.take_commands();
        rig.emit(BackendEvent::FileLoaded);
        let adds = rig.sub_adds();
        assert_eq!(adds.len(), 1);
        assert_eq!((adds[0][1].as_str().unwrap(), &adds[0][2]), (format!("https://silo.example.test/subtitles/{position}.vtt?downloaded_subtitle_id=7").as_str(), &json!("select")));
    };
    loads(&mut rig, 3);
    rig.sid(Some(1));
    assert_eq!(outcomes(&rig), [PlayerEvent::DownloadedSubtitleLoaded { index }]);
    assert_eq!((saved(&rig).pick, saved(&rig).language.as_str()), (TrackPick::Explicit(None), "en"));

    // A seek gives it another place in the server's list.
    rig.server.edit(|library| library.replan = Some(Ok(silo_stream(Some(5)))));
    rig.act(|player| player.seek(600.0));
    rig.release("replan");
    listed_once(&rig);
    loads(&mut rig, 5);
    // A change of audio keeps it although the server lists none: it loads from where it came.
    rig.server.edit(|library| {
        let mut unlisted = silo_stream(None);
        unlisted.stream.delivered_audio_tracks = vec![2];
        unlisted.selected_audio_track_id = "2".into();
        library.replan = Some(Ok(unlisted));
    });
    rig.act(|player| player.set_audio_track(Some(2)));
    rig.release("replan");
    listed_once(&rig);
    loads(&mut rig, 0);
}

// --- Copies the server timed anew ---

/// Watches with an external subtitle that is loaded as mpv's number 3.
fn watching_syncable() -> Rig {
    let timed = |id: &str, key: &str, language: &str| PlaybackTrack { sync_key: key.into(), ..file(id, None, language) };
    let mut rig = watching(
        vec![video(), audio(1, "eng"), subtitle(2, "eng", "")],
        vec![timed("first", SYNC_KEY, "eng"), timed("other", "file-1:external-2", "ita"), file("plain", None, "fre")], "first",
    );
    rig.sid(Some(3));
    assert_eq!(rig.subtitle(), Some(SIDECAR_BASE));
    rig.mpv.take_commands();
    rig.events();
    rig
}

fn reloads(rig: &Rig) -> Vec<bool> { rig.events().into_iter().filter_map(|event| match event { PlayerEvent::SubtitleReloaded { ok } => Some(ok), _ => None }).collect() }

#[test]
fn a_retimed_subtitle_replaces_itself_without_a_gap() {
    let mut rig = watching_syncable();
    rig.act(|player| player.set_subtitle_delay(2300));
    assert_eq!(rig.reload(), SubtitleReload::Started);
    assert_eq!(rig.reload(), SubtitleReload::Deferred);
    assert_eq!(rig.sub_adds(), [json!(["sub-add", "https://example.invalid/first.vtt", "select", "eng", "eng"])]);
    // Off and the old copy pass by in between and end nothing.
    rig.sid(None);
    rig.sid(Some(3));
    assert!(rig.subtitle() == Some(SIDECAR_BASE) && rig.sub_removes().is_empty() && reloads(&rig).is_empty());
    assert_eq!(rig.state().subtitle_delay_ms, 2300);
    rig.sid(Some(7));
    assert_eq!((rig.sub_removes(), reloads(&rig), rig.subtitle()), (vec![json!(["sub-remove", 3])], vec![true], Some(SIDECAR_BASE)));

    // The correction comes from the server now: this subtitle has its own delay, and the season
    // keeps the other.
    let season = |rig: &Rig| {
        let saved = rig.tracks.get(TitleKind::Season, "season-1");
        (saved.subtitle_delay_ms, saved.delay_overrides().to_vec())
    };
    let own = |delay_ms| vec![DelayOverride { sync_key: SYNC_KEY.into(), delay_ms }];
    rig.act(|player| player.set_subtitle_delay_override(SYNC_KEY, Some(0)));
    assert_eq!((rig.state().subtitle_delay_ms, season(&rig)), (0, (2300, own(0))));
    rig.act(|player| player.adjust_subtitle_delay(100));
    assert_eq!((rig.state().subtitle_delay_ms, season(&rig)), (100, (2300, own(100))));
    rig.act(|player| player.set_subtitle_track(Some(SIDECAR_BASE - 1)));
    assert_eq!(rig.state().subtitle_delay_ms, 2300);
    rig.act(|player| player.set_subtitle_track(Some(SIDECAR_BASE)));
    assert_eq!(rig.state().subtitle_delay_ms, 100);
    rig.act(|player| player.set_subtitle_delay_override(SYNC_KEY, None));
    assert_eq!((rig.state().subtitle_delay_ms, season(&rig)), (2300, (2300, vec![])));
}

#[test]
fn a_reload_that_fails_keeps_the_old_copy() {
    let mut rig = watching_syncable();
    assert_eq!(rig.reload(), SubtitleReload::Started);
    rig.mpv.take_commands();
    rig.pass(10);
    assert_eq!((rig.sub_removes(), reloads(&rig), rig.subtitle()), (vec![], vec![false], Some(SIDECAR_BASE)));
    assert!(rig.mpv.was_set("sid", json!(3)));
    // A copy that comes after all goes again.
    rig.mpv.take_commands();
    rig.sid(Some(9));
    assert_eq!(rig.sub_removes(), [json!(["sub-remove", 9])]);
    assert!(rig.mpv.was_set("sid", json!(3)));
    assert_eq!(rig.subtitle(), Some(SIDECAR_BASE));
    // And it can be tried again.
    assert_eq!(rig.reload(), SubtitleReload::Started);
}

#[test]
fn a_reload_waits_for_playback_and_needs_a_file() {
    let mut rig = watching_syncable();
    rig.emit(BackendEvent::PausedForCache(true));
    assert_eq!((rig.playback(), rig.reload()), (PlaybackState::Buffering, SubtitleReload::Deferred));
    rig.emit(BackendEvent::PausedForCache(false));
    assert_eq!(rig.reload(), SubtitleReload::Started);
    rig.sid(Some(7));
    rig.act(|player| player.set_subtitle_track(Some(2)));
    assert_eq!(rig.reload(), SubtitleReload::Unavailable);
    // One that was never loaded loads with its new timing anyway.
    rig.act(|player| player.set_subtitle_track(Some(SIDECAR_BASE - 1)));
    assert_eq!(rig.reload(), SubtitleReload::FreshLoad);
}

#[test]
fn a_new_stream_loads_the_new_timing_by_itself() {
    let mut rig = watching_syncable();
    let again = PlaybackDescriptor { subtitle_tracks: vec![file("first", None, "eng")], ..silo_stream(None) };
    rig.server.edit(|library| library.replan = Some(Ok(again)));
    assert_eq!(rig.reload(), SubtitleReload::Started);
    // The audio change replaces the stream while the reload runs.
    rig.c.request_track_replan();
    rig.pump();
    assert_eq!(reloads(&rig), [true]);
    assert!(rig.sub_removes().is_empty());
}

#[test]
fn a_files_offset_applies_once() {
    let mut rig = Rig::new();
    rig.server.edit(|library| library.describe = Some(Box::new(|request| {
        let mut descriptor = PlaybackDescriptor { subtitle_tracks: vec![file("first", None, "eng")], selected_subtitle_track_id: "first".into(), ..describe(request) };
        descriptor.stream.timeline_offset_ms = 10_000;
        Ok(descriptor)
    })));
    rig.watch(episode_request("episode-1"));
    rig.sid(Some(3));
    rig.act(|player| player.set_subtitle_delay(500));
    assert_eq!(rig.sub_delay(), 0.5 - 10.0);
    assert_eq!(rig.reload(), SubtitleReload::Started);
    rig.sid(Some(7));
    assert_eq!(rig.sub_delay(), 0.5 - 10.0);
    rig.act(|player| player.adjust_subtitle_delay(100));
    assert_eq!(rig.sub_delay(), 0.6 - 10.0);
    // Without a file beside the stream there is no offset.
    rig.act(|player| player.set_subtitle_track(None));
    assert_eq!(rig.sub_delay(), 0.6);
}

#[test]
fn a_download_saved_again_reloads_in_place() {
    let mut rig = watching_syncable();
    rig.act(|player| player.add_downloaded_subtitle(stored_download("21"), true));
    let index = rig.subtitle();
    rig.sid(Some(11));
    let state = rig.state();
    assert_eq!(state.subtitle_tracks.iter().find(|track| Some(track.index) == index).unwrap().sync_key, "stored-21");

    rig.act(|player| player.add_downloaded_subtitle(stream_download(5), true));
    rig.sid(Some(12));
    rig.mpv.take_commands();
    rig.events();
    rig.act(|player| player.add_downloaded_subtitle(stream_download(5), true));
    assert!(rig.sub_adds().len() == 1 && rig.sub_removes().is_empty());
    rig.sid(None);
    assert_eq!(rig.subtitle(), Some(5));
    rig.sid(Some(13));
    assert_eq!((rig.sub_removes(), rig.subtitle()), (vec![json!(["sub-remove", 12])], Some(5)));
    assert_eq!(outcomes(&rig), [PlayerEvent::DownloadedSubtitleLoaded { index: 5 }]);
}

#[test]
fn subtitles_make_room_for_the_controls() {
    let mut rig = Rig::new();
    rig.act(|player| player.lift_subtitles(20));
    rig.watch(movie_request("movie-1"));
    assert!(rig.mpv.has_arg("--sub-pos=80"), "the controls were up before mpv was");
    rig.act(|player| player.lift_subtitles(0));
    assert!(rig.mpv.was_set("sub-pos", json!("100")));
    rig.act(|player| player.lift_subtitles(35));
    assert!(rig.mpv.was_set("sub-pos", json!("65")));
}
