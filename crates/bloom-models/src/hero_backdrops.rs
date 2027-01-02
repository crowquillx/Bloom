//! The backdrops a detail page's hero cycles through.

use std::collections::HashSet;

use crate::artwork::{ArtworkKind, ArtworkRef, ArtworkSet};

/// Most backdrops one hero cycles through.
pub const MAX_BACKDROPS: usize = 8;

/// The title's own backdrops: the main one, then the others by index, each image once, at most
/// `limit`. One owned by another item (an episode's series backdrop) is left out. Empty without a
/// main backdrop.
pub fn refs(artwork: &ArtworkSet, limit: usize) -> Vec<ArtworkRef> {
    let Some(main) = &artwork.backdrop else {
        return Vec::new();
    };
    if limit == 0 || main.connection_id.is_empty() || main.item_id.is_empty() {
        return Vec::new();
    }
    let mut others: Vec<&ArtworkRef> = artwork
        .all
        .iter()
        .filter(|other| {
            other.kind == ArtworkKind::Backdrop
                && other.connection_id == main.connection_id
                && other.item_id == main.item_id
                && other.owner_kind == main.owner_kind
        })
        .collect();
    others.sort_by_key(|other| other.index);

    // Two positions may hold the same image; it is shown once.
    let mut seen = HashSet::new();
    let mut seen_tags = HashSet::new();
    std::iter::once(main)
        .chain(others)
        .filter(|image| {
            let new_position = seen.insert((image.index, image.tag.as_str()));
            new_position && (image.tag.is_empty() || seen_tags.insert(image.tag.as_str()))
        })
        .take(limit)
        .cloned()
        .collect()
}
