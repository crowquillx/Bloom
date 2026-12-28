use std::fmt;

use jiff::Timestamp;
use jiff::civil::Date;
use serde_json::{Map, Value};

use crate::collection::CollectionKind;
use crate::http::{Headers, HttpMethod};
use crate::letter_index::LetterIndex;
use crate::library::{FilterOptions, LibraryFilter, LibrarySort, SortOrder};
use crate::requests::{
    BrowseCategory, BrowseKind, BrowseSort, DiscoverRow, DiscoveryItem, LayoutRow, RequestDetail,
    RequestFeatures, RequestItem, RequestMediaType,
};
use crate::secret::Secret;
use crate::shuffle::ShuffleScopeKind;
use crate::subtitle_appearance::{SubtitleAppearance, SubtitleAppearancePatch};

/// Every catalog read and write. A provider that lacks one answers [`UnsupportedOperation`].
///
/// "Holds" below says what `raw_items` or `raw_item` of the response carries; "answers" names the
/// [`CatalogMetadata`] variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProviderCatalogOperation {
    Views,
    Items,
    /// Answers in `filters`.
    FilterOptions,
    NextUp,
    /// Movies and episodes stopped part-way, most recently played first (Jellyfin). Providers that
    /// fold them into Next Up, such as Silo's Home layout, do not support it.
    ResumeItems,
    LatestMedia,
    HomeBackdrops,
    ScreensaverItems,
    Item,
    Chapters,
    ResolveLibrary,
    SimilarItems,
    NextUnplayedEpisode,
    /// `state_value` sets or clears.
    SetWatched,
    SetFavorite,
    Search,
    RandomItems,
    HeroItems,
    HeroOverviews,
    Versions,
    /// Answers `ThemeSongs`.
    ThemeSongs,
    /// Answers `Allowed`.
    ThemeSongsCapability,
    /// Answers `ThemeSongPlayback`.
    ThemeSongPlayback,
    /// The viewer's poster badge preferences, and the server-wide defaults.
    PosterBadgeSettings,
    PosterBadgeDefaults,
    /// The profile's Home rows (Silo). Holds one object per row with `id`, `title`, `section_type`
    /// and wire `items`, in layout order. Answers `HomeSections`.
    HomeSections,
    /// The Home layout's capability document (Silo). Answers `HomeCapabilities`.
    HomeCapabilities,
    Watchlist,
    SetWatchlist,
    /// Whether the profile may mark titles "Not interested" (Silo). Answers `Allowed`.
    NotInterestedCapability,
    SetNotInterested,
    /// Episodes to air. Silo: the viewer's local days from `calendar_start` through 30 days later,
    /// narrowed by `calendar_filter`. Jellyfin: one page of episodes premiering from yesterday on.
    /// Holds one wire airing per entry. Answers `UpcomingAirings`.
    UpcomingAirings,
    /// The viewer's request capability (Silo). Answers `RequestFeatures`.
    MediaRequestStatus,
    /// Answers `RequestSearch`.
    MediaRequestSearch,
    /// Answers `RequestDetail`.
    MediaRequestDetail,
    /// Answers `RequestCreated`.
    CreateMediaRequest,
    /// Answers `Discover`.
    MediaRequestDiscover,
    /// Answers `DiscoverRow`.
    MediaRequestDiscoverSection,
    /// The viewer's own requests. Answers `RequestList`.
    MediaRequestList,
    /// Cancels `item_id`. Answers `RequestCancelled`.
    CancelMediaRequest,
    SetMediaRequestFollow,
    /// Keeps a title the library lacks on the watchlist.
    SetWatchlistTitle,
    /// The genres, studios or networks to browse (`browse_kind`). Answers `BrowseCategories`.
    MediaRequestBrowseCategories,
    /// One page of a browsed category. Answers `DiscoverRow`.
    MediaRequestBrowse,
    /// A title's local extras and trailers (Jellyfin). Silo returns extras in the item detail and
    /// supports neither.
    SpecialFeatures,
    LocalTrailers,
    /// One person (`item_id`).
    Person,
    /// Their movies and series, newest first, paged by `start_index` or `cursor`.
    PersonItems,
    /// People whose name matches `search_term`.
    PersonSearch,
    /// The rows a profile curates for the library `parent_id` (Silo); `limit` caps each row's
    /// cards. Holds one object per row with `id`, `title`, `section_type`, `featured`,
    /// `total_count`, `has_more` and movie and series `items`. Empty rows are gone.
    LibrarySections,
    /// Every card of one row (`parent_id` library, `item_id` section).
    LibrarySectionItems,
    /// The search capability document (Silo). Answers `SearchCapabilities`. Providers that need no
    /// capability for these features do not support it.
    CatalogSearchCapabilities,
    /// Where each letter starts in a title-ordered library query with the query's filters.
    /// Answers `Letters`. Unsupported for other sorts, and on Silo with a search term.
    LibraryLetters,
    /// How many titles `LibraryLetters` would index (`total`), read first by providers that build
    /// the index from the whole list (Jellyfin), so a large library is never downloaded.
    LibraryLetterCount,
    /// Personalised movie rows of the library `parent_id`: at most `limit` rows of
    /// `recommendation_item_limit` cards (Jellyfin). Holds one object per row with
    /// `recommendationType`, `baselineItemName`, `categoryId` and wire `items`.
    MovieRecommendations,
    /// Which of `item_ids` lie in the library `parent_id` (Jellyfin). Holds `{"itemId"}` objects.
    LibraryMembership,
    /// The server's public identity (Jellyfin). Answers `ServerInfo`.
    ServerInfo,
    /// Hides one Home card (`state_value` true) or shows it again on `home_surface`: Continue
    /// Watching needs `progress_updated_at`, Next Up needs `series_id` (Silo).
    SetHomeDismissal,
    /// Zeroes the resume position of `item_id` without changing its played state (Jellyfin).
    ClearResumePosition,
    /// The subtitle look that applies to the profile on this device (Silo). Answers
    /// `SubtitleAppearance`.
    SubtitleAppearance,
    /// Writes (`state_value` true) or removes this device's override.
    SetSubtitleAppearance,
    /// Titles recommended because the viewer watched `item_id`, without what they watched or rated
    /// since (Silo). Elsewhere callers read `SimilarItems`.
    BecauseWatched,
    /// Sets the viewer's rating of `item_id` to `rating_value`, or clears it with 0: 1 to 5 stars,
    /// or 1 and -1 for like and dislike.
    SetUserRating,
    /// One page of what the viewer watched, most recent first. Silo pages its own history by
    /// cursor (a page may be short or empty while more remain) and rolls episodes up into series.
    /// Jellyfin reads one library by last play. Holds movie, series and episode cards.
    WatchHistory,
    /// Hides `item_id`, and a series' episodes with it, from the history (Silo). Never replayed.
    RemoveFromWatchHistory,
    /// Up to `limit` taste picks (Silo). Answers `WatchTonight`.
    WatchTonight,
    /// Whether the profile may keep server shuffles, and over what (Silo). Answers
    /// `ShuffleCapability`.
    ShuffleCapability,
    /// Server shuffles: start one over `shuffle_scope` and `parent_id`, read one (`shuffle_id`),
    /// move it on after the item that finished or replace its announced next item (both
    /// `shuffle_content_id`), and stop it. Holds the wire shuffle with `current` and `next` cards.
    CreateShuffle,
    GetShuffle,
    AdvanceShuffle,
    SkipShuffleItem,
    DeleteShuffle,
    /// A random page of the movies and episodes under `parent_id` and `shuffle_scope`, for a
    /// shuffle Bloom keeps itself (Jellyfin). `total` is the scope's size.
    ShuffleItems,
    /// The collections `collection_scope` covers, paged by `start_index` and `limit`. A provider
    /// that answers the whole list sets no `has_more`.
    LibraryCollections,
    /// One collection's titles (`item_id`, `collection_kind`) in `sort_by` order.
    CollectionItems,
    /// The collections that hold the title `item_id`.
    ItemCollections,
    /// The image capability document (Silo). Answers `ImageCapabilities`.
    ImageCapabilities,
    /// Whether the profile has favorited anything (Silo). Answers `TasteSeedFavorites`.
    TasteSeedFavorites,
    /// One page of titles to pick from, most recognizable first, by cursor (`limit` at most 60).
    TasteSeedItems,
    /// Records `item_ids` (1 to 200) as favorites and queues a taste refresh. Never replayed.
    /// Answers `TasteSeedSubmitted`.
    SubmitTasteSeed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProviderCatalogRetrySafety {
    #[default]
    Never,
    Idempotent,
}

/// What a `LibraryCollections` read covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProviderCollectionScope {
    /// Collections with titles of `parent_id`, as the server scopes them (Silo; Jellyfin 12+).
    #[default]
    Library,
    /// One page of the library's titles collapsed into their box sets, which the caller filters to
    /// box sets (Jellyfin before 12, whose box set query ignores the library).
    LibraryScan,
    /// The collections in `item_ids`.
    Ids,
    /// Every collection on the server.
    Server,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProviderCatalogTriState {
    #[default]
    Any,
    Yes,
    No,
}

named_enum! {
    /// The Home surface a dismissal applies to.
    pub enum HomeSurface { ContinueWatching => "continue_watching", NextUp => "next_up" }
}

named_enum! {
    /// A series lifecycle filter.
    pub enum SeriesStatusFilter { Continuing => "continuing", Ended => "ended" }
}

named_enum! {
    /// A video resolution filter.
    pub enum ResolutionFilter {
        Uhd => "4k",
        /// HD and up.
        Hd => "hd",
    }
}

/// The parameters of every operation; each reads the ones its documentation names.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderCatalogQuery {
    pub user_id: String,
    pub item_id: String,
    pub parent_id: String,
    pub series_id: String,
    pub exclude_item_id: String,
    pub theme_id: String,
    pub item_ids: Vec<String>,
    pub parent_ids: Vec<String>,
    pub series_ids: Vec<String>,

    pub start_index: i32,
    /// 0 for the provider's default.
    pub limit: i32,
    /// `MovieRecommendations`: cards per row.
    pub recommendation_item_limit: i32,
    pub snapshot: Option<String>,
    pub cursor: String,
    pub window_cursor: String,
    pub search_term: String,
    pub genres: Vec<String>,
    pub tags: Vec<String>,
    pub studios: Vec<String>,
    pub min_premiere_date: Option<Date>,
    pub max_premiere_date: Option<Date>,
    pub min_date_last_saved: Option<Date>,
    pub min_community_rating: f64,
    pub years: Vec<i32>,
    pub series_status: Option<SeriesStatusFilter>,
    pub resolution: Option<ResolutionFilter>,
    pub sort_by: LibrarySort,
    pub sort_order: SortOrder,
    /// Canonical type names (`Movie`, `Series`, `Episode`, ...).
    pub include_item_types: Vec<String>,
    pub fields: Vec<String>,
    pub filter_facet: String,

    /// Next Up: also offer series the viewer finished, and leave out series last watched before
    /// the cutoff ([`super::ProviderCapability::NextUpOptions`]).
    pub next_up_rewatching: bool,
    pub next_up_cutoff: Option<Date>,

    // Media requests.
    pub request_media_type: Option<RequestMediaType>,
    pub tmdb_id: i64,
    /// A 1-based provider page.
    pub page: i32,
    /// A Discover row.
    pub section_key: String,
    /// Empty for the provider's default.
    pub request_seasons: Vec<i32>,
    /// The title a request body describes.
    pub request_media: Option<DiscoveryItem>,
    pub browse_kind: Option<BrowseKind>,
    pub browse_id: String,
    pub browse_sort: BrowseSort,

    /// The first local day of the calendar window.
    pub calendar_start: Option<Date>,
    /// The viewer's IANA zone, which the days are reckoned in.
    pub time_zone_id: String,
    /// The provider's preset (Silo: `following`, `trending`, `everything`); empty for its default.
    pub calendar_filter: String,

    pub home_surface: Option<HomeSurface>,
    /// The card's stamp exactly as the server sent it.
    pub progress_updated_at: String,

    pub subtitle_appearance: Option<SubtitleAppearance>,
    /// The document the last read answered, so fields Bloom does not map survive a write.
    pub subtitle_appearance_document: String,

    pub shuffle_scope: Option<ShuffleScopeKind>,
    pub shuffle_id: String,
    /// The card an advance or a skip is anchored on.
    pub shuffle_content_id: String,

    pub collection_kind: Option<CollectionKind>,
    pub collection_scope: ProviderCollectionScope,

    pub watched: ProviderCatalogTriState,
    pub favorite: ProviderCatalogTriState,
    pub recursive: bool,
    pub include_heavy_fields: bool,
    pub unwatched_only: bool,
    /// What a `Set...` operation sets.
    pub state_value: bool,
    pub rating_value: i32,

    /// Send `etag` and `last_modified` as validators.
    pub use_cache_validation: bool,
    pub etag: String,
    pub last_modified: String,
}

impl Default for ProviderCatalogQuery {
    fn default() -> Self {
        Self {
            user_id: String::new(),
            item_id: String::new(),
            parent_id: String::new(),
            series_id: String::new(),
            exclude_item_id: String::new(),
            theme_id: String::new(),
            item_ids: Vec::new(),
            parent_ids: Vec::new(),
            series_ids: Vec::new(),
            start_index: 0,
            limit: 0,
            recommendation_item_limit: 0,
            snapshot: None,
            cursor: String::new(),
            window_cursor: String::new(),
            search_term: String::new(),
            genres: Vec::new(),
            tags: Vec::new(),
            studios: Vec::new(),
            min_premiere_date: None,
            max_premiere_date: None,
            min_date_last_saved: None,
            min_community_rating: 0.0,
            years: Vec::new(),
            series_status: None,
            resolution: None,
            sort_by: LibrarySort::LibraryOrder,
            sort_order: SortOrder::Unspecified,
            include_item_types: Vec::new(),
            fields: Vec::new(),
            filter_facet: String::new(),
            next_up_rewatching: false,
            next_up_cutoff: None,
            request_media_type: None,
            tmdb_id: 0,
            page: 0,
            section_key: String::new(),
            request_seasons: Vec::new(),
            request_media: None,
            browse_kind: None,
            browse_id: String::new(),
            browse_sort: BrowseSort::Popularity,
            calendar_start: None,
            time_zone_id: String::new(),
            calendar_filter: String::new(),
            home_surface: None,
            progress_updated_at: String::new(),
            subtitle_appearance: None,
            subtitle_appearance_document: String::new(),
            shuffle_scope: None,
            shuffle_id: String::new(),
            shuffle_content_id: String::new(),
            collection_kind: None,
            collection_scope: ProviderCollectionScope::Library,
            watched: ProviderCatalogTriState::Any,
            favorite: ProviderCatalogTriState::Any,
            recursive: false,
            include_heavy_fields: true,
            unwatched_only: false,
            state_value: false,
            rating_value: 0,
            use_cache_validation: false,
            etag: String::new(),
            last_modified: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderCatalogRequest {
    pub method: HttpMethod,
    pub retry_safety: ProviderCatalogRetrySafety,
    pub relative_endpoint: String,
    pub body: Vec<u8>,
    pub extra_headers: Headers,
}

/// The provider cannot serve this operation with this query; nothing is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedOperation(pub String);

impl fmt::Display for UnsupportedOperation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UnsupportedOperation {}

/// The answer was not what the operation returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogParseError(pub String);

impl fmt::Display for CatalogParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CatalogParseError {}

/// Cache validators of a response.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogSnapshot {
    pub etag: String,
    pub last_modified: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProviderCatalogResponse {
    pub raw_items: Vec<Value>,
    pub raw_item: Map<String, Value>,
    pub total: i32,
    /// The server counted `total`; otherwise it is this page's size.
    pub total_present: bool,
    /// Whether the server's count is exact, when it says.
    pub total_exact: Option<bool>,
    pub has_more: bool,
    /// The server said whether more follows.
    pub has_more_present: bool,
    pub next_cursor: String,
    pub window_cursor: String,
    /// The key the items came under, where an endpoint answers several shapes (`season`, `items`).
    pub envelope: String,
    pub search_diagnostics: Option<Value>,
    pub snapshot: CatalogSnapshot,
    pub metadata: CatalogMetadata,
    pub filters: Option<FilterOptions>,
}

/// What an operation answers besides items.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum CatalogMetadata {
    #[default]
    None,
    /// A profile capability that is only on or off.
    Allowed(bool),
    HomeSections {
        /// The layout has a watchlist row of its own.
        layout_has_watchlist: bool,
    },
    HomeCapabilities {
        /// The largest per-row card cap a Home read accepts; `None` when the server takes none.
        section_item_limit_max: Option<i32>,
    },
    UpcomingAirings {
        /// The provider honours `calendar_filter`.
        filterable: bool,
        /// A full page may have more after it.
        paged: bool,
    },
    SearchCapabilities {
        /// People search can be limited to credits the viewer may see.
        people_media_scope: bool,
        letter_index: bool,
    },
    ImageCapabilities {
        /// Details may carry every backdrop and the thumb, banner, clear art and disc images.
        extended_item_artwork: bool,
    },
    Letters(LetterIndex),
    ServerInfo {
        version: String,
        product_name: String,
    },
    TasteSeedFavorites {
        has_favorites: bool,
    },
    /// The picks newly recorded.
    TasteSeedSubmitted {
        added: i32,
    },
    WatchTonight {
        /// A generic fallback rather than picks from the viewer's taste.
        is_cold: bool,
    },
    ShuffleCapability {
        allowed: bool,
        scope_kinds: Vec<ShuffleScopeKind>,
    },
    ThemeSongs {
        owner_id: String,
    },
    ThemeSongPlayback {
        /// A signed URL, relative or absolute. Good once: ask again for the next play.
        url: Secret,
        expires_at: Timestamp,
    },
    SubtitleAppearance {
        /// Only the fields the server's value sets.
        appearance: SubtitleAppearancePatch,
        has_value: bool,
        has_device_override: bool,
        /// The whole wire document, to pass back on a write. Never leaves `bloom-services`.
        document: String,
    },
    RequestFeatures(RequestFeatures),
    RequestSearch {
        items: Vec<DiscoveryItem>,
        page: i32,
        total_pages: i32,
    },
    RequestDetail(Box<RequestDetail>),
    RequestCreated {
        request_id: String,
        request_state: String,
    },
    Discover {
        rows: Vec<DiscoverRow>,
        /// The page as an administrator laid it out; `None` on servers without layouts.
        layout_rows: Option<Vec<LayoutRow>>,
    },
    DiscoverRow(DiscoverRow),
    RequestList {
        items: Vec<RequestItem>,
        has_more: bool,
        next_cursor: String,
    },
    RequestCancelled(Box<RequestItem>),
    BrowseCategories(Vec<BrowseCategory>),
}

/// The library sorts and filters a provider serves. Library order is always available. Views hide
/// the rest and drop a saved choice the active connection cannot serve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderLibraryQueryCapabilities {
    pub sorts: Vec<LibrarySort>,
    pub filters: Vec<LibraryFilter>,
    /// Sorts in `sorts` that cannot order series, so a series library leaves them out (Silo dates
    /// a last watch on the episode, not its show).
    pub series_excluded_sorts: Vec<LibrarySort>,
}

impl Default for ProviderLibraryQueryCapabilities {
    fn default() -> Self {
        Self {
            sorts: LibrarySort::ALL
                .iter()
                .copied()
                .filter(|sort| *sort != LibrarySort::LibraryOrder)
                .collect(),
            filters: LibraryFilter::ALL.to_vec(),
            series_excluded_sorts: Vec::new(),
        }
    }
}

/// Builds catalog requests and reads their answers. Does no I/O.
pub trait CatalogProvider: Send + Sync {
    fn library_query_capabilities(&self) -> ProviderLibraryQueryCapabilities {
        ProviderLibraryQueryCapabilities::default()
    }

    fn create_request(
        &self,
        operation: ProviderCatalogOperation,
        query: &ProviderCatalogQuery,
    ) -> Result<ProviderCatalogRequest, UnsupportedOperation>;

    fn parse_response(
        &self,
        operation: ProviderCatalogOperation,
        body: &[u8],
        headers: &Headers,
    ) -> Result<ProviderCatalogResponse, CatalogParseError>;
}
