//! Local extras: trailers, featurettes, deleted scenes.

use serde::{Deserialize, Serialize};

use crate::artwork::ArtworkSet;
use crate::keys;
use crate::media::MediaRef;

named_enum! {
    pub enum ExtraKind {
        Trailer => "trailer",
        Teaser => "teaser",
        Featurette => "featurette",
        Clip => "clip",
        BehindTheScenes => "behindTheScenes",
        Bloopers => "bloopers",
        DeletedScene => "deletedScene",
        Interview => "interview",
        Scene => "scene",
        Short => "short",
        Other => "other",
    } default Other
}

/// A playable extra file of a movie or series. Remote (YouTube) trailers are never extras: Bloom's
/// mpv runs without ytdl.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Extra {
    /// The extra's own playable ID.
    #[serde(flatten, with = "keys::media_ref")]
    pub media: MediaRef,
    /// The movie or series it belongs to.
    pub parent_id: String,
    /// Empty when the file has no title; the UI then shows the kind.
    pub name: String,
    pub extra_kind: ExtraKind,
    pub duration_ms: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file_id: String,
    /// The 16:9 still is `primary`.
    #[serde(flatten)]
    pub artwork: ArtworkSet,
}

/// The extra "Play Trailer" plays: the first trailer, else the first teaser.
pub fn preferred_trailer(extras: &[Extra]) -> Option<&Extra> {
    [ExtraKind::Trailer, ExtraKind::Teaser]
        .into_iter()
        .find_map(|kind| {
            extras
                .iter()
                .find(|extra| extra.extra_kind == kind && !extra.media.item_id.is_empty())
        })
}
