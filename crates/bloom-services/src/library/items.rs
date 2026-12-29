//! Libraries, their items, and the lists a server picks.

use std::collections::HashMap;
use std::time::Duration;

use bloom_models::jiff::ToSpan;
use bloom_models::jiff::Zoned;
use bloom_models::provider::{
    ProviderCapability, ProviderCatalogOperation as Operation, ProviderCatalogQuery, ProviderCatalogResponse,
    ProviderKind, ProviderLibraryQueryCapabilities,
};
use bloom_models::{FilterOptions, LibraryView, MediaItem, continue_watching, library};
use bloom_rt::parallel;
use serde_json::Value;
use uuid::Uuid;

use super::AT_ONCE;
use super::Library;
use super::query::{ItemQuery, sorted};
use super::request::{Fetched, Patience};
use crate::error::{Result, ServiceError};
use crate::sync::lock;

/// Items read around a random offset where the server picks none itself. Silo caps such a page.
const SAMPLE_WINDOW: i32 = 100;
/// In-progress movies and episodes read beside Next Up.
const RESUME_LIMIT: i32 = 20;
/// Jellyfin's backdrop pages. It does not say whether more follow.
const JELLYFIN_BACKDROP_PAGE: usize = 250;
/// Between two pages of the whole backdrop list, which is read behind everything else.
const BACKDROP_PAUSE: Duration = Duration::from_millis(250);

const MAX_DATASETS: usize = 128;
const MAX_CURSORS: usize = 256;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemPage {
    pub items: Vec<MediaItem>,
    /// As far as the server counted. At least one more than was read while `has_more`.
    pub total: i32,
    pub has_more: bool,
    /// For the next page, where the provider pages by cursor.
    pub next_cursor: String,
}

/// Cursors to later pages of a list, by the index the page starts at. Index 0 holds the cursor of
/// the whole window.
#[derive(Default)]
pub(super) struct PageCursors {
    lists: HashMap<String, List>,
    epoch: u64,
}

#[derive(Default)]
struct List {
    /// A list read again from the start replaces its cursors; answers to older pages do not count.
    epoch: u64,
    cursors: HashMap<i32, String>,
}

impl PageCursors {
    fn begin(&mut self, dataset: &str, start: i32) -> (u64, String, String) {
        if start == 0 || !self.lists.contains_key(dataset) {
            if self.lists.len() >= MAX_DATASETS && !self.lists.contains_key(dataset) {
                self.lists.clear();
            }
            self.epoch += 1;
            self.lists.insert(dataset.to_owned(), List { epoch: self.epoch, cursors: HashMap::new() });
        }
        let list = &self.lists[dataset];
        let cursor = |index| list.cursors.get(&index).cloned().unwrap_or_default();
        (list.epoch, cursor(start), cursor(0))
    }

    fn store(&mut self, dataset: &str, epoch: u64, next: i32, response: &ProviderCatalogResponse) {
        let Some(list) = self.lists.get_mut(dataset).filter(|list| list.epoch == epoch) else { return };
        if list.cursors.len() >= MAX_CURSORS {
            list.cursors.clear();
        }
        for (index, cursor) in [(0, &response.window_cursor), (next, &response.next_cursor)] {
            if !cursor.is_empty() {
                list.cursors.insert(index, cursor.clone());
            }
        }
    }
}

impl Library {
    /// The sorts and filters the provider serves.
    pub fn query_capabilities(&self) -> ProviderLibraryQueryCapabilities {
        self.catalog().library_query_capabilities()
    }

    /// The movie and series libraries. Bloom has no use for any other kind.
    pub fn libraries(&self) -> Result<Vec<LibraryView>> {
        Ok(library::supported_libraries(self.all_libraries()?))
    }

    pub(super) fn all_libraries(&self) -> Result<Vec<LibraryView>> {
        let response = self.read(Operation::Views, &self.query())?;
        let views = self.session.adapter().map_libraries(&response.raw_items, self.connection_id());
        *lock(&self.cache.unsupported_libraries) = Some(library::unsupported_library_ids(&views));
        Ok(views)
    }

    /// One page of a list. Later pages continue where the first one of the same list left off.
    pub fn items(&self, query: &ItemQuery) -> Result<Fetched<ItemPage>> {
        let mut request = self.items_query(query);
        let dataset = query.dataset_key();
        let start = query.start_index;
        let (epoch, cursor, window) = lock(&self.cache.cursors).begin(&dataset, start);
        (request.cursor, request.window_cursor) = (cursor, window);
        let answer = self.fetch(Operation::Items, &request, Patience::default())?;
        Ok(answer.map(|response| {
            let items = self.map_items(&response.raw_items);
            let read = start.saturating_add(count(&items));
            lock(&self.cache.cursors).store(&dataset, epoch, read, &response);
            let total = match response.has_more_present {
                true if response.has_more => response.total.max(read.saturating_add(1)),
                true => read,
                false => response.total,
            };
            ItemPage { items, total, has_more: read < total, next_cursor: response.next_cursor }
        }))
    }

    /// The seasons of a series.
    pub fn seasons(&self, series_id: &str, use_cache_validation: bool) -> Result<Fetched<ItemPage>> {
        self.items(&children(series_id, "Season", use_cache_validation))
    }

    pub fn season_episodes(&self, season_id: &str, use_cache_validation: bool) -> Result<Fetched<ItemPage>> {
        self.items(&children(season_id, "Episode", use_cache_validation))
    }

    pub(super) fn items_query(&self, query: &ItemQuery) -> ProviderCatalogQuery {
        let query = query.clone();
        ProviderCatalogQuery {
            parent_id: query.parent_id,
            start_index: query.start_index,
            limit: query.limit,
            search_term: query.search_term,
            genres: query.genres,
            tags: query.tags,
            studios: query.studios,
            min_premiere_date: query.min_premiere_date,
            max_premiere_date: query.max_premiere_date,
            min_date_last_saved: query.added_since,
            watched: query.watched,
            favorite: query.favorite,
            min_community_rating: query.min_community_rating,
            years: query.years,
            series_status: query.series_status,
            resolution: query.resolution,
            sort_by: query.sort_by,
            sort_order: query.sort_order,
            include_item_types: query.include_item_types,
            recursive: query.recursive,
            include_heavy_fields: query.include_heavy_fields,
            use_cache_validation: query.use_cache_validation,
            ..self.query()
        }
    }

    pub(super) fn map_items(&self, wire: &[Value]) -> Vec<MediaItem> {
        self.session.adapter().map_media_items(wire, self.connection_id())
    }

    pub(super) fn read_items(&self, operation: Operation, query: &ProviderCatalogQuery) -> Result<Vec<MediaItem>> {
        Ok(self.map_items(&self.read(operation, query)?.raw_items))
    }

    pub(super) fn read_page(&self, operation: Operation, query: &ProviderCatalogQuery) -> Result<ItemPage> {
        let response = self.read(operation, query)?;
        Ok(ItemPage {
            items: self.map_items(&response.raw_items),
            total: response.total,
            has_more: response.has_more,
            next_cursor: response.next_cursor,
        })
    }

    /// The genres, tags and studios of a library, sorted. Fails only when nothing could be read.
    pub fn filter_options(&self, parent_id: &str, item_types: &[String], recursive: bool) -> Result<FilterOptions> {
        let answers = parallel::each(&["", "genres", "studios"], AT_ONCE, |facet| {
            let query = ProviderCatalogQuery {
                parent_id: parent_id.to_owned(),
                include_item_types: item_types.to_vec(),
                recursive,
                filter_facet: (*facet).to_owned(),
                ..self.query()
            };
            Ok(self.read(Operation::FilterOptions, &query)?.filters.unwrap_or_default())
        });
        if answers.iter().all(Result::is_err) {
            let error = answers.into_iter().rev().find_map(Result::err);
            return Err(error.unwrap_or_else(ServiceError::unsupported));
        }
        let mut answers = answers.into_iter().map(Result::unwrap_or_default);
        let (all, genres, studios) = (
            answers.next().unwrap_or_default(),
            answers.next().unwrap_or_default(),
            answers.next().unwrap_or_default(),
        );
        // The studio facet is the fuller list; the general answer stands in when it failed.
        let studios = if studios.named_items.is_empty() { &all.studios } else { &studios.named_items };
        Ok(FilterOptions {
            genres: sorted(&[genres.named_items, all.genres].concat()),
            tags: sorted(&all.tags),
            studios: sorted(studios),
            ..FilterOptions::default()
        })
    }

    /// Continue Watching and Next Up as one list, which Home splits by position. Without the
    /// resume list Next Up still shows.
    pub fn next_up(&self) -> Result<Vec<MediaItem>> {
        let cutoff_days = self.config().next_up_cutoff_days();
        let query = ProviderCatalogQuery {
            next_up_rewatching: self.config().next_up_rewatching(),
            next_up_cutoff: (cutoff_days > 0)
                .then(|| Zoned::now().date().checked_sub(cutoff_days.days()).ok())
                .flatten(),
            ..self.query()
        };
        if !self.supports(ProviderCapability::ResumeItems) {
            // One list from the server (Silo's Home layout), kept in its order.
            return self.read_items(Operation::NextUp, &query);
        }
        let (next_up, resume) = parallel::both(
            || self.read_items(Operation::NextUp, &query),
            || self.read_items(Operation::ResumeItems, &ProviderCatalogQuery { limit: RESUME_LIMIT, ..self.query() }),
        );
        Ok(continue_watching::combine(resume.unwrap_or_default(), next_up?))
    }

    pub fn latest(&self, library_id: &str) -> Result<Vec<MediaItem>> {
        self.read_items(Operation::LatestMedia, &self.within(library_id))
    }

    pub(super) fn within(&self, parent_id: &str) -> ProviderCatalogQuery {
        ProviderCatalogQuery { parent_id: parent_id.to_owned(), ..self.query() }
    }

    /// Up to `limit` random titles for backdrops, at least 50.
    pub fn backdrop_items(&self, limit: i32) -> Result<Vec<MediaItem>> {
        let query = ProviderCatalogQuery { limit: limit.clamp(50, 20_000), ..self.query() };
        self.sample(Operation::HomeBackdrops, query)
    }

    /// Every title with a backdrop, page by page. Stops when `page` returns false. A failure
    /// leaves the pages already handed out.
    pub fn all_backdrop_items(&self, mut page: impl FnMut(Vec<MediaItem>) -> bool) -> Result<()> {
        let mut start = 0;
        loop {
            let mut query = ProviderCatalogQuery { start_index: start, ..self.query() };
            // Without an index of its own (Silo) the plain catalog has them too.
            let operation = if self.serves(Operation::HomeBackdrops, &query) {
                Operation::HomeBackdrops
            } else {
                query.include_item_types = titles();
                query.limit = SAMPLE_WINDOW;
                Operation::Items
            };
            let response = self.read(operation, &query)?;
            let read = response.raw_items.len();
            let has_more =
                response.has_more || (self.kind() == ProviderKind::Jellyfin && read == JELLYFIN_BACKDROP_PAGE);
            if read == 0 || !page(self.map_items(&response.raw_items)) || !has_more {
                return Ok(());
            }
            start += read as i32;
            std::thread::sleep(BACKDROP_PAUSE);
        }
    }

    /// Random titles with a backdrop for the screensaver. `None` asks for a good handful.
    pub fn screensaver_items(&self, limit: Option<i32>) -> Result<Vec<MediaItem>> {
        let query = ProviderCatalogQuery { limit: limit.unwrap_or(80).clamp(10, 200), ..self.query() };
        let mut items = self.sample(Operation::ScreensaverItems, query)?;
        items.retain(|item| item.artwork.backdrop.is_some());
        Ok(items)
    }

    pub fn random_items(&self, limit: i32) -> Result<Vec<MediaItem>> {
        self.sample(Operation::RandomItems, ProviderCatalogQuery { limit, ..self.query() })
    }

    /// 1 to 25 random titles for the Home hero, from these libraries or from all of them. Fails
    /// only when every library does.
    pub fn hero_items(&self, limit: i32, library_ids: &[String], unwatched_only: bool) -> Result<Vec<MediaItem>> {
        let limit = limit.clamp(1, 25);
        let libraries = distinct(library_ids);
        let query = |parent_id: &str| ProviderCatalogQuery { limit, unwatched_only, ..self.within(parent_id) };
        if libraries.len() <= 1 {
            let library = libraries.first().map_or("", String::as_str);
            return self.sample(Operation::HeroItems, query(library));
        }
        let answers = parallel::each(&libraries, AT_ONCE, |library| self.sample(Operation::HeroItems, query(library)));
        if let Some(error) = first_error_if_all_failed(&answers) {
            return Err(error);
        }
        Ok(answers.into_iter().flatten().flatten().take(limit as usize).collect())
    }

    /// The overview of each series, empty where it could not be read.
    pub fn series_overviews(&self, series_ids: &[String]) -> HashMap<String, String> {
        let ids = distinct(series_ids);
        let overviews = parallel::each(&ids, AT_ONCE, |id| {
            let response = self.read(Operation::Item, &self.item(id)).ok()?;
            let item = self.session.adapter().map_media_item(&response.raw_item.into(), self.connection_id())?;
            Some(item.overview)
        });
        ids.into_iter().zip(overviews.into_iter().map(Option::unwrap_or_default)).collect()
    }

    /// Random movies and series. Where the server cannot pick them (Silo), counts them, reads one
    /// window at a random offset and shuffles that.
    fn sample(&self, operation: Operation, query: ProviderCatalogQuery) -> Result<Vec<MediaItem>> {
        if self.serves(operation, &query) {
            return self.read_items(operation, &query);
        }
        let mut window = ProviderCatalogQuery {
            parent_id: query.parent_id,
            unwatched_only: query.unwatched_only,
            include_item_types: titles(),
            limit: 1,
            ..self.query()
        };
        let counted = self.read(Operation::Items, &window)?;
        let read = counted.raw_items.len() as i32;
        if counted.total <= read {
            return Ok(self.map_items(&counted.raw_items));
        }
        window.limit = SAMPLE_WINDOW;
        window.start_index = random_below(counted.total - SAMPLE_WINDOW + 1);
        let mut items = self.read(Operation::Items, &window)?.raw_items;
        shuffle(&mut items);
        items.truncate(query.limit.max(1) as usize);
        Ok(self.map_items(&items))
    }
}

fn children(parent_id: &str, item_type: &str, use_cache_validation: bool) -> ItemQuery {
    ItemQuery {
        parent_id: parent_id.to_owned(),
        include_item_types: vec![item_type.to_owned()],
        include_heavy_fields: false,
        use_cache_validation,
        ..ItemQuery::default()
    }
}

pub(super) fn titles() -> Vec<String> {
    vec!["Movie".into(), "Series".into()]
}

pub(super) fn count<T>(items: &[T]) -> i32 {
    items.len().try_into().unwrap_or(i32::MAX)
}

/// The IDs, trimmed, each once.
pub(super) fn distinct(ids: &[String]) -> Vec<String> {
    let mut distinct: Vec<String> = Vec::new();
    for id in ids.iter().map(|id| id.trim()).filter(|id| !id.is_empty()) {
        if !distinct.iter().any(|known| known == id) {
            distinct.push(id.to_owned());
        }
    }
    distinct
}

pub(super) fn first_error_if_all_failed<T>(answers: &[Result<T>]) -> Option<ServiceError> {
    let first = answers.first()?.as_ref().err()?;
    answers.iter().all(Result::is_err).then(|| first.clone())
}

/// 0 up to `end`, which picking titles needs no better source for.
fn random_below(end: i32) -> i32 {
    if end <= 1 { 0 } else { (Uuid::new_v4().as_u128() % end as u128) as i32 }
}

fn shuffle<T>(items: &mut [T]) {
    for last in (1..items.len()).rev() {
        items.swap(last, random_below(last as i32 + 1) as usize);
    }
}
