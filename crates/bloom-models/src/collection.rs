//! Collections: a browse view over a library's movies and series, never a library kind.

use serde::{Deserialize, Serialize};

use crate::artwork::ArtworkSet;
use crate::keys;
use crate::library::LibrarySort;
use crate::media::MediaRef;

named_enum! {
    /// How a provider reads a collection's titles.
    pub enum CollectionKind {
        /// Jellyfin.
        BoxSet => "boxSet",
        /// A Silo curated collection.
        Library => "library",
        /// A Silo personal collection.
        User => "user",
    }
}

/// The title orders a collection page offers, in menu order. Library order is the collection's own.
pub const COLLECTION_SORTS: [LibrarySort; 3] = [
    LibrarySort::LibraryOrder,
    LibrarySort::ReleaseDate,
    LibrarySort::Title,
];

/// A collection. Its titles are movie and series items ([`crate::MediaItem::is_title`]).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaCollection {
    #[serde(flatten, with = "keys::media_ref")]
    pub media: MediaRef,
    pub collection_kind: CollectionKind,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub overview: String,
    /// How many titles the server counts.
    #[serde(default, with = "keys::absent_is_minus_one")]
    pub item_count: Option<i32>,
    #[serde(flatten)]
    pub artwork: ArtworkSet,
}

impl MediaCollection {
    pub fn collection_id(&self) -> &str {
        &self.media.item_id
    }

    pub fn is_valid(&self) -> bool {
        !self.media.item_id.is_empty() && !self.media.connection_id.is_empty()
    }
}

impl Serialize for MediaCollection {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Keys<'a> {
            #[serde(flatten, with = "keys::media_ref")]
            media: &'a MediaRef,
            collection_id: &'a str,
            collection_kind: CollectionKind,
            media_type: &'static str,
            name: &'a str,
            overview: &'a str,
            #[serde(with = "keys::absent_is_minus_one")]
            item_count: Option<i32>,
            #[serde(flatten)]
            artwork: &'a ArtworkSet,
        }
        Keys {
            media: &self.media,
            collection_id: self.collection_id(),
            collection_kind: self.collection_kind,
            media_type: "Collection",
            name: &self.name,
            overview: &self.overview,
            item_count: self.item_count,
            artwork: &self.artwork,
        }
        .serialize(serializer)
    }
}
