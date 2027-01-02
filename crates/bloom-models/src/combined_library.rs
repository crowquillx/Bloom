//! Merges several libraries' sorted pages into one list ("All Movies").

use std::cmp::Ordering;
use std::collections::VecDeque;

use crate::dates::parse_epoch_ms;
use crate::library::{LibrarySort, SortOrder};
use crate::media::MediaItem;
use crate::text::case_fold;

#[derive(Debug, Default)]
struct Source {
    library_id: String,
    buffer: VecDeque<MediaItem>,
    next_offset: usize,
    total: usize,
    exhausted: bool,
    requested: bool,
    /// An item with a value for the sort has been taken from here.
    past_known: bool,
}

/// Providers page one library at a time. The caller fetches the pages this cursor asks for
/// ([`Self::libraries_needing_pages`]) and hands them back ([`Self::add_page`]); [`Self::take`]
/// returns items in the combined order. An item is released only once every library that still has
/// items has one buffered, so the order never changes as pages arrive.
#[derive(Debug, Default)]
pub struct CombinedLibraryCursor {
    sources: Vec<Source>,
    sort: LibrarySort,
    descending: bool,
    random_cursor: usize,
}

impl CombinedLibraryCursor {
    pub fn new<S: AsRef<str>>(library_ids: &[S], sort: LibrarySort, order: SortOrder) -> Self {
        let mut sources: Vec<Source> = Vec::new();
        for id in library_ids.iter().map(AsRef::as_ref) {
            if !id.is_empty() && sources.iter().all(|source| source.library_id != id) {
                sources.push(Source {
                    library_id: id.to_owned(),
                    ..Source::default()
                });
            }
        }
        Self {
            sources,
            sort,
            descending: order == SortOrder::Descending,
            random_cursor: 0,
        }
    }

    /// Libraries whose next page is needed before more items can be taken. Each is reported once
    /// until its page arrives or fails.
    pub fn libraries_needing_pages(&mut self) -> Vec<String> {
        self.sources
            .iter_mut()
            .filter(|source| !source.exhausted && !source.requested && source.buffer.is_empty())
            .map(|source| {
                source.requested = true;
                source.library_id.clone()
            })
            .collect()
    }

    /// Offset of the next page to request for a library.
    pub fn next_offset(&self, library_id: &str) -> usize {
        self.sources
            .iter()
            .find(|source| source.library_id == library_id)
            .map_or(0, |source| source.next_offset)
    }

    /// Records a page. An empty one, or one that reaches `total`, ends the library.
    pub fn add_page(&mut self, library_id: &str, items: Vec<MediaItem>, total: usize) {
        let Some(source) = self.source_mut(library_id) else {
            return;
        };
        source.requested = false;
        source.total = total;
        source.next_offset += items.len();
        source.exhausted |= items.is_empty() || source.next_offset >= total;
        source.buffer.extend(items);
    }

    /// Ends a library whose page failed, so the others can still be merged. Only what arrived can
    /// be shown, so its total shrinks to that.
    pub fn page_failed(&mut self, library_id: &str) {
        let Some(source) = self.source_mut(library_id) else {
            return;
        };
        source.requested = false;
        source.exhausted = true;
        source.total = source.next_offset;
    }

    /// Up to `count` items in combined order; fewer when a library needs another page first.
    pub fn take(&mut self, count: usize) -> Vec<MediaItem> {
        let mut taken = Vec::new();
        while taken.len() < count {
            let Some(chosen) = self.next_source() else {
                break;
            };
            let item = self.sources[chosen].buffer.pop_front();
            self.sources[chosen].past_known |= item.as_ref().is_some_and(|item| is_known(item, self.sort));
            taken.extend(item);
        }
        taken
    }

    fn next_source(&mut self) -> Option<usize> {
        let waiting = self
            .sources
            .iter()
            .any(|source| source.buffer.is_empty() && !source.exhausted);
        let candidates: Vec<usize> = (0..self.sources.len())
            .filter(|&index| !self.sources[index].buffer.is_empty())
            .collect();
        if self.sort == LibrarySort::Random {
            // Shuffled pages interleave; there is no order to preserve.
            let chosen = *candidates.get(self.random_cursor % candidates.len().max(1))?;
            self.random_cursor += 1;
            return Some(chosen);
        }
        if waiting {
            return None;
        }
        candidates.into_iter().reduce(|best, candidate| {
            let head = |index: usize| &self.sources[index].buffer[0];
            let order = self.place(candidate).cmp(&self.place(best))
                .then_with(|| compare(head(candidate), head(best), self.sort, self.descending));
            if order.is_lt() { candidate } else { best }
        })
    }

    /// Where a library's next item belongs among the others'. Servers put titles without a date or a
    /// runtime either first or last, and which it is shows in what came before them.
    fn place(&self, index: usize) -> Place {
        let source = &self.sources[index];
        match (is_known(&source.buffer[0], self.sort), source.past_known) {
            (true, _) => Place::Sorted,
            (false, false) => Place::First,
            (false, true) => Place::Last,
        }
    }

    /// The sum of every library's total once its first page arrived.
    pub fn total_count(&self) -> usize {
        self.sources.iter().map(|source| source.total).sum()
    }

    /// Every library has delivered and drained all of its items.
    pub fn finished(&self) -> bool {
        self.sources
            .iter()
            .all(|source| source.exhausted && source.buffer.is_empty())
    }

    pub fn library_ids(&self) -> impl Iterator<Item = &str> {
        self.sources.iter().map(|source| source.library_id.as_str())
    }

    /// Whether items carry the key this sort compares. No field holds when a series last gained an
    /// episode.
    pub fn can_merge(sort: LibrarySort) -> bool {
        sort != LibrarySort::RecentlyUpdated
    }

    fn source_mut(&mut self, library_id: &str) -> Option<&mut Source> {
        self.sources
            .iter_mut()
            .find(|source| source.library_id == library_id)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place { First, Sorted, Last }

/// Whether the item has the value this sort goes by.
fn is_known(item: &MediaItem, sort: LibrarySort) -> bool {
    let dated = |text: &str| parse_epoch_ms(text).is_some();
    match sort {
        LibrarySort::ReleaseDate => dated(&item.premiere_date),
        LibrarySort::DatePlayed => dated(&item.user_state.last_played_at),
        LibrarySort::DateAdded => dated(&item.date_added),
        LibrarySort::Runtime => item.duration_ms > 0,
        _ => true,
    }
}

/// How two items sort under a Bloom sort key. Title breaks ties, and is the whole order for title
/// and library order.
fn compare(a: &MediaItem, b: &MediaItem, sort: LibrarySort, descending: bool) -> Ordering {
    let primary = compare_key(a, b, sort);
    if primary.is_ne() {
        return if descending {
            primary.reverse()
        } else {
            primary
        };
    }
    let title = title_key(a).cmp(&title_key(b));
    let title_is_the_order = matches!(sort, LibrarySort::LibraryOrder | LibrarySort::Title);
    if descending && title_is_the_order {
        title.reverse()
    } else {
        title
    }
}

fn compare_key(a: &MediaItem, b: &MediaItem, sort: LibrarySort) -> Ordering {
    let date = parse_epoch_ms;
    match sort {
        LibrarySort::ReleaseDate => date(&a.premiere_date).cmp(&date(&b.premiere_date)),
        LibrarySort::DatePlayed => {
            date(&a.user_state.last_played_at).cmp(&date(&b.user_state.last_played_at))
        }
        LibrarySort::DateAdded => date(&a.date_added).cmp(&date(&b.date_added)),
        LibrarySort::Rating => a
            .community_rating
            .partial_cmp(&b.community_rating)
            .unwrap_or(Ordering::Equal),
        LibrarySort::Year => a.production_year.cmp(&b.production_year),
        LibrarySort::Runtime => a.duration_ms.cmp(&b.duration_ms),
        _ => Ordering::Equal,
    }
}

fn title_key(item: &MediaItem) -> String {
    case_fold(if item.sort_name.is_empty() {
        &item.name
    } else {
        &item.sort_name
    })
}
