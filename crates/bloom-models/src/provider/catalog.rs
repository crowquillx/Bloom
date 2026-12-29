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
    RequestFeatures, RequestItem, RequestMediaType, RequestTitle,
};
use crate::secret::Secret;
use crate::shuffle::ShuffleScopeKind;
use crate::subtitle_appearance::{SubtitleAppearance, SubtitleAppearancePatch};

/// Every catalog read and write, with what it needs. A provider that lacks one answers
/// [`UnsupportedOperation`].
///
/// "Holds" below says what `raw_items` or `raw_item` of the response carries; "answers" names the
/// [`CatalogMetadata`] variant. A `limit` of 0 asks for the provider's default.
#[derive(Clone, Debug, PartialEq)]
pub enum ProviderCatalogOperation {
    Views,
    /// One page of a library.
    Items(Box<LibraryQuery>),
    Seasons {
        series_id: String,
    },
    Episodes {
        season_id: String,
    },
    /// Answers in `filters`.
    FilterOptions {
        library_id: String,
        /// Canonical type names, as in [`LibraryQuery::include_item_types`].
        item_types: Vec<String>,
        recursive: bool,
        facet: FilterFacet,
    },
    /// The next episodes to watch.
    NextUp {
        /// Also offer series the viewer finished, and leave out series last watched before the
        /// cutoff ([`super::ProviderCapability::NextUpOptions`]).
        rewatching: bool,
        cutoff: Option<Date>,
    },
    /// Movies and episodes stopped part-way, most recently played first (Jellyfin). Providers that
    /// fold them into Next Up, such as Silo's Home layout, do not support it.
    ResumeItems {
        limit: i32,
    },
    /// What a library got last.
    LatestMedia {
        library_id: String,
    },
    HomeBackdrops(BackdropPage),
    ScreensaverItems {
        limit: i32,
    },
    Item {
        item_id: String,
        /// Jellyfin's `Fields`; empty for what a detail page shows.
        fields: Vec<String>,
    },
    Chapters {
        item_id: String,
    },
    /// Holds the ancestors of an item, its library among them.
    ResolveLibrary {
        item_id: String,
    },
    SimilarItems {
        item_id: String,
        limit: i32,
    },
    NextUnplayedEpisode {
        series_id: String,
    },
    SetWatched {
        item_id: String,
        watched: bool,
    },
    SetFavorite {
        item_id: String,
        favorite: bool,
    },
    /// Movies and series by name.
    Search {
        term: String,
        /// Empty for every library.
        library_id: String,
        limit: i32,
    },
    RandomItems {
        limit: i32,
    },
    /// Random movies and series for the Home hero.
    HeroItems {
        /// Empty for every library.
        library_id: String,
        limit: i32,
        unwatched_only: bool,
    },
    HeroOverviews {
        series_id: String,
    },
    Versions {
        item_id: String,
    },
    /// Answers `ThemeSongs`.
    ThemeSongs {
        item_id: String,
    },
    /// Answers `Allowed`.
    ThemeSongsCapability,
    /// Answers `ThemeSongPlayback`.
    ThemeSongPlayback {
        /// The title that owns the song, as `ThemeSongs` answered it.
        owner_id: String,
        theme_id: String,
    },
    /// The viewer's poster badge preferences, and the server-wide defaults.
    PosterBadgeSettings,
    PosterBadgeDefaults,
    /// The profile's Home rows (Silo). Answers `HomeSections`.
    HomeSections {
        /// The most cards per row. Only servers whose `HomeCapabilities` name a maximum take one.
        card_limit: Option<i32>,
    },
    /// The Home layout's capability document (Silo). Answers `HomeCapabilities`.
    HomeCapabilities,
    Watchlist {
        cursor: String,
        limit: i32,
    },
    SetWatchlist {
        item_id: String,
        in_watchlist: bool,
    },
    /// Whether the profile may mark titles "Not interested" (Silo). Answers `Allowed`.
    NotInterestedCapability,
    SetNotInterested {
        item_id: String,
        not_interested: bool,
    },
    /// Episodes to air. Silo: the viewer's local days from `start` through 30 days later, narrowed
    /// by `filter`. Jellyfin: one page of episodes premiering from yesterday on. Holds one wire
    /// airing per entry. Answers `UpcomingAirings`.
    UpcomingAirings {
        /// The first local day.
        start: Date,
        /// The viewer's IANA zone, which the days are reckoned in.
        time_zone_id: String,
        /// The provider's preset (Silo: `following`, `trending`, `everything`); empty for its
        /// default.
        filter: String,
        start_index: i32,
        limit: i32,
    },
    /// The viewer's request capability (Silo). Answers `RequestFeatures`.
    MediaRequestStatus,
    /// Answers `RequestSearch`. Pages count from 1.
    MediaRequestSearch {
        term: String,
        page: i32,
    },
    /// Answers `RequestDetail`.
    MediaRequestDetail(RequestTitle),
    /// Answers `RequestCreated`.
    CreateMediaRequest {
        title: Box<DiscoveryItem>,
        /// Empty for the provider's default.
        seasons: Vec<i32>,
    },
    /// Answers `Discover`.
    MediaRequestDiscover,
    /// A page of the row `key`. Answers `DiscoverRow`.
    MediaRequestDiscoverSection {
        key: String,
        page: i32,
    },
    /// The viewer's own requests. Answers `RequestList`.
    MediaRequestList {
        cursor: String,
        limit: i32,
    },
    /// Answers `RequestCancelled`.
    CancelMediaRequest {
        request_id: String,
    },
    SetMediaRequestFollow {
        title: RequestTitle,
        following: bool,
    },
    /// Keeps a title the library lacks on the watchlist.
    SetWatchlistTitle {
        title: RequestTitle,
        listed: bool,
    },
    /// The genres, studios or networks to browse. Answers `BrowseCategories`.
    MediaRequestBrowseCategories(BrowseKind),
    /// One page of a browsed category. Answers `DiscoverRow`.
    MediaRequestBrowse {
        kind: BrowseKind,
        id: String,
        media_type: RequestMediaType,
        sort: BrowseSort,
        page: i32,
    },
    /// A title's local extras and trailers (Jellyfin). Silo returns extras in the item detail and
    /// supports neither.
    SpecialFeatures {
        item_id: String,
    },
    LocalTrailers {
        item_id: String,
    },
    Person {
        person_id: String,
    },
    /// Their movies and series, newest first.
    PersonItems {
        person_id: String,
        page: CatalogPage,
    },
    /// People whose name matches.
    PersonSearch {
        term: String,
        limit: i32,
    },
    /// The rows a profile curates for a library (Silo). Answers `LibrarySections`.
    LibrarySections {
        library_id: String,
        /// As in `HomeSections`.
        card_limit: Option<i32>,
    },
    /// Every card of one of those rows.
    LibrarySectionItems {
        library_id: String,
        section_id: String,
    },
    /// The search capability document (Silo). Answers `SearchCapabilities`. Providers that need no
    /// capability for these features do not support it.
    CatalogSearchCapabilities,
    /// Where each letter starts in a title-ordered library query with the query's filters.
    /// Answers `Letters`. Unsupported for other sorts, and on Silo with a search term.
    LibraryLetters(Box<LibraryQuery>),
    /// How many titles `LibraryLetters` would index (`total`), read first by providers that build
    /// the index from the whole list (Jellyfin), so a large library is never downloaded.
    LibraryLetterCount(Box<LibraryQuery>),
    /// Personalised movie rows of a library (Jellyfin). Answers `MovieRecommendations`.
    MovieRecommendations {
        library_id: String,
        rows: i32,
        cards_per_row: i32,
    },
    /// Which of the items lie in the library (Jellyfin). Answers `LibraryMembership`.
    LibraryMembership {
        library_id: String,
        item_ids: Vec<String>,
    },
    /// The server's public identity (Jellyfin). Answers `ServerInfo`.
    ServerInfo,
    /// Hides one Home card or shows it again (Silo).
    SetHomeDismissal {
        item_id: String,
        card: HomeCard,
        dismissed: bool,
    },
    /// Zeroes the resume position without changing the played state (Jellyfin).
    ClearResumePosition {
        item_id: String,
    },
    /// The subtitle look that applies to the profile on this device (Silo). Answers
    /// `SubtitleAppearance`.
    SubtitleAppearance,
    /// Writes this device's override. Answers `SubtitleAppearance`.
    SetSubtitleAppearance {
        appearance: SubtitleAppearance,
        /// The document the last read answered, so fields Bloom does not map survive a write.
        document: String,
    },
    /// Removes this device's override.
    ResetSubtitleAppearance,
    /// Titles recommended because the viewer watched one, without what they watched or rated
    /// since (Silo). Elsewhere callers read `SimilarItems`.
    BecauseWatched {
        item_id: String,
        limit: i32,
    },
    /// Sets the viewer's rating, or clears it with 0: 1 to 5 stars, or 1 and -1 for like and
    /// dislike.
    SetUserRating {
        item_id: String,
        rating: i32,
    },
    /// One page of what the viewer watched, most recent first. Silo pages its own history by
    /// cursor (a page may be short or empty while more remain) and rolls episodes up into series.
    /// Jellyfin reads one library by last play. Holds movie, series and episode cards.
    WatchHistory {
        /// Empty on Silo, whose history has no libraries.
        library_id: String,
        page: CatalogPage,
    },
    /// Hides a title, and a series' episodes with it, from the history (Silo). Never replayed.
    RemoveFromWatchHistory {
        item_id: String,
    },
    /// Taste picks (Silo). Answers `WatchTonight`.
    WatchTonight {
        limit: i32,
    },
    /// Whether the profile may keep server shuffles, and over what (Silo). Answers
    /// `ShuffleCapability`.
    ShuffleCapability,
    /// The server shuffle operations hold the wire shuffle with `current` and `next` cards.
    CreateShuffle {
        scope: ShuffleScopeKind,
        scope_id: String,
    },
    GetShuffle {
        shuffle_id: String,
    },
    /// Moves on after the item that finished.
    AdvanceShuffle {
        shuffle_id: String,
        finished_id: String,
    },
    /// Replaces the announced next item.
    SkipShuffleItem {
        shuffle_id: String,
        next_id: String,
    },
    DeleteShuffle {
        shuffle_id: String,
    },
    /// A random page of the movies and episodes of a scope, for a shuffle Bloom keeps itself
    /// (Jellyfin). `total` is the scope's size.
    ShuffleItems {
        scope: ShuffleScopeKind,
        scope_id: String,
        limit: i32,
    },
    /// Collections. A provider that answers the whole list at once ignores the page and sets no
    /// `has_more`.
    LibraryCollections {
        scope: ProviderCollectionScope,
        start_index: i32,
        limit: i32,
    },
    /// One collection's titles.
    CollectionItems {
        collection_id: String,
        kind: CollectionKind,
        /// Library order, title or release date.
        sort_by: LibrarySort,
        page: CatalogPage,
    },
    /// The collections that hold a title.
    ItemCollections {
        item_id: String,
        limit: i32,
    },
    /// The image capability document (Silo). Answers `ImageCapabilities`.
    ImageCapabilities,
    /// Whether the profile has favorited anything (Silo). Answers `TasteSeedFavorites`.
    TasteSeedFavorites,
    /// One page of titles to pick from, most recognizable first (`limit` at most 60).
    TasteSeedItems {
        cursor: String,
        limit: i32,
    },
    /// Records 1 to 200 titles as favorites and queues a taste refresh. Never replayed. Answers
    /// `TasteSeedSubmitted`.
    SubmitTasteSeed {
        item_ids: Vec<String>,
    },
}

impl ProviderCatalogOperation {
    /// The operation without what it carries, for logs: titles, search terms and IDs say what the
    /// viewer watches.
    pub fn name(&self) -> String {
        let whole = format!("{self:?}");
        let end = whole.find(|letter: char| !letter.is_ascii_alphanumeric());
        whole[..end.unwrap_or(whole.len())].to_owned()
    }
}

/// Where a page of a list starts. Each provider pages by the one it knows: Jellyfin by index, Silo
/// by the cursor the page before it answered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogPage {
    pub start_index: i32,
    pub cursor: String,
    pub limit: i32,
}

/// A Home card as a dismissal names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeCard {
    ContinueWatching {
        /// The card's stamp exactly as the server sent it. Only hiding needs it.
        progress_updated_at: String,
    },
    NextUp {
        /// Only hiding needs it.
        series_id: String,
    },
}

impl HomeCard {
    pub fn surface(&self) -> HomeSurface {
        match self {
            Self::ContinueWatching { .. } => HomeSurface::ContinueWatching,
            Self::NextUp { .. } => HomeSurface::NextUp,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProviderCatalogRetrySafety {
    #[default]
    Never,
    Idempotent,
}

/// What a `LibraryCollections` read covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderCollectionScope {
    /// Collections with titles of this library, as the server scopes them (Silo; Jellyfin 12+).
    Library(String),
    /// This library's titles collapsed into their box sets, which the caller filters to box sets
    /// (Jellyfin before 12, whose box set query ignores the library).
    LibraryScan(String),
    /// The collections with these IDs.
    Ids(Vec<String>),
    /// Every collection on the server.
    Server,
}

/// Which titles with backdrops a `HomeBackdrops` read answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackdropPage {
    Random {
        limit: i32,
    },
    /// All of them by name, a page from this index.
    From {
        start_index: i32,
    },
}

/// Which names a `FilterOptions` read answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterFacet {
    /// Everything the provider lists in one answer.
    All,
    Genres,
    Studios,
}

/// A filter that is off, or asks for one of two states.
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

/// The titles of a library that match every filter.
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryQuery {
    /// Empty for every library.
    pub library_id: String,
    pub start_index: i32,
    pub limit: i32,
    /// Continues a page the server answered with one; wins over `start_index`.
    pub cursor: String,
    /// The window `start_index` counts in, for servers that name one.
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
    pub watched: ProviderCatalogTriState,
    pub favorite: ProviderCatalogTriState,
    pub sort_by: LibrarySort,
    pub sort_order: SortOrder,
    /// Canonical type names (`Movie`, `Series`, ...).
    pub include_item_types: Vec<String>,
    pub recursive: bool,
    /// Jellyfin's `Fields`; empty for what a grid shows.
    pub fields: Vec<String>,
    /// Ask for media sources and paths as well.
    pub include_heavy_fields: bool,
}

impl Default for LibraryQuery {
    fn default() -> Self {
        Self {
            library_id: String::new(),
            start_index: 0,
            limit: 0,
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
            watched: ProviderCatalogTriState::Any,
            favorite: ProviderCatalogTriState::Any,
            sort_by: LibrarySort::LibraryOrder,
            sort_order: SortOrder::Unspecified,
            include_item_types: Vec::new(),
            recursive: false,
            fields: Vec::new(),
            include_heavy_fields: true,
        }
    }
}

/// Who asks. What for is in the [`ProviderCatalogOperation`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderCatalogContext {
    /// The account. Jellyfin names it in every request; Silo knows it from the token.
    pub user_id: String,
    /// Validators of the answer the caller still holds; empty for none.
    pub etag: String,
    pub last_modified: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderCatalogRequest {
    pub method: HttpMethod,
    pub retry_safety: ProviderCatalogRetrySafety,
    pub relative_endpoint: String,
    pub body: Vec<u8>,
    pub extra_headers: Headers,
}

/// The provider cannot serve this operation as asked; nothing is sent.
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

/// A row of cards a profile curated.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatalogRow {
    pub id: String,
    pub title: String,
    pub section_type: String,
    pub featured: bool,
    /// Titles in the whole section, past its own item limit too, so it alone never means that
    /// there are more cards to read.
    pub total_count: i32,
    /// The row was cut at the `card_limit` asked for, so reading the section answers more.
    pub has_more: bool,
    /// Wire cards, for [`super::ProviderAdapter::map_media_items`].
    pub items: Vec<Value>,
}

/// Movies recommended for one reason.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecommendationRow {
    /// The provider's name of the reason, such as `SimilarToRecentlyPlayed`.
    pub recommendation_type: String,
    /// The title or person the reason names.
    pub baseline_item_name: String,
    /// Wire cards.
    pub items: Vec<Value>,
}

/// What an operation answers besides items.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum CatalogMetadata {
    #[default]
    None,
    /// A profile capability that is only on or off.
    Allowed(bool),
    HomeSections {
        /// In layout order, without empty ones and without those Bloom's Home already shows.
        rows: Vec<CatalogRow>,
        /// The layout has a watchlist row of its own.
        layout_has_watchlist: bool,
    },
    /// In layout order, without empty ones.
    LibrarySections(Vec<CatalogRow>),
    MovieRecommendations(Vec<RecommendationRow>),
    /// The IDs that lie in the library.
    LibraryMembership(Vec<String>),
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
        context: &ProviderCatalogContext,
    ) -> Result<ProviderCatalogRequest, UnsupportedOperation>;

    fn parse_response(
        &self,
        operation: ProviderCatalogOperation,
        body: &[u8],
        headers: &Headers,
    ) -> Result<ProviderCatalogResponse, CatalogParseError>;
}
