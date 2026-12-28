//! Collections of a library's movies and series.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bloom_models::provider::{
    ProviderCapability, ProviderCatalogOperation as Operation, ProviderCatalogQuery, ProviderCollectionScope as Scope,
    ProviderKind,
};
use bloom_models::{CollectionKind, LibrarySort, MediaCollection};

use super::items::count;
use super::query::by_name;
use super::{ItemPage, Library};
use crate::error::{Result, ServiceError};
use crate::memo::Memo;
use crate::sync::lock;

const SCAN_LIFETIME: Duration = Duration::from_secs(15 * 60);
const SCAN_PAGE_SIZE: i32 = 1000;
/// A larger library shows every collection of the server instead.
const SCAN_MAX_TITLES: i32 = 8000;
const ID_BATCH: usize = 100;
/// The first Jellyfin whose box set queries heed the library, and that knows an item's collections.
const JELLYFIN_SCOPED: u32 = 12;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CollectionPage {
    pub items: Vec<MediaCollection>,
    pub total: i32,
    pub has_more: bool,
    /// These are all collections of the server, because it cannot say which touch the library.
    pub server_wide: bool,
}

/// What libraries of a Jellyfin before 12 hold.
#[derive(Default)]
pub(super) struct Scans {
    by_library: Mutex<HashMap<String, Arc<Memo<Scan>>>>,
    item_collections_missing: AtomicBool,
}

#[derive(Clone)]
struct Scan {
    read_at: Duration,
    /// By name; `None` when the server's whole list has to do.
    collections: Option<Arc<[MediaCollection]>>,
}

impl Library {
    pub fn supports_collections(&self) -> bool {
        self.supports(ProviderCapability::Collections)
    }

    /// One page of the collections with titles from this library.
    pub fn collections(&self, library_id: &str, start_index: i32, limit: i32) -> Result<CollectionPage> {
        let library_id = library_id.trim();
        if !self.supports_collections() || library_id.is_empty() {
            return Ok(CollectionPage::default());
        }
        let (start, limit) = (start_index.max(0), limit.max(1));
        if self.kind() != ProviderKind::Jellyfin || self.jellyfin_major().is_some_and(|major| major >= JELLYFIN_SCOPED)
        {
            return self.read_collections(library_id, Scope::Library, start, limit);
        }
        // 10.11 ignores the library in a box set query.
        let Some(collections) = self.scanned_collections(library_id)? else {
            return self.read_collections(library_id, Scope::Server, start, limit);
        };
        let items: Vec<_> = collections.iter().skip(start as usize).take(limit as usize).cloned().collect();
        let total = count(&collections);
        let has_more = start.saturating_add(count(&items)) < total;
        Ok(CollectionPage { items, total, has_more, server_wide: false })
    }

    fn read_collections(&self, library_id: &str, scope: Scope, start_index: i32, limit: i32) -> Result<CollectionPage> {
        let query = ProviderCatalogQuery { collection_scope: scope, start_index, limit, ..self.within(library_id) };
        let response = self.read(Operation::LibraryCollections, &query)?;
        Ok(CollectionPage {
            items: self.session.adapter().map_collections(&response.raw_items, self.connection_id()),
            total: response.total,
            has_more: response.has_more,
            server_wide: scope == Scope::Server,
        })
    }

    /// `None` when the version could not be read or makes no sense.
    fn jellyfin_major(&self) -> Option<u32> {
        let version = self.server_version().ok()?;
        let digits: String = version.trim().chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    }

    /// The box sets that the library's titles belong to.
    fn scanned_collections(&self, library_id: &str) -> Result<Option<Arc<[MediaCollection]>>> {
        let slot = lock(&self.cache.collections.by_library).entry(library_id.to_owned()).or_default().clone();
        let scan = slot.get_or_read(
            |scan| self.now() < scan.read_at + SCAN_LIFETIME,
            || {
                let collections = self.scan_collections(library_id)?.map(Arc::from);
                Ok::<_, ServiceError>(Scan { read_at: self.now(), collections })
            },
        )?;
        Ok(scan.collections)
    }

    fn scan_collections(&self, library_id: &str) -> Result<Option<Vec<MediaCollection>>> {
        let mut ids: Vec<String> = Vec::new();
        let mut start_index = 0;
        loop {
            // Titles in a box set come back as that box set.
            let query = ProviderCatalogQuery {
                collection_scope: Scope::LibraryScan,
                start_index,
                limit: SCAN_PAGE_SIZE,
                ..self.within(library_id)
            };
            let response = self.read(Operation::LibraryCollections, &query)?;
            if response.total > SCAN_MAX_TITLES {
                return Ok(None);
            }
            for found in self.session.adapter().map_collections(&response.raw_items, self.connection_id()) {
                if !ids.iter().any(|id| id == found.collection_id()) {
                    ids.push(found.collection_id().to_owned());
                }
            }
            start_index += count(&response.raw_items);
            if response.raw_items.is_empty() || start_index >= response.total {
                break;
            }
        }
        if ids.is_empty() {
            // The library has none, or this server does not group titles.
            return Ok(None);
        }
        let mut collections = Vec::new();
        for ids in ids.chunks(ID_BATCH) {
            let query = ProviderCatalogQuery { collection_scope: Scope::Ids, item_ids: ids.to_vec(), ..self.query() };
            let response = self.read(Operation::LibraryCollections, &query)?;
            collections.extend(self.session.adapter().map_collections(&response.raw_items, self.connection_id()));
        }
        // Each batch came sorted by itself.
        collections.sort_by(|a, b| by_name(&a.name, &b.name));
        Ok(Some(collections))
    }

    /// One page of a collection's titles, by index or by the last page's cursor.
    pub fn collection_items(
        &self,
        collection_id: &str,
        kind: CollectionKind,
        sort: LibrarySort,
        start_index: i32,
        cursor: &str,
        limit: i32,
    ) -> Result<ItemPage> {
        let collection_id = collection_id.trim();
        if !self.supports_collections() || collection_id.is_empty() {
            return Err(ServiceError::refused("This collection could not be found."));
        }
        let query = ProviderCatalogQuery {
            collection_kind: Some(kind),
            sort_by: sort,
            start_index: start_index.max(0),
            cursor: cursor.to_owned(),
            limit: limit.max(1),
            ..self.item(collection_id)
        };
        self.read_page(Operation::CollectionItems, &query)
    }

    /// The collections a title is part of; empty where the server cannot tell.
    pub fn collections_of(&self, item_id: &str) -> Result<Vec<MediaCollection>> {
        let item_id = item_id.trim();
        let missing = &self.cache.collections.item_collections_missing;
        if !self.supports_collections() || item_id.is_empty() || missing.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        // An unknown version still asks.
        if self.kind() == ProviderKind::Jellyfin && self.jellyfin_major().is_some_and(|major| major < JELLYFIN_SCOPED) {
            return Ok(Vec::new());
        }
        match self.read(Operation::ItemCollections, &self.item(item_id)) {
            Ok(response) => Ok(self.session.adapter().map_collections(&response.raw_items, self.connection_id())),
            // This title is in none.
            Err(error) if error.http_status() == Some(404) => Ok(Vec::new()),
            // The route or its parameter is unknown to this server (Silo before `contains_item`).
            Err(error) if matches!(error.http_status(), Some(405 | 422 | 501)) => {
                missing.store(true, Ordering::Relaxed);
                Ok(Vec::new())
            }
            Err(error) => Err(error),
        }
    }
}
