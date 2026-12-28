//! Playback: Silo decides how a file is delivered, and keeps a session that Bloom reports to.

mod capabilities;
mod decision;
mod preferences;
mod subtitles;
pub(crate) mod url;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;
use std::sync::{Mutex, MutexGuard};

use ::url::Url;
use bloom_models::dates::parse_instant;
use bloom_models::http::HttpMethod;
use bloom_models::media::MediaRef;
use bloom_models::playback::PlaybackDescriptor;
use bloom_models::provider::{
    PlaybackParseError, PlaybackProvider, PlaybackProviderContext, PlaybackReplan,
    PlaybackReplanOperation, PlaybackReport, PlaybackReportEvent, PlaybackReportRequest,
    PlaybackRequest, PlaybackSelection, PlaybackSessionLoss, StoredTrackPreference,
    SubtitleDownload, SubtitleSearchResults, SubtitleSearchStatus, SubtitleSearchTarget,
    TrackPreferenceWrite,
};
use bloom_models::streams::{MediaSource, PlaybackInfo, TrickplayInfo};
use bloom_models::subtitle_search::SubtitleSearchResult;
use bloom_models::subtitle_sync::{SubtitleSyncCapability, SubtitleSyncState};
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use self::decision::SubtitleOrdinals;
use crate::catalog::{Clock, system_clock};
use crate::encoding::{query_value, with_id};
use crate::json::{self, Wire, identity};
use crate::mapper::versions;

const HLS_RENDITIONS: &str = "hls_subtitle_renditions_v1";
const HLS_REMUX_RENDITIONS: &str = "hls_remux_subtitle_renditions_v1";
const SEEK_REANCHOR: &str = "seek_reanchor_v1";
const TRICKPLAY: &str = "trickplay_v1";

const MAX_SCOPES: usize = 32;
const MAX_PREVIEW_ITEMS: usize = 64;
const MAX_SESSIONS: usize = 64;

/// The server, profile and account an answer belongs to.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Scope {
    server_url: Url,
    profile_id: String,
    account_id: String,
}

impl Scope {
    fn of(context: &PlaybackProviderContext) -> Self {
        Self {
            server_url: context.server_url.clone(),
            profile_id: context.profile_id.clone(),
            account_id: context.account_id.clone(),
        }
    }
}

struct Server {
    installation_id: String,
    features: HashSet<String>,
}

struct Previews {
    width: i32,
    sheets: Vec<Url>,
    expires_at: Timestamp,
}

struct Session {
    media: MediaRef,
    scope: Scope,
    attempt_id: String,
    installation_id: String,
    plan: Map<String, Value>,
    source: MediaSource,
    sequence: i64,
    started: u64,
}

#[derive(Default)]
struct State {
    servers: HashMap<Scope, Server>,
    /// The files of an item that have previews.
    preview_files: HashMap<(Scope, String), HashSet<String>>,
    previews: HashMap<(Scope, String), Previews>,
    sessions: HashMap<String, Session>,
    sessions_started: u64,
}

impl State {
    fn offers(&self, scope: &Scope, feature: &str) -> bool {
        self.servers
            .get(scope)
            .is_some_and(|server| server.features.contains(feature))
    }
}

/// Inserts into a small cache, which starts over when it is full.
fn remember<K: Eq + Hash, V>(cache: &mut HashMap<K, V>, limit: usize, key: K, value: V) {
    if cache.len() >= limit {
        cache.clear();
    }
    cache.insert(key, value);
}

/// Remembers what the server offered and the sessions it started, which later requests refer to.
pub struct SiloPlaybackProvider {
    clock: Clock,
    state: Mutex<State>,
}

impl SiloPlaybackProvider {
    pub fn new() -> Self {
        Self::with_clock(system_clock())
    }

    /// The clock tells when signed preview sheets expire.
    pub fn with_clock(clock: Clock) -> Self {
        Self {
            clock,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The session a start response opened. The server opened it even when
    /// [`PlaybackProvider::parse_playback_start_response`] refuses the stream; the caller then
    /// reports a stop for it, or it runs until the server reaps it.
    pub fn started_session_id(&self, response: &Value) -> Option<String> {
        let id = session_id(response);
        self.state().sessions.contains_key(&id).then_some(id)
    }
}

impl Default for SiloPlaybackProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for SiloPlaybackProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SiloPlaybackProvider")
    }
}

fn session_id(response: &Value) -> String {
    match response.at("session_id") {
        Value::String(id) => id.clone(),
        _ => response.object("playback_plan").owned("session_id"),
    }
}

/// The server's own message, else why Bloom refused, else that it did.
fn refusal(response: &Value, rejection: String, fallback: &str) -> PlaybackParseError {
    let message = response.object("terminal").trimmed("message");
    PlaybackParseError(
        [message, rejection]
            .into_iter()
            .find(|reason| !reason.is_empty())
            .unwrap_or_else(|| fallback.to_owned()),
    )
}

/// A position in seconds.
fn seconds(position_ms: i64) -> Value {
    json::number(position_ms.max(0) as f64 / 1000.0)
}

fn replay_safe(request: PlaybackRequest) -> PlaybackRequest {
    PlaybackRequest {
        replay_safe: true,
        ..request
    }
}

impl PlaybackProvider for SiloPlaybackProvider {
    fn capabilities_endpoint(&self) -> Option<String> {
        Some("/api/v2/playback/capabilities".to_owned())
    }

    fn accept_capabilities(&self, context: &PlaybackProviderContext, document: &Value) -> bool {
        let scope = Scope::of(context);
        let mut state = self.state();
        state.servers.remove(&scope);
        let features: HashSet<String> = document.texts("features").into_iter().collect();
        let installation_id = document.owned("installation_id");
        let accepted = document.text("state") == "available"
            && document.flag("allowed")
            && document
                .list("protocol_versions")
                .iter()
                .any(|version| json::int32(version) == Some(3))
            && features.contains("playback_plan_v3")
            && document
                .texts("deliveries")
                .iter()
                .any(|delivery| delivery == "original_http")
            && !installation_id.is_empty();
        if accepted {
            let server = Server {
                installation_id,
                features,
            };
            remember(&mut state.servers, MAX_SCOPES, scope, server);
        }
        accepted
    }

    /// Silo streams only from a session.
    fn create_descriptor(
        &self,
        _context: &PlaybackProviderContext,
        _media: &MediaRef,
        _source: &MediaSource,
        _selection: PlaybackSelection,
        _playback_session_id: &str,
    ) -> Option<PlaybackDescriptor> {
        None
    }

    // Seek previews

    fn create_trickplay_info_request(
        &self,
        context: &PlaybackProviderContext,
        media: &MediaRef,
        file_id: &str,
    ) -> Option<PlaybackRequest> {
        let scope = Scope::of(context);
        let mut state = self.state();
        let offered = state.offers(&scope, TRICKPLAY);
        let key = (scope, media.item_id.clone());
        state.previews.remove(&key);
        let has_previews = !file_id.is_empty()
            && state
                .preview_files
                .get(&key)
                .is_some_and(|files| files.contains(file_id));
        if !offered || !has_previews {
            return None;
        }
        let route = with_id("/api/v2/watch/{}/trickplay", &media.item_id)?;
        Some(PlaybackRequest::get(format!(
            "{route}?file_id={}",
            query_value(file_id)
        )))
    }

    fn parse_trickplay_info_response(
        &self,
        context: &PlaybackProviderContext,
        media: &MediaRef,
        response: &Value,
        file_id: &str,
    ) -> TrickplayInfo {
        let key = (Scope::of(context), media.item_id.clone());
        let mut state = self.state();
        state.previews.remove(&key);
        if response.text("file_id") != file_id {
            return TrickplayInfo::new();
        }
        let info = versions::trickplay(response);
        let expires_at = parse_instant(response.text("expires_at"))
            .filter(|expires_at| *expires_at > (self.clock)());
        let (Some(width), Some(expires_at)) = (info.keys().next().copied(), expires_at) else {
            return TrickplayInfo::new();
        };

        // Sheets come in any order; each position must be there once.
        let sheets = response.list("sheets");
        let mut urls = vec![None; sheets.len()];
        for sheet in sheets {
            let slot = sheet
                .int("index")
                .and_then(|index| urls.get_mut(usize::try_from(index).ok()?));
            match (
                slot,
                self::url::absolute(&context.server_url, sheet.text("url")),
            ) {
                (Some(slot @ None), Some(url)) => *slot = Some(url),
                _ => return TrickplayInfo::new(),
            }
        }
        let previews = Previews {
            width,
            sheets: urls.into_iter().flatten().collect(),
            expires_at,
        };
        remember(&mut state.previews, MAX_SCOPES, key, previews);
        info
    }

    fn create_trickplay_tile_url(
        &self,
        context: &PlaybackProviderContext,
        item_id: &str,
        width: i32,
        tile_index: i32,
    ) -> Option<Url> {
        let state = self.state();
        let previews = state
            .previews
            .get(&(Scope::of(context), item_id.to_owned()))?;
        if previews.width != width || previews.expires_at <= (self.clock)() {
            return None;
        }
        previews
            .sheets
            .get(usize::try_from(tile_index).ok()?)
            .cloned()
    }

    // Files and start

    fn create_playback_info_request(
        &self,
        _context: &PlaybackProviderContext,
        media: &MediaRef,
        _source: Option<&MediaSource>,
    ) -> Option<PlaybackRequest> {
        with_id("/api/v2/watch/{}", &media.item_id).map(PlaybackRequest::get)
    }

    fn parse_playback_info_response(
        &self,
        context: &PlaybackProviderContext,
        media: &MediaRef,
        response: &Value,
        _source: Option<&MediaSource>,
    ) -> Result<PlaybackInfo, PlaybackParseError> {
        let files = response
            .list("versions")
            .iter()
            .filter(|version| version.flag("trickplay_available"))
            .map(|version| version.owned("file_id"))
            .collect();
        remember(
            &mut self.state().preview_files,
            MAX_PREVIEW_ITEMS,
            (Scope::of(context), media.item_id.clone()),
            files,
        );
        let info = versions::playback_info(response);
        if info.media_sources.is_empty() {
            return Err(PlaybackParseError(
                "Silo watch state has no playable files".to_owned(),
            ));
        }
        Ok(info)
    }

    fn create_playback_start_request(
        &self,
        context: &PlaybackProviderContext,
        _media: &MediaRef,
        source: &MediaSource,
        selection: PlaybackSelection,
    ) -> Option<PlaybackRequest> {
        let state = self.state();
        let server = state.servers.get(&Scope::of(context))?;
        if source.id.is_empty()
            || context.profile_id.is_empty()
            || context.playback_attempt_id.is_empty()
        {
            return None;
        }
        let mut features = vec![
            "playback_plan_v3",
            "neutral_playback_v3_contract_v1",
            "sequenced_progress_v1",
            "plan_source_duration_v1",
            "embedded_subtitles_v1",
        ];
        // An embedded text subtitle then travels inside the HLS stream, where mpv selects it,
        // instead of as a sidecar that Silo must extract from the whole file first.
        if server.features.contains(HLS_RENDITIONS) {
            features.push(HLS_RENDITIONS);
            if server.features.contains(HLS_REMUX_RENDITIONS) {
                features.push(HLS_REMUX_RENDITIONS);
            }
        }
        let mut body = json!({
            "installation_id": server.installation_id,
            "protocol_version": 3,
            "client_features": features,
            "file_id": source.id,
            "profile_id": context.profile_id,
            "playback_attempt_id": context.playback_attempt_id,
            "allow_alternate_versions": false,
            "quality_preference": "auto",
            "subtitle_fidelity_preference": "compatible",
            "start_position": seconds(selection.start_position_ms),
            "client_capabilities": capabilities::client(),
            "client_playback_context": capabilities::playback_context(context),
        });
        if let Some(audio) = selection.audio_track.filter(|index| *index >= 0) {
            body["audio_track_index"] = audio.into();
        }
        let subtitle = selection
            .subtitle_track
            .and_then(|index| SubtitleOrdinals::of(source).of_stream(index));
        if let Some(ordinal) = subtitle {
            body["subtitle_track_index"] = ordinal.into();
        }
        // The attempt ID makes a repeated start answer the same session.
        Some(replay_safe(PlaybackRequest::post(
            "/api/v2/playback/start",
            Some(body),
        )))
    }

    fn parse_playback_start_response(
        &self,
        context: &PlaybackProviderContext,
        media: &MediaRef,
        response: &Value,
        source: &MediaSource,
    ) -> Result<PlaybackDescriptor, PlaybackParseError> {
        const UNSUPPORTED: &str = "Silo returned an unsupported or malformed playback decision";
        let scope = Scope::of(context);
        let mut state = self.state();
        let parsed = decision::descriptor(
            context,
            media,
            response,
            source,
            state.offers(&scope, SEEK_REANCHOR),
        );
        let id = session_id(response);
        let installation_id = state
            .servers
            .get(&scope)
            .map(|server| server.installation_id.clone());
        let known = response.int("protocol_version") == Some(3)
            && !id.is_empty()
            && !context.playback_attempt_id.is_empty();
        let installation_id = installation_id.filter(|_| known);
        let has_session = installation_id.is_some();
        if let Some(installation_id) = installation_id {
            // The player never stops a session it abandoned (a superseded start, a part it never
            // reached). Silo reaps those, so the oldest are forgotten here.
            if state.sessions.len() >= MAX_SESSIONS && !state.sessions.contains_key(&id) {
                let oldest = state
                    .sessions
                    .iter()
                    .min_by_key(|(_, session)| session.started)
                    .map(|(id, _)| id.clone());
                if let Some(oldest) = oldest {
                    state.sessions.remove(&oldest);
                }
            }
            state.sessions_started += 1;
            let session = Session {
                media: media.clone(),
                scope,
                attempt_id: context.playback_attempt_id.clone(),
                installation_id,
                plan: response.object("playback_plan").clone(),
                source: source.clone(),
                sequence: 0,
                started: state.sessions_started,
            };
            state.sessions.insert(id, session);
        }
        match parsed {
            Ok(descriptor) if has_session && descriptor.is_valid() => Ok(descriptor),
            Ok(_) => Err(refusal(response, String::new(), UNSUPPORTED)),
            Err(rejection) => Err(refusal(response, rejection, UNSUPPORTED)),
        }
    }

    // Replans

    fn create_replan_request(
        &self,
        context: &PlaybackProviderContext,
        playback_session_id: &str,
        replan: &PlaybackReplan,
    ) -> Option<PlaybackRequest> {
        let state = self.state();
        let session = state
            .sessions
            .get(playback_session_id)
            .filter(|session| session.scope == Scope::of(context))?;
        let plan = &session.plan;
        let file_id = identity(plan.at("effective_media_file_id"));
        let current = plan.object("selected_tracks");
        let mut selected = Map::new();
        let audio = replan
            .audio_track_index
            .or_else(|| current.at("audio").int("index"))
            .filter(|index| *index >= 0);
        if let Some(audio) = audio {
            selected.insert(
                "audio".to_owned(),
                json!({ "id": format!("file:{file_id}:audio:{audio}"), "index": audio }),
            );
        }
        let operation = match replan.operation {
            // A reanchor moves the timeline only; the server keeps its tracks.
            PlaybackReplanOperation::SeekReanchor => {
                if let Some(subtitle) = current.get("subtitle") {
                    selected.insert("subtitle".to_owned(), subtitle.clone());
                }
                "seek_reanchor"
            }
            // A track change that leaves out the subtitle turns subtitles off.
            PlaybackReplanOperation::TrackChange => {
                let ordinal = replan.subtitle_track_id.trim().parse().ok().or_else(|| {
                    SubtitleOrdinals::of(&session.source).of_stream(replan.subtitle_track_index?)
                });
                if let Some(ordinal) = ordinal.filter(|ordinal: &i32| *ordinal >= 0) {
                    let listed = plan
                        .object("subtitle")
                        .list("inventory")
                        .iter()
                        .rfind(|track| track.int("combined_index") == Some(ordinal))
                        .and_then(|track| track.at("track_id").as_str());
                    let id = listed.map_or_else(
                        || format!("file:{file_id}:subtitle:{ordinal}"),
                        str::to_owned,
                    );
                    selected.insert("subtitle".to_owned(), json!({ "id": id, "index": ordinal }));
                }
                "track_change"
            }
        };
        let body = json!({
            "installation_id": session.installation_id,
            "protocol_version": 3,
            "playback_attempt_id": session.attempt_id,
            "replan_request_id": Uuid::new_v4().to_string(),
            "failed_plan_id": plan.at("plan_id"),
            "plan_attempt_id": Uuid::new_v4().to_string(),
            "plan_attempt_key": plan.at("plan_attempt_key"),
            "attempted_plan_keys": [],
            "attempt_count": 1,
            "operation": operation,
            "quality_preference": "auto",
            "position_seconds": seconds(replan.position_ms),
            "selected_tracks": selected,
            "client_capabilities": capabilities::client(),
            "client_playback_context": capabilities::playback_context(context),
        });
        let endpoint = with_id("/api/v2/playback/{}/replan", playback_session_id)?;
        Some(replay_safe(PlaybackRequest::post(endpoint, Some(body))))
    }

    fn parse_replan_response(
        &self,
        context: &PlaybackProviderContext,
        response: &Value,
    ) -> Result<PlaybackDescriptor, PlaybackParseError> {
        const UNSUPPORTED: &str = "Silo returned an unsupported replan";
        let scope = Scope::of(context);
        let mut state = self.state();
        let can_reanchor = state.offers(&scope, SEEK_REANCHOR);
        let session = state
            .sessions
            .get_mut(&session_id(response))
            .filter(|session| session.scope == scope)
            .ok_or_else(|| {
                PlaybackParseError("Silo answered for an unknown playback session".to_owned())
            })?;
        let parsed = decision::descriptor(
            context,
            &session.media,
            response,
            &session.source,
            can_reanchor,
        );
        match parsed {
            Ok(descriptor) if descriptor.is_valid() => {
                session.plan = response.object("playback_plan").clone();
                Ok(descriptor)
            }
            Ok(_) => Err(refusal(response, String::new(), UNSUPPORTED)),
            Err(rejection) => Err(refusal(response, rejection, UNSUPPORTED)),
        }
    }

    // Subtitle sync

    fn supports_subtitle_sync(&self) -> bool {
        true
    }

    fn create_subtitle_sync_status_request(&self) -> Option<PlaybackRequest> {
        Some(subtitles::sync_status_request())
    }

    fn parse_subtitle_sync_status(&self, body: &[u8]) -> SubtitleSyncCapability {
        subtitles::sync_capability(body)
    }

    fn create_subtitle_sync_read_request(
        &self,
        media_file_id: &str,
        sync_key: &str,
    ) -> Option<PlaybackRequest> {
        subtitles::sync_request(HttpMethod::Get, media_file_id, sync_key)
    }

    fn create_subtitle_sync_start_request(
        &self,
        media_file_id: &str,
        sync_key: &str,
    ) -> Option<PlaybackRequest> {
        subtitles::sync_request(HttpMethod::Post, media_file_id, sync_key)
    }

    fn create_subtitle_timing_reset_request(
        &self,
        media_file_id: &str,
        sync_key: &str,
        etag: &str,
    ) -> Option<PlaybackRequest> {
        subtitles::timing_reset_request(media_file_id, sync_key, etag)
    }

    fn parse_subtitle_sync_state(&self, body: &[u8]) -> Option<SubtitleSyncState> {
        subtitles::sync_state(body)
    }

    // Track preferences

    fn create_track_preference_read_request(&self, info: &PlaybackInfo) -> Option<PlaybackRequest> {
        preferences::read_request(info)
    }

    fn apply_track_preference_read(
        &self,
        info: &mut PlaybackInfo,
        stored: StoredTrackPreference<'_>,
    ) {
        preferences::apply(info, stored);
    }

    fn create_track_preference_write_request(
        &self,
        write: &TrackPreferenceWrite,
    ) -> Option<PlaybackRequest> {
        preferences::write_request(write)
    }

    // Subtitle search

    fn supports_subtitle_search(&self) -> bool {
        true
    }

    fn create_subtitle_search_status_request(
        &self,
        _context: &PlaybackProviderContext,
    ) -> Option<PlaybackRequest> {
        Some(subtitles::search_status_request())
    }

    fn parse_subtitle_search_status(&self, body: &[u8]) -> Option<SubtitleSearchStatus> {
        subtitles::search_status(body)
    }

    fn create_subtitle_search_request(
        &self,
        _context: &PlaybackProviderContext,
        target: &SubtitleSearchTarget,
        language: &str,
    ) -> Option<PlaybackRequest> {
        subtitles::search_request(target, language)
    }

    fn parse_subtitle_search_response(
        &self,
        body: &[u8],
    ) -> Result<SubtitleSearchResults, PlaybackParseError> {
        subtitles::search_results(body)
    }

    fn create_subtitle_download_request(
        &self,
        _context: &PlaybackProviderContext,
        target: &SubtitleSearchTarget,
        result: &SubtitleSearchResult,
    ) -> Option<PlaybackRequest> {
        subtitles::download_request(target, result)
    }

    fn parse_subtitle_download_response(
        &self,
        context: &PlaybackProviderContext,
        target: &SubtitleSearchTarget,
        result: &SubtitleSearchResult,
        body: &[u8],
    ) -> Result<SubtitleDownload, PlaybackParseError> {
        subtitles::downloaded(context, target, result, body)
    }

    // Reports

    fn create_report_request(&self, report: &PlaybackReport) -> Option<PlaybackReportRequest> {
        // The start request is the start report.
        if report.event == PlaybackReportEvent::Start {
            return None;
        }
        let stops = report.event == PlaybackReportEvent::Stop;
        let mut state = self.state();
        let session = state
            .sessions
            .get_mut(&report.playback_session_id)
            .filter(|session| session.media == report.media)?;
        let mut body = json!({ "installation_id": session.installation_id });
        // A stop without a position ends a session that never played.
        if report.position_ms.is_some() || !stops {
            session.sequence += 1;
            body["sequence"] = session.sequence.into();
            body["position"] = seconds(report.position_ms.unwrap_or_default());
            body["is_paused"] =
                (report.event == PlaybackReportEvent::Pause || report.is_paused).into();
        }
        let mut endpoint = with_id("/api/v2/playback/{}", &report.playback_session_id)?;
        let method = if stops {
            body["stop_id"] = Uuid::new_v4().to_string().into();
            state.sessions.remove(&report.playback_session_id);
            HttpMethod::Delete
        } else {
            endpoint.push_str("/progress");
            HttpMethod::Post
        };
        Some(PlaybackReportRequest {
            request: PlaybackRequest {
                method,
                endpoint,
                body: Some(body),
                if_match: None,
                // Sequence and stop ID let the server recognize a repeat.
                replay_safe: true,
            },
            defer_session_expiry: !stops,
        })
    }

    /// Silo expires a session after about 45 s without stream reads or progress.
    fn queued_sessions_expire(&self) -> bool {
        true
    }

    fn classify_report_failure(
        &self,
        report: &PlaybackReport,
        http_status: u16,
    ) -> PlaybackSessionLoss {
        if matches!(
            report.event,
            PlaybackReportEvent::Start | PlaybackReportEvent::Stop
        ) {
            return PlaybackSessionLoss::None;
        }
        match http_status {
            // An administrator ended the session.
            410 => PlaybackSessionLoss::Ended,
            // The attempt expired or was reaped; a new session recovers.
            404 => PlaybackSessionLoss::Expired,
            _ => PlaybackSessionLoss::None,
        }
    }
}
