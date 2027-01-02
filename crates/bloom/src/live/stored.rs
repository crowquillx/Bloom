//! What the libraries looked like last time, so that they open at once. The servers are asked all
//! the same.

use bloom_config::Config;
use bloom_config::library_cache::LibraryCache;
use bloom_models::MediaItem;
use bloom_services::library::ItemQuery;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone)]
pub struct Stored(Option<Arc<LibraryCache>>);

impl Stored {
    pub fn open(config: &Config) -> Self {
        Self(LibraryCache::open(&config.paths().library_cache_db()).map(Arc::new).inspect_err(|error| log::warn!(target: "bloom.library", "Libraries are not kept on disk: {error}")).ok())
    }

    /// The first titles of a list, without a gap, and how many it has.
    pub fn read(&self, list: &str) -> Option<(Vec<MediaItem>, usize)> {
        let slice = self.0.as_ref()?.read(list, None, 0);
        if !slice.has_data() || slice.items.is_empty() { return None; }
        let items = slice.items.into_iter().map(serde_json::from_value).collect::<Result<Vec<MediaItem>, _>>().ok()?;
        Some((items, usize::try_from(slice.total_count).unwrap_or(0)))
    }

    /// Keeps a part that starts at `start`. One that does not go on from the parts before it is left out.
    pub fn keep(&self, list: &str, items: &[MediaItem], total: usize, start: usize) {
        let Some(cache) = &self.0 else { return };
        let items: Vec<Value> = items.iter().filter_map(|item| {
            let mut value = serde_json::to_value(item).ok()?;
            value["itemId"] = json!(item.item_id());
            Some(value)
        }).collect();
        let total = i64::try_from(total).unwrap_or(i64::MAX);
        let kept = if start == 0 && items.len() as i64 >= total { cache.replace_all(list, &items, total) } else { cache.upsert_page(list, &items, total, false, start as u32) };
        if let Err(error) = kept { log::debug!(target: "bloom.library", "A part of a library was not kept: {error}"); }
    }
}

/// The name of a list: whose library, narrowed and sorted how. What was searched for is not kept.
pub fn list(connection: &str, query: &ItemQuery) -> Option<String> {
    if !query.search_term.is_empty() { return None; }
    Some(format!("titles:{connection}:{:?}", ItemQuery { start_index: 0, ..query.clone() }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bloom_models::MediaRef;

    #[test]
    fn a_library_is_shown_as_it_was() {
        let dir = std::env::temp_dir().join(format!("bloom-stored-{}", std::process::id()));
        let stored = Stored(Some(Arc::new(LibraryCache::open(&dir.join("library.db")).unwrap())));
        let item = |n: usize| MediaItem { media: MediaRef { connection_id: "c".into(), item_id: format!("i{n}") }, name: format!("Title {n}"), ..MediaItem::default() };
        let query = ItemQuery { parent_id: "movies".into(), limit: 2, ..ItemQuery::default() };
        let name = list("c", &query).unwrap();
        assert_eq!(list("c", &ItemQuery { start_index: 2, ..query.clone() }).unwrap(), name, "every part of a list has the list's name");
        assert!(list("d", &query).unwrap() != name && list("c", &ItemQuery { search_term: "a".into(), ..query }).is_none());
        assert!(stored.read(&name).is_none());
        stored.keep(&name, &[item(0), item(1)], 6, 0);
        stored.keep(&name, &[item(4), item(5)], 6, 4);
        stored.keep(&name, &[item(2)], 6, 2);
        let (items, total) = stored.read(&name).unwrap();
        assert_eq!((items, total), (vec![item(0), item(1), item(2)], 6), "never with a gap");
        let _ = std::fs::remove_dir_all(dir);
    }
}
