use bloom_models::http::Headers;
use bloom_models::letter_index::LetterIndex;
use bloom_models::library::FilterOptions;
use bloom_models::provider::{
    CatalogMetadata, CatalogParseError, CatalogSnapshot, ProviderCatalogOperation as Operation,
    ProviderCatalogResponse, RecommendationRow,
};
use serde_json::{Map, Value};

use crate::wire::{self, Wire};

type Parsed = Result<ProviderCatalogResponse, CatalogParseError>;

pub(super) fn parse(operation: &Operation, body: &[u8], headers: &Headers) -> Parsed {
    let header = |name| headers.get(name).unwrap_or_default().to_owned();
    let snapshot = CatalogSnapshot {
        etag: header("ETag"),
        last_modified: header("Last-Modified"),
    };
    Ok(ProviderCatalogResponse {
        snapshot,
        ..parse_body(operation, body)?
    })
}

fn parse_body(operation: &Operation, body: &[u8]) -> Parsed {
    use Operation as O;
    let name = name(operation);
    if matches!(
        operation,
        O::SetWatched { .. }
            | O::SetFavorite { .. }
            | O::ClearResumePosition { .. }
            | O::SetUserRating { .. }
    ) {
        // The status already says whether a write worked; its body is a bonus.
        return Ok(match wire::parse(body) {
            Ok(Value::Object(item)) => single(item),
            Ok(Value::Array(items)) => counted(items),
            _ => ProviderCatalogResponse::default(),
        });
    }
    if body.trim_ascii().is_empty() {
        return fail(format!("Jellyfin {name} response is empty"));
    }
    let root = match wire::parse(body) {
        Ok(root) => root,
        Err(error) => return fail(format!("Invalid Jellyfin {name} response: {error}")),
    };

    if matches!(
        operation,
        O::LatestMedia { .. }
            | O::ResolveLibrary { .. }
            | O::SpecialFeatures { .. }
            | O::LocalTrailers { .. }
            | O::MovieRecommendations { .. }
    ) {
        let Value::Array(items) = root else {
            return fail(format!("Jellyfin {name} response must be an array"));
        };
        return Ok(match operation {
            O::LocalTrailers { .. } => counted(items.into_iter().map(as_trailer).collect()),
            O::MovieRecommendations { .. } => {
                let rows = items.iter().filter(|row| row.is_object());
                answers(CatalogMetadata::MovieRecommendations(
                    rows.map(recommendation_row).collect(),
                ))
            }
            _ => counted(items),
        });
    }

    let Value::Object(mut root) = root else {
        return fail(format!("Jellyfin {name} response must be an object"));
    };
    match operation {
        O::ServerInfo => {
            return Ok(answers(CatalogMetadata::ServerInfo {
                version: root.text("Version"),
                product_name: root.text("ProductName"),
            }));
        }
        O::Person { .. } if root.str("Id").is_empty() || root.str("Name").is_empty() => {
            return fail("Jellyfin person response has no Id or Name".into());
        }
        O::Person { .. } => return Ok(single(root)),
        O::Item { .. } | O::Chapters { .. } | O::HeroOverviews { .. } | O::Versions { .. } => {
            // The item itself, or a list that holds it.
            let Some(items) = take_items(&mut root) else {
                return Ok(single(root));
            };
            let raw_item = items
                .first()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            return Ok(ProviderCatalogResponse {
                raw_items: items,
                raw_item,
                ..Default::default()
            });
        }
        O::FilterOptions { .. } => {
            let raw_items = root.list("Items").to_vec();
            let filters = FilterOptions {
                genres: wire::names(root.list("Genres")),
                tags: wire::names(root.list("Tags")),
                named_items: wire::names(&raw_items),
                ..Default::default()
            };
            return Ok(ProviderCatalogResponse {
                total: total(&root, &raw_items),
                total_present: root.opt_int("TotalRecordCount").is_some(),
                raw_items,
                raw_item: root,
                filters: Some(filters),
                ..Default::default()
            });
        }
        _ => {}
    }

    let Some(items) = take_items(&mut root) else {
        return fail(format!("Jellyfin {name} response has no Items array"));
    };
    let total = total(&root, &items);
    let total_present = root.opt_int("TotalRecordCount").is_some();
    let has_more = root.int("StartIndex").saturating_add(count(&items)) < total;
    match operation {
        O::LibraryMembership { .. } => {
            let ids = items
                .iter()
                .map(|item| item.text("Id"))
                .filter(|id| !id.is_empty());
            Ok(answers(CatalogMetadata::LibraryMembership(ids.collect())))
        }
        O::LibraryLetterCount(_) if !total_present => {
            fail("Jellyfin letter count has no TotalRecordCount".into())
        }
        O::LibraryLetterCount(_) => Ok(ProviderCatalogResponse {
            total,
            total_present,
            ..Default::default()
        }),
        // A server that pages anyway has no index: Silo's compatibility listener defaults to 24.
        O::LibraryLetters(_) if count(&items) < total => {
            fail("Jellyfin answered part of the list; no letter index".into())
        }
        O::LibraryLetters(_) => {
            // Titles are in list order, and the sort name is what Jellyfin orders by.
            let key = |item: &Value| Some(item.text("SortName")).filter(|name| !name.is_empty());
            let index = LetterIndex::from_sort_keys(
                items
                    .iter()
                    .map(|item| key(item).unwrap_or(item.text("Name"))),
            );
            Ok(ProviderCatalogResponse {
                total: index.total,
                total_present,
                metadata: CatalogMetadata::Letters(index),
                ..Default::default()
            })
        }
        // `TotalRecordCount` counts only this page here, so callers page while one comes back full.
        O::UpcomingAirings { .. } => Ok(ProviderCatalogResponse {
            metadata: CatalogMetadata::UpcomingAirings {
                filterable: false,
                paged: true,
            },
            ..counted(items)
        }),
        O::ThemeSongs { .. } => Ok(ProviderCatalogResponse {
            metadata: CatalogMetadata::ThemeSongs {
                owner_id: root.text("OwnerId"),
            },
            total,
            total_present,
            has_more,
            ..counted(items)
        }),
        _ => Ok(ProviderCatalogResponse {
            has_more,
            total,
            total_present,
            raw_items: items,
            ..Default::default()
        }),
    }
}

fn fail(message: String) -> Parsed {
    Err(CatalogParseError(message))
}

fn answers(metadata: CatalogMetadata) -> ProviderCatalogResponse {
    ProviderCatalogResponse {
        metadata,
        ..Default::default()
    }
}

fn single(raw_item: Map<String, Value>) -> ProviderCatalogResponse {
    ProviderCatalogResponse {
        raw_item,
        ..Default::default()
    }
}

fn counted(raw_items: Vec<Value>) -> ProviderCatalogResponse {
    ProviderCatalogResponse {
        total: count(&raw_items),
        raw_items,
        ..Default::default()
    }
}

fn count(items: &[Value]) -> i32 {
    items.len().try_into().unwrap_or(i32::MAX)
}

fn total(root: &Map<String, Value>, items: &[Value]) -> i32 {
    root.opt_int("TotalRecordCount").unwrap_or(count(items))
}

fn take_items(root: &mut Map<String, Value>) -> Option<Vec<Value>> {
    match root.get_mut("Items")?.take() {
        Value::Array(items) => Some(items),
        other => {
            root.insert("Items".into(), other);
            None
        }
    }
}

/// Every local trailer is a trailer, whatever its `ExtraType` says.
fn as_trailer(item: Value) -> Value {
    let mut item = if let Value::Object(item) = item {
        item
    } else {
        Map::new()
    };
    item.insert("ExtraType".into(), "Trailer".into());
    item.into()
}

fn recommendation_row(row: &Value) -> RecommendationRow {
    RecommendationRow {
        recommendation_type: row.text("RecommendationType"),
        baseline_item_name: row.text("BaselineItemName"),
        items: row.list("Items").to_vec(),
    }
}

/// What errors call the operations that are sent.
fn name(operation: &Operation) -> &'static str {
    use Operation as O;
    match operation {
        O::Views => "views",
        O::Items(_) | O::Seasons { .. } | O::Episodes { .. } => "items",
        O::FilterOptions { .. } => "filter options",
        O::NextUp { .. } => "next up",
        O::ResumeItems { .. } => "resume items",
        O::LatestMedia { .. } => "latest media",
        O::HomeBackdrops(_) => "home backdrops",
        O::ScreensaverItems { .. } => "screensaver items",
        O::Item { .. } => "item",
        O::Chapters { .. } => "chapters",
        O::ResolveLibrary { .. } => "library resolution",
        O::SimilarItems { .. } => "similar items",
        O::NextUnplayedEpisode { .. } => "next unplayed episode",
        O::Search { .. } => "search",
        O::RandomItems { .. } => "random items",
        O::HeroItems { .. } => "hero items",
        O::HeroOverviews { .. } => "hero overviews",
        O::Versions { .. } => "versions",
        O::ThemeSongs { .. } => "theme songs",
        O::UpcomingAirings { .. } => "upcoming airings",
        O::SpecialFeatures { .. } => "special features",
        O::LocalTrailers { .. } => "local trailers",
        O::Person { .. } => "person",
        O::PersonItems { .. } => "person items",
        O::PersonSearch { .. } => "people search",
        O::LibraryLetters(_) => "letter index",
        O::LibraryLetterCount(_) => "letter count",
        O::MovieRecommendations { .. } => "movie recommendations",
        O::LibraryMembership { .. } => "library membership",
        O::ServerInfo => "server info",
        O::WatchHistory { .. } => "watch history",
        O::ShuffleItems { .. } => "shuffle items",
        O::LibraryCollections { .. } => "library collections",
        O::CollectionItems { .. } => "collection items",
        O::ItemCollections { .. } => "item collections",
        _ => "catalog",
    }
}
