//! From "play this" to a running stream: files, version, season and library, tracks, session.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use bloom_config::config::VersionPreference as SavedPreference;
use bloom_config::track_preferences::{TitleKind, TitlePreferences, TrackPick};
use bloom_models::provider::PlaybackSelection;
use bloom_models::{MediaItem, MediaSource, NetworkError, PlaybackDescriptor, PlaybackInfo, PlaybackTrack};
use bloom_policy::completion::ContentKind;
use bloom_policy::episodes;
use bloom_policy::sleep_timer::PlaybackStart;
use bloom_policy::tracks::TrackOverride;
use bloom_policy::versions::{VersionAffinity, VersionPreference, first_part_versions, select_version, version_options};

use super::events::Event;
use super::next::season_number;
use super::subtitles::SIDECAR_BASE;
use super::tracks::{TrackOverrides, preferences_with_carry, resolve};
use super::{Controller, Part, Play, Seasons, Timer};
use crate::api::DescriptorRequest;
use crate::state::{Overlay, PlaybackState, PlayerEvent, TrackOption};

/// The library and season only refine playback; they must not hold it up for long.
const RESOLUTION_DEADLINE: Duration = Duration::from_secs(8);
/// Silo drops a session nobody reads for 45 seconds, and mpv opens the next part only at the end
/// of this one.
const DEFERRED_PART_LEAD: f64 = 20.0;

/// Positions arrive many times a second; a server that failed gets a pause.
const PART_RETRY: Duration = Duration::from_secs(3);

const NO_INFO: &str = "Unable to load playback information.";
const NO_SOURCES: &str = "No playable media sources found.";
const NO_STREAM: &str = "Unable to resolve playback stream.";
const NOT_STARTED: &str = "Unable to start playback.";

/// What to play, and how.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackRequest {
    pub item_id: String,
    pub series_id: String,
    /// Empty when unknown: it is found by `season_number`, or from the episode's details.
    pub season_id: String,
    pub season_number: Option<i32>,
    /// Empty when unknown: it is looked up for the library's own mpv profile.
    pub library_id: String,
    pub start_ms: i64,
    pub overlay: Overlay,
    pub is_movie: bool,
    /// A trailer or another local extra plays on its own: no resume, no series, nothing after it.
    pub content: ContentKind,
    /// Tracks that win over saved choices.
    pub tracks: TrackOverrides,
    /// The season whose track choices apply where this one has none.
    pub carry_season_id: String,
    /// Empty to choose by the version preference, or to ask.
    pub media_source_id: String,
    pub allow_version_prompt: bool,
    /// Prefer the counterpart of the version that played last.
    pub same_version_as_last: bool,
    /// How this playback follows the last one, for the sleep timer.
    pub start: PlaybackStart,
    /// Up Next's countdown started it, for "Still watching?".
    pub started_by_autoplay: bool,
    /// Set by the player for a shuffle's picks. Others leave it alone.
    pub is_shuffle: bool,
    /// Set by the player: the resume point of a shuffle pick, which starts at 0.
    pub resume_floor_ms: i64,
    /// Set by the player: a retry, recovery or version change goes on with the same playback.
    pub continues: bool,
}

impl Default for PlaybackRequest {
    fn default() -> Self {
        Self {
            item_id: String::new(),
            series_id: String::new(),
            season_id: String::new(),
            season_number: None,
            library_id: String::new(),
            start_ms: 0,
            overlay: Overlay::default(),
            is_movie: false,
            content: ContentKind::Feature,
            tracks: TrackOverrides::default(),
            carry_season_id: String::new(),
            media_source_id: String::new(),
            allow_version_prompt: true,
            same_version_as_last: false,
            start: PlaybackStart::New,
            started_by_autoplay: false,
            is_shuffle: false,
            resume_floor_ms: 0,
            continues: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct Requests {
    counter: u64,
    pending: Option<Pending>,
    /// What could not start, for a retry.
    pub failed: Option<PlaybackRequest>,
    libraries: HashMap<(String, String), String>,
    seasons: HashMap<(String, String), Seasons>,
    /// The part whose session was asked for already.
    asked_part: Option<(u64, usize)>,
    part_retry: Option<Timer>,
}

/// The one request being prepared.
struct Pending {
    id: u64,
    request: PlaybackRequest,
    connection: String,
    infos: HashMap<String, PlaybackInfo>,
    awaited_infos: HashSet<String>,
    more_parts: Option<Vec<MediaItem>>,
    awaits_library: bool,
    awaits_season: bool,
    _deadline: Option<Timer>,
    asked_version: bool,
    parts: Vec<Part>,
    versions: Vec<bloom_policy::versions::VersionOption>,
    awaited_descriptors: usize,
}

impl Requests {
    pub fn is_pending(&self) -> bool { self.pending.is_some() }

    pub fn forget(&mut self) {
        self.pending = None;
        self.failed = None;
    }
}

impl Controller {
    // --- Asking for playback ---

    pub fn request_playback(&mut self, mut request: PlaybackRequest) {
        if request.item_id.is_empty() || self.is_closing() { return; }
        if !request.continues {
            // Anything else ends a running shuffle.
            if !request.is_shuffle { self.end_shuffle(); }
            self.autoplay_chain = self.autoplay_chain.after_start(request.started_by_autoplay);
            self.still_watching_prompt = false;
            self.arm_sleep_timer_for(request.start);
        }
        // A series is never a season; a Silo card's parent falls back to it.
        if request.season_id == request.series_id { request.season_id.clear(); }
        if !request.content.keeps_series_context() {
            request.series_id.clear();
            request.season_id.clear();
        }
        if !request.content.resumes_from_requested_position() && !request.continues { request.start_ms = 0; }

        self.requests.failed = None;
        self.requests.counter += 1;
        let (id, item) = (self.requests.counter, request.item_id.clone());
        self.requests.pending = Some(Pending {
            id,
            request,
            connection: self.api.connection_id(),
            infos: HashMap::new(),
            awaited_infos: HashSet::from([item.clone()]),
            more_parts: None,
            awaits_library: false,
            awaits_season: false,
            _deadline: None,
            asked_version: false,
            parts: Vec::new(),
            versions: Vec::new(),
            awaited_descriptors: 0,
        });
        self.find_library(id);
        self.find_season(id);
        if self.requests.pending.as_ref().is_some_and(|pending| pending.awaits_library || pending.awaits_season) {
            let deadline = self.after(RESOLUTION_DEADLINE, move |c| {
                let Some(pending) = c.pending(id) else { return };
                pending.awaits_library = false;
                if std::mem::take(&mut pending.awaits_season) { log::warn!(target: "bloom.playback", "The episode plays without its season's track choices"); }
                c.choose_version(id);
            });
            if let Some(pending) = &mut self.requests.pending { pending._deadline = Some(deadline); }
        }
        self.ask_info(id, item.clone());
        self.ask(move |api| api.additional_parts(&item), move |c, parts| {
            let Some(pending) = c.pending(id) else { return };
            // Without an answer the first part plays alone.
            let parts = parts.unwrap_or_default();
            let first = pending.request.item_id.clone();
            let more: Vec<_> = parts.iter().map(|part| part.item_id().to_owned()).filter(|part| !part.is_empty() && *part != first).collect();
            pending.more_parts = Some(parts);
            for part in more {
                if c.pending(id).is_some_and(|pending| pending.awaited_infos.insert(part.clone())) { c.ask_info(id, part); }
            }
            c.choose_version(id);
        });
    }

    /// The request being prepared, if it is still `id` and for this server.
    fn pending(&mut self, id: u64) -> Option<&mut Pending> {
        let connection = self.api.connection_id();
        if self.requests.pending.as_ref().is_some_and(|pending| pending.id == id && pending.connection != connection) {
            self.requests.pending = None;
            self.release_up_next_display();
        }
        self.requests.pending.as_mut().filter(|pending| pending.id == id)
    }

    fn ask_info(&mut self, id: u64, item: String) {
        self.ask({ let item = item.clone(); move |api| api.playback_info(&item) }, move |c, info| {
            let Some(pending) = c.pending(id) else { return };
            if !pending.awaited_infos.remove(&item) { return; }
            let is_first = item == pending.request.item_id;
            match info {
                Ok(info) if is_first && info.media_sources.is_empty() => return c.fail_request(id, NO_SOURCES),
                Ok(info) => { pending.infos.insert(item, info); }
                Err(error) if is_first => {
                    let message = if error.user_message.is_empty() { NO_INFO.to_owned() } else { error.user_message };
                    return c.fail_request(id, &message);
                }
                Err(_) => {}
            }
            c.choose_version(id);
        });
    }

    /// The viewer picked a version in the dialog [`PlayerEvent::ChooseVersion`] opened.
    pub fn confirm_version(&mut self, id: u64, source_id: String) {
        let Some(pending) = self.pending(id) else { return };
        pending.request.media_source_id = source_id;
        self.ask_streams(id);
    }

    pub fn cancel_request(&mut self, id: u64) {
        if self.requests.pending.take_if(|pending| pending.id == id).is_some() { self.release_up_next_display(); }
    }

    fn fail_request(&mut self, id: u64, message: &str) {
        let Some(pending) = self.requests.pending.take_if(|pending| pending.id == id) else { return };
        let message = if message.is_empty() { NOT_STARTED } else { message };
        log::warn!(target: "bloom.playback", "Playback did not start: {message}");
        // What plays goes on.
        if self.state.is_running() { return self.emit(PlayerEvent::Error { message: message.to_owned(), can_retry: false }); }
        message.clone_into(&mut self.error);
        self.error_is_recoverable = false;
        self.requests.failed = Some(PlaybackRequest { continues: true, ..pending.request });
        if self.state == PlaybackState::Idle {
            // Nothing takes the display over from the title before.
            self.restore_parked_display();
            self.process(Event::ErrorOccurred);
        } else {
            self.announce_error();
        }
    }

    // --- Library and season ---

    fn find_library(&mut self, id: u64) {
        let Some(pending) = &mut self.requests.pending else { return };
        let series = pending.request.series_id.clone();
        if !pending.request.library_id.is_empty() || series.is_empty() { return; }
        let key = (pending.connection.clone(), series.clone());
        let known = if series == self.play.series_id && !self.play.library_id.is_empty() {
            Some(self.play.library_id.clone())
        } else {
            let ended = self.next.ended().filter(|ended| ended.series == series && !ended.library.is_empty());
            ended.map(|ended| ended.library.clone()).or_else(|| self.requests.libraries.get(&key).cloned())
        };
        if let Some(library) = known {
            pending.request.library_id = library;
            return;
        }
        pending.awaits_library = true;
        self.ask(move |api| api.library_of(&series), move |c, library| {
            if let Ok(library) = &library && !library.is_empty() { c.requests.libraries.insert(key, library.clone()); }
            let Some(pending) = c.pending(id).filter(|pending| pending.awaits_library) else { return };
            pending.awaits_library = false;
            pending.request.library_id = library.unwrap_or_default();
            c.choose_version(id);
        });
    }

    /// Track choices are kept per season, so an episode must not end up with its series'.
    fn find_season(&mut self, id: u64) {
        let Some(pending) = &mut self.requests.pending else { return };
        let request = &pending.request;
        if request.is_movie || request.series_id.is_empty() { return; }
        if !request.season_id.is_empty() {
            let (series, season) = (request.series_id.clone(), request.season_id.clone());
            return self.adopt_series_preferences(&series, &season);
        }
        pending.awaits_season = true;
        if request.season_number.is_some_and(|number| number >= 0) { return self.find_season_by_number(id); }
        let item = request.item_id.clone();
        self.ask(move |api| api.item(&item), move |c, episode| {
            let Some(pending) = c.pending(id).filter(|pending| pending.awaits_season) else { return };
            let Ok(episode) = episode else { return c.season_found(id, String::new()) };
            if let Some(season) = episodes::season_id(&episode).filter(|season| *season != pending.request.series_id) { return c.season_found(id, season.to_owned()); }
            pending.request.season_number = season_number(&episode);
            if pending.request.season_number.is_none() { return c.season_found(id, String::new()); }
            c.find_season_by_number(id);
        });
    }

    fn find_season_by_number(&mut self, id: u64) {
        let Some(pending) = &self.requests.pending else { return };
        let Some(number) = pending.request.season_number else { return };
        let key = (pending.connection.clone(), pending.request.series_id.clone());
        if let Some(season) = self.requests.seasons.get(&key).and_then(|seasons| seasons.get(&number)) { return self.season_found(id, season.clone()); }
        let series = key.1.clone();
        self.ask(move |api| api.seasons(&series), move |c, seasons| {
            let seasons: Seasons = seasons.unwrap_or_default().iter()
                .filter(|season| !season.item_id().is_empty())
                .filter_map(|season| Some((season.index_number.filter(|&number| number >= 0)?, season.item_id().to_owned())))
                .collect();
            let season = seasons.get(&number).cloned().unwrap_or_default();
            c.requests.seasons.entry(key).or_default().extend(seasons);
            c.season_found(id, season);
        });
    }

    /// `season` is empty when it was not found.
    fn season_found(&mut self, id: u64, season: String) {
        let Some(pending) = self.pending(id).filter(|pending| pending.awaits_season) else { return };
        pending.awaits_season = false;
        pending.request.season_id.clone_from(&season);
        let series = pending.request.series_id.clone();
        if season.is_empty() { log::warn!(target: "bloom.playback", "The episode plays without its season's track choices"); }
        self.adopt_series_preferences(&series, &season);
        self.choose_version(id);
    }

    /// Older versions of Bloom kept some choices under the series. The season takes what it lacks.
    fn adopt_series_preferences(&self, series: &str, season: &str) {
        if series.is_empty() || season.is_empty() || series == season { return; }
        let old = self.track_preferences.get(TitleKind::Season, series);
        if old.is_empty() { return; }
        let mut own = self.track_preferences.get(TitleKind::Season, season);
        for entry in old.delay_overrides() {
            if own.delay_override(&entry.sync_key).is_none() { own.set_delay_override(&entry.sync_key, Some(entry.delay_ms)); }
        }
        if own.audio.pick == TrackPick::Unset { own.audio = old.audio; }
        if own.subtitle.pick == TrackPick::Unset { own.subtitle = old.subtitle; }
        if own.subtitle_delay_ms == 0 { own.subtitle_delay_ms = old.subtitle_delay_ms; }
        self.track_preferences.set(TitleKind::Season, season, own);
        self.track_preferences.clear(TitleKind::Season, series);
    }

    // --- Version and streams ---

    fn choose_version(&mut self, id: u64) {
        let asks = self.config.version_preference() == SavedPreference::Ask;
        let Some(pending) = self.pending(id) else { return };
        if pending.more_parts.is_none() || !pending.awaited_infos.is_empty() || pending.awaits_library || pending.awaits_season { return; }
        if pending.asked_version || !pending.parts.is_empty() { return; }
        let Some(info) = pending.infos.get(&pending.request.item_id) else { return self.fail_request(id, NO_INFO) };
        let versions = first_part_versions(&info.media_sources);
        if versions.len() > 1 && asks && pending.request.allow_version_prompt && pending.request.media_source_id.is_empty() {
            let event = PlayerEvent::ChooseVersion { request_id: id, title: pending.request.overlay.title.clone(), options: version_options(&versions, "") };
            pending.asked_version = true;
            return self.emit(event);
        }
        self.ask_streams(id);
    }

    fn version_preference(&self) -> VersionPreference {
        match self.config.version_preference() {
            SavedPreference::HighestQuality => VersionPreference::HighestQuality,
            SavedPreference::Smallest => VersionPreference::Smallest,
            SavedPreference::Ask => VersionPreference::Ask,
        }
    }

    fn ask_streams(&mut self, id: u64) {
        let Some(pending) = self.pending(id) else { return };
        let (request, info) = (pending.request.clone(), pending.infos.get(&pending.request.item_id).cloned().unwrap_or_default());
        let versions = first_part_versions(&info.media_sources);
        let last = self.affinity.as_ref().filter(|_| request.same_version_as_last);
        let Some(source) = select_version(&versions, Some(&request.media_source_id), last, self.version_preference()).cloned() else { return self.fail_request(id, NO_SOURCES) };
        self.affinity = Some(VersionAffinity::of(&source));
        let parts = self.parts_of(id, &request, &info, &source);
        if parts.is_empty() { return self.fail_request(id, NO_SOURCES); }
        // Another version starts at the first part, so a title in several would lose its place.
        let options = if parts.len() > 1 { Vec::new() } else { version_options(&versions, &source.id) };
        // The next title's name, while it loads.
        self.play.overlay = Arc::new(request.overlay.clone());

        let expires = self.api.queued_sessions_expire();
        let mut calls = Vec::new();
        for (index, part) in parts.iter().enumerate() {
            if index > 0 && expires { break; }
            let start_position_ms = if index == 0 { request.start_ms } else { 0 };
            calls.push((index, part.descriptor_request(start_position_ms)));
        }
        let count = calls.len();
        let Some(pending) = self.pending(id) else { return };
        pending.versions = options;
        pending.awaited_descriptors = count;
        pending.parts = parts;
        for part in pending.parts.iter_mut().skip(count) { part.is_deferred = true; }
        for (index, call) in calls {
            self.ask(move |api| api.descriptor(&call), move |c, descriptor| c.stream_answered(id, index, descriptor));
        }
    }

    fn stream_answered(&mut self, id: u64, index: usize, descriptor: Result<PlaybackDescriptor, NetworkError>) {
        let Some(pending) = self.pending(id) else { return };
        match descriptor {
            Err(error) => return self.fail_request(id, &error.user_message),
            Ok(descriptor) if !descriptor.stream.is_valid() => return self.fail_request(id, NO_STREAM),
            Ok(descriptor) => {
                if let Some(part) = pending.parts.get_mut(index) { part.use_descriptor(descriptor); }
            }
        }
        pending.awaited_descriptors = pending.awaited_descriptors.saturating_sub(1);
        if pending.awaited_descriptors > 0 { return; }
        if let Some(pending) = self.requests.pending.take() { self.play_parts(pending); }
    }

    /// The files of the title in order, each with its tracks. Empty when one is missing.
    fn parts_of(&mut self, id: u64, request: &PlaybackRequest, info: &PlaybackInfo, first: &MediaSource) -> Vec<Part> {
        let preferences = if request.is_movie {
            self.track_preferences.get(TitleKind::Movie, &request.item_id)
        } else {
            preferences_with_carry(&self.track_preferences, TitleKind::Season, &request.season_id, &request.carry_season_id)
        };
        let mut parts = vec![self.part_of(&request.item_id, first, info, &preferences, request.tracks)];
        if first.presentation_part_index > 0 && first.presentation_part_total > 1 {
            for number in first.presentation_part_index + 1..=first.presentation_part_total {
                let source = info.media_sources.iter().find(|source| {
                    source.presentation_part_index == number && (first.playback_variant_id.is_empty() || source.playback_variant_id == first.playback_variant_id)
                });
                let Some(source) = source else { return Vec::new() };
                parts.push(self.part_of(&request.item_id, source, info, &preferences, request.tracks));
            }
            return parts;
        }
        let more: Vec<_> = self.pending(id).map(|pending| {
            let items = pending.more_parts.iter().flatten();
            items.filter_map(|item| Some((item.item_id().to_owned(), pending.infos.get(item.item_id())?.clone()))).collect()
        }).unwrap_or_default();
        for (item, info) in more {
            let sources: Vec<_> = info.media_sources.iter().collect();
            // The same version as the first part, if the names tell.
            let source = select_version(&sources, Some(&first.id), self.affinity.as_ref(), self.version_preference());
            if let Some(source) = source { parts.push(self.part_of(&item, source, &info, &preferences, request.tracks)); }
        }
        parts
    }

    fn part_of(&self, item: &str, source: &MediaSource, info: &PlaybackInfo, preferences: &TitlePreferences, overrides: TrackOverrides) -> Part {
        let tracks = resolve(&self.config, source, preferences, overrides);
        let mut part = Part {
            item_id: item.to_owned(),
            source: source.clone(),
            audio: tracks.audio.index,
            subtitle: tracks.subtitle.index,
            audio_tracks: Arc::new(source.audio_streams().map(TrackOption::of_stream).collect()),
            duration_ms: source.duration_ms,
            ..Part::default()
        };
        part.descriptor.playback_session_id.clone_from(&info.play_session_id);
        part.list_subtitles();
        part
    }

    // --- Starting ---

    fn play_parts(&mut self, pending: Pending) {
        self.attempt += 1;
        self.play.report_on_next_position = false;
        self.clear_pending_autoplay();
        self.next.clear_prefetch();
        self.replace_playback(Box::new(move |c| c.begin_title(pending)));
    }

    fn begin_title(&mut self, Pending { request, mut parts, versions, .. }: Pending) {
        let mut offset_ms = 0;
        for part in &mut parts {
            part.offset_ms = offset_ms;
            offset_ms += part.duration_ms;
        }
        let mut play = Play {
            item_id: request.item_id,
            series_id: request.series_id,
            season_id: request.season_id,
            library_id: request.library_id,
            is_movie: request.is_movie,
            content: request.content,
            is_shuffle: request.is_shuffle,
            overlay: Arc::new(request.overlay),
            url: parts.first().and_then(|part| part.descriptor.stream.url.as_ref()).map(ToString::to_string).unwrap_or_default(),
            duration: offset_ms as f64 / 1000.0,
            parts,
            start_ms: request.start_ms,
            queued_seek: (request.start_ms > 0).then_some(request.start_ms as f64 / 1000.0),
            versions: Arc::new(versions),
            carry_season_id: request.carry_season_id,
            resume_floor_ms: if request.is_shuffle { request.resume_floor_ms } else { 0 },
            ..Play::default()
        };
        play.append_urls = play.later_urls();
        self.play = play;
        self.terminal.stop_reported = false;
        self.requests.asked_part = None;
        if self.play.content.saves_subtitle_delay() && let Some((kind, id)) = self.preference_scope() {
            let saved = self.track_preferences.get(kind, &id);
            self.play.subtitle_delay_ms = saved.subtitle_delay_ms;
            self.play.delay_overrides = saved.delay_overrides().iter().map(|entry| (entry.sync_key.clone(), entry.delay_ms)).collect();
        }
        // A display still in the last title's mode stays there until this one has its own.
        self.hold_display();
        self.load_neighbours();
        self.request_chapters();
        self.activate_part(0);
        self.process(Event::Play);
        // Only a start that got nowhere left something here.
        self.restore_parked_display();
    }

    /// Makes a part the playing one: its tracks, subtitles, segments and previews.
    fn activate_part(&mut self, index: usize) {
        self.play.active = index;
        self.play.part_position = 0.0;
        self.play.cache_end = 0.0;
        self.play.skip = Default::default();
        self.play.segments = Default::default();
        // mpv numbers another file's subtitles anew.
        self.clear_external_subtitles(false);
        self.plan_for_new_track();
        if self.backend.is_running() { self.apply_audio_plan(); }
        self.queue_external_subtitles();
        self.request_segments();
        self.request_previews();
    }

    // --- Titles in several parts ---

    /// mpv went on in its playlist.
    pub fn playlist_position_changed(&mut self, position: i64) {
        // While the stream is replaced the playlist is, too.
        if self.replans.awaiting_reload { return; }
        let Ok(index) = usize::try_from(position) else { return };
        let index = index + self.play.playlist_offset;
        if index >= self.play.parts.len() || index == self.play.active { return; }
        self.report_part_end();
        self.activate_part(index);
        self.play.position = self.play.part_offset();
        if self.state.has_started() { self.report_start(); }
        self.request_deferred_part();
    }

    /// Opens the next part's session shortly before it plays.
    pub fn request_deferred_part(&mut self) {
        let index = self.play.active + 1;
        let Some(part) = self.play.parts.get(index).filter(|part| part.is_deferred) else { return };
        let attempt = self.attempt;
        if self.requests.asked_part == Some((attempt, index)) { return; }
        let duration = self.play.part().map_or(0, |part| part.duration_ms) as f64 / 1000.0;
        if duration > 0.0 && duration - self.play.part_position > DEFERRED_PART_LEAD { return; }
        let call = DescriptorRequest { play_session_id: String::new(), ..part.descriptor_request(0) };
        self.requests.asked_part = Some((attempt, index));
        self.ask(move |api| api.descriptor(&call), move |c, descriptor| {
            if c.attempt != attempt || c.requests.asked_part != Some((attempt, index)) { return; }
            let Some(descriptor) = descriptor.ok().filter(|descriptor| descriptor.stream.is_valid()) else {
                c.requests.part_retry = Some(c.after(PART_RETRY, |c| c.requests.asked_part = None));
                return;
            };
            let Some(part) = c.play.parts.get_mut(index).filter(|part| part.is_deferred) else { return };
            part.use_descriptor(descriptor);
            part.is_deferred = false;
            if let Some(url) = &part.descriptor.stream.url { c.backend.append(&[url.to_string()]); }
        });
    }

    // --- Going on with the same title ---

    /// The playing title at its current position, as a new request.
    pub fn continuing_request(&self) -> Option<PlaybackRequest> {
        let play = &self.play;
        if play.item_id.is_empty() { return None; }
        // Before the first picture, where it was going to start.
        let position = if play.position > 0.0 { play.part_position } else { play.queued_seek.unwrap_or(play.start_ms as f64 / 1000.0) };
        Some(PlaybackRequest {
            item_id: play.item_id.clone(),
            series_id: play.series_id.clone(),
            season_id: play.season_id.clone(),
            library_id: play.library_id.clone(),
            start_ms: (position * 1000.0).round().max(0.0) as i64,
            overlay: (*play.overlay).clone(),
            is_movie: play.is_movie,
            content: play.content,
            tracks: TrackOverrides {
                audio: play.audio().map_or(TrackOverride::None, TrackOverride::Stream),
                subtitle: play.subtitle().map_or(TrackOverride::Off, TrackOverride::Stream),
            },
            carry_season_id: play.carry_season_id.clone(),
            is_shuffle: play.is_shuffle,
            resume_floor_ms: play.resume_floor_ms,
            allow_version_prompt: false,
            same_version_as_last: true,
            continues: true,
            ..PlaybackRequest::default()
        })
    }

    /// Plays another version of the title from the same position.
    pub fn switch_version(&mut self, source_id: &str) {
        if !self.is_active() || !self.play.versions.iter().any(|version| version.id == source_id && !version.selected) { return; }
        let position = match self.state {
            PlaybackState::Loading | PlaybackState::Buffering if self.play.queued_seek.is_some() => self.play.queued_seek.unwrap_or_default(),
            PlaybackState::Loading if self.play.position <= 0.0 => self.play.start_ms as f64 / 1000.0,
            _ => self.play.position,
        };
        let Some(request) = self.continuing_request() else { return };
        self.request_playback(PlaybackRequest {
            start_ms: (position * 1000.0).round().max(0.0) as i64,
            media_source_id: source_id.to_owned(),
            // Track numbers belong to one file: the saved choices find them in the other.
            tracks: TrackOverrides::default(),
            same_version_as_last: false,
            ..request
        });
    }
}

impl Play {
    /// The parts after the active one, up to the first that has no session yet: mpv's playlist
    /// must have the same order.
    pub fn later_urls(&self) -> Vec<String> {
        self.parts.iter().skip(self.active + 1).map_while(|part| (!part.is_deferred).then_some(part.descriptor.stream.url.as_ref()?).map(ToString::to_string)).collect()
    }
}

impl Part {
    fn descriptor_request(&self, start_position_ms: i64) -> DescriptorRequest {
        DescriptorRequest {
            item_id: self.item_id.clone(),
            source: self.source.clone(),
            selection: PlaybackSelection { audio_track: self.audio, subtitle_track: self.subtitle, start_position_ms },
            play_session_id: self.descriptor.playback_session_id.clone(),
        }
    }

    /// The version as the server knows it.
    pub fn version_id(&self) -> &str {
        if self.descriptor.media_version_id.is_empty() { &self.source.id } else { &self.descriptor.media_version_id }
    }

    /// Player time at which the stream begins to play.
    pub fn player_start(&self) -> f64 { self.descriptor.start_position_ms as f64 / 1000.0 - self.timeline_offset() }

    /// The subtitle menu as the file itself has it.
    pub fn list_subtitles(&mut self) { self.subtitle_tracks = Arc::new(self.source.subtitle_streams().map(TrackOption::of_stream).collect()); }

    /// Takes the server's stream, and what it says about the tracks.
    pub fn use_descriptor(&mut self, mut descriptor: PlaybackDescriptor) {
        if descriptor.playback_session_id.is_empty() { descriptor.playback_session_id.clone_from(&self.descriptor.playback_session_id); }
        self.duration_ms = descriptor.duration_ms;
        let carries = descriptor.stream.carries_source_tracks;
        // A packaged stream has only the audio and the subtitle the server put in.
        if !carries && let Ok(audio) = descriptor.selected_audio_track_id.trim().parse() { self.audio = Some(audio); }
        if !carries { self.subtitle = None; }
        self.merge_subtitles(&descriptor);
        self.descriptor = descriptor;
    }

    fn merge_subtitles(&mut self, descriptor: &PlaybackDescriptor) {
        let mut options = self.subtitle_tracks.to_vec();
        let mut deliverable = HashSet::new();
        for track in &descriptor.subtitle_tracks {
            if track.is_external && track.external_url.is_none() { continue; }
            // In the stream, but the file does not list it.
            if !track.is_external && track.source_index.is_none() && !track.requires_replan { continue; }
            let known = track.source_index.and_then(|index| options.iter().position(|option| option.index == index));
            let mut option = match known {
                // The file's own entry describes it better.
                Some(position) if !track.is_external => options[position].clone(),
                Some(position) => TrackOption { index: options[position].index, ..sidecar(track) },
                None => {
                    let index = (i32::MIN..=SIDECAR_BASE).rev().find(|&index| options.iter().all(|option| option.index != index)).unwrap_or(SIDECAR_BASE);
                    TrackOption { index, ..sidecar(track) }
                }
            };
            option.is_external = track.is_external;
            option.external_url = track.external_url.clone().filter(|_| track.is_external);
            option.describe(track);
            deliverable.insert(option.index);
            if !track.track_id.is_empty() && track.track_id == descriptor.selected_subtitle_track_id { self.subtitle = Some(option.index); }
            match known {
                Some(position) => options[position] = option,
                None => options.push(option),
            }
        }
        if !descriptor.stream.carries_source_tracks {
            options.retain(|option| deliverable.contains(&option.index) || (option.is_external && option.external_url.is_some()));
            if self.subtitle.is_some_and(|index| options.iter().all(|option| option.index != index)) { self.subtitle = None; }
        }
        self.subtitle_tracks = Arc::new(options);
    }
}

/// A subtitle file beside the stream.
fn sidecar(track: &PlaybackTrack) -> TrackOption {
    let title = match (track.display_title.trim(), track.language.trim()) {
        ("", "") => "External subtitle",
        ("", language) => language,
        _ => &track.display_title,
    };
    TrackOption {
        title: title.to_owned(),
        language: track.language.clone(),
        codec: track.codec.clone(),
        is_default: track.is_default,
        is_forced: track.is_forced,
        is_hearing_impaired: track.is_hearing_impaired,
        ..TrackOption::default()
    }
}
