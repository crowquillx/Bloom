//! Combining the answers of a merged space's sources. The same title on two servers stays twice:
//! each copy has its own watched state.

use std::cmp::Reverse;

use bloom_models::dates::parse_epoch_ms;
use bloom_models::{LibraryView, MediaItem};

/// What one source answered. Its items already name their connection.
#[derive(Clone, Debug)]
pub struct SourceResult<T> {
    pub connection_id: String,
    /// The source's name in the space.
    pub label: String,
    /// The place of the source in the space, lowest first.
    pub priority: i32,
    /// `None` when the read failed. Other sources still show.
    pub items: Option<Vec<T>>,
}

/// Something a card or menu can mark with its source's name.
pub trait Labelled {
    fn set_source_label(&mut self, label: &str);
}

impl Labelled for MediaItem {
    fn set_source_label(&mut self, label: &str) {
        self.source_label = label.into();
    }
}

impl Labelled for LibraryView {
    fn set_source_label(&mut self, label: &str) {
        self.source_label = label.into();
    }
}

/// Source after source, each in its own order: libraries.
pub fn merge_in_order<T: Labelled>(sources: Vec<SourceResult<T>>) -> Vec<T> {
    healthy(sources)
        .into_iter()
        .flat_map(|(_, items)| items)
        .collect()
}

/// The first of each source, then the second of each: search results. Relevance cannot be
/// compared between servers, only the rank within one.
pub fn merge_by_rank<T: Labelled>(sources: Vec<SourceResult<T>>) -> Vec<T> {
    interleave(healthy(sources).into_iter().map(|(_, items)| items))
}

/// Most recently played first: Next Up. Items without a date come last. Ties go by source, then
/// by the source's own order.
pub fn merge_by_recency(sources: Vec<SourceResult<MediaItem>>) -> Vec<MediaItem> {
    let mut ranked = Vec::new();
    for (priority, items) in healthy(sources) {
        for (rank, item) in items.into_iter().enumerate() {
            let played = parse_epoch_ms(&item.user_state.last_played_at);
            ranked.push(((Reverse(played), priority, rank), item));
        }
    }
    ranked.sort_by(|(a, left), (b, right)| a.cmp(b).then_with(|| left.media.cmp(&right.media)));
    ranked.into_iter().map(|(_, item)| item).collect()
}

/// One item of each list in turn.
pub(crate) fn interleave<T>(lists: impl IntoIterator<Item = Vec<T>>) -> Vec<T> {
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    let mut merged = Vec::new();
    loop {
        let before = merged.len();
        merged.extend(lists.iter_mut().filter_map(Iterator::next));
        if merged.len() == before {
            return merged;
        }
    }
}

/// The labelled items of the sources that answered, in the order of the space.
fn healthy<T: Labelled>(mut sources: Vec<SourceResult<T>>) -> Vec<(i32, Vec<T>)> {
    sources.sort_by(|a, b| {
        let priority = a.priority.cmp(&b.priority);
        priority.then_with(|| a.connection_id.cmp(&b.connection_id))
    });
    sources
        .into_iter()
        .filter_map(|source| {
            let mut items = source.items?;
            for item in &mut items {
                item.set_source_label(&source.label);
            }
            Some((source.priority, items))
        })
        .collect()
}
