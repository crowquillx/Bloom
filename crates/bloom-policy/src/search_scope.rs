//! Searching only some of a source's libraries. Servers search one library or all of them, so
//! this takes one search per library.

use std::collections::HashSet;

use bloom_models::{LibraryView, MediaItem};

use crate::merge::interleave;

/// The libraries to search, in their given order.
pub fn searchable_library_ids(views: &[LibraryView], excluded: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in views.iter().map(LibraryView::library_id) {
        let is_known = |known: &[String]| known.iter().any(|known| known == id);
        if !id.is_empty() && !is_known(excluded) && !is_known(&ids) {
            ids.push(id.to_owned());
        }
    }
    ids
}

/// The first result of each library, then the second of each. An item found in two libraries
/// shows once. No `limit` keeps everything.
pub fn merge_library_results(
    per_library: Vec<Vec<MediaItem>>,
    limit: Option<usize>,
) -> Vec<MediaItem> {
    let mut merged = interleave(per_library);
    let mut seen = HashSet::new();
    merged.retain(|item| item.item_id().is_empty() || seen.insert(item.item_id().to_owned()));
    merged.truncate(limit.unwrap_or(usize::MAX));
    merged
}
