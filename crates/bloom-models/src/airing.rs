//! Episodes to air.

use serde::{Deserialize, Serialize};

use crate::artwork::ArtworkSet;
use crate::keys::{self, is_default};

open_enum! {
    pub enum AiringType {
        Episode => "episode",
        /// A season with no dated first episode.
        SeasonPremiere => "season_premiere",
    }
}

open_enum! {
    pub enum AiringBadge {
        SeriesPremiere => "series_premiere",
        SeasonPremiere => "season_premiere",
        Finale => "finale",
    }
}

/// An episode to air: an item's `nextAiring`, or a calendar entry, which adds the IDs, the series
/// name and the poster.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Airing {
    #[serde(rename = "type")]
    pub airing_type: AiringType,
    /// `YYYY-MM-DD`: the source's date on an item, the viewer's local day in the calendar.
    pub air_date: String,
    /// The UTC instant, only when the time is known.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub air_at: String,
    /// `HH:mm` on the network's clock, when its zone and so the instant are unknown.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub air_time: String,
    #[serde(with = "keys::absent_is_minus_one")]
    pub season_number: Option<i32>,
    #[serde(with = "keys::absent_is_minus_one")]
    pub episode_number: Option<i32>,
    pub episode_title: String,
    pub badges: Vec<AiringBadge>,

    #[serde(skip_serializing_if = "String::is_empty")]
    pub connection_id: String,
    /// The episode, or the season of a season premiere.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub item_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub series_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub series_name: String,
    #[serde(skip_serializing_if = "is_default")]
    pub watched: bool,
    /// The poster is `series_primary`.
    #[serde(flatten)]
    pub artwork: ArtworkSet,
}
