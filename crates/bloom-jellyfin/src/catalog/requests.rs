use bloom_models::collection::CollectionKind;
use bloom_models::http::HttpMethod;
use bloom_models::jiff::civil::Date;
use bloom_models::library::{LibrarySort, SortOrder};
use bloom_models::provider::{
    ProviderCatalogOperation as Operation, ProviderCatalogQuery, ProviderCatalogRequest,
    ProviderCatalogRetrySafety, ProviderCatalogTriState as TriState, ProviderCollectionScope,
    ResolutionFilter, SeriesStatusFilter, UnsupportedOperation,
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

pub(super) fn create(operation: Operation, query: &ProviderCatalogQuery) -> Built {
    use Operation as O;
    let q = Checked(query);
    match operation {
        O::Views => Ok(get(q.for_user("views")?.on("/UserViews"))),
        O::Items => items(q),
        O::FilterOptions => filter_options(q),
        O::NextUp => next_up(q),
        O::ResumeItems => resume_items(q),
        O::LatestMedia => latest_media(q),
        O::HomeBackdrops => home_backdrops(q),
        O::ScreensaverItems => screensaver_items(q),
        O::Item => {
            let fields = if q.fields.is_empty() {
                DETAIL_FIELDS.to_owned()
            } else {
                q.fields.join(",")
            };
            Ok(with_validators(
                get(single_item(q, "item", &fields)?.on("/Items")),
                &q,
            ))
        }
        O::Chapters => {
            let query = single_item(q, "chapters", "Chapters")?;
            Ok(get(query
                .with("EnableImages", "true")
                .with("EnableImageTypes", "Chapter")
                .with("ImageTypeLimit", "100")
                .on("/Items")))
        }
        O::Versions => Ok(get(single_item(q, "versions", "MediaSources")?.on("/Items"))),
        O::HeroOverviews => hero_overview(q),
        O::ResolveLibrary => Ok(get(q
            .for_title("library resolution")?
            .on(&q.item_path("/Ancestors")))),
        O::SimilarItems => {
            let query = q
                .for_title("similar items")?
                .number("Limit", q.limit.max(1));
            Ok(get(query
                .with("Fields", "PrimaryImageAspectRatio,Overview,ChildCount")
                .on(&q.item_path("/Similar"))))
        }
        O::NextUnplayedEpisode => next_unplayed_episode(q),
        O::SetWatched => set_state(q, "UserPlayedItems"),
        O::SetFavorite => set_state(q, "UserFavoriteItems"),
        O::SetUserRating => set_rating(q),
        O::ClearResumePosition => clear_resume_position(q),
        O::Search => search(q),
        O::RandomItems => {
            let query = q
                .for_user("random items")?
                .with("IncludeItemTypes", "Movie,Series")
                .with("Recursive", "true");
            Ok(get(query
                .with("SortBy", "Random")
                .number("Limit", or(q.limit, 50))
                .with("Fields", "Overview")
                .on("/Items")))
        }
        O::HeroItems => hero_items(q),
        O::ThemeSongs => {
            q.require_item("theme songs")?;
            Ok(get(q.item_path("/ThemeSongs")))
        }
        O::SpecialFeatures => item_read(q, "extras", "/SpecialFeatures"),
        O::LocalTrailers => item_read(q, "extras", "/LocalTrailers"),
        O::UpcomingAirings => upcoming_airings(q),
        // By ID: names are not unique, so the name-keyed `/Persons/{name}` could answer someone else.
        O::Person => item_read(q, "person", ""),
        O::PersonItems => person_items(q),
        O::PersonSearch => person_search(q),
        O::LibraryLetters => letters(q, false),
        O::LibraryLetterCount => letters(q, true),
        O::MovieRecommendations => movie_recommendations(q),
        O::LibraryMembership => library_membership(q),
        O::ServerInfo => Ok(get("/System/Info/Public".into())),
        O::WatchHistory => watch_history(q),
        O::ShuffleItems => shuffle_items(q),
        O::LibraryCollections => library_collections(q),
        O::CollectionItems => collection_items(q),
        O::ItemCollections => {
            q.require_user("item collections")?;
            q.require_item("item collections")?;
            let query = Query::default()
                .with("userId", pct(&q.user_id))
                .with("fields", COLLECTION_FIELDS);
            Ok(get(query
                .number("limit", or(q.limit, 20))
                .on(&q.item_path("/Collections"))))
        }

        O::ThemeSongsCapability | O::ThemeSongPlayback => {
            unsupported("Jellyfin theme songs do not use grants")
        }
        O::PosterBadgeSettings | O::PosterBadgeDefaults => {
            unsupported("Jellyfin has no server-side poster badge preferences")
        }
        O::HomeSections | O::HomeCapabilities => {
            unsupported("Jellyfin has no profile-curated Home rows")
        }
        O::Watchlist | O::SetWatchlist => {
            unsupported("Jellyfin has no watchlist distinct from favorites")
        }
        O::NotInterestedCapability | O::SetNotInterested => {
            unsupported("Jellyfin has no Not interested state")
        }
        O::MediaRequestStatus
        | O::MediaRequestSearch
        | O::MediaRequestDetail
        | O::CreateMediaRequest
        | O::MediaRequestDiscover
        | O::MediaRequestDiscoverSection
        | O::MediaRequestList
        | O::CancelMediaRequest
        | O::SetMediaRequestFollow
        | O::SetWatchlistTitle
        | O::MediaRequestBrowseCategories
        | O::MediaRequestBrowse => unsupported("Jellyfin has no server-side media requests"),
        O::LibrarySections | O::LibrarySectionItems => {
            unsupported("Jellyfin has no profile-curated library rows")
        }
        O::CatalogSearchCapabilities => {
            unsupported("Jellyfin people search and letter index need no capability read")
        }
        O::SetHomeDismissal => unsupported("Jellyfin has no Home dismissals"),
        O::SubtitleAppearance | O::SetSubtitleAppearance => {
            unsupported("Jellyfin keeps no subtitle appearance Bloom can apply")
        }
        O::BecauseWatched => {
            unsupported("Jellyfin has no because-watched read; similar items stand in")
        }
        O::RemoveFromWatchHistory => {
            unsupported("Jellyfin keeps no watch history apart from played state")
        }
        O::WatchTonight => unsupported("Jellyfin has no Watch Tonight picks"),
        O::TasteSeedFavorites | O::TasteSeedItems | O::SubmitTasteSeed => {
            unsupported("Jellyfin has no taste seeding")
        }
        O::ShuffleCapability
        | O::CreateShuffle
        | O::GetShuffle
        | O::AdvanceShuffle
        | O::SkipShuffleItem
        | O::DeleteShuffle => unsupported("Jellyfin has no server shuffles"),
        O::ImageCapabilities => {
            unsupported("Jellyfin item details list every image without a capability read")
        }
    }
}

/// The caller's query, with the checks that requests share.
#[derive(Clone, Copy)]
struct Checked<'a>(&'a ProviderCatalogQuery);

impl std::ops::Deref for Checked<'_> {
    type Target = ProviderCatalogQuery;

    fn deref(&self) -> &ProviderCatalogQuery {
        self.0
    }
}

impl Checked<'_> {
    fn require_user(&self, operation: &str) -> Result<(), UnsupportedOperation> {
        require(!self.user_id.is_empty(), || {
            format!("Jellyfin {operation} requires a user ID")
        })
    }

    fn require_item(&self, operation: &str) -> Result<(), UnsupportedOperation> {
        require(!self.item_id.is_empty(), || {
            format!("Jellyfin {operation} requires an item ID")
        })
    }

    /// A query that starts with the user.
    fn for_user(&self, operation: &str) -> Result<Query, UnsupportedOperation> {
        self.require_user(operation)?;
        Ok(Query::default().with("UserId", pct(&self.user_id)))
    }

    /// [`Self::for_user`], for a request about `item_id`.
    fn for_title(&self, operation: &str) -> Result<Query, UnsupportedOperation> {
        let query = self.for_user(operation)?;
        self.require_item(operation)?;
        Ok(query)
    }

    fn item_path(&self, route: &str) -> String {
        format!("/Items/{}{route}", pct(&self.item_id))
    }

    fn start(&self) -> i32 {
        self.start_index.max(0)
    }
}

fn require(met: bool, reason: impl FnOnce() -> String) -> Result<(), UnsupportedOperation> {
    if met {
        Ok(())
    } else {
        Err(UnsupportedOperation(reason()))
    }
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

fn with_validators(
    mut request: ProviderCatalogRequest,
    query: &ProviderCatalogQuery,
) -> ProviderCatalogRequest {
    for (name, value) in [
        ("If-None-Match", &query.etag),
        ("If-Modified-Since", &query.last_modified),
    ] {
        if !value.is_empty() {
            request.extra_headers.insert(name, value);
        }
    }
    request
}

fn single_item(
    q: Checked<'_>,
    operation: &str,
    fields: &str,
) -> Result<Query, UnsupportedOperation> {
    Ok(q.for_title(operation)?
        .with("Ids", pct(&q.item_id))
        .with("Fields", fields)
        .with("EnableUserData", "true"))
}

fn native_sort(q: &ProviderCatalogQuery) -> &'static str {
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

fn native_sort_order(q: &ProviderCatalogQuery) -> Option<String> {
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

fn items(q: Checked<'_>) -> Built {
    let request = get(items_query(q)?.on("/Items"));
    Ok(if q.use_cache_validation {
        with_validators(request, &q)
    } else {
        request
    })
}

fn items_query(q: Checked<'_>) -> Result<Query, UnsupportedOperation> {
    let mut query = q.for_user("items")?;
    if !q.parent_id.is_empty() {
        query.add("ParentId", pct(&q.parent_id));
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
        TriState::Any if q.unwatched_only => query.add("IsPlayed", "false"),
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
    query.add("SortBy", native_sort(&q));
    if let Some(order) = native_sort_order(&q) {
        query.add("SortOrder", order);
    }
    Ok(query)
}

/// The sort names of the whole filtered list, or with `count_only` its length. Jellyfin has no
/// letter index, and `NameLessThan` compares only the first character of `SortName` or `Name`
/// ("The Matrix" counts under T, not M), so it cannot locate a letter in `SortName` order.
fn letters(q: Checked<'_>, count_only: bool) -> Built {
    if q.sort_by != LibrarySort::Title {
        return unsupported("The letter index counts title order only");
    }
    let titles = ProviderCatalogQuery {
        start_index: 0,
        limit: 0,
        fields: vec!["SortName".into()],
        ..q.0.clone()
    };
    let mut query = items_query(Checked(&titles))?;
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

fn filter_options(q: Checked<'_>) -> Built {
    let mut query = q.for_user("filter options")?;
    let (path, named) = match q.filter_facet.trim().to_lowercase().as_str() {
        "genres" => ("/Genres", true),
        "studios" => ("/Studios", true),
        "" | "filters" => ("/Items/Filters2", false),
        _ => {
            return unsupported(&format!(
                "Unsupported Jellyfin filter facet: {}",
                q.filter_facet
            ));
        }
    };
    if !q.parent_id.is_empty() {
        query.add("ParentId", pct(&q.parent_id));
    }
    if !q.include_item_types.is_empty() {
        query.add("IncludeItemTypes", q.include_item_types.join(","));
    }
    if named {
        query.add("Limit", "500");
    } else if q.recursive {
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

fn next_up(q: Checked<'_>) -> Built {
    // Part-watched next episodes stay in, so a failed resume read still shows them. The page leaves
    // room for them beside the episodes still to start.
    let mut query = home_cards(q.for_user("next up")?, 20).with("EnableResumable", "true");
    if q.next_up_rewatching {
        query.add("EnableRewatching", "true");
    }
    if let Some(day) = q.next_up_cutoff {
        query.add("NextUpDateCutoff", start_of(day));
    }
    Ok(get(query.on("/Shows/NextUp")))
}

fn resume_items(q: Checked<'_>) -> Built {
    // The server orders the list by last played, newest first.
    let query = home_cards(q.for_user("resume items")?, or(q.limit, 20).min(50));
    Ok(get(query
        .with("IncludeItemTypes", "Movie,Episode")
        .with("MediaTypes", "Video")
        .on("/UserItems/Resume")))
}

/// Episodes premiering from yesterday (UTC) on, soonest first. Jellyfin knows them only when its
/// libraries keep unaired episodes' metadata.
fn upcoming_airings(q: Checked<'_>) -> Built {
    let mut query = q.for_user("upcoming airings")?;
    if q.start_index > 0 {
        query = query.number("StartIndex", q.start_index);
    }
    query = query.number("Limit", or(q.limit, UPCOMING_AIRINGS_LIMIT));
    Ok(get(query
        .with("EnableImageTypes", "Primary")
        .with("EnableUserData", "false")
        .on("/Shows/Upcoming")))
}

fn latest_media(q: Checked<'_>) -> Built {
    let query = q
        .for_user("latest media")?
        .with("ParentId", pct(&q.parent_id))
        .with("Limit", "10")
        .with("Fields", "Path,Overview,ParentId")
        .with("EnableUserData", "true")
        .with("EnableImageTypes", CARD_IMAGES);
    Ok(get(query.on("/Items/Latest")))
}

fn home_backdrops(q: Checked<'_>) -> Built {
    let random = q.limit > 0;
    let query = q
        .for_user("home backdrops")?
        .with("Recursive", "true")
        .with("IncludeItemTypes", "Movie,Series,Season,Episode")
        .with("SortBy", if random { "Random" } else { "SortName" })
        .with("Fields", "ParentId")
        .with("EnableImages", "true")
        .with("EnableImageTypes", "Backdrop")
        .with("ImageTypeLimit", "1")
        .with("EnableTotalRecordCount", "false");
    let query = if random {
        query.number("Limit", q.limit.clamp(50, 20_000))
    } else {
        query.number("StartIndex", q.start()).number("Limit", 250)
    };
    Ok(get(query.on("/Items")))
}

fn screensaver_items(q: Checked<'_>) -> Built {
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
        .number("Limit", or(q.limit, 80).clamp(10, 200));
    Ok(get(query.on("/Items")))
}

fn hero_items(q: Checked<'_>) -> Built {
    let mut query = q.for_user("hero items")?;
    let parent = match (q.parent_id.as_str(), q.parent_ids.as_slice()) {
        ("", []) => "",
        ("", [only]) => only,
        ("", _) => return unsupported("Jellyfin hero items require one request per parent ID"),
        (parent, _) => parent,
    };
    query = query
        .with("IncludeItemTypes", "Movie,Series")
        .with("Recursive", "true")
        .with("SortBy", "Random")
        .number("Limit", q.limit.clamp(1, 25))
        .with("Fields", "Overview,ParentId,Genres,Studios,Tags")
        .with("EnableUserData", "true")
        .with("EnableImageTypes", CARD_IMAGES)
        .with("ImageTypeLimit", "1");
    if !parent.is_empty() {
        query.add("ParentId", pct(parent));
    }
    if q.unwatched_only {
        query.add("IsPlayed", "false");
    }
    Ok(get(query.on("/Items")))
}

fn hero_overview(q: Checked<'_>) -> Built {
    q.require_user("hero overview")?;
    let series = match (q.series_id.as_str(), q.series_ids.as_slice()) {
        ("", []) => "",
        ("", [only]) => only,
        ("", _) => return unsupported("Jellyfin hero overviews require one request per series ID"),
        (series, _) => series,
    };
    require(!series.is_empty(), || {
        "Jellyfin hero overview requires a series ID".into()
    })?;
    let item = ProviderCatalogQuery {
        item_id: series.into(),
        ..q.0.clone()
    };
    Ok(get(single_item(
        Checked(&item),
        "hero overview",
        "Overview",
    )?
    .on("/Items")))
}

fn next_unplayed_episode(q: Checked<'_>) -> Built {
    let query = q.for_user("next unplayed episode")?;
    let series = if q.series_id.is_empty() {
        &q.parent_id
    } else {
        &q.series_id
    };
    require(!series.is_empty(), || {
        "Jellyfin next unplayed episode requires a series ID".into()
    })?;
    let query = query
        .with("ParentId", pct(series))
        .with("Recursive", "true")
        .with("IncludeItemTypes", "Episode")
        .with("Fields", "SortName,Overview,ParentId,SpecialEpisodeNumbers")
        .with("SortBy", "ParentIndexNumber,IndexNumber,SortName")
        .with("EnableUserData", "true")
        .with("EnableImageTypes", "Primary,Thumb");
    Ok(get(query.on("/Items")))
}

fn set_state(q: Checked<'_>, collection: &str) -> Built {
    let endpoint = q
        .for_title("state update")?
        .on(&format!("/{collection}/{}", pct(&q.item_id)));
    if !q.state_value {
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
fn set_rating(q: Checked<'_>) -> Built {
    let query = q.for_title("rating update")?;
    let path = format!("/UserItems/{}/Rating", pct(&q.item_id));
    match q.rating_value {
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
fn clear_resume_position(q: Checked<'_>) -> Built {
    let query = q.for_title("resume position update")?;
    let request = write(
        HttpMethod::Post,
        query.on(&format!("/UserItems/{}/UserData", pct(&q.item_id))),
    );
    Ok(json(ProviderCatalogRequest {
        body: br#"{"PlaybackPositionTicks":0}"#.to_vec(),
        ..request
    }))
}

fn search(q: Checked<'_>) -> Built {
    let mut query = q
        .for_user("search")?
        .with("SearchTerm", pct(q.search_term.trim()))
        .with("IncludeItemTypes", "Movie,Series")
        .with("Recursive", "true")
        .with("Fields", "Path,Overview")
        .with("EnableUserData", "true")
        .number("Limit", or(q.limit, 50))
        .with("EnableImageTypes", "Primary,Backdrop");
    // One library at a time; the caller combines several.
    if !q.parent_id.is_empty() {
        query.add("ParentId", pct(&q.parent_id));
    }
    Ok(get(query.on("/Items")))
}

/// `/Items/{id}{route}?userId=`, whose parameter is spelled in lower case.
fn item_read(q: Checked<'_>, operation: &str, route: &str) -> Built {
    q.require_user(operation)?;
    q.require_item(operation)?;
    Ok(get(Query::default()
        .with("userId", pct(&q.user_id))
        .on(&q.item_path(route))))
}

fn person_items(q: Checked<'_>) -> Built {
    let query = q
        .for_title("person items")?
        .with("PersonIds", pct(&q.item_id))
        .with("IncludeItemTypes", "Movie,Series")
        .with("Recursive", "true")
        .with("SortBy", "PremiereDate,SortName")
        .with("SortOrder", "Descending,Ascending")
        .with("Fields", "Overview,PrimaryImageAspectRatio,ChildCount")
        .with("EnableUserData", "true")
        .with("EnableImageTypes", CARD_IMAGES)
        .number("StartIndex", q.start())
        .number("Limit", or(q.limit, 50));
    Ok(get(query.on("/Items")))
}

/// `/Persons`, not `/Search/Hints`. It has no media scope, so the types keep it to film and TV
/// credits.
fn person_search(q: Checked<'_>) -> Built {
    q.require_user("people search")?;
    let term = q.search_term.trim();
    require(!term.is_empty(), || {
        "Jellyfin people search requires a search term".into()
    })?;
    let query = Query::default()
        .with("userId", pct(&q.user_id))
        .with("searchTerm", pct(term))
        .with("personTypes", "Actor,Director,Writer,Producer,GuestStar")
        .number("limit", or(q.limit, 20))
        .with("enableImages", "true")
        .with("enableImageTypes", "Primary");
    Ok(get(query.on("/Persons")))
}

fn movie_recommendations(q: Checked<'_>) -> Built {
    let query = q.for_user("movie recommendations")?;
    require(!q.parent_id.is_empty(), || {
        "Jellyfin movie recommendations require a library ID".into()
    })?;
    let query = query
        .with("ParentId", pct(&q.parent_id))
        .number("CategoryLimit", or(q.limit, 4).min(10))
        .number("ItemLimit", or(q.recommendation_item_limit, 15).min(50))
        .with("Fields", CARD_FIELDS);
    Ok(get(query.on("/Movies/Recommendations")))
}

fn library_membership(q: Checked<'_>) -> Built {
    let query = q.for_user("library membership")?;
    require(!q.parent_id.is_empty() && !q.item_ids.is_empty(), || {
        "Jellyfin library membership requires a library ID and item IDs".into()
    })?;
    let query = query
        .with("ParentId", pct(&q.parent_id))
        .with("Ids", q.item_ids.join(","))
        .with("Recursive", "true")
        .with("Limit", q.item_ids.len().to_string())
        .with("EnableImages", "false")
        .with("EnableUserData", "false")
        .with("EnableTotalRecordCount", "false");
    Ok(get(query.on("/Items")))
}

/// One library's played movies and episodes, last played first. Jellyfin keeps no history of each
/// watch: a title shows once, at its last play.
fn watch_history(q: Checked<'_>) -> Built {
    let library = q.parent_id.trim();
    require(!library.is_empty() && q.cursor.is_empty(), || {
        "Jellyfin history reads one library by StartIndex".into()
    })?;
    let played = ProviderCatalogQuery {
        user_id: q.user_id.clone(),
        parent_id: library.into(),
        start_index: q.start(),
        limit: or(q.limit, 50).min(100),
        watched: TriState::Yes,
        include_item_types: vec!["Movie".into(), "Episode".into()],
        recursive: true,
        sort_by: LibrarySort::DatePlayed,
        sort_order: SortOrder::Descending,
        include_heavy_fields: false,
        ..Default::default()
    };
    items(Checked(&played))
}

/// A random page of a scope's movies and episodes, without missing ones. Extras are not children of
/// their item, so they never appear.
fn shuffle_items(q: Checked<'_>) -> Built {
    let query = q.for_user("shuffle items")?;
    let types = match q.shuffle_scope {
        Some(ShuffleScopeKind::Series | ShuffleScopeKind::Season) => "Episode",
        Some(ShuffleScopeKind::Library | ShuffleScopeKind::Collection(CollectionKind::BoxSet)) => {
            "Movie,Episode"
        }
        _ => "",
    };
    let parent = q.parent_id.trim();
    require(!parent.is_empty() && !types.is_empty(), || {
        "A Jellyfin shuffle needs a library, series, season, or box set".into()
    })?;
    let query = query
        .with("ParentId", pct(parent))
        .with("IncludeItemTypes", types)
        .with("Recursive", "true")
        .with("IsMissing", "false")
        .with("SortBy", "Random")
        .number("Limit", or(q.limit, 50).min(100))
        .with("Fields", CARD_FIELDS)
        .with("EnableImageTypes", CARD_IMAGES)
        .with("EnableTotalRecordCount", "true");
    Ok(get(query.on("/Items")))
}

fn library_collections(q: Checked<'_>) -> Built {
    use ProviderCollectionScope as Scope;
    let mut query = q.for_user("library collections")?;
    let library = q.parent_id.trim();
    match q.collection_scope {
        Scope::Library | Scope::LibraryScan => {
            require(!library.is_empty(), || {
                "Jellyfin library collections require a library ID".into()
            })?;
            query.add("ParentId", pct(library));
        }
        Scope::Ids => {
            require(!q.item_ids.is_empty(), || {
                "Jellyfin collections by ID require IDs".into()
            })?;
            query.add("Ids", q.item_ids.join(","));
        }
        Scope::Server => {}
    }
    // A title in a box set comes back as its box set. Only its type and ID are needed.
    if q.collection_scope == Scope::LibraryScan {
        let query = query
            .with("IncludeItemTypes", "Movie,Series")
            .with("Recursive", "true")
            .with("CollapseBoxSetItems", "true")
            .with("EnableImages", "false")
            .with("EnableUserData", "false")
            .number("StartIndex", q.start())
            .number("Limit", or(q.limit, 1000));
        return Ok(get(query.on("/Items")));
    }
    query = query
        .with("IncludeItemTypes", "BoxSet")
        .with("Recursive", "true")
        .with("SortBy", "SortName")
        .with("SortOrder", "Ascending")
        .with("Fields", COLLECTION_FIELDS)
        .with("EnableUserData", "false")
        .with("EnableImageTypes", "Primary,Backdrop,Thumb");
    query = if q.collection_scope == Scope::Ids {
        query.with("Limit", q.item_ids.len().to_string())
    } else {
        query
            .number("StartIndex", q.start())
            .number("Limit", or(q.limit, 100))
    };
    Ok(get(query.on("/Items")))
}

/// One box set's movies and series. Without a sort the box set keeps its own order; release date
/// runs oldest first, the way a franchise is watched.
fn collection_items(q: Checked<'_>) -> Built {
    let mut query = q.for_title("collection items")?;
    let sort = match q.sort_by {
        LibrarySort::LibraryOrder => None,
        LibrarySort::Title => Some("SortName"),
        LibrarySort::ReleaseDate => Some("PremiereDate,ProductionYear,SortName"),
        _ => return unsupported("Unsupported Jellyfin collection sort"),
    };
    query = query
        .with("ParentId", pct(&q.item_id))
        .with("IncludeItemTypes", "Movie,Series");
    if let Some(sort) = sort {
        query = query.with("SortBy", sort).with("SortOrder", "Ascending");
    }
    let query = query
        .with("Fields", LIST_FIELDS)
        .with("EnableUserData", "true")
        .with("EnableImageTypes", CARD_IMAGES)
        .number("StartIndex", q.start())
        .number("Limit", or(q.limit, 100));
    Ok(get(query.on("/Items")))
}
