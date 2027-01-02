//! The files behind a Silo item: versions, editions and multi-part releases.

use serde::{Deserialize, Serialize};

use crate::keys;
use crate::playback::Chapter;
use crate::streams::{MediaSource, MediaStream};

/// One file of an item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaVersion {
    pub id: String,
    pub file_id: String,
    pub media_version_id: String,
    pub file_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    pub resolution: String,
    pub video_codec: String,
    pub audio_codec: String,
    pub hdr: bool,
    pub hdr_type: String,
    pub hdr10_plus: bool,
    pub dolby_vision: String,
    pub dolby_vision_profile: i32,
    pub width: i32,
    pub height: i32,
    pub trickplay_available: bool,
    pub duration_ms: i64,
    pub multi_episode_start: i32,
    pub multi_episode_end: i32,
    #[serde(with = "keys::absent_is_minus_one")]
    pub effective_audio_track_index: Option<i32>,
    pub effective_audio_language: String,
    pub video_tracks: Vec<MediaStream>,
    pub audio_tracks: Vec<MediaStream>,
    pub subtitle_tracks: Vec<MediaStream>,
    /// Every track again, in one list.
    pub media_streams: Vec<MediaStream>,
    pub chapters: Vec<Chapter>,
    pub markers: Vec<Marker>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation_part_index: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation_part_total: Option<i32>,
}

impl MediaVersion {
    /// The version as the source a playback provider takes.
    pub fn to_media_source(&self) -> MediaSource {
        let id = [&self.file_id, &self.id, &self.media_version_id]
            .into_iter()
            .find(|id| !id.is_empty());
        MediaSource {
            id: id.cloned().unwrap_or_default(),
            name: self.file_name.clone(),
            path: self.file_path.clone().unwrap_or_default(),
            video_type: self.video_codec.clone(),
            duration_ms: self.duration_ms,
            presentation_part_index: self.presentation_part_index.unwrap_or_default(),
            presentation_part_total: self.presentation_part_total.unwrap_or_default(),
            media_streams: self.media_streams.clone(),
            ..MediaSource::default()
        }
    }
}

/// An intro, credits, recap or preview range as the item or file carries it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Marker {
    /// `intro`, `credits`, `recap` or `preview`.
    #[serde(rename = "type")]
    pub kind: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub source: String,
    pub provider: String,
    pub confidence: f64,
    pub algorithm: String,
    pub detected_at: String,
}

/// An edition of an item, in one or more parts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlaybackVariant {
    pub variant_id: String,
    pub edition: String,
    pub edition_key: String,
    pub presentation_kind: String,
    pub presentation_group_key: String,
    pub part_count: i32,
    pub total_duration_ms: i64,
    pub default_file_id: String,
    pub parts: Vec<PlaybackPart>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlaybackPart {
    pub part_index: i32,
    pub default_file_id: String,
    pub total_duration_ms: i64,
    pub versions: Vec<MediaVersion>,
}
