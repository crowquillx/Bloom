//! What the player needs to start: a finalized stream, its tracks and chapters.

use std::fmt;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::artwork::ArtworkRef;
use crate::audio::{AudioOutputPlan, AudioSourceMetadata};
use crate::http::{Headers, loggable_url};
use crate::media::MediaRef;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Chapter {
    pub name: String,
    pub start_ms: i64,
    /// `None` when unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<i32>,
    /// The file these chapters belong to, when the provider has chapters per file.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub thumbnail_thumbhash: String,
    /// The thumbnail. Silo's signed URL is its [`ArtworkRef::source_url`].
    #[serde(
        deserialize_with = "crate::artwork::valid_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub artwork: Option<ArtworkRef>,
}

named_enum! {
    pub enum PlaybackMethod {
        Unknown => "unknown",
        DirectPlay => "directPlay",
        DirectStream => "directStream",
        Transcode => "transcode",
    } default Unknown
}

/// The stream mpv opens. The URL and headers hold credentials: they never serialize, and `Debug`
/// hides the query and header values.
#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamRequest {
    #[serde(skip)]
    pub url: Option<Url>,
    #[serde(skip)]
    pub headers: Headers,
    pub method: PlaybackMethod,
    pub pins_audio_track: bool,
    pub pins_subtitle_track: bool,
    pub pinned_audio_track_id: String,
    pub pinned_subtitle_track_id: String,
    /// Added to a player position to get the source position. Not 0 when a server stream starts
    /// its own clock at a resume point.
    pub timeline_offset_ms: i64,
    /// The player may seek only inside what the server has produced; other seeks ask the provider
    /// for a stream anchored at the new position.
    pub seek_requires_reanchor: bool,
    /// False when the stream holds only the tracks delivered below, in mpv order, instead of every
    /// source stream.
    pub carries_source_tracks: bool,
    /// Source stream indexes.
    pub delivered_audio_tracks: Vec<i32>,
    pub delivered_subtitle_tracks: Vec<i32>,
    /// The pinned subtitle is part of the picture; another choice needs a new stream.
    pub subtitle_burned_in: bool,
}

impl Default for StreamRequest {
    fn default() -> Self {
        Self {
            url: None,
            headers: Headers::default(),
            method: PlaybackMethod::Unknown,
            pins_audio_track: false,
            pins_subtitle_track: false,
            pinned_audio_track_id: String::new(),
            pinned_subtitle_track_id: String::new(),
            timeline_offset_ms: 0,
            seek_requires_reanchor: false,
            carries_source_tracks: true,
            delivered_audio_tracks: Vec::new(),
            delivered_subtitle_tracks: Vec::new(),
            subtitle_burned_in: false,
        }
    }
}

impl StreamRequest {
    pub fn is_valid(&self) -> bool {
        self.url.is_some() && self.method != PlaybackMethod::Unknown
    }
}

impl fmt::Debug for StreamRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamRequest")
            .field("url", &self.url.as_ref().map(loggable_url))
            .field("headers", &self.headers)
            .field("method", &self.method)
            .field("pinned_audio_track_id", &self.pinned_audio_track_id)
            .field("pinned_subtitle_track_id", &self.pinned_subtitle_track_id)
            .field("timeline_offset_ms", &self.timeline_offset_ms)
            .field("seek_requires_reanchor", &self.seek_requires_reanchor)
            .field("carries_source_tracks", &self.carries_source_tracks)
            .field("delivered_audio_tracks", &self.delivered_audio_tracks)
            .field("delivered_subtitle_tracks", &self.delivered_subtitle_tracks)
            .field("subtitle_burned_in", &self.subtitle_burned_in)
            .finish_non_exhaustive()
    }
}

open_enum! {
    pub enum PlaybackTrackKind { Audio => "audio", Video => "video", Subtitle => "subtitle" }
}

/// A track the player can offer for the current stream.
#[derive(Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackTrack {
    pub track_id: String,
    pub kind: PlaybackTrackKind,
    pub language: String,
    pub codec: String,
    pub display_title: String,
    pub is_default: bool,
    pub is_forced: bool,
    pub is_external: bool,
    pub is_hearing_impaired: bool,
    pub audio: AudioSourceMetadata,
    /// The resolved, authorized subtitle file for mpv. In memory only.
    #[serde(skip)]
    pub external_url: Option<Url>,
    /// The source stream this track delivers, so a sidecar replaces its menu entry; `None` for a
    /// track that exists only in the plan.
    #[serde(with = "crate::keys::absent_is_minus_one")]
    pub source_index: Option<i32>,
    /// The current stream cannot select this track; choosing it asks the provider for a new one.
    pub requires_replan: bool,
    /// The server's stored copy of a downloaded subtitle (Silo), so a download keeps its menu
    /// entry when a new stream lists it.
    pub stored_subtitle_id: String,
    /// Names the subtitle to the server's subtitle sync; empty when the server cannot retime it.
    pub sync_key: String,
}

impl fmt::Debug for PlaybackTrack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlaybackTrack")
            .field("track_id", &self.track_id)
            .field("kind", &self.kind)
            .field("language", &self.language)
            .field("codec", &self.codec)
            .field("display_title", &self.display_title)
            .field(
                "external_url",
                &self.external_url.as_ref().map(loggable_url),
            )
            .field("source_index", &self.source_index)
            .field("requires_replan", &self.requires_replan)
            .field("sync_key", &self.sync_key)
            .finish_non_exhaustive()
    }
}

/// Which playback events the provider takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlaybackReportingCapabilities {
    pub start: bool,
    pub progress: bool,
    pub pause: bool,
    pub stop: bool,
}

/// Everything the player needs to play an item. Positions are source positions.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackDescriptor {
    pub media: MediaRef,
    pub stream: StreamRequest,
    pub media_version_id: String,
    pub playback_session_id: String,
    pub duration_ms: i64,
    pub start_position_ms: i64,
    pub audio_tracks: Vec<PlaybackTrack>,
    pub subtitle_tracks: Vec<PlaybackTrack>,
    pub selected_audio_track_id: String,
    pub selected_subtitle_track_id: String,
    pub audio_output_plan: AudioOutputPlan,
    pub chapters: Vec<Chapter>,
    pub reporting: PlaybackReportingCapabilities,
}

impl PlaybackDescriptor {
    pub fn is_valid(&self) -> bool {
        self.media.is_valid() && self.stream.is_valid()
    }
}
