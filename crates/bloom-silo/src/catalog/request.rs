use bloom_models::collection::CollectionKind;
use bloom_models::http::HttpMethod;
use bloom_models::library::{LibrarySort, SortOrder};
use bloom_models::provider::{
    CatalogPage, FilterFacet, HomeCard, LibraryQuery, ProviderCatalogOperation as Op,
    ProviderCatalogRequest, ProviderCatalogRetrySafety, ProviderCollectionScope,
    UnsupportedOperation,
};
use bloom_models::shuffle::ShuffleScopeKind;
use jiff::ToSpan;
use jiff::civil::Date;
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
const HOME_SECTIONS: &str = "/api/v2/home/sections";
const DEVICE_SUBTITLE_APPEARANCE: &str = "/api/v2/settings/device/subtitle-appearance";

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

pub(super) fn create(operation: &Op) -> Request {
    let mut request = build(operation)?;
    if returns_artwork(operation) {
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

fn returns_artwork(operation: &Op) -> bool {
    matches!(
        operation,
        Op::Items(_)
            | Op::Seasons { .. }
            | Op::Episodes { .. }
            | Op::LatestMedia { .. }
            | Op::Item { .. }
            | Op::Chapters { .. }
            | Op::Versions { .. }
            | Op::SimilarItems { .. }
            | Op::BecauseWatched { .. }
            | Op::Search { .. }
            | Op::NextUp { .. }
            | Op::HomeSections { .. }
            | Op::Watchlist { .. }
            | Op::WatchHistory { .. }
            | Op::WatchTonight { .. }
            | Op::PersonItems { .. }
            | Op::LibrarySections { .. }
            | Op::LibrarySectionItems { .. }
            | Op::CreateShuffle { .. }
            | Op::GetShuffle { .. }
            | Op::AdvanceShuffle { .. }
            | Op::SkipShuffleItem { .. }
            | Op::CollectionItems { .. }
            | Op::TasteSeedItems { .. }
    )
}

fn build(operation: &Op) -> Request {
    match operation {
        Op::Views => Ok(get("/api/v2/user/libraries")),
        Op::Items(query) => catalog(query, true),
        Op::Seasons { series_id } => content("/api/v2/catalog/series/{}/seasons", series_id),
        Op::Episodes { season_id } => content("/api/v2/catalog/items/{}/episodes", season_id),
        Op::FilterOptions {
            library_id,
            item_types,
            facet,
            ..
        } => filter_options(library_id, item_types, *facet),
        Op::LatestMedia { library_id } => {
            let latest = LibraryQuery {
                library_id: library_id.clone(),
                sort_by: LibrarySort::DateAdded,
                sort_order: SortOrder::Descending,
                ..LibraryQuery::default()
            };
            catalog(&latest, false)
        }
        Op::Item { item_id, .. } | Op::ThemeSongs { item_id } => {
            content("/api/v2/catalog/items/{}", item_id)
        }
        Op::Chapters { item_id } | Op::Versions { item_id } => {
            content("/api/v2/catalog/items/{}/versions", item_id)
        }
        Op::ThemeSongsCapability => Ok(get("/api/v2/catalog/themes/capabilities")),
        Op::ThemeSongPlayback { owner_id, theme_id } => theme_song_playback(owner_id, theme_id),
        // Profile scoped: the request factory adds the selected profile.
        Op::PosterBadgeSettings => Ok(get(
            "/api/v2/settings/values/effective?keys=ui.card_overlays&keys=ui.card_overlays_enabled",
        )),
        Op::PosterBadgeDefaults => Ok(get("/api/v2/settings/overlay-config")),
        Op::SimilarItems { item_id, limit } => {
            let route = id("/api/v2/recommendations/similar/{}", item_id)?;
            Ok(get(Params::new().limit(*limit).on(&route)))
        }
        Op::BecauseWatched { item_id, limit } => {
            let route = id("/api/v2/recommendations/because-watched/{}", item_id)?;
            Ok(get(Params::new().limit((*limit).min(50)).on(&route)))
        }
        Op::SetWatched { item_id, watched } => {
            let method = if *watched {
                HttpMethod::Post
            } else {
                HttpMethod::Delete
            };
            mutation(method, "/api/v2/watched/{}", item_id)
        }
        Op::SetFavorite { item_id, favorite } => {
            membership("/api/v2/favorites/{}", item_id, *favorite)
        }
        // Declared natural_idempotent: both are sets, so a replay after a lost response leaves
        // the same state.
        Op::SetWatchlist {
            item_id,
            in_watchlist,
        } => membership("/api/v2/watchlist/{}", item_id, *in_watchlist).map(idempotent),
        Op::SetNotInterested {
            item_id,
            not_interested,
        } => membership("/api/v2/not-interested/{}", item_id, *not_interested).map(idempotent),
        Op::NotInterestedCapability => Ok(get("/api/v2/capabilities/not-interested")),
        Op::Search {
            term,
            library_id,
            limit,
        } => {
            if term.trim().is_empty() {
                return refuse("Silo search requires a non-empty search term");
            }
            let titles = LibraryQuery {
                library_id: library_id.clone(),
                search_term: term.clone(),
                include_item_types: vec!["Movie".into(), "Series".into()],
                limit: *limit,
                ..LibraryQuery::default()
            };
            catalog(&titles, false)
        }
        // Section IDs are profile layout data, not fixed routes, and Silo folds Next Up into
        // Continue Watching unless the profile shows it separately. Read the layout; the response
        // picks both section types.
        Op::NextUp { .. } => Ok(get(HOME_SECTIONS)),
        // The aggregate read applies the server's cross-row de-duplication and hide-watched rules.
        Op::HomeSections { card_limit } => Ok(get(Params::new()
            .positive("item_limit", card_limit.unwrap_or_default())
            .on(HOME_SECTIONS))),
        Op::HomeCapabilities => Ok(get("/api/v2/home/capabilities")),
        Op::Watchlist { cursor, limit } => Ok(get(Params::new()
            .limit(*limit)
            .text("cursor", cursor)
            .on("/api/v2/watchlist"))),
        Op::WatchHistory { library_id, page } => {
            // The list has no library filter.
            if page.start_index != 0 || !library_id.trim().is_empty() {
                return refuse("Silo's history pages by cursor for the whole profile");
            }
            Ok(get(Params::new()
                .limit(page.limit)
                .text("cursor", &page.cursor)
                .on("/api/v2/history")))
        }
        // Never replayed: the server picks the cutoff when the request runs, so a replay could
        // hide a watch recorded in between. A series or season takes its episodes with it.
        Op::RemoveFromWatchHistory { item_id } => {
            let content_id = item_id.trim();
            if content_id.is_empty() {
                return refuse("Removing from Silo history needs a content_id");
            }
            Ok(post(
                "/api/v2/history/remove",
                &json!({ "targets": [{ "content_id": content_id }] }),
            ))
        }
        // Discover mode: taste picks only. Continue mode would repeat Continue Watching.
        Op::WatchTonight { limit } => {
            let limit = if *limit > 0 { (*limit).min(20) } else { 20 };
            Ok(get(Params::new()
                .text("mode", "discover")
                .limit(limit)
                .on("/api/v2/recommendations/watch-tonight/cards")))
        }
        Op::UpcomingAirings {
            start,
            time_zone_id,
            filter,
            ..
        } => upcoming_airings(*start, time_zone_id, filter),
        Op::MediaRequestStatus
        | Op::MediaRequestSearch { .. }
        | Op::MediaRequestDetail(_)
        | Op::CreateMediaRequest { .. }
        | Op::MediaRequestDiscover
        | Op::MediaRequestDiscoverSection { .. }
        | Op::MediaRequestList { .. }
        | Op::CancelMediaRequest { .. }
        | Op::SetMediaRequestFollow { .. }
        | Op::SetWatchlistTitle { .. }
        | Op::MediaRequestBrowseCategories(_)
        | Op::MediaRequestBrowse { .. } => media_requests::create_request(operation),
        Op::Person { person_id } => content("/api/v2/catalog/people/{}", person_id),
        Op::PersonItems { person_id, page } => {
            let person_id = person_id.trim();
            if person_id.is_empty() {
                return refuse("Silo person items require a person ID");
            }
            Ok(get(Params::new()
                .text("source", "person")
                .text("person_id", person_id)
                .text("type", "video")
                .text("sort", "-year")
                .text("cursor", &page.cursor)
                .limit(page.limit)
                .on("/api/v2/catalog")))
        }
        // Only credits the viewer can see. Servers without the `people_media_scope` capability
        // reject the parameter, so callers read that flag first.
        Op::PersonSearch { term, limit } => {
            let term = truncated(term.trim(), PERSON_SEARCH_MAX);
            if term.is_empty() {
                return refuse("Silo people search requires a search term");
            }
            Ok(get(Params::new()
                .text("q", term)
                .limit(*limit)
                .text("media_scope", "video")
                .on("/api/v2/catalog/people")))
        }
        Op::LibrarySections {
            library_id,
            card_limit,
        } => {
            let route = id("/api/v2/library/{}/sections", library_id)?;
            let limit = card_limit.unwrap_or_default().min(MAX_LIMIT);
            Ok(get(Params::new().positive("item_limit", limit).on(&route)))
        }
        Op::LibrarySectionItems {
            library_id,
            section_id,
        } => {
            let (library_id, section_id) = (library_id.trim(), section_id.trim());
            if library_id.is_empty() || section_id.is_empty() {
                return refuse("Silo section items need a library and a section");
            }
            Ok(get(format!(
                "/api/v2/library/{}/sections/{}/items",
                percent_encoded(library_id),
                percent_encoded(section_id)
            )))
        }
        Op::CatalogSearchCapabilities => Ok(get("/api/v2/catalog/search/capabilities")),
        Op::LibraryLetters(query) => letters(query),
        Op::SetHomeDismissal {
            item_id,
            card,
            dismissed,
        } => home_dismissal(item_id, card, *dismissed),
        // Profile scoped; X-Silo-Device-Id picks this device's override.
        Op::SubtitleAppearance => Ok(get("/api/v2/settings/subtitle-appearance/effective")),
        // The override is one value per device, so both writes may be replayed.
        Op::SetSubtitleAppearance {
            appearance,
            document,
        } => Ok(ProviderCatalogRequest {
            method: HttpMethod::Put,
            body: subtitle_appearance::request_body(appearance, document),
            ..get(DEVICE_SUBTITLE_APPEARANCE)
        }),
        Op::ResetSubtitleAppearance => Ok(ProviderCatalogRequest {
            method: HttpMethod::Delete,
            ..get(DEVICE_SUBTITLE_APPEARANCE)
        }),
        Op::SetUserRating { item_id, rating } => user_rating(item_id, *rating),
        Op::ShuffleCapability => Ok(get("/api/v2/shuffles/capabilities")),
        Op::CreateShuffle { scope, scope_id } => create_shuffle(*scope, scope_id),
        Op::GetShuffle { shuffle_id } => content("/api/v2/shuffles/{}", shuffle_id),
        Op::AdvanceShuffle {
            shuffle_id,
            finished_id,
        } => move_shuffle(shuffle_id, "advance", "from_content_id", finished_id),
        Op::SkipShuffleItem {
            shuffle_id,
            next_id,
        } => move_shuffle(shuffle_id, "skip", "next_content_id", next_id),
        // Stopping a shuffle that is already gone succeeds.
        Op::DeleteShuffle { shuffle_id } => {
            mutation(HttpMethod::Delete, "/api/v2/shuffles/{}", shuffle_id).map(idempotent)
        }
        // The library's Collections tab, answered whole.
        Op::LibraryCollections { scope, .. } => match scope {
            ProviderCollectionScope::Library(library_id) => {
                content("/api/v2/library/{}/collections", library_id)
            }
            _ => refuse("Silo lists collections only by library"),
        },
        Op::CollectionItems {
            collection_id,
            kind,
            sort_by,
            page,
        } => collection_items(collection_id, *kind, *sort_by, page),
        // Marks `contains` on the profile's own manual collections; curated ones have no reverse
        // lookup.
        Op::ItemCollections { item_id, .. } => {
            let item_id = item_id.trim();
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
        Op::TasteSeedItems { cursor, limit } => Ok(get(Params::new()
            .limit((*limit).min(TASTE_SEED_PAGE_MAX))
            .text("cursor", cursor)
            .on("/api/v2/recommendations/taste-seed/items"))),
        Op::SubmitTasteSeed { item_ids } => submit_taste_seed(item_ids),

        Op::HomeBackdrops(_)
        | Op::ScreensaverItems { .. }
        | Op::RandomItems { .. }
        | Op::HeroItems { .. }
        | Op::HeroOverviews { .. } => {
            refuse("Silo has no native endpoint with the requested selection semantics")
        }
        Op::NextUnplayedEpisode { .. } => {
            refuse("Silo v2 has no series-scoped next-unplayed-episode endpoint")
        }
        Op::ResumeItems { .. } => {
            refuse("Silo folds in-progress items into its Continue Watching section")
        }
        Op::MovieRecommendations { .. } => {
            refuse("Silo curates its recommendation rows in the Home layout")
        }
        Op::LibraryMembership { .. } => refuse("Silo Home rows need no library membership read"),
        Op::ServerInfo => refuse("Silo reports its identity through /api/v2/system/info"),
        Op::ResolveLibrary { .. } => {
            refuse("Silo catalog resources do not expose an ancestor-to-library resolution route")
        }
        Op::SpecialFeatures { .. } | Op::LocalTrailers { .. } => {
            refuse("Silo returns local extras in the catalog item detail")
        }
        Op::LibraryLetterCount(_) => refuse("Silo answers the letter index itself"),
        Op::ClearResumePosition { .. } => {
            refuse("Silo hides Continue Watching cards with Home dismissals")
        }
        Op::ShuffleItems { .. } => refuse("Silo keeps shuffles on the server"),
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
fn membership(route: &str, item_id: &str, member: bool) -> Request {
    let method = if member {
        HttpMethod::Put
    } else {
        HttpMethod::Delete
    };
    mutation(method, route, item_id)
}

/// A recursive library query for movies or series is the flat list of titles that Silo's library
/// catalog already is; any other recursion has no Silo counterpart.
fn check_recursion(query: &LibraryQuery) -> Result<(), UnsupportedOperation> {
    let flat = !query.library_id.trim().is_empty()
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

/// The library catalog. Filters go in a query body where the caller's operation allows a POST.
fn catalog(query: &LibraryQuery, allow_post: bool) -> Request {
    rules::validate(query)?;
    check_recursion(query)?;
    let library_id = query.library_id.trim();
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
fn letters(query: &LibraryQuery) -> Request {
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
    let library_id = query.library_id.trim();
    if !library_id.is_empty() {
        body["library_id"] = library_id.into();
    }
    if query.sort_order == SortOrder::Descending {
        body["order"] = "desc".into();
    }
    Ok(idempotent(as_json(post("/api/v2/catalog/letters", &body))))
}

/// One type narrows the list; several do not.
fn filter_options(library_id: &str, item_types: &[String], facet: FilterFacet) -> Request {
    rules::check_types(item_types)?;
    let kind = match item_types {
        [only] => item_type(only).unwrap_or_default(),
        _ => "",
    };
    let parameters = Params::new()
        .text("source", "query")
        .text("library_id", library_id.trim())
        .text("type", kind)
        .text("skip_technical", "false");
    let facet = match facet {
        FilterFacet::All => return Ok(get(parameters.on("/api/v2/catalog/filters"))),
        FilterFacet::Genres => "genre",
        FilterFacet::Studios => "studio",
    };
    Ok(get(parameters
        .text("facet", facet)
        .on("/api/v2/catalog/filters/search")))
}

/// One collection's titles. Without a sort the collection keeps its own order; release date runs
/// oldest first.
fn collection_items(
    collection_id: &str,
    kind: CollectionKind,
    sort_by: LibrarySort,
    page: &CatalogPage,
) -> Request {
    let collection_id = collection_id.trim();
    if collection_id.is_empty() {
        return refuse("Silo collection items require a collection ID");
    }
    let source = match kind {
        CollectionKind::Library => "library_collection",
        CollectionKind::User => "user_collection",
        CollectionKind::BoxSet => {
            return refuse("Silo collection items need a library or user collection");
        }
    };
    let sort = match sort_by {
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
        .text("cursor", &page.cursor)
        .limit(page.limit)
        .on("/api/v2/catalog")))
}

fn upcoming_airings(start: Date, time_zone_id: &str, filter: &str) -> Request {
    let end = start.saturating_add(AIRING_WINDOW_DAYS.days());
    let filter = filter.trim();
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
    let zone = time_zone_id.trim();
    if !zone.is_empty() {
        endpoint += &format!("&timezone={}", percent_encoded(zone));
    }
    Ok(get(endpoint))
}

fn theme_song_playback(owner_id: &str, theme_id: &str) -> Request {
    if theme_id.is_empty() {
        return refuse("A theme ID is required");
    }
    let item = id("/api/v2/catalog/items/{}", owner_id)?;
    let theme = percent_encoded(theme_id.trim());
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
fn home_dismissal(item_id: &str, card: &HomeCard, dismissed: bool) -> Request {
    let route = format!("/api/v2/home/dismissals/{}/{{}}", card.surface());
    let mut request = membership(&route, item_id, dismissed)?;
    if dismissed {
        let (key, anchor, missing) = match card {
            HomeCard::ContinueWatching {
                progress_updated_at,
            } => (
                "progress_updated_at",
                progress_updated_at.trim(),
                "Hiding a Continue Watching card needs its progress_updated_at",
            ),
            HomeCard::NextUp { series_id } => (
                "series_id",
                series_id.trim(),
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
fn user_rating(item_id: &str, rating: i32) -> Request {
    const ROUTE: &str = "/api/v2/ratings/{}";
    match rating {
        0 => mutation(HttpMethod::Delete, ROUTE, item_id),
        stars @ 1..=5 => {
            let mut request = mutation(HttpMethod::Put, ROUTE, item_id)?;
            request.body = compact(&json!({ "rating": stars })).into_bytes();
            Ok(as_json(request))
        }
        _ => refuse("Silo ratings are 1 to 5 stars"),
    }
}

/// Never replayed: a second request would start a second shuffle.
fn create_shuffle(scope: ShuffleScopeKind, scope_id: &str) -> Request {
    let scope_id = scope_id.trim();
    let kind = match scope {
        ShuffleScopeKind::Library => "library",
        ShuffleScopeKind::Series => "series",
        ShuffleScopeKind::Season => "season",
        ShuffleScopeKind::Collection(CollectionKind::Library) => "library_collection",
        ShuffleScopeKind::Collection(CollectionKind::User) => "user_collection",
        // Jellyfin's box sets have no Silo counterpart.
        ShuffleScopeKind::Collection(CollectionKind::BoxSet) => "",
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
fn move_shuffle(shuffle_id: &str, action: &str, anchor: &str, content_id: &str) -> Request {
    let content_id = content_id.trim();
    if content_id.is_empty() {
        return refuse("Moving a Silo shuffle needs its anchor card");
    }
    let mut request = mutation(
        HttpMethod::Post,
        &format!("/api/v2/shuffles/{{}}/{action}"),
        shuffle_id,
    )?;
    request.body = compact(&json!({ anchor: content_id })).into_bytes();
    Ok(idempotent(request))
}

/// Never replayed: favorites converge, but the server may lose the taste refresh it queues after a
/// crash. The server refuses a blank pick, so blank and repeated ones go first.
fn submit_taste_seed(item_ids: &[String]) -> Request {
    let mut picks: Vec<&str> = Vec::new();
    for pick in item_ids.iter().map(|pick| pick.trim()) {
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
