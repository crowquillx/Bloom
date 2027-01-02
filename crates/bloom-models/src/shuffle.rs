//! Shuffles: what they play from, and what a server shuffle answers.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::collection::CollectionKind;
use crate::media::MediaItem;

/// What a shuffle plays from. It plays the scope's movies and episodes, never extras.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShuffleScopeKind {
    Library,
    Series,
    Season,
    Collection(CollectionKind),
}

impl ShuffleScopeKind {
    /// The scope for `kind` and, for collections, `collectionKind`.
    pub fn from_names(kind: &str, collection_kind: &str) -> Option<Self> {
        match kind.trim() {
            "library" => Some(Self::Library),
            "series" => Some(Self::Series),
            "season" => Some(Self::Season),
            "collection" => CollectionKind::from_name(collection_kind).map(Self::Collection),
            _ => None,
        }
    }

    /// The canonical `kind`, without the collection kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Library => "library",
            Self::Series => "series",
            Self::Season => "season",
            Self::Collection(_) => "collection",
        }
    }

    pub fn collection_kind(self) -> Option<CollectionKind> {
        if let Self::Collection(kind) = self {
            Some(kind)
        } else {
            None
        }
    }

    /// `kind`, or `collection:<collectionKind>`: how a provider's capability lists scopes.
    pub fn capability_key(self) -> String {
        self.to_string()
    }
}

impl fmt::Display for ShuffleScopeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.collection_kind() {
            Some(kind) => write!(f, "{}:{kind}", self.as_str()),
            None => f.write_str(self.as_str()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShuffleScope {
    pub kind: ShuffleScopeKind,
    pub id: String,
    /// Display name: "Breaking Bad", "Season 2", "Movies".
    pub title: String,
    /// The connection that owns the scope; empty means the active one.
    pub connection_id: String,
}

impl ShuffleScope {
    pub fn is_valid(&self) -> bool {
        !self.id.trim().is_empty()
    }
}

/// A shuffle the server keeps (Silo): what plays now and what comes after it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Shuffle {
    pub shuffle_id: String,
    pub scope_title: String,
    pub current: MediaItem,
    pub next: MediaItem,
}

/// A random page of a scope, for a shuffle Bloom keeps itself (Jellyfin).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShufflePage {
    pub items: Vec<MediaItem>,
    /// The scope's size.
    pub total: i32,
}
