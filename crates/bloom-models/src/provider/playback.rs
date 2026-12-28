use serde_json::Value;
use url::Url;

use crate::http::HttpMethod;
use crate::media::MediaRef;
use crate::playback::PlaybackDescriptor;
use crate::secret::Secret;
use crate::streams::{MediaSource, MediaStream, PlaybackInfo, TrickplayInfo};
use crate::subtitle_search::{DownloadedSubtitle, SubtitleSearchResult};
use crate::subtitle_sync::{SubtitleSyncCapability, SubtitleSyncState};

/// A request of the playback provider. Reads are GET.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaybackRequest {
    pub method: HttpMethod,
    /// Relative to the server.
    pub endpoint: String,
    /// The JSON body, when the operation has one.
    pub body: Option<Value>,
    /// Sent as `If-Match`.
    pub if_match: Option<String>,
    /// May be sent again after a lost response.
    pub replay_safe: bool,
}

impl PlaybackRequest {
    pub fn get(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            ..Self::default()
        }
    }

    pub fn post(endpoint: impl Into<String>, body: Option<Value>) -> Self {
        Self {
            method: HttpMethod::Post,
            endpoint: endpoint.into(),
            body,
            ..Self::default()
        }
    }
}

/// Why a playback answer could not be used, for the log and the user.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaybackParseError(pub String);

impl std::fmt::Display for PlaybackParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlaybackParseError {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackReplanOperation {
    /// The selected tracks at `position_ms`.
    #[default]
    TrackChange,
    /// A stream anchored at `position_ms` that keeps the current tracks.
    SeekReanchor,
}

/// A new stream for a running session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaybackReplan {
    pub operation: PlaybackReplanOperation,
    /// Source audio index; `None` keeps the current one.
    pub audio_track_index: Option<i32>,
    /// Source subtitle index; `None` with an empty ID is off.
    pub subtitle_track_index: Option<i32>,
    /// The provider's track ID when the source lacks the track.
    pub subtitle_track_id: String,
    /// Source position.
    pub position_ms: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackReportEvent {
    Start,
    #[default]
    Progress,
    Pause,
    Resume,
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackReport {
    pub event: PlaybackReportEvent,
    pub media: MediaRef,
    pub position_ms: Option<i64>,
    pub media_version_id: String,
    pub audio_track_id: String,
    pub subtitle_track_id: String,
    pub playback_session_id: String,
    pub can_seek: bool,
    pub is_paused: bool,
    pub is_muted: bool,
    pub playback_method: String,
    pub repeat_mode: String,
    pub playback_order: String,
}

impl Default for PlaybackReport {
    fn default() -> Self {
        Self {
            event: PlaybackReportEvent::Progress,
            media: MediaRef::default(),
            position_ms: None,
            media_version_id: String::new(),
            audio_track_id: String::new(),
            subtitle_track_id: String::new(),
            playback_session_id: String::new(),
            can_seek: true,
            is_paused: false,
            is_muted: false,
            playback_method: String::new(),
            repeat_mode: String::new(),
            playback_order: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackReportRequest {
    pub request: PlaybackRequest,
    /// A 401 must not end the session while something plays.
    pub defer_session_expiry: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackPreferenceKind {
    Audio,
    Subtitle,
}

/// A track the user picked, to remember on the server. Bloom's automatic selections never become
/// one.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackPreferenceWrite {
    pub kind: TrackPreferenceKind,
    /// The series of an episode, or the movie.
    pub content_id: String,
    /// The account and profile the pick was made under; the write is dropped if they changed.
    pub request_identity: String,
    pub media_source: MediaSource,
    /// Source stream index; `None` turns subtitles off.
    pub stream_index: Option<i32>,
}

/// What a stored track preference read answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoredTrackPreference<'a> {
    /// The reply body.
    Stored(&'a [u8]),
    /// The server keeps none (404).
    Missing,
}

/// How a failed progress report reflects the server's session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackSessionLoss {
    /// Transient or unrelated; keep playing.
    #[default]
    None,
    /// The session is gone; a new one at the same position recovers.
    Expired,
    /// The server ended playback; the player leaves and does not restart.
    Ended,
}

/// The file a subtitle search is for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubtitleSearchTarget {
    pub media: MediaRef,
    pub media_version_id: String,
    pub playback_session_id: String,
    /// The playing source's subtitle streams before the download. A Jellyfin download is the
    /// external stream in the downloaded language that this list lacks, compared by what the
    /// streams are, since a refresh can shift indexes.
    pub known_subtitle_streams: Vec<MediaStream>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubtitleSearchStatus {
    pub available: bool,
    pub providers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubtitleSearchResults {
    pub results: Vec<SubtitleSearchResult>,
    /// Providers that failed while others answered (Silo).
    pub warnings: Vec<String>,
}

// Made once per download, so its size does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum SubtitleDownload {
    /// Ready to load (Silo).
    Ready(DownloadedSubtitle),
    /// The subtitle becomes a stream of the source; the caller finds it in a new playback info
    /// read (Jellyfin).
    NeedsPlaybackInfo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaybackProviderContext {
    pub server_url: Url,
    pub access_token: Secret,
    pub account_id: String,
    pub profile_id: String,
    pub profile_token: Secret,
    pub client_name: String,
    pub client_version: String,
    pub device_id: String,
    pub device_name: String,
    pub device_platform: String,
    pub playback_attempt_id: String,
}

/// The tracks and position a stream should start with. Indexes are source stream indexes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlaybackSelection {
    pub audio_track: Option<i32>,
    pub subtitle_track: Option<i32>,
    pub start_position_ms: i64,
}

/// Finalizes player-facing streams and owns the playback lifecycle's wire contract. Requests a
/// provider has no use for answer `None`.
pub trait PlaybackProvider: Send + Sync {
    /// The capability document read before the first playback.
    fn capabilities_endpoint(&self) -> Option<String> {
        None
    }
    /// Whether playback may go ahead with the document read.
    fn accept_capabilities(&self, _context: &PlaybackProviderContext, _document: &Value) -> bool {
        true
    }

    /// `None` when the source has no playable stream.
    fn create_descriptor(
        &self,
        context: &PlaybackProviderContext,
        media: &MediaRef,
        source: &MediaSource,
        selection: PlaybackSelection,
        playback_session_id: &str,
    ) -> Option<PlaybackDescriptor>;

    fn create_trickplay_info_request(
        &self,
        _context: &PlaybackProviderContext,
        _media: &MediaRef,
        _file_id: &str,
    ) -> Option<PlaybackRequest> {
        None
    }
    fn parse_trickplay_info_response(
        &self,
        _context: &PlaybackProviderContext,
        _media: &MediaRef,
        _response: &Value,
        _file_id: &str,
    ) -> TrickplayInfo {
        TrickplayInfo::new()
    }
    /// The authorized URL of one sheet.
    fn create_trickplay_tile_url(
        &self,
        context: &PlaybackProviderContext,
        item_id: &str,
        width: i32,
        tile_index: i32,
    ) -> Option<Url>;

    fn create_playback_info_request(
        &self,
        _context: &PlaybackProviderContext,
        _media: &MediaRef,
        _source: Option<&MediaSource>,
    ) -> Option<PlaybackRequest> {
        None
    }
    fn parse_playback_info_response(
        &self,
        _context: &PlaybackProviderContext,
        _media: &MediaRef,
        _response: &Value,
        _source: Option<&MediaSource>,
    ) -> Result<PlaybackInfo, PlaybackParseError> {
        Err(PlaybackParseError::default())
    }

    fn create_playback_start_request(
        &self,
        _context: &PlaybackProviderContext,
        _media: &MediaRef,
        _source: &MediaSource,
        _selection: PlaybackSelection,
    ) -> Option<PlaybackRequest> {
        None
    }
    fn parse_playback_start_response(
        &self,
        _context: &PlaybackProviderContext,
        _media: &MediaRef,
        _response: &Value,
        _source: &MediaSource,
    ) -> Result<PlaybackDescriptor, PlaybackParseError> {
        Err(PlaybackParseError::default())
    }

    /// A new stream for an active session: a track change on a stream that carries only the
    /// selected tracks, or a seek outside what a server stream has produced.
    fn create_replan_request(
        &self,
        _context: &PlaybackProviderContext,
        _playback_session_id: &str,
        _replan: &PlaybackReplan,
    ) -> Option<PlaybackRequest> {
        None
    }
    fn parse_replan_response(
        &self,
        _context: &PlaybackProviderContext,
        _response: &Value,
    ) -> Result<PlaybackDescriptor, PlaybackParseError> {
        Err(PlaybackParseError::default())
    }

    /// Server-side subtitle sync. It applies to tracks with a `sync_key`.
    fn supports_subtitle_sync(&self) -> bool {
        false
    }
    /// The capability document that gates the sync.
    fn create_subtitle_sync_status_request(&self) -> Option<PlaybackRequest> {
        None
    }
    /// Unavailable when unreadable.
    fn parse_subtitle_sync_status(&self, _body: &[u8]) -> SubtitleSyncCapability {
        SubtitleSyncCapability::default()
    }
    /// Reads one subtitle's timing and latest job. The reply's ETag is what a reset needs.
    fn create_subtitle_sync_read_request(
        &self,
        _media_file_id: &str,
        _sync_key: &str,
    ) -> Option<PlaybackRequest> {
        None
    }
    /// Starts a job, or joins the subtitle's active one.
    fn create_subtitle_sync_start_request(
        &self,
        _media_file_id: &str,
        _sync_key: &str,
    ) -> Option<PlaybackRequest> {
        None
    }
    /// Restores the original timing; `etag` is from the last read.
    fn create_subtitle_timing_reset_request(
        &self,
        _media_file_id: &str,
        _sync_key: &str,
        _etag: &str,
    ) -> Option<PlaybackRequest> {
        None
    }
    /// The answer of a read, a start or a reset.
    fn parse_subtitle_sync_state(&self, _body: &[u8]) -> Option<SubtitleSyncState> {
        None
    }

    /// A read that tells whether the server stores a track preference for a loaded item; `None`
    /// when nothing depends on it.
    fn create_track_preference_read_request(
        &self,
        _info: &PlaybackInfo,
    ) -> Option<PlaybackRequest> {
        None
    }
    fn apply_track_preference_read(
        &self,
        _info: &mut PlaybackInfo,
        _stored: StoredTrackPreference<'_>,
    ) {
    }
    /// Remembers a track pick; `None` when the provider keeps no writable preference.
    fn create_track_preference_write_request(
        &self,
        _write: &TrackPreferenceWrite,
    ) -> Option<PlaybackRequest> {
        None
    }

    /// Online subtitle search through the server.
    fn supports_subtitle_search(&self) -> bool {
        false
    }
    /// The capability document that gates the search; `None` when it is always offered.
    fn create_subtitle_search_status_request(
        &self,
        _context: &PlaybackProviderContext,
    ) -> Option<PlaybackRequest> {
        None
    }
    fn parse_subtitle_search_status(&self, _body: &[u8]) -> Option<SubtitleSearchStatus> {
        None
    }
    /// `language` is an ISO 639-2 code (`eng`).
    fn create_subtitle_search_request(
        &self,
        _context: &PlaybackProviderContext,
        _target: &SubtitleSearchTarget,
        _language: &str,
    ) -> Option<PlaybackRequest> {
        None
    }
    fn parse_subtitle_search_response(
        &self,
        _body: &[u8],
    ) -> Result<SubtitleSearchResults, PlaybackParseError> {
        Err(PlaybackParseError::default())
    }
    fn create_subtitle_download_request(
        &self,
        _context: &PlaybackProviderContext,
        _target: &SubtitleSearchTarget,
        _result: &SubtitleSearchResult,
    ) -> Option<PlaybackRequest> {
        None
    }
    fn parse_subtitle_download_response(
        &self,
        _context: &PlaybackProviderContext,
        _target: &SubtitleSearchTarget,
        _result: &SubtitleSearchResult,
        _body: &[u8],
    ) -> Result<SubtitleDownload, PlaybackParseError> {
        Err(PlaybackParseError::default())
    }

    /// `None` when the provider has nothing to send for this event.
    fn create_report_request(&self, report: &PlaybackReport) -> Option<PlaybackReportRequest>;
    /// A started session expires if its stream is not read soon, so later parts of a multi-part
    /// item start theirs only when needed.
    fn queued_sessions_expire(&self) -> bool {
        false
    }
    fn classify_report_failure(
        &self,
        _report: &PlaybackReport,
        _http_status: u16,
    ) -> PlaybackSessionLoss {
        PlaybackSessionLoss::None
    }
}
