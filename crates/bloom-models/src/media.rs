//! Items: movies, series, seasons and episodes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::airing::Airing;
use crate::artwork::ArtworkSet;
use crate::extras::Extra;
use crate::keys::{self, is_default};
use crate::library::LibraryKind;
use crate::person::Person;
use crate::streams::MediaStream;
use crate::versions::{Marker, MediaVersion, PlaybackVariant};

/// Outside IDs by provider name (`Imdb`, `Tmdb`, `Tvdb`, `Plex`, ...).
pub type ProviderIds = BTreeMap<String, String>;

/// A remote item ID with the connection it belongs to. An item ID alone is never unique. A space
/// member ID never belongs here.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaRef {
    pub connection_id: String,
    pub item_id: String,
}

impl MediaRef {
    pub fn new(connection_id: impl Into<String>, item_id: impl Into<String>) -> Self {
        Self {
            connection_id: connection_id.into(),
            item_id: item_id.into(),
        }
    }

    pub fn is_valid(&self) -> bool {
        !self.connection_id.trim().is_empty() && !self.item_id.trim().is_empty()
    }
}

open_enum! {
    pub enum MediaType {
        Movie => "Movie",
        Series => "Series",
        Season => "Season",
        Episode => "Episode",
        Person => "Person",
        AudioBook => "AudioBook",
        Book => "Book",
        Audio => "Audio",
        Video => "Video",
        BoxSet => "BoxSet",
        Collection => "Collection",
        /// A library or a provider section.
        CollectionFolder => "CollectionFolder",
    }
}

/// The viewer's state on an item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UserMediaState {
    pub watched: bool,
    pub favorite: bool,
    /// Providers with a watchlist only.
    pub in_watchlist: bool,
    /// Marked "Not interested" for recommendations, where the provider has that mark.
    pub not_interested: bool,
    /// The viewer's 1 to 5 stars (Silo), 0 when unrated.
    pub user_rating: i32,
    /// 1 liked, -1 disliked, 0 neither (Jellyfin).
    pub user_likes: i32,
    pub position_ms: i64,
    pub unplayed_item_count: i32,
    /// ISO 8601, as the provider sent it.
    pub last_played_at: String,
}

/// Rating values for poster badges; 0 when missing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ratings {
    /// 0 to 10.
    pub imdb: f64,
    /// 0 to 10.
    pub tmdb: f64,
    /// 0 to 100.
    pub rotten_tomatoes_critic: f64,
    /// 0 to 100.
    pub rotten_tomatoes_audience: f64,
}

/// One rating the media server shows on a title page, in its display order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerRating {
    /// `imdb`, `tmdb`, `rottenTomatoesCritic`, `rottenTomatoesAudience`, or a plugin's own name.
    pub source: String,
    /// The server's plain-text mark, such as `IMDb`.
    pub name: String,
    /// 0 to 100.
    pub score: f64,
    /// The score as the source writes it: `8.3`, `83%`.
    pub display: String,
}

/// The best file's technical summary, for poster badges. Empty and false values are left out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaSummary {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resolution: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hdr: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audio: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audio_channels: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub video_codec: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub container: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub aspect_ratio: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub release_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub edition: String,
    #[serde(skip_serializing_if = "is_default")]
    pub multi_audio: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub multi_sub: bool,
}

/// A movie, series, season or episode. Libraries are [`crate::LibraryView`]s.
///
/// The JSON repeats some values: `media` with `connectionId`/`itemId`, and `userState` with its
/// members at the top level. Here each exists once.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaItem {
    #[serde(flatten, with = "keys::media_ref")]
    pub media: MediaRef,
    pub name: String,
    pub sort_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub original_title: String,
    pub media_type: MediaType,
    pub collection_type: String,
    /// Set once Bloom knows which kind of library the item came from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_kind: Option<LibraryKind>,
    pub parent_id: String,
    pub series_id: String,
    pub season_id: String,
    pub series_name: String,
    /// An episode's number, or a season's own number.
    #[serde(with = "keys::absent_is_minus_one")]
    pub index_number: Option<i32>,
    /// An episode's season number.
    #[serde(with = "keys::absent_is_minus_one")]
    pub parent_index_number: Option<i32>,
    /// Jellyfin's `DisplayOrder`, for external segment lookups; empty when not supplied.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub episode_order: String,
    /// Where a special airs.
    #[serde(
        with = "keys::absent_is_minus_one",
        skip_serializing_if = "Option::is_none"
    )]
    pub airs_before_season_number: Option<i32>,
    #[serde(
        with = "keys::absent_is_minus_one",
        skip_serializing_if = "Option::is_none"
    )]
    pub airs_after_season_number: Option<i32>,
    #[serde(
        with = "keys::absent_is_minus_one",
        skip_serializing_if = "Option::is_none"
    )]
    pub airs_before_episode_number: Option<i32>,
    pub overview: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tagline: String,
    pub production_year: i32,
    /// ISO 8601 as sent: an instant from Jellyfin, a date from Silo. Read with [`crate::dates`].
    pub premiere_date: String,
    pub end_date: String,
    pub date_added: String,
    pub official_rating: String,
    /// 0 to 10, 0 when unrated.
    pub community_rating: f64,
    pub duration_ms: i64,
    #[serde(skip_serializing_if = "is_default")]
    pub runtime_minutes: i32,
    pub status: String,
    /// The series lifecycle for badges, apart from `status`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub show_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_count: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_count: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_count: Option<i32>,
    #[serde(skip_serializing_if = "is_default")]
    pub recursive_item_count: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub location_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub genres: Vec<String>,
    pub studios: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<String>,
    pub tags: Vec<String>,
    pub provider_ids: ProviderIds,
    #[serde(flatten, with = "keys::user_state")]
    pub user_state: UserMediaState,
    #[serde(skip_serializing_if = "is_default")]
    pub is_in_progress: bool,
    /// A Continue Watching card's progress stamp, byte for byte as Silo sent it: hiding the card
    /// sends it back and the server compares the bytes. Never reformat it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub progress_updated_at: String,
    pub people: Vec<Person>,

    #[serde(skip_serializing_if = "String::is_empty")]
    pub default_file_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<MediaVersion>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub playback_variants: Vec<PlaybackVariant>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subtitles: Vec<MediaStream>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,

    #[serde(skip_serializing_if = "is_default")]
    pub ratings: Ratings,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub server_ratings: Vec<ServerRating>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_airing: Option<Airing>,
    #[serde(skip_serializing_if = "is_default")]
    pub media_summary: MediaSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advisory_age: Option<i32>,
    /// A language code.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub original_language: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub recommendation_reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub recommendation_reason_detail: String,
    /// Silo's access restrictions, whose shape the contract leaves open. Nothing reads inside it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restrictions: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restricted: Option<bool>,

    /// Local extras. `None` when this read cannot carry them (cards, every Jellyfin read); an
    /// empty list means the title has none and replaces cached ones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extras: Option<Vec<Extra>>,

    #[serde(flatten)]
    pub artwork: ArtworkSet,

    /// The source's name in a merged space.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source_label: String,
}

impl MediaItem {
    pub fn connection_id(&self) -> &str {
        &self.media.connection_id
    }

    pub fn item_id(&self) -> &str {
        &self.media.item_id
    }

    pub fn is_movie(&self) -> bool {
        self.media_type == MediaType::Movie
    }

    pub fn is_series(&self) -> bool {
        self.media_type == MediaType::Series
    }

    pub fn is_season(&self) -> bool {
        self.media_type == MediaType::Season
    }

    pub fn is_episode(&self) -> bool {
        self.media_type == MediaType::Episode
    }

    /// Whether a collection shows the item: a movie or series with an ID.
    pub fn is_title(&self) -> bool {
        (self.is_movie() || self.is_series()) && !self.item_id().is_empty()
    }
}

/// The viewer's state as a provider's own state document reports it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NativeState {
    pub connection_id: String,
    pub item_id: String,
    #[serde(flatten, with = "keys::user_state")]
    pub user_state: UserMediaState,
    pub duration_ms: i64,
    pub watched_count: i32,
    pub is_in_progress: bool,
    pub last_file_id: String,
}
