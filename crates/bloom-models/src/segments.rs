//! Skippable ranges: intro, recap, credits.

use serde::{Deserialize, Serialize};

open_enum! {
    /// Types a provider names that Bloom does not know keep their name.
    pub enum MediaSegmentType {
        Unknown => "Unknown",
        Intro => "Intro",
        Outro => "Outro",
        Recap => "Recap",
        Preview => "Preview",
        Commercial => "Commercial",
        IntroStart => "IntroStart",
        IntroEnd => "IntroEnd",
        OutroStart => "OutroStart",
        OutroEnd => "OutroEnd",
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaSegment {
    pub id: String,
    pub item_id: String,
    #[serde(rename = "type")]
    pub segment_type: MediaSegmentType,
    pub start_ms: i64,
    pub end_ms: i64,
    /// Who found it: `jellyfin`, or the name the server or service gives.
    pub source: String,
    pub confidence: f64,
    pub submission_count: i32,
}

impl MediaSegment {
    pub fn start_seconds(&self) -> f64 {
        self.start_ms as f64 / 1000.0
    }

    pub fn end_seconds(&self) -> f64 {
        self.end_ms as f64 / 1000.0
    }
}
