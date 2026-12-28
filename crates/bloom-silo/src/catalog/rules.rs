//! Library filters as Silo's rule groups.

use bloom_models::library::{LibrarySort, SortOrder};
use bloom_models::provider::{
    ProviderCatalogQuery, ProviderCatalogTriState as TriState, ResolutionFilter,
    UnsupportedOperation,
};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::request::unsupported;
use crate::json::number;

/// The resolution classes a filter matches. Silo's rule compares a file's class exactly, and "hd"
/// means 720p and up, 4K included.
fn resolution_classes(resolution: ResolutionFilter) -> &'static [&'static str] {
    match resolution {
        ResolutionFilter::Uhd => &["2160p", "4320p"],
        ResolutionFilter::Hd => &["720p", "1080p", "2160p", "4320p"],
    }
}

/// "Added since" as Silo's `added_at` range: the local start of `date` as a UTC instant, up to a
/// fixed far bound. Every page of a query then sends the same rules, which Silo binds paging
/// cursors to, and the server's clock does not move the cutoff.
pub fn added_since_range(date: Date, zone: &TimeZone) -> [String; 2] {
    let start = date
        .to_zoned(zone.clone())
        .and_then(|day| day.start_of_day())
        .map_or_else(
            |_| format!("{date}T00:00:00Z"),
            |day| day.timestamp().to_string(),
        );
    [start, "9999-12-31T23:59:59Z".into()]
}

/// Silo's name of an item type; `None` for one its catalog has not.
pub(super) fn item_type(canonical: &str) -> Option<&'static str> {
    Some(match canonical.trim().to_lowercase().as_str() {
        "episode" => "episode",
        "manga" => "manga",
        "movie" => "movie",
        "season" => "season",
        "series" | "show" => "series",
        "book" => "ebook",
        _ => return None,
    })
}

/// Silo's sort field, empty for the library's own order; `None` for a sort it lacks.
pub(super) fn sort_field(sort: LibrarySort) -> Option<&'static str> {
    Some(match sort {
        LibrarySort::LibraryOrder => "",
        LibrarySort::Title => "title",
        LibrarySort::DateAdded => "added_at",
        LibrarySort::ReleaseDate => "release_date",
        LibrarySort::Year => "year",
        LibrarySort::Rating => "rating_imdb",
        LibrarySort::DatePlayed => "date_viewed",
        LibrarySort::Runtime => "runtime",
        LibrarySort::RecentlyUpdated => "latest_episode_added",
        LibrarySort::Random => return None,
    })
}

/// Refuses a query whose meaning Silo's catalog would silently change.
pub(super) fn validate(query: &ProviderCatalogQuery) -> Result<(), UnsupportedOperation> {
    let refuse = |reason: &str| Err(unsupported(reason));
    let blank = |values: &[String]| values.iter().any(|value| value.trim().is_empty());
    if query.start_index < 0 {
        return refuse("Silo catalog offset cannot be negative");
    }
    if query.limit < 0 {
        return refuse("Silo catalog limit cannot be negative");
    }
    if !query.tags.is_empty() {
        return refuse("Silo catalog does not support tag or keyword filtering");
    }
    if query.series_status.is_some() {
        return refuse("Silo catalog does not support series status filtering");
    }
    if !query.item_ids.is_empty()
        || !query.parent_ids.is_empty()
        || !query.series_ids.is_empty()
        || !query.exclude_item_id.trim().is_empty()
    {
        return refuse("Silo catalog does not support the requested ID-set filter semantics");
    }
    match (query.min_premiere_date, query.max_premiere_date) {
        (Some(min), Some(max)) if min > max => {
            return refuse("Silo premiere-date range is reversed");
        }
        (Some(_), None) | (None, Some(_)) => {
            return refuse(
                "Silo supports an inclusive premiere-date range, but not either inclusive boundary alone",
            );
        }
        _ => {}
    }
    // A NaN is in no range.
    if !(0.0..=10.0).contains(&query.min_community_rating) {
        return refuse("Silo minimum community rating must be finite and between zero and ten");
    }
    if query.watched == TriState::Yes && query.unwatched_only {
        return refuse("Conflicting watched and unwatched filters");
    }
    if sort_field(query.sort_by).is_none() {
        return refuse("Silo does not support the requested catalog sort");
    }
    if query.years.iter().any(|year| *year <= 0) {
        return refuse("Silo catalog years must be positive");
    }
    if blank(&query.genres) {
        return refuse("Silo catalog genres cannot be empty");
    }
    if blank(&query.studios) {
        return refuse("Silo catalog studios cannot be empty");
    }
    for name in &query.include_item_types {
        match item_type(name) {
            None => {
                return Err(unsupported(format!(
                    "Silo does not support requested item type '{name}'"
                )));
            }
            Some("season" | "episode") => {
                return refuse("Silo season and episode types require a content hierarchy route");
            }
            Some(_) => {}
        }
    }
    Ok(())
}

pub(super) fn order(sort_order: SortOrder) -> Option<&'static str> {
    match sort_order {
        SortOrder::Unspecified => None,
        SortOrder::Ascending => Some("asc"),
        SortOrder::Descending => Some("desc"),
    }
}

/// The query's filters. Every group must match: the first holds the single-valued rules, then
/// comes one "any" group per filter with several choices.
pub(super) fn groups(query: &ProviderCatalogQuery) -> Vec<Value> {
    let mut all = Vec::new();
    let mut any = Vec::new();
    let mut choice = |field: &str, op: &str, values: Vec<Value>| {
        let mut rules: Vec<Value> = values
            .into_iter()
            .map(|value| json!({ "field": field, "op": op, "value": value }))
            .collect();
        match rules.len() {
            0 => {}
            1 => all.append(&mut rules),
            _ => any.push(json!({ "match": "any", "rules": rules })),
        }
    };
    let trimmed = |values: &[String]| values.iter().map(|value| value.trim().into()).collect();

    choice("genre", "contains", trimmed(&query.genres));
    choice("studio", "is", trimmed(&query.studios));
    if let (Some(min), Some(max)) = (query.min_premiere_date, query.max_premiere_date) {
        choice(
            "release_date",
            "between",
            vec![json!([min.to_string(), max.to_string()])],
        );
    }
    if let Some(date) = query.min_date_last_saved {
        let range = added_since_range(date, &TimeZone::system());
        choice("added_at", "between", vec![json!(range)]);
    }
    if query.min_community_rating > 0.0 {
        choice(
            "rating_imdb",
            "gte",
            vec![number(query.min_community_rating)],
        );
    }
    if let Some(resolution) = query.resolution {
        let classes = resolution_classes(resolution);
        choice(
            "resolution",
            "is",
            classes.iter().map(|class| json!(class)).collect(),
        );
    }
    choice(
        "year",
        "is",
        query.years.iter().map(|year| json!(year)).collect(),
    );
    if query.unwatched_only || query.watched != TriState::Any {
        let watched = !query.unwatched_only && query.watched == TriState::Yes;
        choice("watched", "is", vec![json!(watched)]);
    }
    if query.favorite != TriState::Any {
        choice(
            "favorited",
            "is",
            vec![json!(query.favorite == TriState::Yes)],
        );
    }
    let mut types: Vec<Value> = Vec::new();
    for name in &query.include_item_types {
        let wire = json!(item_type(name));
        if !types.contains(&wire) {
            types.push(wire);
        }
    }
    choice("type", "is", types);

    if !all.is_empty() {
        any.insert(0, json!({ "match": "all", "rules": all }));
    }
    any
}
