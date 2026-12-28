//! Home's personalised movie rows (Jellyfin).
//!
//! Jellyfin recommends movies per library in categories: a reason and the title or person it
//! starts from. Home reads each visible movie library and shows the categories as rows.

use std::collections::{HashMap, HashSet};

use crate::library::MediaRow;
use crate::media::MediaItem;
use crate::text::case_fold;

/// Rows a Home read keeps, at most.
pub const MAX_ROWS: usize = 8;
/// Cards per row, at most (also what Home asks each category for).
pub const MAX_ITEMS: usize = 15;
/// Categories Home asks each library for.
pub const CATEGORIES_PER_LIBRARY: usize = 4;
/// Item IDs per library membership read, which keeps the request line short.
pub const MEMBERSHIP_BATCH_SIZE: usize = CATEGORIES_PER_LIBRARY * MAX_ITEMS;
/// How long a read is reused. The server picks its seed titles at random, so every read reshuffles
/// the rows.
pub const CACHE_LIFETIME_MS: i64 = 45 * 60 * 1000;
/// Section IDs of these rows start with this.
pub const SECTION_ID_PREFIX: &str = "bloom:recommendations:";

open_enum! {
    /// Jellyfin's `RecommendationType`.
    pub enum RecommendationType {
        SimilarToRecentlyPlayed => "SimilarToRecentlyPlayed",
        SimilarToLikedItem => "SimilarToLikedItem",
        HasDirectorFromRecentlyPlayed => "HasDirectorFromRecentlyPlayed",
        HasActorFromRecentlyPlayed => "HasActorFromRecentlyPlayed",
        HasLikedDirector => "HasLikedDirector",
        HasLikedActor => "HasLikedActor",
    }
}

impl RecommendationType {
    pub fn is_similar(&self) -> bool {
        matches!(
            self,
            Self::SimilarToRecentlyPlayed | Self::SimilarToLikedItem
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Category {
    pub recommendation_type: RecommendationType,
    pub baseline_item_name: String,
    pub items: Vec<MediaItem>,
}

impl Category {
    fn identity(&self) -> String {
        format!(
            "{}:{}",
            self.recommendation_type,
            case_fold(self.baseline_item_name.trim())
        )
    }

    /// The item IDs, sorted: the same items in any order match.
    fn item_list(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self
            .items
            .iter()
            .map(MediaItem::item_id)
            .filter(|id| !id.is_empty())
            .collect();
        ids.sort_unstable();
        ids
    }
}

/// What [`rows`] keeps.
#[derive(Clone, Debug)]
pub struct Filter {
    /// The server's "similar to" categories compare with their baseline ([`similar_rows_work`]).
    pub similar_rows_work: bool,
    /// Items in the libraries Home shows. The server finds similar titles in every library the
    /// user may open, so with a list every other item is dropped.
    pub allowed_item_ids: Option<HashSet<String>>,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            similar_rows_work: true,
            allowed_item_ids: None,
        }
    }
}

/// Whether a Jellyfin server of this version fills "similar to" categories with titles like the
/// baseline. 10.11 queries them without it, so each lists the same arbitrary movies; 10.10 and
/// older and 12.0 and newer compare. An unreadable version answers false.
pub fn similar_rows_work(server_version: &str) -> bool {
    let mut parts = server_version.trim().split('.').map_while(|part| {
        let digits = part.bytes().take_while(u8::is_ascii_digit).count();
        part[..digits].parse::<u32>().ok()
    });
    let Some(major) = parts.next() else {
        return false;
    };
    let minor = parts.next().unwrap_or(0);
    major >= 12 || (major == 10 && minor <= 10)
}

/// Whether a read fetched at `fetched_at_ms` may still be shown. 0 means it must be repeated.
pub fn cache_fresh(fetched_at_ms: i64, now_ms: i64) -> bool {
    fetched_at_ms > 0 && now_ms >= fetched_at_ms && now_ms - fetched_at_ms < CACHE_LIFETIME_MS
}

/// The ID of every item in the categories, once, in order.
pub fn item_ids(categories_by_library: &[Vec<Category>]) -> Vec<String> {
    let mut seen = HashSet::new();
    categories_by_library
        .iter()
        .flatten()
        .flat_map(|category| &category.items)
        .map(MediaItem::item_id)
        .filter(|id| !id.is_empty() && seen.insert(*id))
        .map(str::to_owned)
        .collect()
}

/// The row title, or `None` for an unknown type or a blank baseline name.
pub fn title(recommendation_type: &RecommendationType, baseline_item_name: &str) -> Option<String> {
    let baseline = baseline_item_name.trim();
    if baseline.is_empty() {
        return None;
    }
    let reason = match recommendation_type {
        RecommendationType::SimilarToRecentlyPlayed => "Because you watched",
        RecommendationType::SimilarToLikedItem => "More like",
        RecommendationType::HasDirectorFromRecentlyPlayed
        | RecommendationType::HasLikedDirector => "Directed by",
        RecommendationType::HasActorFromRecentlyPlayed | RecommendationType::HasLikedActor => {
            "Starring"
        }
        RecommendationType::Other(_) => return None,
    };
    Some(format!("{reason} {baseline}"))
}

/// The rows for the categories of each library, in library order and then the server's.
///
/// Only allowed movies are kept, once per row. "Similar to" categories are dropped when the filter
/// says they do not work, or when their items are exactly those of a category with another title,
/// which is what a server that ignores the baseline answers. The same reason and baseline from a
/// second library adds to the first row. Rows without a title or cards are dropped.
pub fn rows(categories_by_library: &[Vec<Category>], filter: &Filter) -> Vec<MediaRow> {
    let mut identities_by_items: HashMap<Vec<&str>, HashSet<String>> = HashMap::new();
    for category in categories_by_library.iter().flatten() {
        let items = category.item_list();
        if !items.is_empty() {
            identities_by_items
                .entry(items)
                .or_default()
                .insert(category.identity());
        }
    }
    let ignores_baseline = |category: &Category| {
        identities_by_items
            .get(&category.item_list())
            .is_some_and(|titles| titles.len() > 1)
    };
    let allowed = |item: &MediaItem| {
        item.is_movie()
            && !item.item_id().is_empty()
            && filter
                .allowed_item_ids
                .as_ref()
                .is_none_or(|ids| ids.contains(item.item_id()))
    };

    let mut rows: Vec<MediaRow> = Vec::new();
    for category in categories_by_library.iter().flatten() {
        let Some(title) = title(&category.recommendation_type, &category.baseline_item_name) else {
            continue;
        };
        if category.recommendation_type.is_similar()
            && (!filter.similar_rows_work || ignores_baseline(category))
        {
            continue;
        }
        let mut movies = category
            .items
            .iter()
            .filter(|item| allowed(item))
            .peekable();
        if movies.peek().is_none() {
            continue;
        }
        let section_id = format!("{SECTION_ID_PREFIX}{}", category.identity());
        let slot = match rows.iter().position(|row| row.section_id == section_id) {
            Some(slot) => slot,
            None if rows.len() >= MAX_ROWS => continue,
            None => {
                rows.push(MediaRow {
                    section_id,
                    title,
                    ..MediaRow::default()
                });
                rows.len() - 1
            }
        };
        let row = &mut rows[slot];
        for movie in movies {
            if row.items.len() >= MAX_ITEMS {
                break;
            }
            if row.items.iter().all(|item| item.media != movie.media) {
                row.items.push(movie.clone());
            }
        }
    }
    rows
}
