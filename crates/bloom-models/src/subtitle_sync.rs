//! Server-side timing correction of external subtitles.

use serde::{Deserialize, Serialize};

/// Original cue time `t` plays at `t * scale + offset_ms`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleTiming {
    pub offset_ms: i64,
    pub scale: f64,
}

impl Default for SubtitleTiming {
    fn default() -> Self {
        Self {
            offset_ms: 0,
            scale: 1.0,
        }
    }
}

impl SubtitleTiming {
    /// Whether this is the subtitle's own timing.
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }
}

impl PartialEq for SubtitleTiming {
    fn eq(&self, other: &Self) -> bool {
        self.offset_ms == other.offset_ms && (self.scale - other.scale).abs() < 1e-9
    }
}

/// What the server's subtitle sync offers on this connection and profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleSyncCapability {
    /// Jobs can be started now.
    pub available: bool,
    /// The server starts one itself when it first serves an unsynced subtitle.
    pub auto_sync: bool,
    /// Subtitle files beside the media can be synced too, not only downloaded ones.
    pub external: bool,
}

named_enum! {
    pub enum SubtitleSyncStatus {
        /// No job has run.
        None => "none",
        Pending => "pending",
        Running => "running",
        /// A correction was stored.
        Synced => "synced",
        /// The subtitle already matched the audio.
        AlreadySynced => "alreadySynced",
        /// The subtitle most likely belongs to another release.
        NoMatch => "noMatch",
        Failed => "failed",
    } default None
}

/// The latest job that aligned a subtitle to the audio.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleSyncJob {
    pub id: String,
    pub status: SubtitleSyncStatus,
    /// `queued`, `analyzing` or `matching` while active.
    pub phase: String,
    /// 0 to 1.
    pub progress: f64,
    /// `subtitleChanged`, `noAudio`, `unavailable` or `error` for a failed job.
    pub failure: String,
}

impl SubtitleSyncJob {
    pub fn is_active(&self) -> bool {
        matches!(
            self.status,
            SubtitleSyncStatus::Pending | SubtitleSyncStatus::Running
        )
    }
}

/// A subtitle the server can retime, with its timing and latest job.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleSyncState {
    /// The track's `sync_key`.
    pub key: String,
    pub media_file_id: String,
    pub timing: SubtitleTiming,
    pub job: SubtitleSyncJob,
}

impl SubtitleSyncState {
    pub fn is_valid(&self) -> bool {
        !self.key.is_empty()
    }

    pub fn is_active(&self) -> bool {
        self.job.is_active()
    }
}
