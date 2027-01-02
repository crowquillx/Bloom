//! Orders Home's Continue Watching and Next Up items.
//!
//! Jellyfin answers in-progress items apart from Next Up; Silo sends both in one layout. Home keeps
//! one list and splits it by position.

use std::cmp::Reverse;
use std::collections::HashSet;

use crate::dates::parse_epoch_ms;
use crate::media::MediaItem;

/// Each item once, the first occurrence winning: in-progress items by most recent play, then the
/// rest in their given order. In-progress items without a play date follow the dated ones.
pub fn order(items: impl IntoIterator<Item = MediaItem>) -> Vec<MediaItem> {
    let mut seen = HashSet::new();
    let (mut in_progress, up_next): (Vec<_>, Vec<_>) = items
        .into_iter()
        .filter(|item| !item.item_id().is_empty() && seen.insert(item.media.clone()))
        .partition(|item| item.user_state.position_ms > 0);
    in_progress.sort_by_cached_key(|item| Reverse(parse_epoch_ms(&item.user_state.last_played_at)));
    in_progress.extend(up_next);
    in_progress
}

/// The resume list and Next Up as one Home list.
pub fn combine(resume: Vec<MediaItem>, next_up: Vec<MediaItem>) -> Vec<MediaItem> {
    order(resume.into_iter().chain(next_up))
}
