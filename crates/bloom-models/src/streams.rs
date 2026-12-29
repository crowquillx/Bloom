//! What a server knows about a file: streams, sources and trickplay sheets.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::keys::{self, is_default};
use crate::server_tracks::ServerTrackPreferences;

open_enum! {
    pub enum MediaStreamKind { Audio => "Audio", Video => "Video", Subtitle => "Subtitle" }
}

/// One stream of a source file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaStream {
    /// The provider's stream index, -1 when it sent none.
    pub index: i32,
    #[serde(rename = "type")]
    pub kind: MediaStreamKind,
    pub codec: String,
    pub language: String,
    pub title: String,
    /// The container's own title tag, when the provider reports it apart from the title (Silo).
    /// Server track signatures name it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub embedded_title: String,
    /// `title` was filled from `embedded_title`: the provider's own title is empty, which is what
    /// a server track signature must carry.
    #[serde(skip_serializing_if = "is_default")]
    pub title_from_embedded_title: bool,
    pub display_title: String,
    pub is_default: bool,
    pub is_forced: bool,
    pub is_external: bool,
    pub is_hearing_impaired: bool,
    pub channels: i32,
    pub channel_layout: String,
    pub bit_rate: i64,
    pub sample_rate: i32,
    pub bit_depth: i32,
    pub atmos: bool,
    pub dts_x: bool,
    pub width: i32,
    pub height: i32,
    pub average_frame_rate: f64,
    pub real_frame_rate: f64,
    pub profile: String,
    pub video_range: String,
    pub video_range_type: String,
    pub codec_tag: String,
    pub codec_tag_string: String,
    pub codec_id: String,
    pub dolby_vision_profile: i32,
    pub dolby_vision_level: i32,
    pub dolby_vision_bl_signal_compatibility_id: i32,
    pub video_do_vi_title: String,
    /// Where the server says an external subtitle is, relative to it and without credentials.
    /// Playback providers resolve and authorize it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub external_url: String,

    // Silo's track lists in item versions add these.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dolby_vision: String,
    #[serde(skip_serializing_if = "is_default")]
    pub hdr10_plus: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pixel_format: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub aspect_ratio: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resolution: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file_name: String,
    #[serde(skip_serializing_if = "is_default")]
    pub downloaded: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
}

impl Default for MediaStream {
    fn default() -> Self {
        Self {
            index: -1,
            kind: MediaStreamKind::default(),
            codec: String::new(),
            language: String::new(),
            title: String::new(),
            embedded_title: String::new(),
            title_from_embedded_title: false,
            display_title: String::new(),
            is_default: false,
            is_forced: false,
            is_external: false,
            is_hearing_impaired: false,
            channels: 0,
            channel_layout: String::new(),
            bit_rate: 0,
            sample_rate: 0,
            bit_depth: 0,
            atmos: false,
            dts_x: false,
            width: 0,
            height: 0,
            average_frame_rate: 0.0,
            real_frame_rate: 0.0,
            profile: String::new(),
            video_range: String::new(),
            video_range_type: String::new(),
            codec_tag: String::new(),
            codec_tag_string: String::new(),
            codec_id: String::new(),
            dolby_vision_profile: 0,
            dolby_vision_level: 0,
            dolby_vision_bl_signal_compatibility_id: 0,
            video_do_vi_title: String::new(),
            external_url: String::new(),
            dolby_vision: String::new(),
            hdr10_plus: false,
            pixel_format: String::new(),
            aspect_ratio: String::new(),
            resolution: String::new(),
            file_name: String::new(),
            downloaded: false,
            source: String::new(),
            path: String::new(),
        }
    }
}

/// A file a server can play. The stream URLs may carry tokens, so they stay in memory: neither
/// `Serialize` nor `Debug` shows them.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaSource {
    pub id: String,
    pub name: String,
    pub path: String,
    #[serde(skip)]
    pub direct_stream_url: String,
    #[serde(skip)]
    pub transcoding_url: String,
    /// The provider's explicit answer whether the original file may be played; `None` when it did
    /// not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct_play_available: Option<bool>,
    pub container: String,
    pub size: i64,
    pub bit_rate: i64,
    pub video_type: String,
    pub duration_ms: i64,
    #[serde(with = "keys::absent_is_minus_one")]
    pub default_audio_stream_index: Option<i32>,
    #[serde(with = "keys::absent_is_minus_one")]
    pub default_subtitle_stream_index: Option<i32>,
    pub playback_variant_id: String,
    pub presentation_part_index: i32,
    pub presentation_part_total: i32,
    /// The server has seek previews of this file (Silo). Jellyfin lists them with the item instead.
    #[serde(skip_serializing_if = "is_default")]
    pub trickplay_available: bool,
    pub media_streams: Vec<MediaStream>,
    #[serde(skip_serializing_if = "ServerTrackPreferences::is_empty")]
    pub server_track_preferences: ServerTrackPreferences,
}

impl MediaSource {
    pub fn audio_streams(&self) -> impl Iterator<Item = &MediaStream> {
        self.streams(MediaStreamKind::Audio)
    }

    pub fn video_streams(&self) -> impl Iterator<Item = &MediaStream> {
        self.streams(MediaStreamKind::Video)
    }

    pub fn subtitle_streams(&self) -> impl Iterator<Item = &MediaStream> {
        self.streams(MediaStreamKind::Subtitle)
    }

    fn streams(&self, kind: MediaStreamKind) -> impl Iterator<Item = &MediaStream> {
        self.media_streams
            .iter()
            .filter(move |stream| stream.kind == kind)
    }
}

impl fmt::Debug for MediaSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaSource")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("has_direct_stream_url", &!self.direct_stream_url.is_empty())
            .field("has_transcoding_url", &!self.transcoding_url.is_empty())
            .field("direct_play_available", &self.direct_play_available)
            .field("container", &self.container)
            .field("duration_ms", &self.duration_ms)
            .field("media_streams", &self.media_streams)
            .field("server_track_preferences", &self.server_track_preferences)
            .finish_non_exhaustive()
    }
}

/// A server's answer to "how can this item be played".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlaybackInfo {
    pub play_session_id: String,
    pub media_sources: Vec<MediaSource>,
    /// What the server keys track preferences by: the series of an episode, or the movie (Silo).
    /// Empty when it keeps none.
    pub track_preference_content_id: String,
}

/// Seek preview sheets by thumbnail width.
pub type TrickplayInfo = BTreeMap<i32, TrickplayTileInfo>;

/// How seek preview thumbnails are packed into sheets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrickplayTileInfo {
    pub width: i32,
    pub height: i32,
    /// Thumbnails per sheet row.
    pub tile_width: i32,
    /// Thumbnail rows per sheet.
    pub tile_height: i32,
    pub thumbnail_count: i32,
    /// Milliseconds between thumbnails.
    pub interval: i32,
    pub bandwidth: i32,
}

impl TrickplayTileInfo {
    /// The sheet that holds a thumbnail.
    pub fn tile_index(&self, thumbnail: i32) -> Option<i32> {
        self.per_tile().map(|count| thumbnail / count)
    }

    /// The thumbnail's position inside its sheet.
    pub fn offset_in_tile(&self, thumbnail: i32) -> Option<i32> {
        self.per_tile().map(|count| thumbnail % count)
    }

    fn per_tile(&self) -> Option<i32> {
        if self.tile_width <= 0 || self.tile_height <= 0 {
            return None;
        }
        self.tile_width.checked_mul(self.tile_height)
    }
}
