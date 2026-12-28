//! Media requests and Discover. Silo's "series" is Bloom's request type `tv`, the name Seerr uses.

use std::collections::{HashMap, HashSet};

use bloom_models::http::HttpMethod;
use bloom_models::provider::{
    CatalogMetadata, CatalogParseError, ProviderCatalogOperation as Op, ProviderCatalogQuery,
    ProviderCatalogRequest, ProviderCatalogResponse, ProviderCatalogRetrySafety,
    UnsupportedOperation,
};
use bloom_models::requests::{
    BrowseCategory, BrowseKind, DiscoverRow, DiscoveryItem, LayoutRow, RequestBackend,
    RequestDetail, RequestFeatures, RequestItem, RequestMediaType, RequestSeason, RequestStatus,
};
use serde_json::{Map, Value, json};

use crate::catalog::{Params, answers, get, idempotent, invalid, mutation, post};
use crate::encoding::percent_encoded;
use crate::json::{Wire, int32, int64, parse_object};

type Request = Result<ProviderCatalogRequest, UnsupportedOperation>;

/// Titles in one page of a Silo row.
const ROW_PAGE_SIZE: i32 = 20;
/// The most requests one page lists.
const REQUEST_PAGE_MAX: i32 = 50;
const MAX_SEASONS: usize = 200;

fn refuse(reason: &str) -> Request {
    Err(UnsupportedOperation(reason.into()))
}

fn wire_media_type(media_type: RequestMediaType) -> &'static str {
    match media_type {
        RequestMediaType::Movie => "movie",
        RequestMediaType::Tv => "series",
    }
}

fn media_type(wire: &str) -> Option<RequestMediaType> {
    match wire {
        "movie" => Some(RequestMediaType::Movie),
        "series" => Some(RequestMediaType::Tv),
        _ => None,
    }
}

fn browse_list(kind: BrowseKind) -> &'static str {
    match kind {
        BrowseKind::Genre => "genres",
        BrowseKind::Studio => "studios",
        BrowseKind::Network => "networks",
    }
}

fn is_built_in_row(key: &str) -> bool {
    matches!(
        key,
        "trending_movies"
            | "trending_series"
            | "popular_movies"
            | "popular_series"
            | "upcoming_movies"
            | "on_air_series"
    )
}

/// Whether a key names a row that pages. Brand rows have no pages of their own.
fn is_row(key: &str) -> bool {
    (1..=40).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !matches!(key, "genres" | "studios" | "networks")
}

/// Request routes are profile scoped: the request factory adds the profile, whose permissions and
/// limits apply.
pub(crate) fn create_request(operation: Op, query: &ProviderCatalogQuery) -> Request {
    let title = query
        .request_media_type
        .filter(|_| query.tmdb_id > 0)
        .map(|kind| format!("{}/{}", wire_media_type(kind), query.tmdb_id));
    let page = |parameters: Params| {
        parameters.positive("page", if query.page > 1 { query.page } else { 0 })
    };
    match operation {
        Op::MediaRequestStatus => Ok(get("/api/v2/requests/status")),
        Op::MediaRequestSearch => {
            let term = query.search_term.trim();
            if term.is_empty() {
                return refuse("Silo request search requires a non-empty search term");
            }
            Ok(get(
                page(Params::new().text("q", term)).on("/api/v2/requests/search")
            ))
        }
        Op::MediaRequestDetail => match title {
            Some(title) => Ok(get(format!("/api/v2/requests/detail/{title}"))),
            None => refuse("Silo request details need a movie or series TMDB id"),
        },
        // Never replayed: after a lost response it could file a second request.
        Op::CreateMediaRequest => match create_body(query) {
            Some(body) => Ok(post("/api/v2/requests", &body)),
            None => refuse("A Silo request needs a movie or series with a TMDB id and a title"),
        },
        Op::MediaRequestDiscover => Ok(get("/api/v2/requests/discover")),
        // Built-in rows have their own route; a row an administrator added pages elsewhere.
        Op::MediaRequestDiscoverSection => {
            let key = &query.section_key;
            let route = if is_built_in_row(key) {
                format!("/api/v2/requests/discover/{key}")
            } else if is_row(key) {
                format!("/api/v2/requests/discover/rows/{key}")
            } else {
                return refuse("Unknown Silo discovery row");
            };
            Ok(get(page(Params::new()).on(&route)))
        }
        Op::MediaRequestList => {
            let limit = if query.limit > 0 {
                query.limit.min(REQUEST_PAGE_MAX)
            } else {
                REQUEST_PAGE_MAX
            };
            Ok(get(Params::new()
                .positive("limit", limit)
                .text("cursor", &query.cursor)
                .on("/api/v2/requests/mine")))
        }
        // The reason is optional.
        Op::CancelMediaRequest => {
            let mut request = mutation(
                HttpMethod::Post,
                "/api/v2/requests/{}/cancel",
                &query.item_id,
            )?;
            request.body = b"{}".to_vec();
            Ok(request)
        }
        Op::SetMediaRequestFollow | Op::SetWatchlistTitle => {
            let Some(title) = title else {
                return refuse("Silo needs a movie or series TMDB id for this title");
            };
            let follow = operation == Op::SetMediaRequestFollow;
            let route = if follow {
                "/api/v2/requests/follows"
            } else {
                "/api/v2/watchlist/titles"
            };
            let request = ProviderCatalogRequest {
                method: if query.state_value {
                    HttpMethod::Put
                } else {
                    HttpMethod::Delete
                },
                relative_endpoint: format!("{route}/{title}"),
                retry_safety: ProviderCatalogRetrySafety::Never,
                ..ProviderCatalogRequest::default()
            };
            // A watchlist title may request the title too, so it is never replayed.
            Ok(if follow { idempotent(request) } else { request })
        }
        Op::MediaRequestBrowseCategories => match query.browse_kind {
            Some(kind) => Ok(get(format!(
                "/api/v2/requests/discover/{}",
                browse_list(kind)
            ))),
            None => refuse("Silo browses genres, studios, and networks only"),
        },
        Op::MediaRequestBrowse => {
            let id = query.browse_id.trim();
            let Some(kind) = query.browse_kind.filter(|_| !id.is_empty()) else {
                return refuse("Silo browsing needs a genre, studio, or network");
            };
            let mut parameters = Params::new();
            // Genres browse movies or series; studios are movies and networks are series.
            if kind == BrowseKind::Genre {
                let Some(media_type) = query.request_media_type else {
                    return refuse("Silo genre browsing needs a media type");
                };
                parameters = parameters.text("media_type", wire_media_type(media_type));
            }
            Ok(get(page(
                parameters.text("sort", query.browse_sort.as_str()),
            )
            .on(&format!(
                "/api/v2/requests/discover/browse/{kind}/{}",
                percent_encoded(id)
            ))))
        }
        _ => refuse("Not a Silo request operation"),
    }
}

fn create_body(query: &ProviderCatalogQuery) -> Option<Value> {
    let kind = query.request_media_type?;
    let media = query.request_media.as_ref()?;
    let title = media.name.trim();
    if query.tmdb_id <= 0 || title.is_empty() {
        return None;
    }
    let mut body = json!({
        "media_type": wire_media_type(kind),
        "tmdb_id": query.tmdb_id,
        "title": title,
    });
    if media.production_year > 0 {
        body["year"] = media.production_year.into();
    }
    for (key, value) in [
        ("overview", &media.overview),
        ("poster_path", &media.poster_path),
        ("backdrop_path", &media.backdrop_path),
    ] {
        if !value.is_empty() {
            body[key] = value.as_str().into();
        }
    }
    if kind == RequestMediaType::Tv {
        // Silo refuses season 0 and caps the list.
        let mut seen = HashSet::new();
        let seasons: Vec<i32> = query
            .request_seasons
            .iter()
            .copied()
            .filter(|season| *season >= 1 && seen.insert(*season))
            .take(MAX_SEASONS)
            .collect();
        if !seasons.is_empty() {
            body["seasons"] = seasons.into();
        }
    }
    Some(body)
}

// Mapping.

/// Silo returns TMDB image paths; the TMDB CDN serves them at fixed widths.
fn tmdb_image(path: &str, size: &str) -> String {
    if path.is_empty() || path.starts_with("http://") || path.starts_with("https://") {
        path.to_owned()
    } else {
        format!("https://image.tmdb.org/t/p/{size}{path}")
    }
}

/// Silo's request state as the status token cards show.
fn status_token(state: &str) -> RequestStatus {
    match state {
        "partially_available" => RequestStatus::Partial,
        state => state.into(),
    }
}

fn year(wire: &impl Wire) -> i32 {
    let from_date = |key: &str| {
        let year = wire.text(key).get(..4)?.parse().ok()?;
        (year > 0).then_some(year)
    };
    wire.int("year")
        .filter(|year| *year > 0)
        .or_else(|| from_date("release_date"))
        .or_else(|| from_date("first_air_date"))
        .unwrap_or_default()
}

/// The fields titles and requests share.
fn title(wire: &impl Wire) -> Option<DiscoveryItem> {
    let kind = media_type(wire.text("media_type"))?;
    let tmdb_id = int64(wire.at("tmdb_id")).filter(|id| *id > 0)?;
    let (poster, backdrop) = (wire.text("poster_path"), wire.text("backdrop_path"));
    Some(DiscoveryItem {
        name: wire.owned("title"),
        overview: wire.owned("overview"),
        poster_path: poster.to_owned(),
        backdrop_path: backdrop.to_owned(),
        image_url: tmdb_image(poster, "w342"),
        backdrop_url: tmdb_image(backdrop, "w1280"),
        library_item_id: wire.owned("library_content_id"),
        ..DiscoveryItem::new(RequestBackend::Silo, kind, tmdb_id)
    })
}

fn result(wire: &impl Wire) -> Option<DiscoveryItem> {
    let mut item = title(wire)?;
    let request = wire.at("request");
    item.production_year = year(wire);
    item.requestable = Some(request.flag("requestable"));
    if wire.text("availability") == "available" {
        item.status = RequestStatus::Available;
    } else {
        // Nobody requested it, or the request's own state.
        item.status = status_token(request.text("state"));
        item.library_item_id.clear();
    }
    Some(item)
}

fn results(wire: &[Value]) -> Vec<DiscoveryItem> {
    let mut seen = HashSet::new();
    wire.iter()
        .filter_map(result)
        .filter(|item| seen.insert((item.request_media_type, item.tmdb_id)))
        .collect()
}

fn detail(wire: &Map<String, Value>) -> Option<RequestDetail> {
    let item = result(wire)?;
    let request = wire.at("request");
    let seasons: Vec<RequestSeason> = wire
        .list("seasons")
        .iter()
        .map(|season| RequestSeason {
            season_number: season.int("season_number").unwrap_or_default(),
            name: season.owned("name"),
            episode_count: season.int("episode_count").unwrap_or_default(),
            availability: season.owned("availability"),
            requested: season.flag("requested"),
        })
        .filter(|season| season.season_number >= 1)
        .collect();
    let listed = i32::try_from(seasons.len()).unwrap_or(i32::MAX);
    Some(RequestDetail {
        item,
        not_requestable_reason: request.owned("reason"),
        request_state: request.owned("state"),
        requested_by_viewer: request.flag("requested_by_viewer"),
        following: request.flag("following"),
        active_request_id: request.owned("request_id"),
        in_watchlist: wire.flag("in_watchlist"),
        season_count: wire
            .int("number_of_seasons")
            .unwrap_or_default()
            .max(listed),
        seasons,
        recommendations: results(wire.list("recommendations")),
    })
}

fn request_item(wire: &impl Wire) -> Option<RequestItem> {
    let mut item = title(wire)?;
    let request_id = wire.owned("id");
    if request_id.is_empty() {
        return None;
    }
    let state = wire.text("state");
    item.production_year = wire.int("year").unwrap_or_default().max(0);
    item.status = status_token(state);
    item.requestable = Some(false);
    Some(RequestItem {
        item,
        request_id,
        request_state: state.to_owned(),
        requested_seasons: wire
            .list("seasons")
            .iter()
            .map(|season| int32(season).unwrap_or_default())
            .collect(),
        created_at: wire.owned("created_at"),
        // Silo decides; Bloom offers cancelling before downloads start.
        can_cancel: wire.text("outcome") == "active" && matches!(state, "pending" | "approved"),
    })
}

fn features(wire: &impl Wire) -> RequestFeatures {
    let (requests_enabled, allowed) = (wire.flag("requests_enabled"), wire.flag("allowed"));
    let state = wire.owned("state");
    RequestFeatures {
        available: requests_enabled && allowed && state == "available",
        requests_enabled,
        allowed,
        state,
        season_requests_supported: wire.flag("season_requests_supported"),
        follow_supported: wire.flag("follow_supported"),
        watchlist_titles_supported: wire.flag("watchlist_titles_supported"),
        watchlist_requests: wire.flag("watchlist_requests"),
        discover_rows_supported: wire.flag("discover_rows_supported"),
    }
}

fn browse_category(wire: &Value) -> Option<BrowseCategory> {
    let category = BrowseCategory {
        id: wire.owned("slug"),
        name: wire.owned("display_name"),
        logo_url: wire.owned("logo_url"),
        series_supported: wire.flag("series_supported"),
    };
    (!category.id.is_empty() && !category.name.is_empty()).then_some(category)
}

/// Where a row came from decides how it continues.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowSource {
    /// A page of the row.
    Page,
    /// A layout, which trims rows to a limit.
    Layout,
}

fn discover_row(wire: &impl Wire, source: RowSource) -> DiscoverRow {
    let page = wire.int("page").unwrap_or(1).max(1);
    let shown = i32::try_from(wire.list("results").len()).unwrap_or(i32::MAX);
    let mut next_page = wire.int("next_page").unwrap_or(page + 1);
    // Silo reads a layout row's titles from several source pages, trims them to the row's limit and
    // drops its cursor, so the titles past the limit are only reachable by reading those pages
    // again. A page holds at most 20 titles, so every title before page shown / 20 + 1 is already
    // shown: continuing there skips nothing, and the caller drops the titles it repeats. A row that
    // shows every title has nothing left to read.
    if source == RowSource::Layout
        && page == 1
        && !wire.has("next_page")
        && shown < wire.int("total_results").unwrap_or_default()
    {
        next_page = shown / ROW_PAGE_SIZE + 1;
    }
    DiscoverRow {
        key: wire.owned("key"),
        title: wire.owned("title"),
        items: results(wire.list("results")),
        page,
        next_page,
        has_more: next_page <= wire.int("total_pages").unwrap_or_default(),
    }
}

/// The page as an administrator laid it out. Row types Bloom does not know are skipped, as the
/// contract asks. A title row without titles stays in `row_order` but not among the sections.
fn layout_rows(row_order: &[Value], sections: &[Value]) -> Vec<LayoutRow> {
    let sections: HashMap<&str, &Value> = sections
        .iter()
        .map(|section| (section.text("key"), section))
        .collect();
    let mut placed = HashSet::new();
    row_order
        .iter()
        .filter_map(|entry| {
            let (key, title) = (entry.text("key"), entry.owned("title"));
            if key.is_empty() || placed.contains(key) {
                return None;
            }
            let browse_kind = match entry.text("type") {
                "tmdb_chart" | "tmdb_discover" | "tmdb_list" | "mdblist" => None,
                "genres" => Some(BrowseKind::Genre),
                "studios" => Some(BrowseKind::Studio),
                "networks" => Some(BrowseKind::Network),
                _ => return None,
            };
            let row = match browse_kind {
                Some(browse_kind) => LayoutRow::Brands {
                    key: key.to_owned(),
                    title,
                    browse_kind,
                },
                None => {
                    let mut row = discover_row(*sections.get(key)?, RowSource::Layout);
                    if row.items.is_empty() {
                        return None;
                    }
                    if !title.is_empty() {
                        row.title = title;
                    }
                    LayoutRow::Titles(row)
                }
            };
            placed.insert(key);
            Some(row)
        })
        .collect()
}

pub(crate) fn parse_response(
    operation: Op,
    body: &[u8],
) -> Result<ProviderCatalogResponse, CatalogParseError> {
    // Follow and watchlist writes answer 204, or a state document Bloom does not need.
    if matches!(operation, Op::SetMediaRequestFollow | Op::SetWatchlistTitle) {
        return Ok(ProviderCatalogResponse::default());
    }
    match parse_object(body).and_then(|object| metadata(operation, &object)) {
        Some(metadata) => Ok(answers(metadata)),
        None => invalid("Invalid Silo request response"),
    }
}

/// What the answer holds; `None` when it is not the operation's.
fn metadata(operation: Op, object: &Map<String, Value>) -> Option<CatalogMetadata> {
    Some(match operation {
        Op::MediaRequestStatus => {
            object.at("requests_enabled").as_bool()?;
            object.at("allowed").as_bool()?;
            object.at("state").as_str()?;
            CatalogMetadata::RequestFeatures(features(object))
        }
        Op::MediaRequestSearch => CatalogMetadata::RequestSearch {
            items: results(object.at("results").as_array()?),
            page: object.int("page").unwrap_or(1),
            total_pages: object.int("total_pages").unwrap_or_default(),
        },
        Op::MediaRequestDetail => CatalogMetadata::RequestDetail(Box::new(detail(object)?)),
        Op::CreateMediaRequest => {
            let request_id = object.owned("id");
            if request_id.is_empty() {
                return None;
            }
            CatalogMetadata::RequestCreated {
                request_id,
                request_state: object.owned("state"),
            }
        }
        Op::MediaRequestDiscover => {
            let sections = object.at("items").as_array()?;
            CatalogMetadata::Discover {
                rows: sections
                    .iter()
                    .map(|section| discover_row(section, RowSource::Page))
                    .filter(|row| !row.items.is_empty())
                    .collect(),
                // Servers that follow a layout list every row in `row_order`.
                layout_rows: object
                    .at("row_order")
                    .as_array()
                    .map(|row_order| layout_rows(row_order, sections)),
            }
        }
        Op::MediaRequestDiscoverSection => {
            object.at("results").as_array()?;
            if object.text("key").is_empty() {
                return None;
            }
            CatalogMetadata::DiscoverRow(discover_row(object, RowSource::Page))
        }
        Op::MediaRequestList => {
            let page = object.at("page");
            CatalogMetadata::RequestList {
                items: object
                    .at("items")
                    .as_array()?
                    .iter()
                    .filter_map(request_item)
                    .collect(),
                has_more: page.flag("has_more"),
                next_cursor: page.owned("next_cursor"),
            }
        }
        Op::CancelMediaRequest => {
            CatalogMetadata::RequestCancelled(Box::new(request_item(object)?))
        }
        Op::MediaRequestBrowseCategories => CatalogMetadata::BrowseCategories(
            object
                .at("items")
                .as_array()?
                .iter()
                .filter_map(browse_category)
                .collect(),
        ),
        Op::MediaRequestBrowse => {
            object.at("results").as_array()?;
            // Browse pages say nothing about a next page beyond `total_pages`.
            let mut section = object.clone();
            section.remove("next_page");
            section.insert("key".into(), object.at("slug").clone());
            section.insert("title".into(), object.at("display_name").clone());
            CatalogMetadata::DiscoverRow(discover_row(&section, RowSource::Page))
        }
        _ => return None,
    })
}
