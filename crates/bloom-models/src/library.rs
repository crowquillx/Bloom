//! Libraries and how they are browsed.

use serde::{Deserialize, Serialize};

use crate::artwork::ArtworkSet;
use crate::keys::{self, is_default};
use crate::media::MediaRef;

named_enum! {
    /// The library types Bloom supports. Providers name them differently, and every other type
    /// (music, photos, box sets, mixed folders, books) is dropped where views enter the app.
    pub enum LibraryKind { Movies => "movies", Series => "series" }
}

impl LibraryKind {
    /// The kind of a provider's collection type, or `None` for an unsupported one.
    pub fn for_collection_type(collection_type: &str) -> Option<Self> {
        match collection_type.trim().to_lowercase().as_str() {
            "movies" => Some(Self::Movies),
            "tvshows" | "series" => Some(Self::Series),
            _ => None,
        }
    }
}

named_enum! {
    /// Canonical sort keys. Providers translate them to native fields.
    pub enum LibrarySort {
        /// The library's (or collection's) own order.
        LibraryOrder => "",
        Title => "title",
        ReleaseDate => "releaseDate",
        DateAdded => "dateAdded",
        Rating => "rating",
        Year => "year",
        Random => "random",
        /// The viewer's last watch.
        DatePlayed => "datePlayed",
        Runtime => "runtime",
        /// When a series last gained an episode.
        RecentlyUpdated => "recentlyUpdated",
    } default LibraryOrder
}

named_enum! {
    pub enum SortOrder {
        /// The sort's natural direction.
        Unspecified => "",
        Ascending => "ascending",
        Descending => "descending",
    } default Unspecified
}

named_enum! {
    /// Canonical library filters.
    pub enum LibraryFilter {
        Genres => "genres",
        Tags => "tags",
        Studios => "studios",
        Watched => "watched",
        Favorite => "favorite",
        AddedSince => "addedSince",
        Years => "years",
        Rating => "rating",
        SeriesStatus => "seriesStatus",
        Resolution => "resolution",
    }
}

/// A library, or a provider section shown like one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LibraryView {
    #[serde(flatten, with = "keys::media_ref")]
    pub media: MediaRef,
    pub name: String,
    pub sort_name: String,
    /// The provider's own type name.
    pub collection_type: String,
    /// Set by [`supported_libraries`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_kind: Option<LibraryKind>,
    #[serde(skip_serializing_if = "is_default")]
    pub sort_order: i32,
    /// Set for a provider section; its type is `collection_type`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<SectionInfo>,
    #[serde(flatten)]
    pub artwork: ArtworkSet,
    /// The source's name in a merged space.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source_label: String,
}

impl LibraryView {
    pub fn library_id(&self) -> &str {
        &self.media.item_id
    }
}

/// What a Silo Home or library section says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SectionInfo {
    pub featured: bool,
    pub item_limit: i32,
    pub is_custom: bool,
    pub customized: bool,
}

/// The supported libraries in their given order, each with its [`LibraryKind`].
pub fn supported_libraries(views: impl IntoIterator<Item = LibraryView>) -> Vec<LibraryView> {
    views
        .into_iter()
        .filter_map(|mut view| {
            view.library_kind = Some(LibraryKind::for_collection_type(&view.collection_type)?);
            Some(view)
        })
        .collect()
}

/// IDs of the libraries whose type Bloom does not support.
pub fn unsupported_library_ids(views: &[LibraryView]) -> Vec<String> {
    views
        .iter()
        .filter(|view| LibraryKind::for_collection_type(&view.collection_type).is_none())
        .filter(|view| !view.library_id().is_empty())
        .map(|view| view.library_id().to_owned())
        .collect()
}

/// A titled row of cards on Home or a library page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaRow {
    pub section_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub section_type: String,
    #[serde(skip_serializing_if = "is_default")]
    pub featured: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub total_count: i32,
    #[serde(skip_serializing_if = "is_default")]
    pub has_more: bool,
    pub items: Vec<crate::MediaItem>,
}

/// The choices a library's filter menu offers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FilterOptions {
    pub genres: Vec<String>,
    pub tags: Vec<String>,
    pub studios: Vec<String>,
    pub networks: Vec<String>,
    pub countries: Vec<String>,
    pub original_languages: Vec<String>,
    pub content_ratings: Vec<String>,
    pub authors: Vec<String>,
    pub narrators: Vec<String>,
    pub series: Vec<String>,
    pub resolutions: Vec<String>,
    pub audio_languages: Vec<String>,
    pub subtitle_languages: Vec<String>,
    /// The names of a single-facet read.
    pub named_items: Vec<String>,
}
