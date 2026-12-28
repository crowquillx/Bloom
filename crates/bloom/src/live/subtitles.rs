//! Subtitles from the server while something plays: finding more of them online, and having their
//! timing matched to the sound.

use super::retiming::{Request, Retiming, Step};
use crate::app::Bloom;
use crate::screens::player::{self, Looking, Search, Timing};
use bloom_config::language::TRACK_LANGUAGES;
use bloom_config::config::TrackSelection;
use bloom_http::CancelToken;
use bloom_models::provider::SubtitleSearchTarget;
use bloom_models::{DownloadedSubtitle, MediaRef, sort_search_results};
use bloom_player::{Player, PlayerState};
use rune::Tx;
use std::sync::mpsc::channel;
use std::time::Duration;

/// What an answer has to be about.
#[derive(Clone, Default, PartialEq, Eq)]
struct File { connection: String, item: String, source: String, session: String }

#[derive(Default)]
pub struct Subtitles {
    file: File,
    /// The language someone picked, for the next title as well.
    language: Option<&'static str>,
    searching: CancelToken,
    asking: CancelToken,
    /// The subtitle that was on when a download started. Another pick since then stays.
    before: Option<i32>,
    timing: Retiming,
}

fn mine(s: &mut Bloom) -> Option<(&mut Subtitles, &Player, Option<&mut player::Playing>)> {
    let engine = s.live.as_mut()?.engine.as_mut()?;
    Some((&mut engine.subtitles, &engine.player, s.player.as_mut().map(|player| &mut player.playing)))
}

/// Follows what plays.
pub fn follow(s: &mut Bloom, state: &PlayerState, tx: &mut Tx) {
    let Some((own, _, _)) = mine(s) else { return };
    let file = if state.is_active && !state.media.item_id.is_empty() {
        File { connection: state.media.connection_id.clone(), item: state.media.item_id.clone(), source: state.media_source_id.clone(), session: state.play_session_id.clone() }
    } else { File::default() };
    if file != own.file {
        let same_item = (&file.connection, &file.item) == (&own.file.connection, &own.file.item) && !file.item.is_empty();
        own.file = file.clone();
        std::mem::take(&mut own.searching).cancel();
        own.timing.new_file();
        s.forget("subtitle-search");
        s.forget("subtitle-download");
        if let Some(player) = &mut s.player {
            // The page stays open and searches again for the new stream.
            let (open, downloading) = (player.playing.search.open, player.playing.search.downloading.is_some());
            player.playing.search = Search { open, language: player.playing.search.language, ..Search::default() };
            if same_item && downloading { s.toast("The stream changed before the subtitle was loaded. Choose it again.", tx); }
            if open { search(s); }
        }
        if !same_item && !file.item.is_empty() { ask_what_is_offered(s, file); }
    }
    let selected = state.subtitle_track.and_then(|index| state.subtitle_tracks.iter().find(|track| track.index == index)).filter(|track| track.is_external);
    let key = selected.map_or("", |track| track.sync_key.as_str());
    if let Some((own, ..)) = mine(s) { own.timing.follow(key, state.subtitle_delay_ms); }
    go_on(s, tx);
}

fn ask_what_is_offered(s: &mut Bloom, file: File) {
    if let Some(player) = &mut s.player { player.playing.can_search = false; }
    let connection = file.connection.clone();
    s.ask("subtitle-search-offer", move |reader| reader.playback.of(Some(&connection))?.can_search_subtitles(&CancelToken::new()), |s, _, can| if let Some(player) = &mut s.player { player.playing.can_search = can.unwrap_or(false); });
    s.ask("subtitle-timing-offer", move |reader| reader.playback.of(Some(&file.connection))?.subtitle_sync_status(&CancelToken::new()), |s, tx, offer| {
        if let Some((own, ..)) = mine(s) { own.timing.offer(offer.unwrap_or_default()); }
        go_on(s, tx);
    });
}

// Finding

fn target(file: &File, player: &Player) -> SubtitleSearchTarget {
    let (answer, streams) = channel();
    player.subtitle_streams(move |streams| { let _ = answer.send(streams); });
    SubtitleSearchTarget {
        media: MediaRef { connection_id: file.connection.clone(), item_id: file.item.clone() }, media_version_id: file.source.clone(), playback_session_id: file.session.clone(),
        known_subtitle_streams: streams.recv_timeout(Duration::from_secs(2)).unwrap_or_default(),
    }
}

/// Opens the page. What it found last stays.
pub fn open(s: &mut Bloom) {
    let preferred = [s.config.default_subtitle_track(), s.config.default_audio_track()].into_iter().find_map(|pick| if let TrackSelection::Language(code) = pick { Some(code) } else { None });
    let chosen = mine(s).and_then(|(own, ..)| own.language);
    let Some(player) = &mut s.player else { return };
    let search = &mut player.playing.search;
    let language = chosen.or(preferred).unwrap_or("eng");
    let is_new = search.language != language;
    (search.open, search.language) = (true, language);
    if is_new || matches!(search.state, Looking::Not | Looking::Failed(_)) { self::search(s); }
}

pub fn choose_language(s: &mut Bloom, at: usize) {
    let Some(&(_, code)) = TRACK_LANGUAGES.get(at) else { return };
    if let Some((own, ..)) = mine(s) { own.language = Some(code); }
    if let Some(player) = &mut s.player { player.playing.search.language = code; }
    search(s);
}

pub fn search(s: &mut Bloom) {
    let is_live = s.live.is_some();
    let Some(showing) = &mut s.player else { return };
    let search = &mut showing.playing.search;
    if !is_live { return player::demo_search(search); }
    (search.state, search.results, search.warnings) = (Looking::Busy, Vec::new(), Vec::new());
    let language = search.language;
    let Some((own, player, _)) = mine(s) else { return };
    std::mem::take(&mut own.searching).cancel();
    let (file, player, cancel) = (own.file.clone(), player.clone(), own.searching.clone());
    s.ask("subtitle-search", move |reader| reader.playback.of(Some(&file.connection))?.search_subtitles(&target(&file, &player), language, &cancel), |s, tx, found| {
        let Some(player) = &mut s.player else { return };
        let search = &mut player.playing.search;
        match found {
            Ok(mut found) => {
                found.results.retain(|result| result.is_valid());
                sort_search_results(&mut found.results);
                (search.state, search.results, search.warnings) = (Looking::Done, found.results, found.warnings);
            }
            Err(error) => search.state = Looking::Failed(error.user_message().to_owned()),
        }
        player::search_changed(s, tx);
    });
}

pub fn download(s: &mut Bloom, id: &str, tx: &mut Tx) {
    let Some(showing) = &mut s.player else { return };
    let search = &mut showing.playing.search;
    let Some(result) = search.results.iter().find(|result| result.id == id && search.downloading.is_none()).cloned() else { return };
    search.downloading = Some(result.id.clone());
    let Some((own, player, _)) = mine(s) else { return player::downloaded(s, Ok("The subtitles are on"), tx) };
    own.before = player.state().read(|state| state.subtitle_track);
    // A download is not taken back when the language changes.
    let (file, player) = (own.file.clone(), player.clone());
    let name = [&result.title, &result.provider].into_iter().find(|name| !name.is_empty()).cloned().unwrap_or_else(|| "Downloaded subtitle".into());
    s.ask("subtitle-download", move |reader| reader.playback.of(Some(&file.connection))?.download_subtitle(&target(&file, &player), &result, &CancelToken::new()), move |s, tx, done| match done {
        Ok(subtitle) => {
            let Some((own, player, _)) = mine(s) else { return };
            let subtitle = DownloadedSubtitle { title: if subtitle.title.trim().is_empty() { name } else { subtitle.title.clone() }, ..subtitle };
            let select = player.state().read(|state| state.subtitle_track) == own.before;
            player.add_downloaded_subtitle(subtitle, select);
            // Otherwise the player says when it is on screen.
            if !select { player::downloaded(s, Ok("The subtitles are in the list"), tx); }
        }
        Err(error) => player::downloaded(s, Err(error.user_message()), tx),
    });
}

// Timing

pub fn start(s: &mut Bloom, tx: &mut Tx) { if let Some((own, ..)) = mine(s) { own.timing.start(); } go_on(s, tx); }
pub fn reset(s: &mut Bloom, tx: &mut Tx) { if let Some((own, ..)) = mine(s) { own.timing.reset(); } go_on(s, tx); }

/// mpv has a subtitle file, or loaded it again.
pub fn loaded(s: &mut Bloom, tx: &mut Tx) { if let Some((own, ..)) = mine(s) { own.timing.loaded(); } go_on(s, tx); }
pub fn reloaded(s: &mut Bloom, ok: bool, tx: &mut Tx) { if let Some((own, ..)) = mine(s) { own.timing.reloaded(ok); } go_on(s, tx); }

/// Does what the timing asks for, and shows how it is.
fn go_on(s: &mut Bloom, tx: &mut Tx) {
    let Some((own, player, playing)) = mine(s) else { return };
    let (steps, player, file, key, etag) = (own.timing.steps(), player.clone(), own.file.clone(), own.timing.key().to_owned(), own.timing.etag.clone());
    if let Some(playing) = playing {
        playing.timing = Timing { available: own.timing.available(), can_reset: own.timing.can_reset(), busy: own.timing.is_busy(), status: own.timing.status() };
    }
    for step in steps {
        match step {
            Step::Forget => forget(s),
            Step::Tell(message) => s.toast(&message, tx),
            Step::Delay(key, delay) => player.set_subtitle_delay_override(key, delay),
            Step::Reload => {
                let Some(post) = s.live.as_ref().map(|live| live.post.clone()) else { return };
                player.reload_selected_subtitle(move |answer| post.send(move |s, tx| { if let Some((own, ..)) = mine(s) { own.timing.reload_answered(answer); } go_on(s, tx); }));
            }
            Step::Ask(request, after) => {
                forget(s);
                let Some((own, ..)) = mine(s) else { return };
                let (cancel, file, key, etag) = (own.asking.clone(), file.clone(), key.clone(), etag.clone());
                s.ask("subtitle-timing", move |reader| {
                    if cancel.wait(after) { return Err(bloom_services::ServiceError::SessionChanged); }
                    let playback = reader.playback.of(Some(&file.connection))?;
                    match request {
                        Request::Start => playback.start_subtitle_sync(&file.source, &key, &cancel),
                        Request::Reset => playback.reset_subtitle_timing(&file.source, &key, &etag, &cancel),
                        Request::Read | Request::Poll | Request::ResetRead | Request::ResetVerify => playback.subtitle_sync(&file.source, &key, &cancel),
                    }
                }, |s, tx, answer| {
                    if let Some((own, ..)) = mine(s) { own.timing.answered(answer.map_err(|error| error.http_status())); }
                    go_on(s, tx);
                });
            }
        }
    }
}

fn forget(s: &mut Bloom) {
    if let Some((own, ..)) = mine(s) { std::mem::take(&mut own.asking).cancel(); }
    s.forget("subtitle-timing");
}
