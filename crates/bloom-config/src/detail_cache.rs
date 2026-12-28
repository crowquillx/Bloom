//! Small JSON files behind the detail pages, with a copy in memory. One file holds one item's
//! details or one list, plus when it was stored.

use crate::json::{at, lock};
use crate::logging::category;
use crate::storage::write_atomically;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A file-name-safe form of an item id.
pub fn cache_key(id: &str) -> String {
    let key: String = id.replace("..", "_").chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' }).collect();
    if key.is_empty() { "item".to_owned() } else { key }
}

/// The directory name for one connection's files. Hashed, so two ids never share a directory.
pub fn scope_key(scope: &str) -> String { Sha256::digest(scope.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect() }

/// How old an answer may be, in memory and on disk. `None` takes any age.
#[derive(Clone, Copy, Debug)]
pub struct MaxAge { pub memory: Duration, pub disk: Duration }

pub struct DetailCache { field: &'static str, keep_empty: bool, memory: Mutex<HashMap<String, Entry>> }

#[derive(Clone)]
struct Entry { data: Value, stored_at_ms: i64 }

impl DetailCache {
    /// One JSON object per file, stored as `data`.
    pub fn objects() -> Self { Self::new("data", false) }

    /// One JSON array per file, stored as `items`. With `keep_empty`, an empty list is an answer
    /// rather than a miss.
    pub fn lists(keep_empty: bool) -> Self { Self::new("items", keep_empty) }

    fn new(field: &'static str, keep_empty: bool) -> Self { Self { field, keep_empty, memory: Mutex::default() } }

    /// Reads from memory, then from `path`. Blocks on the disk.
    pub fn load(&self, key: &str, path: Option<&Path>, max_age: Option<MaxAge>) -> Option<Value> {
        let usable = |entry: &Entry, limit: Option<Duration>| self.has_data(entry) && limit.is_none_or(|limit| entry.is_within(limit));
        if let Some(entry) = lock(&self.memory).get(key).filter(|entry| usable(entry, max_age.map(|age| age.memory))) {
            return Some(entry.data.clone());
        }
        let root: Value = serde_json::from_slice(&std::fs::read(path?).ok()?).ok()?;
        let data = at(&root, &[self.field]);
        if !(if self.field == "data" { data.is_object() } else { data.is_array() }) { return None; }
        let entry = Entry { data: data.clone(), stored_at_ms: at(&root, &["timestamp"]).as_f64().unwrap_or_default() as i64 };
        if !usable(&entry, max_age.map(|age| age.disk)) { return None; }
        lock(&self.memory).insert(key.to_owned(), entry.clone());
        Some(entry.data)
    }

    /// Stores in memory and, given a path, on disk. A failed write only costs a later request.
    pub fn store(&self, key: &str, path: Option<&Path>, data: Value) {
        let stored_at_ms = now_ms();
        lock(&self.memory).insert(key.to_owned(), Entry { data: data.clone(), stored_at_ms });
        let Some(path) = path else { return };
        let root = json!({ "timestamp": stored_at_ms, self.field: data });
        let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| write_atomically(path, root.to_string().as_bytes()));
        if let Err(error) = written { log::warn!(target: category::CACHE, "Failed to write {}: {error}", path.display()); }
    }

    /// Forgets what is in memory; the files stay.
    pub fn clear_memory(&self) { lock(&self.memory).clear(); }

    fn has_data(&self, entry: &Entry) -> bool {
        let empty = entry.data.as_object().is_none_or(|map| map.is_empty()) && entry.data.as_array().is_none_or(|list| list.is_empty());
        !empty || (self.keep_empty && entry.stored_at_ms > 0)
    }
}

impl Entry {
    fn is_within(&self, limit: Duration) -> bool {
        self.stored_at_ms > 0 && i128::from(now_ms() - self.stored_at_ms) <= limit.as_millis() as i128
    }
}

pub(crate) fn now_ms() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64) }

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn scope_keys_are_collision_resistant_and_file_names_are_safe() {
        assert_ne!(scope_key("a/b"), scope_key("a_b"));
        assert_eq!(scope_key("a/b"), scope_key("a/b"));
        assert_eq!(scope_key(""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert!(!scope_key("a/b").contains('/'));
        assert_eq!(cache_key("../a b/é-1"), "__a_b_é-1");
        assert_eq!(cache_key(""), "item");
    }

    #[test]
    fn files_written_by_the_qt_app_load_and_age_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scope/x_details_canonical.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!(r#"{{"data":{{"name":"X"}},"timestamp":{}}}"#, now_ms() - 7_200_000)).unwrap();
        let cache = DetailCache::objects();
        let age = |memory, disk| Some(MaxAge { memory, disk });
        assert_eq!(cache.load("x", Some(&path), age(HOUR, HOUR)), None);
        assert_eq!(cache.load("x", Some(&path), age(HOUR, 3 * HOUR)), Some(json!({"name": "X"})));
        cache.clear_memory();
        assert_eq!(cache.load("x", Some(&path), None), Some(json!({"name": "X"})));
    }

    #[test]
    fn a_stored_list_survives_a_restart_and_empty_lists_are_optional() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/list.json");
        DetailCache::lists(true).store("k", Some(&path), json!([]));
        let fresh = Some(MaxAge { memory: HOUR, disk: HOUR });
        assert_eq!(DetailCache::lists(true).load("k", Some(&path), fresh), Some(json!([])));
        assert_eq!(DetailCache::lists(false).load("k", Some(&path), fresh), None);
        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(DetailCache::lists(true).load("k", Some(&path), fresh), None);
    }
}
