use bloom_models::collection::CollectionKind;
use bloom_models::http::HttpMethod;
use bloom_models::library::{LibrarySort, SortOrder};
use bloom_models::provider::{
    HomeSurface, ProviderCatalogOperation as Op, ProviderCatalogQuery, ProviderCatalogRequest,
    ProviderCatalogRetrySafety, ProviderCatalogTriState as TriState, ProviderCollectionScope,
    UnsupportedOperation,
};
use bloom_models::shuffle::ShuffleScopeKind;
use jiff::ToSpan;
use serde_json::{Map, Value, json};

use super::rules::{self, item_type, sort_field};
use crate::encoding::{percent_encoded, query_value, truncated, with_id};
use crate::json::compact;
use crate::{media_requests, subtitle_appearance};

type Request = Result<ProviderCatalogRequest, UnsupportedOperation>;

/// The most items any list route answers.
const MAX_LIMIT: i32 = 100;
/// Days after the first one that an upcoming airings read covers; Silo accepts at most 31.
const AIRING_WINDOW_DAYS: i32 = 30;
/// The calendar's presets; none sent is `all`.
const CALENDAR_FILTERS: &[&str] = &[
    "all",
    "everything",
    "following",
    "favorites",
    "watchlist",
    "popular",
    "trending",
];
const TASTE_SEED_PAGE_MAX: i32 = 60;
const TASTE_SEED_PICKS_MAX: usize = 200;
const PERSON_SEARCH_MAX: usize = 200;
const VIEWS: &str = "/api/v2/user/libraries";

/// Silo signs artwork URLs to one stored size per image: the narrowest at least as wide as asked,
/// else the original. Unasked it answers 300 to 1920 px, which a 4K screen upscales. These are the
/// sizes Bloom draws on a 4K 10-foot screen; stills get the rung that covers a landscape episode
/// card. Photos keep their 500 px default, which already covers their cards.
const ARTWORK_WIDTHS: &str =
    "poster_width=1000&backdrop_width=3840&logo_width=1280&still_width=1280";

pub(super) fn unsupported(reason: impl Into<String>) -> UnsupportedOperation {
    UnsupportedOperation(reason.into())
}

fn refuse<T>(reason: &str) -> Result<T, UnsupportedOperation> {
    Err(unsupported(reason))
}

pub(super) fn create(operation: Op, query: &ProviderCatalogQuery) -> Request {
    let mut request = build(operation, query)?;
    if returns_artwork(operation) && request.relative_endpoint != VIEWS {
        request.relative_endpoint = with_artwork_widths(&request.relative_endpoint);
    }
    Ok(request)
}

/// The endpoint with the artwork sizes Bloom draws. Silo rejects undeclared parameters with 422,
/// so only routes that declare the `*_width` ones may carry them.
pub(crate) fn with_artwork_widths(endpoint: &str) -> String {
    let separator = if endpoint.contains('?') { '&' } else { '?' };
    format!("{endpoint}{separator}{ARTWORK_WIDTHS}")
}

fn returns_artwork(operation: Op) -> bool {
    matches!(
        operation,
        Op::Views
            | Op::Items
            | Op::LatestMedia
            | Op::Item
            | Op::Chapters
            | Op::Versions
            | Op::SimilarItems
            | Op::BecauseWatched
            | Op::Search
            | Op::NextUp
            | Op::HomeSections
            | Op::Watchlist
            | Op::WatchHistory
            | Op::WatchTonight
            | Op::PersonItems
            | Op::LibrarySections
            | Op::LibrarySectionItems
            | Op::CreateShuffle
            | Op::GetShuffle
            | Op::AdvanceShuffle
            | Op::SkipShuffleItem
            | Op::CollectionItems
            | Op::TasteSeedItems
    )
}

fn build(operation: Op, query: &ProviderCatalogQuery) -> Request {
    match operation {
        Op::Views => views(query),
        Op::Items => items(query),
        Op::FilterOptions => filter_options(query),
        Op::LatestMedia if query.sort_by == LibrarySort::LibraryOrder => {
            let latest = ProviderCatalogQuery {
                sort_by: LibrarySort::DateAdded,
                sort_order: SortOrder::Descending,
                ..query.clone()
            };
            catalog(&latest, false)
        }
        Op::LatestMedia => catalog(query, false),
        Op::Item | Op::ThemeSongs => content("/api/v2/catalog/items/{}", &query.item_id),
        Op::Chapters | Op::Versions => content("/api/v2/catalog/items/{}/versions", &query.item_id),
        Op::ThemeSongsCapability => Ok(get("/api/v2/catalog/themes/capabilities")),
        Op::ThemeSongPlayback => theme_song_playback(query),
        // Profile scoped: the request factory adds the selected profile.
        Op::PosterBadgeSettings => Ok(get(
            "/api/v2/settings/values/effective?keys=ui.card_overlays&keys=ui.card_overlays_enabled",
        )),
        Op::PosterBadgeDefaults => Ok(get("/api/v2/settings/overlay-config")),
        Op::SimilarItems => {
            if has_item_filters(query) {
                return refuse("Silo similar recommendations support only content_id and limit");
            }
            let route = id("/api/v2/recommendations/similar/{}", &query.item_id)?;
            Ok(get(Params::new().limit(query.limit).on(&route)))
        }
        Op::BecauseWatched => {
            let route = id("/api/v2/recommendations/because-watched/{}", &query.item_id)?;
            Ok(get(Params::new().limit(query.limit.min(50)).on(&route)))
        }
        Op::SetWatched => {
            let method = if query.state_value {
                HttpMethod::Post
            } else {
                HttpMethod::Delete
            };
            mutation(method, "/api/v2/watched/{}", &query.item_id)
        }
        Op::SetFavorite => membership(query, "/api/v2/favorites/{}"),
        // Declared natural_idempotent: both are sets, so a replay after a lost response leaves
        // the same state.
        Op::SetWatchlist => membership(query, "/api/v2/watchlist/{}").map(idempotent),
        Op::SetNotInterested => membership(query, "/api/v2/not-interested/{}").map(idempotent),
        Op::NotInterestedCapability => Ok(get("/api/v2/capabilities/not-interested")),
        Op::Search => {
            if query.search_term.trim().is_empty() {
                return refuse("Silo search requires a non-empty search term");
            }
            catalog(query, false)
        }
        // Section IDs are profile layout data, not fixed routes, and Silo folds Next Up into
        // Continue Watching unless the profile shows it separately. Read the layout; the response
        // picks both section types.
        Op::NextUp => {
            if has_catalog_modifiers(query)
                || !query.parent_id.trim().is_empty()
                || !query.item_id.trim().is_empty()
            {
                return refuse("Silo's Next Up home section does not accept catalog modifiers");
            }
            Ok(get("/api/v2/home/sections"))
        }
        Op::HomeSections => home_sections(query),
        Op::HomeCapabilities => Ok(get("/api/v2/home/capabilities")),
        Op::Watchlist => {
            if query.limit < 0 || query.start_index != 0 {
                return refuse("Silo's watchlist pages by cursor and a positive limit only");
            }
            Ok(get(Params::new()
                .limit(query.limit)
                .text("cursor", &query.cursor)
                .on("/api/v2/watchlist")))
        }
        Op::WatchHistory => {
            // The list has no library or type filter.
            if query.limit < 0 || query.start_index != 0 || !query.parent_id.trim().is_empty() {
                return refuse("Silo's history pages by cursor for the whole profile");
            }
            Ok(get(Params::new()
                .limit(query.limit)
                .text("cursor", &query.cursor)
                .on("/api/v2/history")))
        }
        // Never replayed: the server picks the cutoff when the request runs, so a replay could
        // hide a watch recorded in between. A series or season takes its episodes with it.
        Op::RemoveFromWatchHistory => {
            let content_id = query.item_id.trim();
            if content_id.is_empty() {
                return refuse("Removing from Silo history needs a content_id");
            }
            Ok(post(
                "/api/v2/history/remove",
                &json!({ "targets": [{ "content_id": content_id }] }),
            ))
        }
        // Discover mode: taste picks only. Continue mode would repeat Continue Watching.
        Op::WatchTonight => {
            let limit = if query.limit > 0 {
                query.limit.min(20)
            } else {
                20
            };
            Ok(get(Params::new()
                .text("mode", "discover")
                .limit(limit)
                .on("/api/v2/recommendations/watch-tonight/cards")))
        }
        Op::UpcomingAirings => upcoming_airings(query),
        Op::MediaRequestStatus
        | Op::MediaRequestSearch
        | Op::MediaRequestDetail
        | Op::CreateMediaRequest
        | Op::MediaRequestDiscover
        | Op::MediaRequestDiscoverSection
        | Op::MediaRequestList
        | Op::CancelMediaRequest
        | Op::SetMediaRequestFollow
        | Op::SetWatchlistTitle
        | Op::MediaRequestBrowseCategories
        | Op::MediaRequestBrowse => media_requests::create_request(operation, query),
        Op::Person => content("/api/v2/catalog/people/{}", &query.item_id),
        Op::PersonItems => {
            let person_id = query.item_id.trim();
            if person_id.is_empty() {
                return refuse("Silo person items require a person ID");
            }
            Ok(get(Params::new()
                .text("source", "person")
                .text("person_id", person_id)
                .text("type", "video")
                .text("sort", "-year")
                .text("cursor", &query.cursor)
                .limit(query.limit)
                .on("/api/v2/catalog")))
        }
        // Only credits the viewer can see. Servers without the `people_media_scope` capability
        // reject the parameter, so callers read that flag first.
        Op::PersonSearch => {
            let term = truncated(query.search_term.trim(), PERSON_SEARCH_MAX);
            if term.is_empty() {
                return refuse("Silo people search requires a search term");
            }
            Ok(get(Params::new()
                .text("q", term)
                .limit(query.limit)
                .text("media_scope", "video")
                .on("/api/v2/catalog/people")))
        }
        // Callers send a limit only where the Home capabilities report `section_item_limit_max`.
        Op::LibrarySections => {
            if query.limit < 0 {
                return refuse("Silo library sections need a positive card limit");
            }
            let route = id("/api/v2/library/{}/sections", &query.parent_id)?;
            Ok(get(Params::new()
                .positive("item_limit", query.limit.min(MAX_LIMIT))
                .on(&route)))
        }
        Op::LibrarySectionItems => {
            if query.parent_id.trim().is_empty() || query.item_id.trim().is_empty() {
                return refuse("Silo section items need a library and a section");
            }
            Ok(get(library_section(query)))
        }
        Op::CatalogSearchCapabilities => Ok(get("/api/v2/catalog/search/capabilities")),
        Op::LibraryLetters => letters(query),
        Op::SetHomeDismissal => home_dismissal(query),
        // Profile scoped; X-Silo-Device-Id picks this device's override.
        Op::SubtitleAppearance => Ok(get("/api/v2/settings/subtitle-appearance/effective")),
        // The override is one value per device, so both writes may be replayed.
        Op::SetSubtitleAppearance => {
            let mut request = get("/api/v2/settings/device/subtitle-appearance");
            request.method = HttpMethod::Delete;
            if query.state_value {
                request.method = HttpMethod::Put;
                request.body = subtitle_appearance::request_body(
                    &query.subtitle_appearance.clone().unwrap_or_default(),
                    &query.subtitle_appearance_document,
                );
            }
            Ok(request)
        }
        Op::SetUserRating => user_rating(query),
        Op::ShuffleCapability => Ok(get("/api/v2/shuffles/capabilities")),
        Op::CreateShuffle => create_shuffle(query),
        Op::GetShuffle => content("/api/v2/shuffles/{}", &query.shuffle_id),
        Op::AdvanceShuffle => move_shuffle(query, "advance", "from_content_id"),
        Op::SkipShuffleItem => move_shuffle(query, "skip", "next_content_id"),
        // Stopping a shuffle that is already gone succeeds.
        Op::DeleteShuffle => {
            mutation(HttpMethod::Delete, "/api/v2/shuffles/{}", &query.shuffle_id).map(idempotent)
        }
        // The library's Collections tab, answered whole.
        Op::LibraryCollections => {
            if query.collection_scope != ProviderCollectionScope::Library {
                return refuse("Silo lists collections only by library");
            }
            content("/api/v2/library/{}/collections", &query.parent_id)
        }
        Op::CollectionItems => collection_items(query),
        // Marks `contains` on the profile's own manual collections; curated ones have no reverse
        // lookup.
        Op::ItemCollections => {
            let item_id = query.item_id.trim();
            if item_id.is_empty() {
                return refuse("Silo item collections require a content_id");
            }
            Ok(get(Params::new()
                .text("contains_item", item_id)
                .on("/api/v2/collections")))
        }
        Op::ImageCapabilities => Ok(get("/api/v2/images/capabilities")),
        // One favorite is enough to know the profile has some.
        Op::TasteSeedFavorites => Ok(get("/api/v2/favorites?limit=1")),
        Op::TasteSeedItems => {
            if query.limit < 0 || query.start_index != 0 {
                return refuse("Silo's taste seed picks page by cursor");
            }
            Ok(get(Params::new()
                .limit(query.limit.min(TASTE_SEED_PAGE_MAX))
                .text("cursor", &query.cursor)
                .on("/api/v2/recommendations/taste-seed/items")))
        }
        Op::SubmitTasteSeed => submit_taste_seed(query),

        Op::HomeBackdrops
        | Op::ScreensaverItems
        | Op::RandomItems
        | Op::HeroItems
        | Op::HeroOverviews => {
            refuse("Silo has no native endpoint with the requested selection semantics")
        }
        Op::NextUnplayedEpisode => {
            refuse("Silo v2 has no series-scoped next-unplayed-episode endpoint")
        }
        Op::ResumeItems => {
            refuse("Silo folds in-progress items into its Continue Watching section")
        }
        Op::MovieRecommendations => {
            refuse("Silo curates its recommendation rows in the Home layout")
        }
        Op::LibraryMembership => refuse("Silo Home rows need no library membership read"),
        Op::ServerInfo => refuse("Silo reports its identity through /api/v2/system/info"),
        Op::ResolveLibrary => {
            refuse("Silo catalog resources do not expose an ancestor-to-library resolution route")
        }
        Op::SpecialFeatures | Op::LocalTrailers => {
            refuse("Silo returns local extras in the catalog item detail")
        }
        Op::LibraryLetterCount => refuse("Silo answers the letter index itself"),
        Op::ClearResumePosition => {
            refuse("Silo hides Continue Watching cards with Home dismissals")
        }
        Op::ShuffleItems => refuse("Silo keeps shuffles on the server"),
    }
}

// Request parts.

/// Query parameters in the order they are added. Empty and non-positive values are left out.
pub(crate) struct Params(Vec<String>);

impl Params {
    pub(crate) fn new() -> Self {
        Self(Vec::new())
    }

    pub(crate) fn text(mut self, name: &str, value: &str) -> Self {
        if !value.is_empty() {
            self.0.push(format!("{name}={}", query_value(value)));
        }
        self
    }

    pub(crate) fn positive(mut self, name: &str, value: i32) -> Self {
        if value > 0 {
            self.0.push(format!("{name}={value}"));
        }
        self
    }

    fn limit(self, limit: i32) -> Self {
        self.positive("limit", limit.min(MAX_LIMIT))
    }

    pub(crate) fn on(self, route: &str) -> String {
        if self.0.is_empty() {
            route.to_owned()
        } else {
            format!("{route}?{}", self.0.join("&"))
        }
    }
}

pub(crate) fn get(endpoint: impl Into<String>) -> ProviderCatalogRequest {
    ProviderCatalogRequest {
        relative_endpoint: endpoint.into(),
        retry_safety: ProviderCatalogRetrySafety::Idempotent,
        ..ProviderCatalogRequest::default()
    }
}

/// A write that must not be replayed.
pub(crate) fn post(endpoint: &str, body: &Value) -> ProviderCatalogRequest {
    ProviderCatalogRequest {
        method: HttpMethod::Post,
        relative_endpoint: endpoint.to_owned(),
        body: compact(body).into_bytes(),
        ..ProviderCatalogRequest::default()
    }
}

fn as_json(mut request: ProviderCatalogRequest) -> ProviderCatalogRequest {
    request
        .extra_headers
        .insert("Content-Type", "application/json");
    request
}

pub(crate) fn idempotent(mut request: ProviderCatalogRequest) -> ProviderCatalogRequest {
    request.retry_safety = ProviderCatalogRetrySafety::Idempotent;
    request
}

fn id(route: &str, content_id: &str) -> Result<String, UnsupportedOperation> {
    with_id(route, content_id)
        .ok_or_else(|| unsupported("Silo catalog operation requires a content_id"))
}

fn content(route: &str, content_id: &str) -> Request {
    id(route, content_id).map(get)
}

pub(crate) fn mutation(method: HttpMethod, route: &str, content_id: &str) -> Request {
    Ok(ProviderCatalogRequest {
        method,
        relative_endpoint: id(route, content_id)?,
        ..ProviderCatalogRequest::default()
    })
}

/// Adds (PUT) or removes (DELETE) an item from a set.
fn membership(query: &ProviderCatalogQuery, route: &str) -> Request {
    let method = if query.state_value {
        HttpMethod::Put
    } else {
        HttpMethod::Delete
    };
    mutation(method, route, &query.item_id)
}

fn library_section(query: &ProviderCatalogQuery) -> String {
    format!(
        "/api/v2/library/{}/sections/{}/items",
        percent_encoded(query.parent_id.trim()),
        percent_encoded(query.item_id.trim())
    )
}

// Which filters a query carries. Routes that take none refuse them, so a filter is never ignored.

fn has_hierarchy_modifiers(query: &ProviderCatalogQuery) -> bool {
    query.start_index != 0
        || query.limit > 0
        || query.recursive
        || query.series_status.is_some()
        || query.resolution.is_some()
        || has_common_filters(query)
}

fn has_common_filters(query: &ProviderCatalogQuery) -> bool {
    !query.search_term.trim().is_empty()
        || !query.genres.is_empty()
        || !query.tags.is_empty()
        || !query.studios.is_empty()
        || !query.years.is_empty()
        || query.min_premiere_date.is_some()
        || query.max_premiere_date.is_some()
        || query.min_date_last_saved.is_some()
        || query.min_community_rating > 0.0
        || query.sort_by != LibrarySort::LibraryOrder
        || query.sort_order != SortOrder::Unspecified
        || query.watched != TriState::Any
        || query.favorite != TriState::Any
        || query.unwatched_only
}

fn has_catalog_modifiers(query: &ProviderCatalogQuery) -> bool {
    has_hierarchy_modifiers(query)
        || !query.include_item_types.is_empty()
        || !query.series_id.trim().is_empty()
        || !query.exclude_item_id.trim().is_empty()
        || !query.item_ids.is_empty()
        || !query.parent_ids.is_empty()
        || !query.series_ids.is_empty()
}

fn has_item_filters(query: &ProviderCatalogQuery) -> bool {
    query.limit < 0
        || query.start_index != 0
        || !query.parent_id.trim().is_empty()
        || !query.series_id.trim().is_empty()
        || !query.include_item_types.is_empty()
        || has_common_filters(query)
}

/// A recursive library query for movies or series is the flat list of titles that Silo's library
/// catalog already is; any other recursion has no Silo counterpart.
fn check_recursion(query: &ProviderCatalogQuery) -> Result<(), UnsupportedOperation> {
    let flat = !query.parent_id.trim().is_empty()
        && !query.include_item_types.is_empty()
        && query
            .include_item_types
            .iter()
            .all(|name| matches!(name.trim().to_lowercase().as_str(), "movie" | "series"));
    if query.recursive && !flat {
        return refuse("Silo catalog does not expose a recursive-scope switch");
    }
    Ok(())
}

// Operations.

fn views(query: &ProviderCatalogQuery) -> Request {
    let plain = !has_catalog_modifiers(query) && query.item_id.trim().is_empty();
    match query.parent_id.trim() {
        "" if plain => Ok(get(VIEWS)),
        "" => refuse("Silo library discovery does not support catalog modifiers"),
        home if home.eq_ignore_ascii_case("home") => {
            if !plain {
                return refuse("Silo home section discovery does not support catalog modifiers");
            }
            Ok(get("/api/v2/home/sections"))
        }
        _ if !plain => refuse("Silo library sections require only a library ID"),
        library => content("/api/v2/library/{}/sections", library),
    }
}

fn items(query: &ProviderCatalogQuery) -> Request {
    if !query.item_id.is_empty() && !query.parent_id.is_empty() {
        if has_catalog_modifiers(query) {
            return refuse("Silo section items do not accept catalog modifiers");
        }
        if query.parent_id.eq_ignore_ascii_case("home") {
            return content("/api/v2/home/sections/{}/items", &query.item_id);
        }
        return Ok(get(library_section(query)));
    }
    let kind = match query.include_item_types.as_slice() {
        [only] => item_type(only),
        _ => None,
    };
    let is_hierarchy = !query.series_id.is_empty() || matches!(kind, Some("season" | "episode"));
    if !is_hierarchy {
        return catalog(query, true);
    }
    if has_hierarchy_modifiers(query) {
        return refuse("Silo hierarchy routes do not accept catalog modifiers");
    }
    let (series, parent) = (query.series_id.as_str(), query.parent_id.as_str());
    if series.is_empty() {
        return match kind {
            Some("episode") => content("/api/v2/catalog/items/{}/episodes", parent),
            _ => content("/api/v2/catalog/series/{}/seasons", parent),
        };
    }
    let child = if parent.is_empty() {
        "season"
    } else {
        "episode"
    };
    if !query.include_item_types.is_empty() && kind != Some(child) {
        return refuse("Silo hierarchy type does not match the requested resource");
    }
    if parent.is_empty() {
        return content("/api/v2/catalog/series/{}/seasons", series);
    }
    // A season is named by its number or by its own ID.
    match parent.trim().parse::<i32>() {
        Ok(number) if number >= 0 => {
            let season = format!("/api/v2/catalog/series/{{}}/seasons/{number}");
            let route = match kind {
                Some("episode") => format!("{season}/episodes"),
                _ => season,
            };
            content(&route, series)
        }
        _ => content("/api/v2/catalog/items/{}/episodes", parent),
    }
}

/// The library catalog. Filters go in a query body where the caller's operation allows a POST.
fn catalog(query: &ProviderCatalogQuery, allow_post: bool) -> Request {
    rules::validate(query)?;
    check_recursion(query)?;
    let library_id = query.parent_id.trim();
    let groups = rules::groups(query);
    let sort = sort_field(query.sort_by).unwrap_or_default();
    let order = rules::order(query.sort_order);
    // The cursor continues a page. Without one an offset seeks, inside the window if it has one.
    let (seek, cursor) = match (&query.cursor, query.start_index) {
        (cursor, _) if !cursor.is_empty() => (0, cursor),
        (_, seek) if seek > 0 => (seek, &query.window_cursor),
        (none, _) => (0, none),
    };

    if allow_post && !groups.is_empty() {
        let mut body = Map::new();
        let mut set = |key: &str, value: Value| body.insert(key.into(), value);
        set("match", json!("all"));
        set("groups", json!(groups));
        for (key, value) in [
            ("cursor", cursor.as_str()),
            ("q", &query.search_term),
            ("library_id", library_id),
            ("sort", sort),
            ("order", order.unwrap_or_default()),
        ] {
            if !value.is_empty() {
                set(key, json!(value));
            }
        }
        for (key, value) in [("seek", seek), ("limit", query.limit.min(MAX_LIMIT))] {
            if value > 0 {
                set(key, json!(value));
            }
        }
        // A read, whatever its method.
        return Ok(idempotent(as_json(post(
            "/api/v2/catalog/query",
            &body.into(),
        ))));
    }

    let descending = if order == Some("desc") && !sort.is_empty() {
        "-"
    } else {
        ""
    };
    let groups = if groups.is_empty() {
        String::new()
    } else {
        compact(&json!(groups))
    };
    Ok(get(Params::new()
        .text("source", "query")
        .text("library_id", library_id)
        .positive("seek", seek)
        .text("cursor", cursor)
        .limit(query.limit)
        .text("q", query.search_term.trim())
        .text("sort", &format!("{descending}{sort}"))
        .text("groups", &groups)
        .on("/api/v2/catalog")))
}

/// The letter index of the library query the grid pages: the same scope and rules, always in title
/// order. It takes no search text, so a search has no rail.
fn letters(query: &ProviderCatalogQuery) -> Request {
    rules::validate(query)?;
    if query.sort_by != LibrarySort::Title {
        return refuse("Silo's letter index counts title order only");
    }
    if !query.search_term.trim().is_empty() {
        return refuse("Silo's letter index takes no search text");
    }
    check_recursion(query)?;
    let mut body = json!({ "match": "all" });
    let groups = rules::groups(query);
    if !groups.is_empty() {
        body["groups"] = groups.into();
    }
    let library_id = query.parent_id.trim();
    if !library_id.is_empty() {
        body["library_id"] = library_id.into();
    }
    if query.sort_order == SortOrder::Descending {
        body["order"] = "desc".into();
    }
    Ok(idempotent(as_json(post("/api/v2/catalog/letters", &body))))
}

fn filter_options(query: &ProviderCatalogQuery) -> Request {
    rules::validate(query)?;
    let kind = match query.include_item_types.as_slice() {
        [only] => item_type(only).unwrap_or_default(),
        _ => "",
    };
    let parameters = Params::new()
        .text("source", "query")
        .text("library_id", query.parent_id.trim())
        .text("type", kind)
        .text(
            "skip_technical",
            if query.include_heavy_fields {
                "false"
            } else {
                "true"
            },
        );
    let facet = query.filter_facet.trim().to_lowercase();
    if facet.is_empty() {
        return Ok(get(parameters.on("/api/v2/catalog/filters")));
    }
    let facet = match facet.as_str() {
        "genres" | "genre" => "genre",
        "studios" | "studio" => "studio",
        "networks" | "network" => "network",
        "countries" | "country" => "country",
        "authors" | "author" => "author",
        "narrators" | "narrator" => "narrator",
        "original_languages" | "original_language" => "original_language",
        "content_ratings" | "content_rating" => "content_rating",
        "series" => "series",
        _ => {
            return Err(unsupported(format!(
                "Silo does not support filter facet '{}'",
                query.filter_facet
            )));
        }
    };
    Ok(get(parameters
        .text("facet", facet)
        .text("q", &query.search_term)
        .limit(query.limit)
        .on("/api/v2/catalog/filters/search")))
}

/// One collection's titles. Without a sort the collection keeps its own order; release date runs
/// oldest first.
fn collection_items(query: &ProviderCatalogQuery) -> Request {
    let collection_id = query.item_id.trim();
    if collection_id.is_empty() {
        return refuse("Silo collection items require a collection ID");
    }
    let source = match query.collection_kind {
        Some(CollectionKind::Library) => "library_collection",
        Some(CollectionKind::User) => "user_collection",
        _ => return refuse("Silo collection items need a library or user collection"),
    };
    let sort = match query.sort_by {
        LibrarySort::LibraryOrder => "",
        LibrarySort::Title => "title",
        LibrarySort::ReleaseDate => "release_date",
        _ => return refuse("Unsupported Silo collection sort"),
    };
    Ok(get(Params::new()
        .text("source", source)
        .text("collection_id", collection_id)
        .text("type", "video")
        .text("sort", sort)
        .text("cursor", &query.cursor)
        .limit(query.limit)
        .on("/api/v2/catalog")))
}

/// The profile's Home layout with its cards. The aggregate read applies the server's cross-row
/// de-duplication and hide-watched rules. The limit caps each row; only servers whose Home
/// capabilities report `section_item_limit_max` accept it.
fn home_sections(query: &ProviderCatalogQuery) -> Request {
    let layout = ProviderCatalogQuery {
        limit: 0,
        ..query.clone()
    };
    if query.limit < 0
        || has_catalog_modifiers(&layout)
        || !query.parent_id.trim().is_empty()
        || !query.item_id.trim().is_empty()
    {
        return refuse("Silo's home layout accepts only a per-row card limit");
    }
    Ok(get(Params::new()
        .positive("item_limit", query.limit)
        .on("/api/v2/home/sections")))
}

fn upcoming_airings(query: &ProviderCatalogQuery) -> Request {
    let Some(start) = query.calendar_start else {
        return refuse("Silo's calendar needs a first day");
    };
    let end = start.saturating_add(AIRING_WINDOW_DAYS.days());
    let filter = query.calendar_filter.trim();
    if !filter.is_empty() && !CALENDAR_FILTERS.contains(&filter) {
        return Err(unsupported(format!(
            "Silo's calendar has no {filter} preset"
        )));
    }
    let mut endpoint = Params::new()
        .text("start", &start.to_string())
        .text("end", &end.to_string())
        .text("filter", filter)
        .on("/api/v2/calendar");
    let zone = query.time_zone_id.trim();
    if !zone.is_empty() {
        endpoint += &format!("&timezone={}", percent_encoded(zone));
    }
    Ok(get(endpoint))
}

fn theme_song_playback(query: &ProviderCatalogQuery) -> Request {
    if query.theme_id.is_empty() {
        return refuse("A theme ID is required");
    }
    let item = id("/api/v2/catalog/items/{}", &query.item_id)?;
    let theme = percent_encoded(query.theme_id.trim());
    let formats: Vec<Value> = [
        ("mp3", "mp3"),
        ("mp4", "aac"),
        ("flac", "flac"),
        ("ogg", "vorbis"),
        ("opus", "opus"),
        ("wav", "pcm"),
    ]
    .iter()
    .map(|(container, codec)| json!({ "container": container, "audio_codec": codec }))
    .collect();
    Ok(post(
        &format!("{item}/themes/{theme}/playback"),
        &json!({ "accepted_formats": formats }),
    ))
}

/// Hides a Home card (PUT) or shows it again (DELETE). The body anchors a dismissal, and a replay
/// leaves the same one.
fn home_dismissal(query: &ProviderCatalogQuery) -> Request {
    let Some(surface) = query.home_surface else {
        return refuse("Silo Home dismissals need the continue_watching or next_up surface");
    };
    let mut request = membership(query, &format!("/api/v2/home/dismissals/{surface}/{{}}"))?;
    if query.state_value {
        let (key, anchor, missing) = match surface {
            HomeSurface::ContinueWatching => (
                "progress_updated_at",
                query.progress_updated_at.trim(),
                "Hiding a Continue Watching card needs its progress_updated_at",
            ),
            HomeSurface::NextUp => (
                "series_id",
                query.series_id.trim(),
                "Hiding a Next Up card needs its series_id",
            ),
        };
        if anchor.is_empty() {
            return refuse(missing);
        }
        request.body = compact(&json!({ key: anchor })).into_bytes();
    }
    Ok(idempotent(request))
}

/// Stars, 1 to 5; 0 forgets the rating. Never replayed: a replay repeats the rating's timestamp and
/// the recommendation refresh.
fn user_rating(query: &ProviderCatalogQuery) -> Request {
    const ROUTE: &str = "/api/v2/ratings/{}";
    match query.rating_value {
        0 => mutation(HttpMethod::Delete, ROUTE, &query.item_id),
        stars @ 1..=5 => {
            let mut request = mutation(HttpMethod::Put, ROUTE, &query.item_id)?;
            request.body = compact(&json!({ "rating": stars })).into_bytes();
            Ok(as_json(request))
        }
        _ => refuse("Silo ratings are 1 to 5 stars"),
    }
}

/// Never replayed: a second request would start a second shuffle.
fn create_shuffle(query: &ProviderCatalogQuery) -> Request {
    let scope_id = query.parent_id.trim();
    let kind = match query.shuffle_scope {
        Some(ShuffleScopeKind::Library) => "library",
        Some(ShuffleScopeKind::Series) => "series",
        Some(ShuffleScopeKind::Season) => "season",
        Some(ShuffleScopeKind::Collection(CollectionKind::Library)) => "library_collection",
        Some(ShuffleScopeKind::Collection(CollectionKind::User)) => "user_collection",
        // Jellyfin's box sets have no Silo counterpart.
        Some(ShuffleScopeKind::Collection(CollectionKind::BoxSet)) | None => "",
    };
    if kind.is_empty() || scope_id.is_empty() {
        return refuse("A Silo shuffle needs a library, series, season, or collection");
    }
    Ok(post(
        "/api/v2/shuffles",
        &json!({ "scope": { "kind": kind, "id": scope_id } }),
    ))
}

/// Moves a shuffle on. It is anchored on a card and changes nothing once the shuffle has moved past
/// that card, so it may be replayed.
fn move_shuffle(query: &ProviderCatalogQuery, action: &str, anchor: &str) -> Request {
    let content_id = query.shuffle_content_id.trim();
    if content_id.is_empty() {
        return refuse("Moving a Silo shuffle needs its anchor card");
    }
    let mut request = mutation(
        HttpMethod::Post,
        &format!("/api/v2/shuffles/{{}}/{action}"),
        &query.shuffle_id,
    )?;
    request.body = compact(&json!({ anchor: content_id })).into_bytes();
    Ok(idempotent(request))
}

/// Never replayed: favorites converge, but the server may lose the taste refresh it queues after a
/// crash. The server refuses a blank pick, so blank and repeated ones go first.
fn submit_taste_seed(query: &ProviderCatalogQuery) -> Request {
    let mut picks: Vec<&str> = Vec::new();
    for pick in query.item_ids.iter().map(|pick| pick.trim()) {
        if !pick.is_empty() && !picks.contains(&pick) {
            picks.push(pick);
        }
    }
    if picks.is_empty() || picks.len() > TASTE_SEED_PICKS_MAX {
        return refuse("A Silo taste seed takes 1 to 200 picks");
    }
    Ok(as_json(post(
        "/api/v2/recommendations/taste-seed",
        &json!({ "item_ids": picks }),
    )))
}
