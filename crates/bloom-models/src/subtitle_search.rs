//! Subtitles found and downloaded online through the server.

use std::cmp::Reverse;
use std::fmt;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::http::loggable_url;
use crate::keys::{absent_is_minus_one, optional_instant};

/// One subtitle an online provider offers for a file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleSearchResult {
    /// The provider's opaque result ID; the download names it.
    pub id: String,
    /// `opensubtitles`, ...
    pub provider: String,
    /// As sent: BCP 47 from Silo, ISO 639-2 from Jellyfin.
    pub language: String,
    /// The release name.
    pub title: String,
    /// `srt`, `ass`, ...
    pub format: String,
    pub downloads: i64,
    /// The provider's score or community rating; higher is better.
    pub score: f64,
    pub hearing_impaired: bool,
    pub forced: bool,
    pub machine_translated: bool,
    pub ai_translated: bool,
    /// The provider matched this exact file.
    pub hash_match: bool,
    #[serde(with = "optional_instant", skip_serializing_if = "Option::is_none")]
    pub uploaded_at: Option<Timestamp>,
}

impl SubtitleSearchResult {
    pub fn is_valid(&self) -> bool {
        !self.id.is_empty()
    }
}

/// Best first: a file match, then score, then downloads. Ties keep the server's order.
pub fn sort_search_results(results: &mut [SubtitleSearchResult]) {
    results.sort_by(|a, b| {
        b.hash_match
            .cmp(&a.hash_match)
            .then_with(|| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| Reverse(a.downloads).cmp(&Reverse(b.downloads)))
    });
}

/// A subtitle the server has just downloaded, ready for mpv. The identity fields describe the
/// track, so a pick of it is saved by what it is and found again in later files.
#[derive(Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadedSubtitle {
    /// Authorized, so in memory only.
    #[serde(skip)]
    pub url: Option<Url>,
    pub title: String,
    pub language: String,
    pub format: String,
    /// The stream index once the subtitle is a stream of the source (Jellyfin); otherwise
    /// `stored_id` names the server's copy (Silo).
    #[serde(with = "absent_is_minus_one")]
    pub source_index: Option<i32>,
    pub stored_id: String,
    /// The key for the server's subtitle sync; empty when it cannot retime it.
    pub sync_key: String,
    /// The stream's own title and codec as the source lists them (Jellyfin).
    pub stream_title: String,
    pub codec: String,
    pub is_forced: bool,
    pub is_hearing_impaired: bool,
}

impl DownloadedSubtitle {
    pub fn is_valid(&self) -> bool {
        self.url.is_some()
    }
}

impl fmt::Debug for DownloadedSubtitle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DownloadedSubtitle")
            .field("url", &self.url.as_ref().map(loggable_url))
            .field("title", &self.title)
            .field("language", &self.language)
            .field("format", &self.format)
            .field("source_index", &self.source_index)
            .field("stored_id", &self.stored_id)
            .field("sync_key", &self.sync_key)
            .finish_non_exhaustive()
    }
}
