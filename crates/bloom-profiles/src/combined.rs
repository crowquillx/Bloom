//! Several libraries of one server as one list: the combined Movies and Series pages.

use std::collections::BTreeMap;
use std::thread;

use bloom_config::logging::category::LIBRARY;
use bloom_models::combined_library::CombinedLibraryCursor;
use bloom_models::provider::ProviderLibraryQueryCapabilities;
use bloom_models::text::case_fold;
use bloom_models::{FilterOptions, LibraryFilter, LibraryKind, LibrarySort, MediaItem, SortOrder};
use bloom_services::library::{ItemPage, ItemQuery, TriState};
use bloom_services::{Library, ServiceError};

type Result<T, E = ServiceError> = std::result::Result<T, E>;

/// The next items of a combined list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CombinedPage {
    pub items: Vec<MediaItem>,
    /// How many titles the list has, as far as known. Exact once `finished`.
    pub total: usize,
    pub finished: bool,
}

/// Merges the sorted lists of several libraries of one connection, page by page. The order never
/// changes as pages arrive.
pub struct CombinedLibrary {
    library: Library,
    library_ids: Vec<String>,
    query: ItemQuery,
    cursor: CombinedLibraryCursor,
    shown: usize,
}

impl CombinedLibrary {
    /// `query` holds the sort, the filters and the search; the rest is set here. What the page
    /// does not support is left out. Library order means nothing across libraries, so it becomes
    /// title.
    pub fn new(library: Library, kind: LibraryKind, library_ids: &[String], query: ItemQuery) -> Self {
        let supported = supported_query(&library.query_capabilities(), kind, true);
        let mut query = drop_unsupported(query, &supported);
        if query.sort_by == LibrarySort::LibraryOrder {
            query.sort_by = LibrarySort::Title;
        }
        // Servers differ in a sort's natural direction, and all lists must run the same way.
        if query.sort_order == SortOrder::Unspecified && query.sort_by != LibrarySort::Random {
            query.sort_order = SortOrder::Ascending;
        }
        let query = ItemQuery {
            include_item_types: item_types(kind),
            recursive: true,
            include_heavy_fields: false,
            use_cache_validation: false,
            ..query
        };
        let cursor = CombinedLibraryCursor::new(library_ids, query.sort_by, query.sort_order);
        Self { library, library_ids: library_ids.to_vec(), query, cursor, shown: 0 }
    }

    /// Up to `count` more items; fewer only at the end. Blocks. A library that fails ends early
    /// and the others go on; it is an error only when nothing could be read at all.
    pub fn next(&mut self, count: usize) -> Result<CombinedPage> {
        let mut items = Vec::new();
        let mut failure = None;
        while items.len() < count {
            let taken = self.cursor.take(count - items.len());
            let stuck = taken.is_empty();
            items.extend(taken.into_iter().filter(|item| !is_empty_series(item)));
            if stuck {
                let needed = self.cursor.libraries_needing_pages();
                if needed.is_empty() {
                    break;
                }
                failure = self.read_pages(&needed, count - items.len())?.or(failure);
            }
        }
        self.shown += items.len();
        let finished = self.cursor.finished();
        match failure {
            Some(error) if finished && self.shown == 0 && self.cursor.total_count() == 0 => Err(error),
            _ => {
                let total = if finished { self.shown } else { self.cursor.total_count().max(self.shown) };
                Ok(CombinedPage { items, total, finished })
            }
        }
    }

    /// Reads the next page of each library side by side. Returns the last failure, or fails when
    /// the session is over.
    fn read_pages(&mut self, library_ids: &[String], wanted: usize) -> Result<Option<ServiceError>> {
        // Each page covers what is still wanted, so one round usually fills it.
        let limit = wanted.clamp(50, 200) as i32;
        let queries: Vec<ItemQuery> = library_ids
            .iter()
            .map(|id| ItemQuery {
                parent_id: id.clone(),
                start_index: self.cursor.next_offset(id).try_into().unwrap_or(i32::MAX),
                limit,
                ..self.query.clone()
            })
            .collect();
        let library = &self.library;
        let pages = each(&queries, |query| {
            let page = library.items(query)?.changed();
            page.ok_or_else(|| ServiceError::InvalidResponse(String::new()))
        });
        let mut failure = None;
        for (id, page) in library_ids.iter().zip(pages) {
            match page {
                Ok(ItemPage { items, total, .. }) => {
                    self.cursor.add_page(id, items, total.try_into().unwrap_or(0));
                }
                Err(ServiceError::SessionChanged) => return Err(ServiceError::SessionChanged),
                Err(error) => {
                    log::warn!(target: LIBRARY, "A library is missing from the combined list: {error}");
                    self.cursor.page_failed(id);
                    failure = Some(error);
                }
            }
        }
        Ok(failure)
    }

    /// The genres, tags and studios of all libraries together, sorted. Blocks. A library that
    /// fails is left out.
    pub fn filter_options(&self) -> FilterOptions {
        let types = &self.query.include_item_types;
        let answers = each(&self.library_ids, |id| self.library.filter_options(id, types, true));
        let answers: Vec<_> = answers.into_iter().filter_map(Result::ok).collect();
        let union = |of: fn(&FilterOptions) -> &Vec<String>| {
            let names = answers.iter().flat_map(of).map(|name| ((case_fold(name), name.clone()), ()));
            names.collect::<BTreeMap<_, _>>().into_keys().map(|(_, name)| name).collect()
        };
        FilterOptions {
            genres: union(|options| &options.genres),
            tags: union(|options| &options.tags),
            studios: union(|options| &options.studios),
            ..FilterOptions::default()
        }
    }
}

/// The sorts and filters of a provider that fit one kind of library. A `combined` page can sort
/// only by what its items carry.
pub fn supported_query(
    provider: &ProviderLibraryQueryCapabilities,
    kind: LibraryKind,
    combined: bool,
) -> ProviderLibraryQueryCapabilities {
    let series = kind == LibraryKind::Series;
    let mut supported = provider.clone();
    supported.sorts.retain(|sort| {
        let fits = if series {
            !provider.series_excluded_sorts.contains(sort)
        } else {
            // Only a series gains episodes.
            *sort != LibrarySort::RecentlyUpdated
        };
        fits && (!combined || CombinedLibraryCursor::can_merge(*sort))
    });
    let foreign = if series { LibraryFilter::Resolution } else { LibraryFilter::SeriesStatus };
    supported.filters.retain(|filter| *filter != foreign);
    supported
}

/// Resets a sort or filter kept from another connection or kind of library, instead of sending it
/// to a server that refuses it.
pub fn drop_unsupported(mut query: ItemQuery, supported: &ProviderLibraryQueryCapabilities) -> ItemQuery {
    if !supported.sorts.contains(&query.sort_by) && query.sort_by != LibrarySort::LibraryOrder {
        query.sort_by = LibrarySort::LibraryOrder;
        query.sort_order = SortOrder::Unspecified;
    }
    for filter in LibraryFilter::ALL.iter().filter(|filter| !supported.filters.contains(filter)) {
        match filter {
            LibraryFilter::Genres => query.genres.clear(),
            LibraryFilter::Tags => query.tags.clear(),
            LibraryFilter::Studios => query.studios.clear(),
            LibraryFilter::Watched => query.watched = TriState::Any,
            LibraryFilter::Favorite => query.favorite = TriState::Any,
            LibraryFilter::AddedSince => query.added_since = None,
            LibraryFilter::Years => {
                query.years.clear();
                (query.min_premiere_date, query.max_premiere_date) = (None, None);
            }
            LibraryFilter::Rating => query.min_community_rating = 0.0,
            LibraryFilter::SeriesStatus => query.series_status = None,
            LibraryFilter::Resolution => query.resolution = None,
        }
    }
    query
}

fn item_types(kind: LibraryKind) -> Vec<String> {
    vec![if kind == LibraryKind::Series { "Series" } else { "Movie" }.into()]
}

/// A show without any episode is not worth a card.
fn is_empty_series(item: &MediaItem) -> bool {
    item.is_series() && item.child_count == Some(0)
}

/// Reads side by side, and answers in order. A space has a handful of libraries of one kind.
fn each<T: Sync, R: Send>(items: &[T], read: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let read = &read;
    thread::scope(|scope| {
        let threads: Vec<_> = items.iter().map(|item| scope.spawn(move || read(item))).collect();
        let join = |thread: thread::ScopedJoinHandle<'_, R>| {
            thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        };
        threads.into_iter().map(join).collect()
    })
}
