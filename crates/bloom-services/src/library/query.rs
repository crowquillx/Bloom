//! What a library page asks for.

use std::cmp::Ordering;

use bloom_models::jiff::civil::Date;
use bloom_models::provider::{ProviderCatalogTriState, ResolutionFilter, SeriesStatusFilter};
use bloom_models::text::case_fold;
use bloom_models::{LibrarySort, SortOrder};

pub type TriState = ProviderCatalogTriState;

/// A page of the items under a library, series or season.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemQuery {
    pub parent_id: String,
    pub start_index: i32,
    /// 0 for the provider's default.
    pub limit: i32,
    pub search_term: String,
    pub genres: Vec<String>,
    pub tags: Vec<String>,
    pub studios: Vec<String>,
    pub min_premiere_date: Option<Date>,
    pub max_premiere_date: Option<Date>,
    pub added_since: Option<Date>,
    pub watched: TriState,
    pub favorite: TriState,
    pub min_community_rating: f64,
    pub years: Vec<i32>,
    pub series_status: Option<SeriesStatusFilter>,
    pub resolution: Option<ResolutionFilter>,
    pub sort_by: LibrarySort,
    pub sort_order: SortOrder,
    /// `Movie`, `Series`, `Season` or `Episode`.
    pub include_item_types: Vec<String>,
    pub recursive: bool,
    pub include_heavy_fields: bool,
    /// Answer `NotModified` when nothing changed since the last read of the same page.
    pub use_cache_validation: bool,
}

impl Default for ItemQuery {
    fn default() -> Self {
        Self {
            parent_id: String::new(),
            start_index: 0,
            limit: 0,
            search_term: String::new(),
            genres: Vec::new(),
            tags: Vec::new(),
            studios: Vec::new(),
            min_premiere_date: None,
            max_premiere_date: None,
            added_since: None,
            watched: TriState::Any,
            favorite: TriState::Any,
            min_community_rating: 0.0,
            years: Vec::new(),
            series_status: None,
            resolution: None,
            sort_by: LibrarySort::LibraryOrder,
            sort_order: SortOrder::Unspecified,
            include_item_types: Vec::new(),
            recursive: false,
            include_heavy_fields: true,
            use_cache_validation: false,
        }
    }
}

impl ItemQuery {
    /// Names the list this page is part of, whatever the page. The library cache on disk is keyed
    /// by it, so its text must not change.
    pub fn dataset_key(&self) -> String {
        let date = |date: Option<Date>| date.map(|date| date.to_string()).unwrap_or_default();
        let list = |values: &[String]| sorted(values).join("|");
        let years: Vec<String> = self.years.iter().filter(|year| **year > 0).map(i32::to_string).collect();
        let sort = match self.sort_by {
            LibrarySort::LibraryOrder => "libraryOrder",
            sort => sort.as_str(),
        };
        [
            format!("parent={}", self.parent_id),
            format!("search={}", self.search_term.trim()),
            format!("genres={}", list(&self.genres)),
            format!("tags={}", list(&self.tags)),
            format!("studios={}", list(&self.studios)),
            format!("minPremiere={}", date(self.min_premiere_date)),
            format!("maxPremiere={}", date(self.max_premiere_date)),
            format!("minAdded={}", date(self.added_since)),
            format!("watched={}", tri_state(self.watched)),
            format!("favorite={}", tri_state(self.favorite)),
            format!("rating={:.1}", self.min_community_rating),
            format!("years={}", list(&years)),
            format!("seriesStatus={}", self.series_status.map_or("", SeriesStatusFilter::as_str)),
            format!("resolution={}", self.resolution.map_or("", ResolutionFilter::as_str)),
            format!("sort={sort}"),
            format!("order={}", self.sort_order.as_str()),
            format!("types={}", list(&self.include_item_types)),
            format!("recursive={}", i32::from(self.recursive)),
        ]
        .join(";")
    }
}

fn tri_state(state: TriState) -> &'static str {
    match state {
        TriState::Yes => "yes",
        TriState::No => "no",
        TriState::Any => "any",
    }
}

/// Each value once, in the order a reader expects.
pub(super) fn sorted(values: &[String]) -> Vec<String> {
    let mut values: Vec<String> = values.iter().filter(|value| !value.is_empty()).cloned().collect();
    values.sort_by(|a, b| by_name(a, b));
    values.dedup();
    values
}

pub(super) fn by_name(a: &str, b: &str) -> Ordering {
    // Lower case first among equals, as in most collations.
    case_fold(a).cmp(&case_fold(b)).then_with(|| b.cmp(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn movies() -> ItemQuery {
        ItemQuery { parent_id: "library".into(), include_item_types: vec!["Movie".into()], ..ItemQuery::default() }
    }

    #[test]
    fn dataset_key_separates_search_filter_and_sort() {
        let base = movies();
        let searched = ItemQuery { search_term: "matrix".into(), ..base.clone() };
        let filtered = ItemQuery { genres: vec!["Action".into()], ..base.clone() };
        let ordered =
            ItemQuery { sort_by: LibrarySort::ReleaseDate, sort_order: SortOrder::Descending, ..base.clone() };
        let keys = [base, searched, filtered, ordered].map(|query| query.dataset_key());
        for (index, key) in keys.iter().enumerate() {
            assert!(!keys[..index].contains(key), "{key}");
        }
    }

    #[test]
    fn dataset_key_ignores_pagination_and_heavy_fields() {
        let first =
            ItemQuery { parent_id: "library".into(), limit: 50, search_term: "show".into(), ..ItemQuery::default() };
        for other in [
            ItemQuery { start_index: 50, ..first.clone() },
            ItemQuery { limit: 0, ..first.clone() },
            ItemQuery { limit: 100, ..first.clone() },
            ItemQuery { include_heavy_fields: false, ..first.clone() },
        ] {
            assert_eq!(first.dataset_key(), other.dataset_key());
        }
    }

    #[test]
    fn dataset_key_text_is_the_one_on_disk() {
        let query = ItemQuery {
            genres: vec!["Drama".into(), "action".into(), "Drama".into()],
            years: vec![2020, 0],
            watched: TriState::No,
            min_community_rating: 7.0,
            added_since: Some(bloom_models::jiff::civil::date(2026, 1, 2)),
            resolution: Some(ResolutionFilter::Uhd),
            ..movies()
        };
        assert_eq!(
            query.dataset_key(),
            "parent=library;search=;genres=action|Drama;tags=;studios=;minPremiere=;maxPremiere=;minAdded=2026-01-02;\
             watched=no;favorite=any;rating=7.0;years=2020;seriesStatus=;resolution=4k;sort=libraryOrder;order=;\
             types=Movie;recursive=0"
        );
    }
}
