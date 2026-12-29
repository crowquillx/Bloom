//! Media requests and Discover, in the one shape Seerr and Silo share.

use serde::{Deserialize, Serialize};

use crate::keys::is_default;
use crate::media::MediaType;

named_enum! {
    pub enum RequestMediaType { Movie => "movie", Tv => "tv" }
}

impl RequestMediaType {
    /// The canonical type cards show.
    pub fn media_type(self) -> MediaType {
        match self {
            Self::Movie => MediaType::Movie,
            Self::Tv => MediaType::Series,
        }
    }
}

/// The movie or series a request is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RequestTitle {
    pub media_type: RequestMediaType,
    pub tmdb_id: i64,
}

named_enum! {
    pub enum RequestBackend { Seerr => "seerr", Silo => "silo" }
}

open_enum! {
    /// One status token for cards; empty when nobody requested the title.
    pub enum RequestStatus {
        Pending => "pending",
        Approved => "approved",
        Processing => "processing",
        Partial => "partial",
        Available => "available",
        Declined => "declined",
        Failed => "failed",
        Deleted => "deleted",
    }
}

/// A title found through request search or Discover. It may not be in any library.
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveryItem {
    pub backend: RequestBackend,
    pub request_media_type: RequestMediaType,
    pub tmdb_id: i64,
    pub name: String,
    pub overview: String,
    /// 0 when unknown.
    pub production_year: i32,
    /// TMDB image paths, sent back with a request.
    pub poster_path: String,
    pub backdrop_path: String,
    /// Public TMDB CDN URLs of the same images.
    pub image_url: String,
    pub backdrop_url: String,
    pub status: RequestStatus,
    /// Whether the viewer may request it now (Silo; Seerr does not say).
    pub requestable: Option<bool>,
    /// The title's library item, once a library has it (Silo).
    pub library_item_id: String,
}

impl DiscoveryItem {
    pub fn new(
        backend: RequestBackend,
        request_media_type: RequestMediaType,
        tmdb_id: i64,
    ) -> Self {
        Self {
            backend,
            request_media_type,
            tmdb_id,
            name: String::new(),
            overview: String::new(),
            production_year: 0,
            poster_path: String::new(),
            backdrop_path: String::new(),
            image_url: String::new(),
            backdrop_url: String::new(),
            status: RequestStatus::default(),
            requestable: None,
            library_item_id: String::new(),
        }
    }

    /// `request:<type>:<tmdbId>`, a list key that no library item has.
    pub fn item_id(&self) -> String {
        format!("request:{}:{}", self.request_media_type, self.tmdb_id)
    }

    pub fn media_type(&self) -> MediaType {
        self.request_media_type.media_type()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoveryKeys {
    #[serde(default)]
    source: String,
    request_backend: RequestBackend,
    #[serde(default)]
    item_id: String,
    request_media_type: RequestMediaType,
    request_tmdb_id: i64,
    #[serde(default)]
    media_type: MediaType,
    #[serde(default)]
    name: String,
    #[serde(default)]
    overview: String,
    #[serde(default, skip_serializing_if = "is_default")]
    production_year: i32,
    #[serde(default)]
    poster_path: String,
    #[serde(default)]
    backdrop_path: String,
    #[serde(default)]
    image_url: String,
    #[serde(default)]
    backdrop_url: String,
    #[serde(default)]
    request_status: RequestStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requestable: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    library_item_id: String,
}

impl Serialize for DiscoveryItem {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let item = self.clone();
        DiscoveryKeys {
            source: "request".into(),
            request_backend: item.backend,
            item_id: self.item_id(),
            request_media_type: item.request_media_type,
            request_tmdb_id: item.tmdb_id,
            media_type: self.media_type(),
            name: item.name,
            overview: item.overview,
            production_year: item.production_year,
            poster_path: item.poster_path,
            backdrop_path: item.backdrop_path,
            image_url: item.image_url,
            backdrop_url: item.backdrop_url,
            request_status: item.status,
            requestable: item.requestable,
            library_item_id: item.library_item_id,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DiscoveryItem {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let keys = DiscoveryKeys::deserialize(deserializer)?;
        Ok(Self {
            backend: keys.request_backend,
            request_media_type: keys.request_media_type,
            tmdb_id: keys.request_tmdb_id,
            name: keys.name,
            overview: keys.overview,
            production_year: keys.production_year,
            poster_path: keys.poster_path,
            backdrop_path: keys.backdrop_path,
            image_url: keys.image_url,
            backdrop_url: keys.backdrop_url,
            status: keys.request_status,
            requestable: keys.requestable,
            library_item_id: keys.library_item_id,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RequestSeason {
    pub season_number: i32,
    pub name: String,
    pub episode_count: i32,
    pub availability: String,
    pub requested: bool,
}

/// One title's request page (Silo).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestDetail {
    #[serde(flatten)]
    pub item: DiscoveryItem,
    /// Why the title cannot be requested, as the server's code.
    #[serde(default)]
    pub not_requestable_reason: String,
    /// The server's own state name.
    #[serde(default)]
    pub request_state: String,
    #[serde(default)]
    pub requested_by_viewer: bool,
    #[serde(default)]
    pub following: bool,
    #[serde(default)]
    pub active_request_id: String,
    #[serde(default)]
    pub in_watchlist: bool,
    /// Seasons from 1 on.
    #[serde(default)]
    pub seasons: Vec<RequestSeason>,
    #[serde(default)]
    pub season_count: i32,
    #[serde(default)]
    pub recommendations: Vec<DiscoveryItem>,
}

/// One of the viewer's requests.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestItem {
    #[serde(flatten)]
    pub item: DiscoveryItem,
    pub request_id: String,
    #[serde(default)]
    pub request_state: String,
    #[serde(default)]
    pub requested_seasons: Vec<i32>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub can_cancel: bool,
}

/// What the viewer may do with server-side requests (Silo).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RequestFeatures {
    /// Requests are on, allowed for the viewer and working.
    pub available: bool,
    pub requests_enabled: bool,
    pub allowed: bool,
    pub state: String,
    pub season_requests_supported: bool,
    pub follow_supported: bool,
    pub watchlist_titles_supported: bool,
    /// Adding a missing title to the watchlist also requests it.
    pub watchlist_requests: bool,
    /// Discover follows the administrator's layout.
    pub discover_rows_supported: bool,
}

/// A Discover row and where its next page is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiscoverRow {
    pub key: String,
    pub title: String,
    pub items: Vec<DiscoveryItem>,
    pub page: i32,
    pub next_page: i32,
    pub has_more: bool,
}

/// One row of a Discover page an administrator laid out.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum LayoutRow {
    Titles(DiscoverRow),
    /// Genres, studios or networks; the cards come from that browse list.
    #[serde(rename_all = "camelCase")]
    Brands {
        key: String,
        title: String,
        browse_kind: BrowseKind,
    },
}

named_enum! {
    pub enum BrowseKind { Genre => "genre", Studio => "studio", Network => "network" }
}

named_enum! {
    pub enum BrowseSort {
        Popularity => "popularity",
        VoteAverage => "vote_average",
        ReleaseDate => "release_date",
    } default Popularity
}

/// A genre, studio or network to browse.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BrowseCategory {
    pub id: String,
    pub name: String,
    pub logo_url: String,
    pub series_supported: bool,
}
