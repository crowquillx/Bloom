use std::collections::{HashMap, HashSet};

use bloom_models::collection::CollectionKind;
use bloom_models::dates::parse_instant;
use bloom_models::http::Headers;
use bloom_models::letter_index::{LetterEntry, LetterIndex, LetterRun};
use bloom_models::library::FilterOptions;
use bloom_models::provider::{
    CatalogMetadata, CatalogParseError, CatalogRow, CatalogSnapshot,
    ProviderCatalogOperation as Op, ProviderCatalogResponse,
};
use bloom_models::shuffle::ShuffleScopeKind;
use jiff::Timestamp;
use serde_json::{Map, Value, json};

use crate::json::{EMPTY_MAP, Wire, int64};
use crate::{media_requests, subtitle_appearance};

type Object = Map<String, Value>;
type Response = Result<ProviderCatalogResponse, CatalogParseError>;
/// A body, read once.
type Body = Result<Value, serde_json::Error>;

pub(crate) fn invalid<T>(reason: impl Into<String>) -> Result<T, CatalogParseError> {
    Err(CatalogParseError(reason.into()))
}

pub(crate) fn answers(metadata: CatalogMetadata) -> ProviderCatalogResponse {
    ProviderCatalogResponse {
        metadata,
        ..ProviderCatalogResponse::default()
    }
}

/// A list the server did not count.
fn holds(items: Vec<Value>, metadata: CatalogMetadata) -> ProviderCatalogResponse {
    ProviderCatalogResponse {
        total: count(&items),
        raw_items: items,
        ..answers(metadata)
    }
}

fn count(items: &[Value]) -> i32 {
    i32::try_from(items.len()).unwrap_or(i32::MAX)
}

pub(super) fn parse(op: &Op, body: &[u8], headers: &Headers, now: Timestamp) -> Response {
    // 204 No Content on success.
    if matches!(
        op,
        Op::SetWatchlist { .. }
            | Op::SetNotInterested { .. }
            | Op::SetHomeDismissal { .. }
            | Op::SetUserRating { .. }
            | Op::RemoveFromWatchHistory { .. }
            | Op::DeleteShuffle { .. }
    ) {
        return Ok(ProviderCatalogResponse::default());
    }
    let wire: Body = serde_json::from_slice(body);
    let document = wire.as_ref().ok().and_then(Value::as_object);
    let object = document.unwrap_or(&EMPTY_MAP);
    match op {
        // Removing the override answers 204.
        Op::SetSubtitleAppearance { .. } | Op::ResetSubtitleAppearance
            if body.trim_ascii().is_empty() =>
        {
            Ok(ProviderCatalogResponse::default())
        }
        Op::SubtitleAppearance | Op::SetSubtitleAppearance { .. } | Op::ResetSubtitleAppearance => {
            subtitle_appearance::parse_response(object)
        }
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
        | Op::MediaRequestBrowse { .. } => media_requests::parse_response(op, document),
        Op::PosterBadgeSettings | Op::PosterBadgeDefaults => {
            let valid = match op {
                Op::PosterBadgeSettings => object.at("items").is_array(),
                _ => document.is_some(),
            };
            if !valid {
                return invalid("Invalid Silo poster badge settings response");
            }
            Ok(item(into_object(wire)))
        }
        Op::Person { .. } => {
            if object.text("name").is_empty() || object.text("id").is_empty() {
                return invalid("Invalid Silo person response");
            }
            Ok(item(into_object(wire)))
        }
        Op::ShuffleCapability => shuffle_capability(object),
        Op::CreateShuffle { .. }
        | Op::GetShuffle { .. }
        | Op::AdvanceShuffle { .. }
        | Op::SkipShuffleItem { .. } => {
            let playable = |key: &str| {
                let card = object.at(key);
                !card.text("content_id").is_empty()
                    && matches!(card.text("type"), "movie" | "episode")
            };
            if object.text("id").is_empty() || !playable("current") || !playable("next") {
                return invalid("Invalid Silo shuffle response");
            }
            Ok(item(into_object(wire)))
        }
        Op::HomeSections { card_limit } => {
            let Some(sections) = object.at("sections").as_array() else {
                return invalid("Invalid Silo home sections response");
            };
            Ok(answers(CatalogMetadata::HomeSections {
                rows: home_rows(sections, *card_limit),
                layout_has_watchlist: sections
                    .iter()
                    .any(|section| section.text("section_type") == "watchlist"),
            }))
        }
        Op::NotInterestedCapability => match allowed(object) {
            Some(allowed) => Ok(answers(CatalogMetadata::Allowed(allowed))),
            None => invalid("Invalid Silo not interested capability response"),
        },
        Op::UpcomingAirings { .. } => {
            let Some(days) = object.at("events").as_array() else {
                return invalid("Invalid Silo calendar response");
            };
            Ok(holds(
                airings(days),
                CatalogMetadata::UpcomingAirings {
                    filterable: true,
                    paged: false,
                },
            ))
        }
        Op::HomeCapabilities => {
            if !object.at("state").is_string() {
                return invalid("Invalid Silo home capabilities response");
            }
            Ok(answers(CatalogMetadata::HomeCapabilities {
                // Absent on servers before the cap, and when Home sections are not set up.
                section_item_limit_max: object
                    .int("section_item_limit_max")
                    .filter(|limit| *limit > 0),
            }))
        }
        Op::LibrarySections { card_limit, .. } => match object.at("sections").as_array() {
            Some(sections) => Ok(answers(CatalogMetadata::LibrarySections(library_rows(
                sections,
                *card_limit,
            )))),
            None => invalid("Invalid Silo library sections response"),
        },
        Op::LibrarySectionItems { .. } => match object.at("items").as_array() {
            Some(items) => Ok(holds(title_cards(items), CatalogMetadata::None)),
            None => invalid("Invalid Silo library section response"),
        },
        Op::LibraryCollections { .. } => {
            if !object.at("collections").is_array() {
                return invalid("Invalid Silo library collections response");
            }
            Ok(holds(collection_tab(object), CatalogMetadata::None))
        }
        Op::ItemCollections { .. } => {
            let Some(collections) = object.at("items").as_array() else {
                return invalid("Invalid Silo collections response");
            };
            let entries = collections
                .iter()
                .filter(|collection| collection.flag("contains"))
                .filter_map(|collection| collection_entry(collection, "name", CollectionKind::User))
                .collect();
            Ok(holds(entries, CatalogMetadata::None))
        }
        Op::CatalogSearchCapabilities => match allowed(object) {
            Some(allowed) => Ok(answers(CatalogMetadata::SearchCapabilities {
                // Each flag is absent on servers before its feature.
                people_media_scope: object.flag("people_media_scope"),
                letter_index: allowed && object.flag("letter_index"),
            })),
            None => invalid("Invalid Silo search capabilities response"),
        },
        // The flag says what details carry, not whether `image_size` is honoured, so `state` and
        // `allowed` do not gate it.
        Op::ImageCapabilities => match allowed(object) {
            Some(_) => Ok(answers(CatalogMetadata::ImageCapabilities {
                extended_item_artwork: object.flag("extended_item_artwork"),
            })),
            None => invalid("Invalid Silo image capabilities response"),
        },
        Op::LibraryLetters(_) => {
            if !object.at("letters").is_array() || !object.at("runs").is_array() {
                return invalid("Invalid Silo letter index response");
            }
            let index = letter_index(object);
            Ok(ProviderCatalogResponse {
                total: index.total,
                ..answers(CatalogMetadata::Letters(index))
            })
        }
        Op::Watchlist { .. } | Op::WatchHistory { .. } => {
            let mut response = catalog_response(op, body, wire, headers)?;
            response.raw_items = video_cards(&response.raw_items);
            Ok(response)
        }
        Op::CollectionItems { .. } => {
            let mut response = catalog_response(op, body, wire, headers)?;
            response.raw_items = title_cards(&response.raw_items);
            Ok(response)
        }
        Op::TasteSeedItems { .. } => {
            let mut response = catalog_response(op, body, wire, headers)?;
            response.raw_items = title_cards(&response.raw_items);
            response.total = count(&response.raw_items);
            Ok(response)
        }
        // A page of one: a hidden newest favorite leaves it empty while more follow.
        Op::TasteSeedFavorites => match object.at("items").as_array() {
            Some(items) => Ok(answers(CatalogMetadata::TasteSeedFavorites {
                has_favorites: !items.is_empty() || object.at("page").flag("has_more"),
            })),
            None => invalid("Invalid Silo favorites response"),
        },
        Op::SubmitTasteSeed { .. } => match object.number("added") {
            Some(added) if added >= 0.0 => Ok(answers(CatalogMetadata::TasteSeedSubmitted {
                added: object.int("added").unwrap_or_default(),
            })),
            _ => invalid("Invalid Silo taste seed response"),
        },
        Op::WatchTonight { .. } => {
            match (
                object.at("items").as_array(),
                object.at("is_cold").as_bool(),
            ) {
                (Some(items), Some(is_cold)) => Ok(ProviderCatalogResponse {
                    has_more: object.flag("has_more"),
                    ..holds(
                        video_cards(items),
                        CatalogMetadata::WatchTonight { is_cold },
                    )
                }),
                _ => invalid("Invalid Silo Watch Tonight response"),
            }
        }
        Op::ThemeSongs { .. } | Op::ThemeSongsCapability | Op::ThemeSongPlayback { .. } => {
            match document {
                Some(object) => theme_songs(op, object, headers, now),
                None => invalid("Invalid Silo theme response"),
            }
        }
        Op::NextUp { .. } if object.at("sections").is_array() => {
            let cards = continue_watching_cards(object.list("sections"));
            Ok(ProviderCatalogResponse {
                snapshot: snapshot(headers),
                envelope: "items".into(),
                ..holds(cards, CatalogMetadata::None)
            })
        }
        _ => catalog_response(op, body, wire, headers),
    }
}

fn into_object(wire: Body) -> Object {
    match wire {
        Ok(Value::Object(object)) => object,
        _ => Object::new(),
    }
}

fn item(object: Object) -> ProviderCatalogResponse {
    ProviderCatalogResponse {
        raw_item: object,
        ..ProviderCatalogResponse::default()
    }
}

/// Whether a capability document allows its feature; `None` for a malformed one.
fn allowed(object: &Object) -> Option<bool> {
    let state = object.at("state").as_str()?;
    let allowed = object.at("allowed").as_bool()?;
    Some(allowed && state == "available")
}

fn snapshot(headers: &Headers) -> CatalogSnapshot {
    let header = |name: &str| headers.get(name).unwrap_or_default().to_owned();
    CatalogSnapshot {
        etag: header("ETag"),
        last_modified: header("Last-Modified"),
    }
}

/// The shapes catalog routes share: a bare list, or an object with a list under one of several
/// keys, paged by cursor.
fn catalog_response(op: &Op, body: &[u8], wire: Body, headers: &Headers) -> Response {
    if body.trim_ascii().is_empty() {
        return match op {
            Op::SetWatched { .. } | Op::SetFavorite { .. } => {
                Ok(ProviderCatalogResponse::default())
            }
            _ => invalid("Silo returned an empty catalog response"),
        };
    }
    let mut result = ProviderCatalogResponse {
        snapshot: snapshot(headers),
        ..ProviderCatalogResponse::default()
    };
    let object = match wire {
        Err(error) => return invalid(error.to_string()),
        Ok(Value::Object(object)) => object,
        Ok(Value::Array(items)) => {
            match op {
                Op::Views
                | Op::Items(_)
                | Op::Seasons { .. }
                | Op::Episodes { .. }
                | Op::NextUp { .. }
                | Op::LatestMedia { .. }
                | Op::SimilarItems { .. }
                | Op::BecauseWatched { .. }
                | Op::Search { .. } => result.total = count(&items),
                Op::Chapters { .. } | Op::Versions { .. } => {
                    result
                        .raw_item
                        .insert("versions".into(), items.clone().into());
                }
                _ => return invalid("Unexpected Silo array response"),
            }
            result.raw_items = items;
            return Ok(result);
        }
        Ok(_) => return invalid("Unexpected Silo catalog response type"),
    };
    if let Some(error) = object.at("error").as_str() {
        return invalid(object.at("message").as_str().unwrap_or(error));
    }

    let counted = |value: &Value| {
        int64(value)
            .and_then(|total| i32::try_from(total).ok())
            .filter(|total| *total >= 0)
    };
    let total = counted(object.at("total"));
    result.total_exact = object.at("total_exact").as_bool();
    let page = object.at("page");
    if let Some(has_more) = page.at("has_more").as_bool() {
        result.has_more = has_more;
        result.has_more_present = true;
        result.next_cursor = page.owned("next_cursor");
        result.window_cursor = object.owned("window_cursor");
        if has_more && result.next_cursor.is_empty() {
            return invalid("Silo returned a continuation without a cursor");
        }
    }
    result.search_diagnostics = object
        .get("search_diagnostics")
        .filter(|diagnostics| diagnostics.is_object())
        .cloned();

    match op {
        Op::FilterOptions { .. } => {
            let mut filters = filter_options(&object);
            if object.at("matches").is_array() || object.at("items").is_array() {
                filters.named_items = named_items(&object);
            }
            result.filters = Some(filters);
        }
        Op::Chapters { .. } | Op::Versions { .. } => {
            result.raw_items = object.list("versions").to_vec()
        }
        Op::Item { .. } | Op::SetWatched { .. } | Op::SetFavorite { .. } => {}
        _ => {
            let Some(envelope) = ["items", "seasons", "episodes", "versions"]
                .into_iter()
                .find(|key| object.at(key).is_array())
            else {
                return invalid("Silo catalog response did not contain the expected resource");
            };
            result.raw_items = normalized(op, envelope, object.list(envelope));
            result.envelope = envelope.into();
            set_total(&mut result, total);
            return Ok(result);
        }
    }
    result.total = total.unwrap_or_default();
    result.total_present = total.is_some();
    result.raw_item = object;
    Ok(result)
}

/// The server's count, else the size of this page.
fn set_total(response: &mut ProviderCatalogResponse, total: Option<i32>) {
    response.total_present = total.is_some();
    response.total = total.unwrap_or_else(|| count(&response.raw_items));
}

/// Fills in what a list implies about its entries but leaves out: the type of seasons and
/// episodes, and the ID recommendations name differently.
fn normalized(op: &Op, envelope: &str, items: &[Value]) -> Vec<Value> {
    let implied_type = match envelope {
        "seasons" => Some("season"),
        "episodes" => Some("episode"),
        _ => None,
    };
    let recommended = matches!(op, Op::SimilarItems { .. } | Op::BecauseWatched { .. });
    if implied_type.is_none() && !(recommended && envelope == "items") {
        return items.to_vec();
    }
    items
        .iter()
        .filter(|item| item.is_object())
        .map(|item| {
            let mut item = item.clone();
            if let Some(implied) = implied_type
                && !item.at("type").is_string()
            {
                item["type"] = implied.into();
            }
            if recommended && !item.at("content_id").is_string() {
                item["content_id"] = item.at("media_item_id").clone();
            }
            item
        })
        .collect()
}

pub(crate) fn filter_options(object: &impl Wire) -> FilterOptions {
    FilterOptions {
        genres: object.texts("genres"),
        studios: object.texts("studios"),
        networks: object.texts("networks"),
        countries: object.texts("countries"),
        original_languages: object.texts("original_languages"),
        content_ratings: object.texts("content_ratings"),
        authors: object.texts("authors"),
        narrators: object.texts("narrators"),
        series: object.texts("series"),
        resolutions: object.texts("resolutions"),
        audio_languages: object.texts("audio_languages"),
        subtitle_languages: object.texts("subtitle_languages"),
        ..FilterOptions::default()
    }
}

pub(crate) fn named_items(object: &impl Wire) -> Vec<String> {
    let items = match object.at("items").as_array() {
        Some(items) => items,
        None => object.list("matches"),
    };
    items
        .iter()
        .filter_map(|item| match item {
            Value::String(name) => Some(name.clone()),
            Value::Object(entry) => {
                let name = entry.at("name").as_str().unwrap_or(entry.text("title"));
                (!name.is_empty()).then(|| name.to_owned())
            }
            _ => None,
        })
        .collect()
}

// Cards. Bloom shows movies, series and episodes; no music, audiobook, ebook, manga, podcast or
// season cards.

fn cards(items: &[Value], types: &[&str]) -> Vec<Value> {
    let mut seen = HashSet::new();
    items
        .iter()
        .filter(|item| types.contains(&item.text("type").to_lowercase().as_str()))
        .filter(|item| {
            let content_id = item.text("content_id");
            !content_id.is_empty() && seen.insert(content_id)
        })
        .cloned()
        .collect()
}

fn video_cards(items: &[Value]) -> Vec<Value> {
    cards(items, &["movie", "series", "episode"])
}

/// The titles a library page shows.
fn title_cards(items: &[Value]) -> Vec<Value> {
    cards(items, &["movie", "series"])
}

/// The Continue Watching and Next Up sections in layout order. Continue Listening and Reading
/// share the section type, so only movies and episodes are kept.
fn continue_watching_cards(sections: &[Value]) -> Vec<Value> {
    let items: Vec<Value> = sections
        .iter()
        .filter(|section| {
            matches!(
                section.text("section_type"),
                "continue_watching" | "next_up"
            )
        })
        .flat_map(|section| section.list("items").iter().cloned())
        .collect();
    cards(&items, &["movie", "episode"])
}

/// The rows Bloom adds below its own, in layout order and without empty ones. A row Bloom's Home
/// already shows is left out: Continue Watching, Up Next, and the per-library Recently Added
/// (`new_to_library` is the same newest-first list). Featured rows are ordinary rows here, since
/// Bloom keeps its own hero.
fn home_rows(sections: &[Value], card_limit: Option<i32>) -> Vec<CatalogRow> {
    rows(sections, card_limit, |section| {
        let shown = matches!(
            section.text("section_type"),
            "continue_watching" | "next_up" | "recently_added" | "new_to_library"
        );
        if shown {
            Vec::new()
        } else {
            video_cards(section.list("items"))
        }
    })
}

/// A library's rows in layout order, without empty ones.
fn library_rows(sections: &[Value], card_limit: Option<i32>) -> Vec<CatalogRow> {
    rows(sections, card_limit, |section| {
        title_cards(section.list("items"))
    })
}

fn rows(
    sections: &[Value],
    card_limit: Option<i32>,
    cards: impl Fn(&Value) -> Vec<Value>,
) -> Vec<CatalogRow> {
    let mut seen = HashSet::new();
    sections
        .iter()
        .filter_map(|section| {
            let id = section.text("id");
            if id.is_empty() || seen.contains(id) {
                return None;
            }
            let items = cards(section);
            if items.is_empty() {
                return None;
            }
            seen.insert(id);
            Some(CatalogRow {
                id: id.to_owned(),
                title: section.owned("title"),
                section_type: section.owned("section_type"),
                featured: section.flag("featured"),
                total_count: section.int("total_count").unwrap_or_default(),
                has_more: is_cut(section, card_limit),
                items,
            })
        })
        .collect()
}

/// Whether a row holds more cards than it answered: only when the `item_limit` asked for cut it.
/// Without one each section answers its own limit, and reading the section goes no further.
/// `total_count` counts the section's whole set, past its own limit too, so it alone never means
/// more cards to read.
fn is_cut(section: &Value, card_limit: Option<i32>) -> bool {
    let sent = count(section.list("items"));
    let total = section.int("total_count").unwrap_or_default();
    card_limit.is_some_and(|limit| limit > 0 && sent >= limit)
        && (total > sent || section.flag("has_more"))
}

/// One entry per event. An event without its own local day takes the day it is listed under.
fn airings(days: &[Value]) -> Vec<Value> {
    days.iter()
        .flat_map(|day| {
            day.list("items")
                .iter()
                .filter(|event| event.is_object())
                .map(|event| {
                    let mut event = event.clone();
                    if !event.at("local_air_date").is_string() {
                        event["local_air_date"] = day.at("date").clone();
                    }
                    event
                })
        })
        .collect()
}

/// One collection as [`crate::SiloProviderAdapter`] reads it; `None` without an ID or a title. A
/// missing count stays unknown, never 0.
fn collection_entry(
    collection: &impl Wire,
    title_key: &str,
    kind: CollectionKind,
) -> Option<Value> {
    let (id, title) = (collection.text("id"), collection.trimmed(title_key));
    if id.is_empty() || title.is_empty() {
        return None;
    }
    let mut entry = json!({
        "id": id,
        "title": title,
        "description": collection.text("description"),
        "poster_url": collection.text("poster_url"),
        "backdrop_url": collection.text("backdrop_url"),
        "kind": kind,
    });
    if collection.at("item_count").is_number() {
        entry["item_count"] = collection.at("item_count").clone();
    }
    Some(entry)
}

/// The Collections tab in its display order: its groups with the ungrouped block at its own place
/// among them, then any curated collection no group listed. Group cards are short; the curated list
/// adds the description and backdrop. A card with a creator, or in a `user_collections` group, is
/// the viewer's opted-in personal collection.
fn collection_tab(tab: &Object) -> Vec<Value> {
    let collections = tab.list("collections");
    let mut curated: HashMap<&str, &Object> = HashMap::new();
    for collection in collections.iter().filter_map(Value::as_object) {
        curated.entry(collection.text("id")).or_insert(collection);
    }

    let mut blocks: Vec<(i32, bool, &[Value])> = tab
        .list("groups")
        .iter()
        .chain([tab.at("ungrouped")])
        .map(|group| {
            (
                group.int("sort_order").unwrap_or_default(),
                group.text("kind") == "user_collections",
                group.list("collections"),
            )
        })
        .collect();
    blocks.sort_by_key(|(sort_order, ..)| *sort_order);

    let listed = blocks.into_iter().flat_map(|(_, personal_group, cards)| {
        cards.iter().filter_map(move |card| {
            let personal = personal_group || !card.text("creator_profile_id").is_empty();
            Some((card.as_object()?, personal))
        })
    });
    let rest = collections
        .iter()
        .filter_map(|collection| Some((collection.as_object()?, false)));

    let mut seen = HashSet::new();
    listed
        .chain(rest)
        .filter_map(|(card, personal)| {
            if personal {
                return collection_entry(card, "title", CollectionKind::User);
            }
            let Some(full) = curated.get(card.text("id")) else {
                return collection_entry(card, "title", CollectionKind::Library);
            };
            let mut entry = collection_entry(*full, "title", CollectionKind::Library)?;
            // The card's poster is the one the tab shows.
            if !card.text("poster_url").is_empty() {
                entry["poster_url"] = card.at("poster_url").clone();
            }
            Some(entry)
        })
        .filter(|entry| seen.insert(entry.owned("id")))
        .collect()
}

/// Malformed letters and runs are dropped. Runs stay in list order, which lookups search.
fn letter_index(object: &Object) -> LetterIndex {
    let mut previous = -1;
    LetterIndex {
        total: object.int("total").unwrap_or_default().max(0),
        letters: object
            .list("letters")
            .iter()
            .filter_map(|entry| {
                let entry = LetterEntry {
                    letter: entry.owned("letter"),
                    count: entry.int("count")?,
                    position: entry.int("position")?,
                };
                (!entry.letter.is_empty() && entry.count > 0 && entry.position >= 0)
                    .then_some(entry)
            })
            .collect(),
        runs: object
            .list("runs")
            .iter()
            .filter_map(|run| {
                let position = run.int("position")?;
                if run.text("letter").is_empty() || position <= previous {
                    return None;
                }
                previous = position;
                Some(LetterRun {
                    letter: run.owned("letter"),
                    position,
                })
            })
            .collect(),
    }
}

fn shuffle_capability(object: &Object) -> Response {
    let (Some(allowed), Some(kinds)) = (allowed(object), object.at("scope_kinds").as_array())
    else {
        return invalid("Invalid Silo shuffle capability response");
    };
    let mut scope_kinds = Vec::new();
    for kind in kinds {
        let scope = match kind.as_str().unwrap_or_default() {
            "library" => ShuffleScopeKind::Library,
            "series" => ShuffleScopeKind::Series,
            "season" => ShuffleScopeKind::Season,
            "library_collection" => ShuffleScopeKind::Collection(CollectionKind::Library),
            "user_collection" => ShuffleScopeKind::Collection(CollectionKind::User),
            _ => continue,
        };
        if !scope_kinds.contains(&scope) {
            scope_kinds.push(scope);
        }
    }
    Ok(answers(CatalogMetadata::ShuffleCapability {
        allowed,
        scope_kinds,
    }))
}

fn theme_songs(op: &Op, object: &Object, headers: &Headers, now: Timestamp) -> Response {
    const INVALID: &str = "Invalid or expired Silo theme response";
    match op {
        Op::ThemeSongs { .. } => {
            let themes = object.object("themes");
            let owner_id = themes.owned("owner_id");
            if !themes.is_empty() && (!themes.at("items").is_array() || owner_id.is_empty()) {
                return invalid(INVALID);
            }
            Ok(ProviderCatalogResponse {
                raw_items: themes.list("items").to_vec(),
                ..answers(CatalogMetadata::ThemeSongs { owner_id })
            })
        }
        Op::ThemeSongsCapability => {
            let Some(allowed) = allowed(object) else {
                return invalid(INVALID);
            };
            let deliverable = matches!(object.text("delivery"), "routed" | "local_direct_play");
            Ok(ProviderCatalogResponse {
                snapshot: CatalogSnapshot {
                    last_modified: String::new(),
                    ..snapshot(headers)
                },
                ..answers(CatalogMetadata::Allowed(allowed && deliverable))
            })
        }
        _ => {
            let url = object.text("url");
            let expires_at = parse_instant(object.text("expires_at")).filter(|at| *at > now);
            match expires_at {
                Some(expires_at)
                    if !url.is_empty()
                        && matches!(object.text("delivery"), "original" | "converted") =>
                {
                    Ok(answers(CatalogMetadata::ThemeSongPlayback {
                        url: url.into(),
                        expires_at,
                    }))
                }
                _ => invalid(INVALID),
            }
        }
    }
}
