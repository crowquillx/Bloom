use bloom_models::collection::CollectionKind;
use bloom_models::http::HttpMethod;
use bloom_models::jiff::civil::Date;
use bloom_models::library::{LibrarySort, SortOrder};
use bloom_models::provider::{
    BackdropPage, CatalogPage, FilterFacet, LibraryQuery, ProviderCatalogContext,
    ProviderCatalogOperation as Operation, ProviderCatalogRequest, ProviderCatalogRetrySafety,
    ProviderCatalogTriState as TriState, ProviderCollectionScope, ResolutionFilter,
    SeriesStatusFilter, UnsupportedOperation,
};
use bloom_models::shuffle::ShuffleScopeKind;

use crate::query::{Query, pct};

/// Upcoming episodes per page when the caller sets no limit. Jellyfin takes no end date, so callers
/// read further pages until the last premiere passes their window.
pub const UPCOMING_AIRINGS_LIMIT: i32 = 300;

const CARD_IMAGES: &str = "Primary,Backdrop,Thumb,Logo";
const CARD_FIELDS: &str = "Overview,ParentId,PrimaryImageAspectRatio";
const COLLECTION_FIELDS: &str = "Overview,ChildCount,PrimaryImageAspectRatio";
const DETAIL_FIELDS: &str = "Overview,Genres,Studios,People,ChildCount,ParentId,ProviderIds,RecursiveItemCount,MediaSources";
const LIST_FIELDS: &str = "DateCreated,ChildCount,ParentId,Overview,PrimaryImageAspectRatio,Studios,Genres,Tags,\
                           SpecialEpisodeNumbers";

type Built = Result<ProviderCatalogRequest, UnsupportedOperation>;

pub(super) fn create(operation: &Operation, context: &ProviderCatalogContext) -> Built {
    use Operation as O;
    let q = Asker(context);
    match operation {
        O::Views => Ok(get(q.for_user("views")?.on("/UserViews"))),
        O::Items(query) => items(q, query),
        O::Seasons { series_id } => items(q, &children(series_id, "Season")),
        O::Episodes { season_id } => items(q, &children(season_id, "Episode")),
        O::FilterOptions {
            library_id,
            item_types,
            recursive,
            facet,
        } => filter_options(q, library_id, item_types, *recursive, *facet),
        O::NextUp { rewatching, cutoff } => next_up(q, *rewatching, *cutoff),
        O::ResumeItems { limit } => resume_items(q, *limit),
        O::LatestMedia { library_id } => latest_media(q, library_id),
        O::HomeBackdrops(page) => home_backdrops(q, *page),
        O::ScreensaverItems { limit } => screensaver_items(q, *limit),
        O::Item { item_id, fields } => {
            let fields = if fields.is_empty() {
                DETAIL_FIELDS.to_owned()
            } else {
                fields.join(",")
            };
            Ok(with_validators(
                get(single_item(q, "item", item_id, &fields)?.on("/Items")),
                q,
            ))
        }
        O::Chapters { item_id } => {
            let query = single_item(q, "chapters", item_id, "Chapters")?;
            Ok(get(query
                .with("EnableImages", "true")
                .with("EnableImageTypes", "Chapter")
                .with("ImageTypeLimit", "100")
                .on("/Items")))
        }
        O::Versions { item_id } => Ok(get(
            single_item(q, "versions", item_id, "MediaSources")?.on("/Items")
        )),
        O::HeroOverviews { series_id } => hero_overview(q, series_id),
        O::ResolveLibrary { item_id } => Ok(get(q
            .for_title("library resolution", item_id)?
            .on(&item_path(item_id, "/Ancestors")))),
        O::SimilarItems { item_id, limit } => {
            let query = q
                .for_title("similar items", item_id)?
                .number("Limit", (*limit).max(1));
            Ok(get(query
                .with("Fields", "PrimaryImageAspectRatio,Overview,ChildCount")
                .on(&item_path(item_id, "/Similar"))))
        }
        O::NextUnplayedEpisode { series_id } => next_unplayed_episode(q, series_id),
        O::SetWatched { item_id, watched } => set_state(q, "UserPlayedItems", item_id, *watched),
        O::SetFavorite { item_id, favorite } => {
            set_state(q, "UserFavoriteItems", item_id, *favorite)
        }
        O::SetUserRating { item_id, rating } => set_rating(q, item_id, *rating),
        O::ClearResumePosition { item_id } => clear_resume_position(q, item_id),
        O::Search {
            term,
            library_id,
            limit,
        } => search(q, term, library_id, *limit),
        O::RandomItems { limit } => {
            let query = q
                .for_user("random items")?
                .with("IncludeItemTypes", "Movie,Series")
                .with("Recursive", "true");
            Ok(get(query
                .with("SortBy", "Random")
                .number("Limit", or(*limit, 50))
                .with("Fields", "Overview")
                .on("/Items")))
        }
        O::HeroItems {
            library_id,
            limit,
            unwatched_only,
        } => hero_items(q, library_id, *limit, *unwatched_only),
        O::ThemeSongs { item_id } => {
            require_item("theme songs", item_id)?;
            Ok(get(item_path(item_id, "/ThemeSongs")))
        }
        O::SpecialFeatures { item_id } => item_read(q, "extras", item_id, "/SpecialFeatures"),
        O::LocalTrailers { item_id } => item_read(q, "extras", item_id, "/LocalTrailers"),
        O::UpcomingAirings {
            start_index, limit, ..
        } => upcoming_airings(q, *start_index, *limit),
        // By ID: names are not unique, so the name-keyed `/Persons/{name}` could answer someone else.
        O::Person { person_id } => item_read(q, "person", person_id, ""),
        O::PersonItems { person_id, page } => person_items(q, person_id, page),
        O::PersonSearch { term, limit } => person_search(q, term, *limit),
        O::LibraryLetters(query) => letters(q, query, false),
        O::LibraryLetterCount(query) => letters(q, query, true),
        O::MovieRecommendations {
            library_id,
            rows,
            cards_per_row,
        } => movie_recommendations(q, library_id, *rows, *cards_per_row),
        O::LibraryMembership {
            library_id,
            item_ids,
        } => library_membership(q, library_id, item_ids),
        O::ServerInfo => Ok(get("/System/Info/Public".into())),
        O::WatchHistory { library_id, page } => watch_history(q, library_id, page),
        O::ShuffleItems {
            scope,
            scope_id,
            limit,
        } => shuffle_items(q, *scope, scope_id, *limit),
        O::LibraryCollections {
            scope,
            start_index,
            limit,
        } => library_collections(q, scope, *start_index, *limit),
        O::CollectionItems {
            collection_id,
            sort_by,
            page,
            ..
        } => collection_items(q, collection_id, *sort_by, page),
        O::ItemCollections { item_id, limit } => {
            q.require_user("item collections")?;
            require_item("item collections", item_id)?;
            let query = Query::default()
                .with("userId", pct(&q.0.user_id))
                .with("fields", COLLECTION_FIELDS);
            Ok(get(query
                .number("limit", or(*limit, 20))
                .on(&item_path(item_id, "/Collections"))))
        }

        O::ThemeSongsCapability | O::ThemeSongPlayback { .. } => {
            unsupported("Jellyfin theme songs do not use grants")
        }
        O::PosterBadgeSettings | O::PosterBadgeDefaults => {
            unsupported("Jellyfin has no server-side poster badge preferences")
        }
        O::HomeSections { .. } | O::HomeCapabilities => {
            unsupported("Jellyfin has no profile-curated Home rows")
        }
        O::Watchlist { .. } | O::SetWatchlist { .. } => {
            unsupported("Jellyfin has no watchlist distinct from favorites")
        }
        O::NotInterestedCapability | O::SetNotInterested { .. } => {
            unsupported("Jellyfin has no Not interested state")
        }
        O::MediaRequestStatus
        | O::MediaRequestSearch { .. }
        | O::MediaRequestDetail(_)
        | O::CreateMediaRequest { .. }
        | O::MediaRequestDiscover
        | O::MediaRequestDiscoverSection { .. }
        | O::MediaRequestList { .. }
        | O::CancelMediaRequest { .. }
        | O::SetMediaRequestFollow { .. }
        | O::SetWatchlistTitle { .. }
        | O::MediaRequestBrowseCategories(_)
        | O::MediaRequestBrowse { .. } => unsupported("Jellyfin has no server-side media requests"),
        O::LibrarySections { .. } | O::LibrarySectionItems { .. } => {
            unsupported("Jellyfin has no profile-curated library rows")
        }
        O::CatalogSearchCapabilities => {
            unsupported("Jellyfin people search and letter index need no capability read")
        }
        O::SetHomeDismissal { .. } => unsupported("Jellyfin has no Home dismissals"),
        O::SubtitleAppearance | O::SetSubtitleAppearance { .. } | O::ResetSubtitleAppearance => {
            unsupported("Jellyfin keeps no subtitle appearance Bloom can apply")
        }
        O::BecauseWatched { .. } => {
            unsupported("Jellyfin has no because-watched read; similar items stand in")
        }
        O::RemoveFromWatchHistory { .. } => {
            unsupported("Jellyfin keeps no watch history apart from played state")
        }
        O::WatchTonight { .. } => unsupported("Jellyfin has no Watch Tonight picks"),
        O::TasteSeedFavorites | O::TasteSeedItems { .. } | O::SubmitTasteSeed { .. } => {
            unsupported("Jellyfin has no taste seeding")
        }
        O::ShuffleCapability
        | O::CreateShuffle { .. }
        | O::GetShuffle { .. }
        | O::AdvanceShuffle { .. }
        | O::SkipShuffleItem { .. }
        | O::DeleteShuffle { .. } => unsupported("Jellyfin has no server shuffles"),
        O::ImageCapabilities => {
            unsupported("Jellyfin item details list every image without a capability read")
        }
    }
}

/// Who asks, with the checks that requests share.
#[derive(Clone, Copy)]
struct Asker<'a>(&'a ProviderCatalogContext);

impl Asker<'_> {
    fn require_user(&self, operation: &str) -> Result<(), UnsupportedOperation> {
        require(!self.0.user_id.is_empty(), || {
            format!("Jellyfin {operation} requires a user ID")
        })
    }

    /// A query that starts with the user.
    fn for_user(&self, operation: &str) -> Result<Query, UnsupportedOperation> {
        self.require_user(operation)?;
        Ok(Query::default().with("UserId", pct(&self.0.user_id)))
    }

    /// [`Self::for_user`], for a request about one item.
    fn for_title(&self, operation: &str, item_id: &str) -> Result<Query, UnsupportedOperation> {
        let query = self.for_user(operation)?;
        require_item(operation, item_id)?;
        Ok(query)
    }
}

fn require(met: bool, reason: impl FnOnce() -> String) -> Result<(), UnsupportedOperation> {
    if met {
        Ok(())
    } else {
        Err(UnsupportedOperation(reason()))
    }
}

fn require_item(operation: &str, item_id: &str) -> Result<(), UnsupportedOperation> {
    require(!item_id.is_empty(), || {
        format!("Jellyfin {operation} requires an item ID")
    })
}

fn item_path(item_id: &str, route: &str) -> String {
    format!("/Items/{}{route}", pct(item_id))
}

fn unsupported(reason: &str) -> Built {
    Err(UnsupportedOperation(reason.into()))
}

/// The caller's limit, or the default when it set none.
fn or(limit: i32, default: i32) -> i32 {
    if limit > 0 { limit } else { default }
}

/// A read, which may be repeated.
fn get(endpoint: String) -> ProviderCatalogRequest {
    ProviderCatalogRequest {
        retry_safety: ProviderCatalogRetrySafety::Idempotent,
        relative_endpoint: endpoint,
        ..Default::default()
    }
}

/// A write. Jellyfin declares no replay semantics, so none is ever repeated.
fn write(method: HttpMethod, endpoint: String) -> ProviderCatalogRequest {
    ProviderCatalogRequest {
        method,
        relative_endpoint: endpoint,
        ..Default::default()
    }
}

fn with_validators(mut request: ProviderCatalogRequest, q: Asker<'_>) -> ProviderCatalogRequest {
    for (name, value) in [
        ("If-None-Match", &q.0.etag),
        ("If-Modified-Since", &q.0.last_modified),
    ] {
        if !value.is_empty() {
            request.extra_headers.insert(name, value);
        }
    }
    request
}

fn single_item(
    q: Asker<'_>,
    operation: &str,
    item_id: &str,
    fields: &str,
) -> Result<Query, UnsupportedOperation> {
    Ok(q.for_title(operation, item_id)?
        .with("Ids", pct(item_id))
        .with("Fields", fields)
        .with("EnableUserData", "true"))
}

fn native_sort(q: &LibraryQuery) -> &'static str {
    match q.sort_by {
        LibrarySort::LibraryOrder => "ParentIndexNumber,IndexNumber,SortName",
        LibrarySort::Title => "SortName",
        LibrarySort::ReleaseDate => "PremiereDate",
        LibrarySort::DateAdded => "DateCreated",
        LibrarySort::Rating => "CommunityRating",
        LibrarySort::Year => "ProductionYear",
        LibrarySort::Random => "Random",
        // A series row's own `DatePlayed` is set only when the whole show is marked played;
        // `SeriesDatePlayed` is its newest played episode. The name orders never-played titles.
        LibrarySort::DatePlayed if q.include_item_types == ["Series"] => {
            "SeriesDatePlayed,SortName"
        }
        LibrarySort::DatePlayed => "DatePlayed,SortName",
        LibrarySort::Runtime => "Runtime",
        LibrarySort::RecentlyUpdated => "DateLastContentAdded",
    }
}

fn native_sort_order(q: &LibraryQuery) -> Option<String> {
    let order = match q.sort_order {
        SortOrder::Unspecified => return None,
        SortOrder::Ascending => "Ascending",
        SortOrder::Descending => "Descending",
    };
    // Jellyfin reuses the first order for sort keys without their own, and the names of never-played
    // titles must stay A to Z.
    let names = if q.sort_by == LibrarySort::DatePlayed {
        ",Ascending"
    } else {
        ""
    };
    Some(format!("{order}{names}"))
}

/// Adds the values sorted and without empty or repeated ones, so equal filters make equal URLs.
fn add_joined(
    query: &mut Query,
    key: &str,
    values: impl IntoIterator<Item = impl Into<String>>,
    separator: &str,
) {
    let mut values: Vec<String> = values
        .into_iter()
        .map(Into::into)
        .filter(|value| !value.is_empty())
        .collect();
    values.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    values.dedup();
    if !values.is_empty() {
        let values: Vec<String> = values.iter().map(|value| pct(value)).collect();
        query.add(key, values.join(separator));
    }
}

fn start_of(day: Date) -> String {
    format!("{day}T00:00:00Z")
}

fn items(q: Asker<'_>, titles: &LibraryQuery) -> Built {
    Ok(with_validators(
        get(items_query(q, titles)?.on("/Items")),
        q,
    ))
}

/// The seasons of a series, or the episodes of a season.
fn children(parent_id: &str, kind: &str) -> LibraryQuery {
    LibraryQuery {
        library_id: parent_id.into(),
        include_item_types: vec![kind.into()],
        include_heavy_fields: false,
        ..LibraryQuery::default()
    }
}

fn items_query(asker: Asker<'_>, q: &LibraryQuery) -> Result<Query, UnsupportedOperation> {
    let mut query = asker.for_user("items")?;
    if !q.library_id.is_empty() {
        query.add("ParentId", pct(&q.library_id));
    }
    let fields = match (q.fields.is_empty(), q.include_heavy_fields) {
        (false, _) => q.fields.join(","),
        (true, true) => format!("MediaSources,Path,{LIST_FIELDS}"),
        (true, false) => LIST_FIELDS.to_owned(),
    };
    query = query
        .with("Fields", fields)
        .with("EnableImageTypes", CARD_IMAGES);
    if q.start_index > 0 {
        query = query.number("StartIndex", q.start_index);
    }
    if q.limit > 0 {
        query = query.number("Limit", q.limit);
    }
    let term = q.search_term.trim();
    if !term.is_empty() {
        query.add("SearchTerm", pct(term));
    }
    // Names may hold commas, so the server splits these three on bars, and years on commas.
    add_joined(&mut query, "Genres", &q.genres, "|");
    add_joined(&mut query, "Tags", &q.tags, "|");
    add_joined(&mut query, "Studios", &q.studios, "|");
    if let Some(day) = q.min_premiere_date {
        query.add("MinPremiereDate", start_of(day));
    }
    if let Some(day) = q.max_premiere_date {
        query.add("MaxPremiereDate", format!("{day}T23:59:59Z"));
    }
    if let Some(day) = q.min_date_last_saved {
        query.add("MinDateLastSaved", start_of(day));
    }
    match q.watched {
        TriState::Yes => query.add("IsPlayed", "true"),
        TriState::No => query.add("IsPlayed", "false"),
        TriState::Any => {}
    }
    match q.favorite {
        TriState::Yes => query.add("IsFavorite", "true"),
        TriState::No => query.add("IsFavorite", "false"),
        TriState::Any => {}
    }
    if q.min_community_rating > 0.0 {
        query.add(
            "MinCommunityRating",
            format!("{:.1}", q.min_community_rating),
        );
    }
    add_joined(
        &mut query,
        "Years",
        q.years.iter().filter(|year| **year > 0).map(i32::to_string),
        ",",
    );
    match q.series_status {
        Some(SeriesStatusFilter::Continuing) => query.add("SeriesStatus", "Continuing"),
        Some(SeriesStatusFilter::Ended) => query.add("SeriesStatus", "Ended"),
        None => {}
    }
    // SD, HD and 4K are separate width buckets that match any asked for, so "HD and up" asks for
    // both.
    if q.resolution == Some(ResolutionFilter::Hd) {
        query.add("IsHd", "true");
    }
    if q.resolution.is_some() {
        query.add("Is4K", "true");
    }
    add_joined(&mut query, "IncludeItemTypes", &q.include_item_types, ",");
    if q.recursive {
        query.add("Recursive", "true");
    }
    query.add("SortBy", native_sort(q));
    if let Some(order) = native_sort_order(q) {
        query.add("SortOrder", order);
    }
    Ok(query)
}

/// The sort names of the whole filtered list, or with `count_only` its length. Jellyfin has no
/// letter index, and `NameLessThan` compares only the first character of `SortName` or `Name`
/// ("The Matrix" counts under T, not M), so it cannot locate a letter in `SortName` order.
fn letters(q: Asker<'_>, titles: &LibraryQuery, count_only: bool) -> Built {
    if titles.sort_by != LibrarySort::Title {
        return unsupported("The letter index counts title order only");
    }
    let titles = LibraryQuery {
        start_index: 0,
        limit: 0,
        fields: vec!["SortName".into()],
        ..titles.clone()
    };
    let mut query = items_query(q, &titles)?;
    query.remove("EnableImageTypes");
    query = query
        .with("EnableImages", "false")
        .with("EnableUserData", "false");
    if count_only {
        query.remove("Fields");
        query.add("Limit", "0");
    }
    Ok(get(query.on("/Items")))
}

fn filter_options(
    q: Asker<'_>,
    library_id: &str,
    item_types: &[String],
    recursive: bool,
    facet: FilterFacet,
) -> Built {
    let mut query = q.for_user("filter options")?;
    if !library_id.is_empty() {
        query.add("ParentId", pct(library_id));
    }
    if !item_types.is_empty() {
        query.add("IncludeItemTypes", item_types.join(","));
    }
    let path = match facet {
        FilterFacet::All => "/Items/Filters2",
        FilterFacet::Genres => "/Genres",
        FilterFacet::Studios => "/Studios",
    };
    if facet != FilterFacet::All {
        query.add("Limit", "500");
    } else if recursive {
        query.add("Recursive", "true");
    }
    Ok(get(query.on(path)))
}

/// What Home's episode and movie cards need. Next Up and the resume list ask for the same, so that
/// their cards match.
fn home_cards(query: Query, limit: i32) -> Query {
    query
        .number("Limit", limit)
        .with("Fields", "Path,Overview,ParentId")
        .with("EnableUserData", "true")
        .with("EnableImageTypes", "Primary,Thumb,Backdrop,Logo")
}

fn next_up(q: Asker<'_>, rewatching: bool, cutoff: Option<Date>) -> Built {
    // Part-watched next episodes stay in, so a failed resume read still shows them. The page leaves
    // room for them beside the episodes still to start.
    let mut query = home_cards(q.for_user("next up")?, 20).with("EnableResumable", "true");
    if rewatching {
        query.add("EnableRewatching", "true");
    }
    if let Some(day) = cutoff {
        query.add("NextUpDateCutoff", start_of(day));
    }
    Ok(get(query.on("/Shows/NextUp")))
}

fn resume_items(q: Asker<'_>, limit: i32) -> Built {
    // The server orders the list by last played, newest first.
    let query = home_cards(q.for_user("resume items")?, or(limit, 20).min(50));
    Ok(get(query
        .with("IncludeItemTypes", "Movie,Episode")
        .with("MediaTypes", "Video")
        .on("/UserItems/Resume")))
}

/// Episodes premiering from yesterday (UTC) on, soonest first. Jellyfin knows them only when its
/// libraries keep unaired episodes' metadata.
fn upcoming_airings(q: Asker<'_>, start_index: i32, limit: i32) -> Built {
    let mut query = q.for_user("upcoming airings")?;
    if start_index > 0 {
        query = query.number("StartIndex", start_index);
    }
    query = query.number("Limit", or(limit, UPCOMING_AIRINGS_LIMIT));
    Ok(get(query
        .with("EnableImageTypes", "Primary")
        .with("EnableUserData", "false")
        .on("/Shows/Upcoming")))
}

fn latest_media(q: Asker<'_>, library_id: &str) -> Built {
    let query = q
        .for_user("latest media")?
        .with("ParentId", pct(library_id))
        .with("Limit", "10")
        .with("Fields", "Path,Overview,ParentId")
        .with("EnableUserData", "true")
        .with("EnableImageTypes", CARD_IMAGES);
    Ok(get(query.on("/Items/Latest")))
}

fn home_backdrops(q: Asker<'_>, page: BackdropPage) -> Built {
    let order = match page {
        BackdropPage::Random { .. } => "Random",
        BackdropPage::From { .. } => "SortName",
    };
    let query = q
        .for_user("home backdrops")?
        .with("Recursive", "true")
        .with("IncludeItemTypes", "Movie,Series,Season,Episode")
        .with("SortBy", order)
        .with("Fields", "ParentId")
        .with("EnableImages", "true")
        .with("EnableImageTypes", "Backdrop")
        .with("ImageTypeLimit", "1")
        .with("EnableTotalRecordCount", "false");
    let query = match page {
        BackdropPage::Random { limit } => query.number("Limit", limit.clamp(50, 20_000)),
        BackdropPage::From { start_index } => query
            .number("StartIndex", start_index.max(0))
            .number("Limit", 250),
    };
    Ok(get(query.on("/Items")))
}

fn screensaver_items(q: Asker<'_>, limit: i32) -> Built {
    let query = q
        .for_user("screensaver items")?
        .with("Recursive", "true")
        .with("IncludeItemTypes", "Movie,Series")
        .with("SortBy", "Random")
        .with("Fields", "Overview,ParentId")
        .with("EnableImages", "true")
        .with("EnableImageTypes", "Backdrop,Logo")
        .with("ImageTypeLimit", "1")
        .with("EnableTotalRecordCount", "false")
        .number("Limit", or(limit, 80).clamp(10, 200));
    Ok(get(query.on("/Items")))
}

fn hero_items(q: Asker<'_>, library_id: &str, limit: i32, unwatched_only: bool) -> Built {
    let mut query = q
        .for_user("hero items")?
        .with("IncludeItemTypes", "Movie,Series")
        .with("Recursive", "true")
        .with("SortBy", "Random")
        .number("Limit", limit.clamp(1, 25))
        .with("Fields", "Overview,ParentId,Genres,Studios,Tags")
        .with("EnableUserData", "true")
        .with("EnableImageTypes", CARD_IMAGES)
        .with("ImageTypeLimit", "1");
    if !library_id.is_empty() {
        query.add("ParentId", pct(library_id));
    }
    if unwatched_only {
        query.add("IsPlayed", "false");
    }
    Ok(get(query.on("/Items")))
}

fn hero_overview(q: Asker<'_>, series_id: &str) -> Built {
    q.require_user("hero overview")?;
    require(!series_id.is_empty(), || {
        "Jellyfin hero overview requires a series ID".into()
    })?;
    let query = single_item(q, "hero overview", series_id, "Overview")?;
    Ok(get(query.on("/Items")))
}

fn next_unplayed_episode(q: Asker<'_>, series_id: &str) -> Built {
    let query = q.for_user("next unplayed episode")?;
    require(!series_id.is_empty(), || {
        "Jellyfin next unplayed episode requires a series ID".into()
    })?;
    let query = query
        .with("ParentId", pct(series_id))
        .with("Recursive", "true")
        .with("IncludeItemTypes", "Episode")
        .with("Fields", "SortName,Overview,ParentId,SpecialEpisodeNumbers")
        .with("SortBy", "ParentIndexNumber,IndexNumber,SortName")
        .with("EnableUserData", "true")
        .with("EnableImageTypes", "Primary,Thumb");
    Ok(get(query.on("/Items")))
}

fn set_state(q: Asker<'_>, collection: &str, item_id: &str, on: bool) -> Built {
    let endpoint = q
        .for_title("state update", item_id)?
        .on(&format!("/{collection}/{}", pct(item_id)));
    if !on {
        return Ok(write(HttpMethod::Delete, endpoint));
    }
    Ok(json(write(HttpMethod::Post, endpoint)))
}

fn json(mut request: ProviderCatalogRequest) -> ProviderCatalogRequest {
    request
        .extra_headers
        .insert("Content-Type", "application/json");
    request
}

/// Stores a like (1) or a dislike (-1), or forgets either (0).
fn set_rating(q: Asker<'_>, item_id: &str, rating: i32) -> Built {
    let query = q.for_title("rating update", item_id)?;
    let path = format!("/UserItems/{}/Rating", pct(item_id));
    match rating {
        0 => Ok(write(HttpMethod::Delete, query.on(&path))),
        1 => Ok(write(
            HttpMethod::Post,
            query.with("Likes", "true").on(&path),
        )),
        -1 => Ok(write(
            HttpMethod::Post,
            query.with("Likes", "false").on(&path),
        )),
        _ => unsupported("Jellyfin ratings are a like or a dislike"),
    }
}

/// The server applies only the fields the body carries, so the played state, play count and
/// favorite stay as they are.
fn clear_resume_position(q: Asker<'_>, item_id: &str) -> Built {
    let query = q.for_title("resume position update", item_id)?;
    let request = write(
        HttpMethod::Post,
        query.on(&format!("/UserItems/{}/UserData", pct(item_id))),
    );
    Ok(json(ProviderCatalogRequest {
        body: br#"{"PlaybackPositionTicks":0}"#.to_vec(),
        ..request
    }))
}

fn search(q: Asker<'_>, term: &str, library_id: &str, limit: i32) -> Built {
    let mut query = q
        .for_user("search")?
        .with("SearchTerm", pct(term.trim()))
        .with("IncludeItemTypes", "Movie,Series")
        .with("Recursive", "true")
        .with("Fields", "Path,Overview")
        .with("EnableUserData", "true")
        .number("Limit", or(limit, 50))
        .with("EnableImageTypes", "Primary,Backdrop");
    // One library at a time; the caller combines several.
    if !library_id.is_empty() {
        query.add("ParentId", pct(library_id));
    }
    Ok(get(query.on("/Items")))
}

/// `/Items/{id}{route}?userId=`, whose parameter is spelled in lower case.
fn item_read(q: Asker<'_>, operation: &str, item_id: &str, route: &str) -> Built {
    q.require_user(operation)?;
    require_item(operation, item_id)?;
    Ok(get(Query::default()
        .with("userId", pct(&q.0.user_id))
        .on(&item_path(item_id, route))))
}

fn person_items(q: Asker<'_>, person_id: &str, page: &CatalogPage) -> Built {
    let query = q
        .for_title("person items", person_id)?
        .with("PersonIds", pct(person_id))
        .with("IncludeItemTypes", "Movie,Series")
        .with("Recursive", "true")
        .with("SortBy", "PremiereDate,SortName")
        .with("SortOrder", "Descending,Ascending")
        .with("Fields", "Overview,PrimaryImageAspectRatio,ChildCount")
        .with("EnableUserData", "true")
        .with("EnableImageTypes", CARD_IMAGES)
        .number("StartIndex", page.start_index.max(0))
        .number("Limit", or(page.limit, 50));
    Ok(get(query.on("/Items")))
}

/// `/Persons`, not `/Search/Hints`. It has no media scope, so the types keep it to film and TV
/// credits.
fn person_search(q: Asker<'_>, term: &str, limit: i32) -> Built {
    q.require_user("people search")?;
    let term = term.trim();
    require(!term.is_empty(), || {
        "Jellyfin people search requires a search term".into()
    })?;
    let query = Query::default()
        .with("userId", pct(&q.0.user_id))
        .with("searchTerm", pct(term))
        .with("personTypes", "Actor,Director,Writer,Producer,GuestStar")
        .number("limit", or(limit, 20))
        .with("enableImages", "true")
        .with("enableImageTypes", "Primary");
    Ok(get(query.on("/Persons")))
}

fn movie_recommendations(q: Asker<'_>, library_id: &str, rows: i32, cards_per_row: i32) -> Built {
    let query = q.for_user("movie recommendations")?;
    require(!library_id.is_empty(), || {
        "Jellyfin movie recommendations require a library ID".into()
    })?;
    let query = query
        .with("ParentId", pct(library_id))
        .number("CategoryLimit", or(rows, 4).min(10))
        .number("ItemLimit", or(cards_per_row, 15).min(50))
        .with("Fields", CARD_FIELDS);
    Ok(get(query.on("/Movies/Recommendations")))
}

fn library_membership(q: Asker<'_>, library_id: &str, item_ids: &[String]) -> Built {
    let query = q.for_user("library membership")?;
    require(!library_id.is_empty() && !item_ids.is_empty(), || {
        "Jellyfin library membership requires a library ID and item IDs".into()
    })?;
    let query = query
        .with("ParentId", pct(library_id))
        .with("Ids", item_ids.join(","))
        .with("Recursive", "true")
        .with("Limit", item_ids.len().to_string())
        .with("EnableImages", "false")
        .with("EnableUserData", "false")
        .with("EnableTotalRecordCount", "false");
    Ok(get(query.on("/Items")))
}

/// One library's played movies and episodes, last played first. Jellyfin keeps no history of each
/// watch: a title shows once, at its last play.
fn watch_history(q: Asker<'_>, library_id: &str, page: &CatalogPage) -> Built {
    let library = library_id.trim();
    require(!library.is_empty() && page.cursor.is_empty(), || {
        "Jellyfin history reads one library by StartIndex".into()
    })?;
    let played = LibraryQuery {
        library_id: library.into(),
        start_index: page.start_index.max(0),
        limit: or(page.limit, 50).min(100),
        watched: TriState::Yes,
        include_item_types: vec!["Movie".into(), "Episode".into()],
        recursive: true,
        sort_by: LibrarySort::DatePlayed,
        sort_order: SortOrder::Descending,
        include_heavy_fields: false,
        ..Default::default()
    };
    Ok(get(items_query(q, &played)?.on("/Items")))
}

/// A random page of a scope's movies and episodes, without missing ones. Extras are not children of
/// their item, so they never appear.
fn shuffle_items(q: Asker<'_>, scope: ShuffleScopeKind, scope_id: &str, limit: i32) -> Built {
    let query = q.for_user("shuffle items")?;
    let types = match scope {
        ShuffleScopeKind::Series | ShuffleScopeKind::Season => "Episode",
        ShuffleScopeKind::Library | ShuffleScopeKind::Collection(CollectionKind::BoxSet) => {
            "Movie,Episode"
        }
        ShuffleScopeKind::Collection(_) => "",
    };
    let parent = scope_id.trim();
    require(!parent.is_empty() && !types.is_empty(), || {
        "A Jellyfin shuffle needs a library, series, season, or box set".into()
    })?;
    let query = query
        .with("ParentId", pct(parent))
        .with("IncludeItemTypes", types)
        .with("Recursive", "true")
        .with("IsMissing", "false")
        .with("SortBy", "Random")
        .number("Limit", or(limit, 50).min(100))
        .with("Fields", CARD_FIELDS)
        .with("EnableImageTypes", CARD_IMAGES)
        .with("EnableTotalRecordCount", "true");
    Ok(get(query.on("/Items")))
}

fn library_collections(
    q: Asker<'_>,
    scope: &ProviderCollectionScope,
    start_index: i32,
    limit: i32,
) -> Built {
    use ProviderCollectionScope as Scope;
    let mut query = q.for_user("library collections")?;
    match scope {
        Scope::Library(library) | Scope::LibraryScan(library) => {
            let library = library.trim();
            require(!library.is_empty(), || {
                "Jellyfin library collections require a library ID".into()
            })?;
            query.add("ParentId", pct(library));
        }
        Scope::Ids(ids) => {
            require(!ids.is_empty(), || {
                "Jellyfin collections by ID require IDs".into()
            })?;
            query.add("Ids", ids.join(","));
        }
        Scope::Server => {}
    }
    let page = |query: Query, default| {
        query
            .number("StartIndex", start_index.max(0))
            .number("Limit", or(limit, default))
    };
    // A title in a box set comes back as its box set. Only its type and ID are needed.
    if let Scope::LibraryScan(_) = scope {
        let query = query
            .with("IncludeItemTypes", "Movie,Series")
            .with("Recursive", "true")
            .with("CollapseBoxSetItems", "true")
            .with("EnableImages", "false")
            .with("EnableUserData", "false");
        return Ok(get(page(query, 1000).on("/Items")));
    }
    query = query
        .with("IncludeItemTypes", "BoxSet")
        .with("Recursive", "true")
        .with("SortBy", "SortName")
        .with("SortOrder", "Ascending")
        .with("Fields", COLLECTION_FIELDS)
        .with("EnableUserData", "false")
        .with("EnableImageTypes", "Primary,Backdrop,Thumb");
    query = match scope {
        Scope::Ids(ids) => query.with("Limit", ids.len().to_string()),
        _ => page(query, 100),
    };
    Ok(get(query.on("/Items")))
}

/// One box set's movies and series. Without a sort the box set keeps its own order; release date
/// runs oldest first, the way a franchise is watched.
fn collection_items(
    q: Asker<'_>,
    collection_id: &str,
    sort_by: LibrarySort,
    page: &CatalogPage,
) -> Built {
    let mut query = q.for_title("collection items", collection_id)?;
    let sort = match sort_by {
        LibrarySort::LibraryOrder => None,
        LibrarySort::Title => Some("SortName"),
        LibrarySort::ReleaseDate => Some("PremiereDate,ProductionYear,SortName"),
        _ => return unsupported("Unsupported Jellyfin collection sort"),
    };
    query = query
        .with("ParentId", pct(collection_id))
        .with("IncludeItemTypes", "Movie,Series");
    if let Some(sort) = sort {
        query = query.with("SortBy", sort).with("SortOrder", "Ascending");
    }
    let query = query
        .with("Fields", LIST_FIELDS)
        .with("EnableUserData", "true")
        .with("EnableImageTypes", CARD_IMAGES)
        .number("StartIndex", page.start_index.max(0))
        .number("Limit", or(page.limit, 100));
    Ok(get(query.on("/Items")))
}
