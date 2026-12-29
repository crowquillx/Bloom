//! Library pages on disk, so a library shows at once and scrolls back without new requests.
//! The schema is the Qt app's, and both can use the same file.

use crate::json::{at, lock, text};
use crate::logging::category;
use rusqlite::{Connection, OptionalExtension, Transaction, params, params_from_iter};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long a snapshot counts as fresh unless the caller says otherwise.
pub const DEFAULT_TTL: Duration = Duration::from_secs(600);

fn now_ms() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64) }

/// What is stored for one parent, in server order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CachedSlice {
    pub items: Vec<Value>,
    pub total_count: i64,
    pub updated_at_ms: i64,
    /// Some row could not be read, so the slice has holes.
    pub decode_error: bool,
}

impl CachedSlice {
    pub fn has_snapshot(&self) -> bool { self.updated_at_ms > 0 }
    /// True for a stored empty library too.
    pub fn has_data(&self) -> bool { self.has_snapshot() && !self.decode_error }
    pub fn is_fresh(&self, ttl: Duration) -> bool {
        self.has_data() && i128::from(now_ms() - self.updated_at_ms) < ttl.as_millis() as i128
    }
}

#[derive(Debug)]
pub enum LibraryCacheError {
    /// The page would leave a gap, repeat a stored item or name an item twice.
    Refused(&'static str),
    Io(std::io::Error),
    Sqlite(rusqlite::Error),
}

impl std::fmt::Display for LibraryCacheError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) => write!(f, "refused the library page: {why}"),
            Self::Io(error) => write!(f, "library cache: {error}"),
            Self::Sqlite(error) => write!(f, "library cache: {error}"),
        }
    }
}

impl std::error::Error for LibraryCacheError {}
impl From<rusqlite::Error> for LibraryCacheError { fn from(error: rusqlite::Error) -> Self { Self::Sqlite(error) } }

type Result<T = ()> = std::result::Result<T, LibraryCacheError>;

/// Blocking and thread-safe.
pub struct LibraryCache(Mutex<Connection>);

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS library_cache (
        parent_id TEXT NOT NULL,
        item_id TEXT NOT NULL,
        position INTEGER NOT NULL,
        json TEXT NOT NULL,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY(parent_id, item_id)
    );
    CREATE TABLE IF NOT EXISTS library_meta (
        parent_id TEXT PRIMARY KEY,
        total_count INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_library_cache_parent_pos ON library_cache(parent_id, position);
    CREATE INDEX IF NOT EXISTS idx_library_cache_parent_updated ON library_cache(parent_id, updated_at);";

impl LibraryCache {
    /// Opens [`crate::Paths::library_cache_db`] or any other file, creating it if needed.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() { std::fs::create_dir_all(dir).map_err(LibraryCacheError::Io)?; }
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(SCHEMA)?;
        Ok(Self(Mutex::new(db)))
    }

    /// The stored items from `offset`, at most `limit` of them. A database error reads as a slice
    /// with `decode_error`, since the caller asks the server either way.
    pub fn read(&self, parent: &str, limit: Option<u32>, offset: u32) -> CachedSlice {
        let mut slice = CachedSlice::default();
        if let Err(error) = self.read_into(&mut slice, parent, limit, offset) {
            log::warn!(target: category::LIBRARY_CACHE, "Failed to read library cache {parent}: {error}");
            slice.decode_error = true;
        }
        slice
    }

    fn read_into(&self, slice: &mut CachedSlice, parent: &str, limit: Option<u32>, offset: u32) -> rusqlite::Result<()> {
        let db = lock(&self.0);
        let meta = db.prepare("SELECT total_count, updated_at FROM library_meta WHERE parent_id = ?")?
            .query_row([parent], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
        (slice.total_count, slice.updated_at_ms) = meta.unwrap_or_default();
        let mut query = db.prepare("SELECT json FROM library_cache WHERE parent_id = ? ORDER BY position ASC LIMIT ? OFFSET ?")?;
        // SQLite reads a negative limit as none.
        let mut rows = query.query(params![parent, limit.map_or(-1, i64::from), if limit.is_some() { offset } else { 0 }])?;
        while let Some(row) = rows.next()? {
            // The Qt app stored the text as a blob.
            let raw = row.get_ref(0)?.as_bytes().unwrap_or_default();
            match serde_json::from_slice::<Value>(raw) {
                Ok(item) if item.is_object() => slice.items.push(item),
                _ => slice.decode_error = true,
            }
        }
        Ok(())
    }

    /// Replaces everything stored for `parent`. Items without an `itemId` are left out.
    pub fn replace_all(&self, parent: &str, items: &[Value], total_count: i64) -> Result {
        self.write(parent, |tx, now| {
            tx.execute("DELETE FROM library_cache WHERE parent_id = ?", [parent])?;
            insert(tx, parent, items.iter().filter(|item| !item_id(item).is_empty()), 0, now)?;
            set_meta(tx, parent, total_count, now)
        })
    }

    /// Stores one server page at `start`. The pages before it must already be there, so a stored
    /// library never has a gap.
    ///
    /// With `remove_missing`, the page is the whole library and everything else goes.
    pub fn upsert_page(&self, parent: &str, items: &[Value], total_count: i64, remove_missing: bool, start: u32) -> Result {
        let ids: Vec<&str> = items.iter().map(item_id).collect();
        if ids.iter().any(|id| id.is_empty()) || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
            return Err(LibraryCacheError::Refused("an item id is missing or repeated"));
        }
        let marks = vec!["?"; ids.len()].join(",");
        let (start, end) = (i64::from(start), i64::from(start) + items.len() as i64);
        let with_ids = |sql: &str| (sql.replace("(ids)", &format!("({marks})")), std::iter::once(parent).chain(ids.iter().copied()).collect::<Vec<_>>());
        self.write(parent, |tx, now| {
            if start > 0 {
                let prefix: (i64, Option<i64>, Option<i64>) = tx.query_row(
                    "SELECT COUNT(*), MIN(position), MAX(position) FROM library_cache WHERE parent_id = ? AND position < ?",
                    params![parent, start], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
                if prefix != (start, Some(0), Some(start - 1)) { return Err(LibraryCacheError::Refused("earlier pages are missing")); }
            }
            if !ids.is_empty() {
                let (sql, values) = with_ids("SELECT MIN(position) FROM library_cache WHERE parent_id = ? AND item_id IN (ids)");
                let earliest: Option<i64> = tx.query_row(&sql, params_from_iter(values), |row| row.get(0))?;
                if earliest.is_some_and(|position| position < start) {
                    return Err(LibraryCacheError::Refused("an item is already on an earlier page"));
                }
                tx.execute("DELETE FROM library_cache WHERE parent_id = ? AND position >= ? AND position < ?", params![parent, start, end])?;
                let (sql, values) = with_ids("DELETE FROM library_cache WHERE parent_id = ? AND item_id IN (ids)");
                if tx.execute(&sql, params_from_iter(values))? > 0 {
                    // An item moved here from a later page, so the order after this page is stale.
                    tx.execute("DELETE FROM library_cache WHERE parent_id = ? AND position >= ?", params![parent, end])?;
                }
            }
            insert(tx, parent, items.iter(), start, now)?;
            if remove_missing && !ids.is_empty() {
                let (sql, values) = with_ids("DELETE FROM library_cache WHERE parent_id = ? AND item_id NOT IN (ids)");
                tx.execute(&sql, params_from_iter(values))?;
            }
            if !remove_missing && total_count >= 0 {
                tx.execute("DELETE FROM library_cache WHERE parent_id = ? AND position >= ?", params![parent, total_count])?;
            }
            set_meta(tx, parent, total_count, now)
        })
    }

    pub fn clear_parent(&self, parent: &str) -> Result {
        self.write(parent, |tx, _| {
            tx.execute("DELETE FROM library_cache WHERE parent_id = ?", [parent])?;
            tx.execute("DELETE FROM library_meta WHERE parent_id = ?", [parent])?;
            Ok(())
        })
    }

    pub fn clear_all(&self) -> Result {
        Ok(lock(&self.0).execute_batch("BEGIN; DELETE FROM library_cache; DELETE FROM library_meta; COMMIT")?)
    }

    fn write(&self, parent: &str, work: impl FnOnce(&Transaction, i64) -> Result) -> Result {
        if parent.is_empty() { return Err(LibraryCacheError::Refused("no parent id")); }
        let mut db = lock(&self.0);
        // Dropping an uncommitted transaction rolls it back.
        let tx = db.transaction()?;
        work(&tx, now_ms())?;
        Ok(tx.commit()?)
    }
}

fn item_id(item: &Value) -> &str { text(at(item, &["itemId"])) }

fn insert<'a>(tx: &Transaction, parent: &str, items: impl Iterator<Item = &'a Value>, start: i64, now: i64) -> Result {
    let mut row = tx.prepare("INSERT OR REPLACE INTO library_cache (parent_id, item_id, position, json, updated_at) VALUES (?, ?, ?, ?, ?)")?;
    for (item, position) in items.zip(start..) { row.execute(params![parent, item_id(item), position, item.to_string(), now])?; }
    Ok(())
}

fn set_meta(tx: &Transaction, parent: &str, total_count: i64, now: i64) -> Result {
    tx.execute("INSERT OR REPLACE INTO library_meta (parent_id, total_count, updated_at) VALUES (?, ?, ?)", params![parent, total_count, now])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn store() -> (TempDir, LibraryCache) {
        let dir = tempfile::tempdir().unwrap();
        let store = LibraryCache::open(&dir.path().join("cache/library_cache.db")).unwrap();
        (dir, store)
    }

    fn page(ids: &[&str]) -> Vec<Value> { ids.iter().map(|id| json!({"itemId": id, "name": id.to_uppercase()})).collect() }
    fn ids(slice: &CachedSlice) -> Vec<&str> { slice.items.iter().map(item_id).collect() }
    fn all(store: &LibraryCache) -> CachedSlice { store.read("parent", None, 0) }

    fn raw_sql(dir: &TempDir, sql: &str) {
        Connection::open(dir.path().join("cache/library_cache.db")).unwrap().execute_batch(sql).unwrap();
    }

    #[test]
    fn replace_all_and_read() {
        let (_dir, store) = store();
        store.replace_all("parent", &page(&["one"]), 1).unwrap();
        let slice = all(&store);
        assert!(slice.has_data() && slice.is_fresh(DEFAULT_TTL));
        assert_eq!((slice.items.clone(), slice.total_count), (page(&["one"]), 1));
        assert!(!store.read("other", None, 0).has_snapshot());
    }

    #[test]
    fn empty_snapshot_persists() {
        let (_dir, store) = store();
        store.replace_all("parent", &[], 0).unwrap();
        let slice = all(&store);
        assert!(slice.has_snapshot() && slice.has_data() && slice.is_fresh(DEFAULT_TTL));
        assert_eq!((slice.items.len(), slice.total_count), (0, 0));
    }

    #[test]
    fn upsert_with_offsets_appends() {
        let (_dir, store) = store();
        store.replace_all("parent", &page(&["one"]), 1).unwrap();
        store.upsert_page("parent", &page(&["two"]), 2, false, 1).unwrap();
        let slice = all(&store);
        assert_eq!((ids(&slice), slice.total_count), (vec!["one", "two"], 2));
        assert_eq!(ids(&store.read("parent", Some(1), 1)), ["two"]);
    }

    #[test]
    fn rejects_non_contiguous_offset() {
        let (_dir, store) = store();
        assert!(store.upsert_page("parent", &page(&["middle"]), 101, false, 100).is_err());
        assert!(!all(&store).has_snapshot());
    }

    #[test]
    fn rejects_missing_and_repeated_ids() {
        let (_dir, store) = store();
        assert!(store.upsert_page("parent", &[json!({"name": "x"})], 1, false, 0).is_err());
        assert!(store.upsert_page("parent", &page(&["a", "a"]), 2, false, 0).is_err());
        assert!(store.upsert_page("", &page(&["a"]), 1, false, 0).is_err());
    }

    #[test]
    fn upsert_replaces_page_range() {
        let (_dir, store) = store();
        store.replace_all("parent", &page(&["one", "two", "three", "four"]), 4).unwrap();
        store.upsert_page("parent", &page(&["new-two", "new-three"]), 4, false, 1).unwrap();
        assert_eq!(ids(&all(&store)), ["one", "new-two", "new-three", "four"]);
    }

    #[test]
    fn moving_an_existing_item_invalidates_the_unverified_suffix() {
        let (_dir, store) = store();
        store.replace_all("parent", &page(&["one", "two", "three", "four", "five"]), 5).unwrap();
        store.upsert_page("parent", &page(&["one", "four"]), 5, false, 0).unwrap();
        assert_eq!(ids(&all(&store)), ["one", "four"]);
        // Resume at the first unknown server offset: the reordered items are fetched, not skipped.
        store.upsert_page("parent", &page(&["two", "three"]), 5, false, 2).unwrap();
        store.upsert_page("parent", &page(&["five"]), 5, false, 4).unwrap();
        assert_eq!(ids(&all(&store)), ["one", "four", "two", "three", "five"]);
    }

    #[test]
    fn prefix_overlap_is_rejected_without_mutation() {
        let (_dir, store) = store();
        let initial = page(&["one", "two", "three", "four"]);
        store.replace_all("parent", &initial, 4).unwrap();
        assert!(store.upsert_page("parent", &page(&["one", "four"]), 4, false, 2).is_err());
        let unchanged = all(&store);
        assert_eq!((unchanged.items, unchanged.total_count), (initial, 4));
    }

    #[test]
    fn upsert_with_prune() {
        let (_dir, store) = store();
        store.replace_all("parent", &page(&["one", "two"]), 2).unwrap();
        store.upsert_page("parent", &page(&["two"]), 1, true, 0).unwrap();
        let slice = all(&store);
        assert_eq!((ids(&slice), slice.total_count), (vec!["two"], 1));
    }

    #[test]
    fn malformed_rows_invalidate_the_snapshot() {
        let (dir, store) = store();
        store.replace_all("parent", &page(&["one"]), 1).unwrap();
        raw_sql(&dir, "UPDATE library_cache SET json = '{broken' WHERE parent_id = 'parent'");
        let slice = all(&store);
        assert!(slice.has_snapshot() && slice.decode_error);
        assert!(!slice.has_data() && !slice.is_fresh(DEFAULT_TTL) && slice.items.is_empty());
    }

    #[test]
    fn freshness_detection() {
        let (dir, store) = store();
        store.replace_all("parent", &page(&["one"]), 1).unwrap();
        raw_sql(&dir, "UPDATE library_meta SET updated_at = 1");
        let slice = all(&store);
        assert!(slice.has_data() && !slice.is_fresh(Duration::from_millis(50)));
    }

    #[test]
    fn rows_the_qt_app_stored_as_blobs_read_back() {
        let (dir, store) = store();
        raw_sql(&dir, "INSERT INTO library_cache VALUES ('parent', 'one', 0, CAST('{\"itemId\":\"one\"}' AS BLOB), 1);
                       INSERT INTO library_meta VALUES ('parent', 1, 1)");
        assert_eq!(all(&store).items, [json!({"itemId": "one"})]);
    }

    #[test]
    fn clearing_forgets_the_snapshot() {
        let (_dir, store) = store();
        for parent in ["parent", "b"] { store.replace_all(parent, &page(&["one"]), 1).unwrap(); }
        store.clear_parent("parent").unwrap();
        assert!(!all(&store).has_snapshot() && store.read("b", None, 0).has_data());
        store.clear_all().unwrap();
        assert!(!store.read("b", None, 0).has_snapshot());
    }
}
