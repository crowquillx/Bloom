//! The disk cache, against real files in temporary directories.

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use bloom_images::DiskStore;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use tempfile::{TempDir, tempdir};

const MIB: u64 = 1024 * 1024;

fn open(directory: &TempDir) -> DiskStore { DiskStore::open(directory.path(), MIB) }

fn database_key(key: &str) -> String { Sha256::digest(key).iter().map(|byte| format!("{byte:02x}")).collect() }

/// Key, file name, size, last access, creation.
type Row = (String, String, i64, i64, i64);

/// The index exactly as the Qt app creates it.
fn create_database(directory: &Path, rows: &[Row], version: i64) {
    let db = Connection::open(directory.join("cache_index.db")).unwrap();
    db.execute_batch("CREATE TABLE cache_entries (url TEXT PRIMARY KEY, filename TEXT NOT NULL, size INTEGER NOT NULL,
        last_accessed INTEGER NOT NULL, created_at INTEGER NOT NULL);
        CREATE INDEX idx_last_accessed ON cache_entries(last_accessed);").unwrap();
    for (key, file, size, accessed, created) in rows {
        db.execute("INSERT INTO cache_entries VALUES (?1, ?2, ?3, ?4, ?5)", params![key, file, size, accessed, created]).unwrap();
    }
    db.pragma_update(None, "user_version", version).unwrap();
}

fn row(key: &str, size: i64, at: i64) -> Row { (database_key(key), DiskStore::file_name(key), size, at, at) }

#[test]
fn replacement_subtracts_the_previous_size() {
    let dir = tempdir().unwrap();
    let store = open(&dir);
    let first = store.write("artwork:item", vec![b'a'; 31]).unwrap();
    assert_eq!(store.size(), 31);
    assert_eq!(store.write("artwork:item", vec![b'b'; 7]), Some(first.clone()));
    assert_eq!(store.size(), 7);
    assert_eq!(fs::read(first).unwrap(), [b'b'; 7]);

    // A file that appeared after startup was never counted, so taking over its name adds only the
    // new size.
    let orphan = dir.path().join(DiskStore::file_name("artwork:late-orphan"));
    fs::write(&orphan, [b'o'; 40]).unwrap();
    assert_eq!(store.write("artwork:late-orphan", vec![b'n'; 5]), Some(orphan));
    assert_eq!(store.size(), 12);
    assert_eq!((store.stats().writes, store.stats().replacements), (3, 1));
}

#[test]
fn replacement_subtracts_the_recorded_size_when_the_file_is_missing() {
    let dir = tempdir().unwrap();
    let store = open(&dir);
    let path = store.write("artwork:missing", vec![b'a'; 31]).unwrap();
    assert_eq!(store.size(), 31);
    fs::remove_file(&path).unwrap();
    assert_eq!(store.write("artwork:missing", vec![b'b'; 7]), Some(path.clone()));
    assert_eq!(store.size(), 7);
    assert_eq!(fs::read(path).unwrap(), [b'b'; 7]);
}

#[test]
fn a_stale_invalidation_does_not_remove_the_replacement() {
    let dir = tempdir().unwrap();
    let store = open(&dir);
    let key = "artwork:decode-race";
    store.write(key, b"invalid-image".to_vec()).unwrap();
    let stale = store.lookup(key).unwrap();
    assert_eq!(store.write(key, b"replacement-image".to_vec()), Some(stale.path.clone()));
    let replacement = store.lookup(key).unwrap();
    assert_ne!(replacement.revision, stale.revision);

    store.invalidate_if_current(key, stale.revision);
    assert_eq!(store.lookup(key), Some(replacement.clone()));
    assert_eq!(store.size(), 17);
    store.invalidate_if_current(key, replacement.revision);
    assert_eq!((store.lookup(key), store.size()), (None, 0));
}

#[test]
fn concurrent_callers_take_turns() {
    let dir = tempdir().unwrap();
    let store = open(&dir);
    std::thread::scope(|scope| for index in 0..8u8 {
        let store = &store;
        scope.spawn(move || {
            let key = format!("artwork:concurrent-{index}");
            let path = store.write(&key, vec![b'a' + index; 13]).unwrap();
            assert_eq!(store.lookup(&key).unwrap().path, path);
            assert!(store.stats().writes >= 1);
        });
    });
    assert_eq!(store.size(), 8 * 13);
    assert_eq!((store.stats().writes, store.stats().disk_hits), (8, 8));
}

#[test]
fn eviction_continues_past_one_hundred_entries() {
    let dir = tempdir().unwrap();
    let store = open(&dir);
    for index in 0..150u8 { store.write(&format!("artwork:item-{index}"), vec![index; 10]).unwrap(); }
    assert_eq!(store.size(), 1500);
    store.set_max_bytes(50);
    assert!(store.size() <= 40);
    let stats = store.stats();
    assert!(stats.evicted_entries > 100);
    assert_eq!(stats.evicted_bytes, stats.evicted_entries * 10);
}

#[test]
fn the_least_recently_used_images_go_first() {
    let dir = tempdir().unwrap();
    let store = open(&dir);
    for key in ["a", "b", "c", "d"] { store.write(key, vec![0; 10]).unwrap(); }
    store.touch("a");
    store.set_max_bytes(30);
    // Down to 80% of the limit: the two entries used longest ago go, and "a" is not one of them.
    assert_eq!(["a", "b", "c", "d"].map(|key| store.lookup(key).is_some()), [true, false, false, true]);
}

#[test]
fn a_touch_survives_a_restart() {
    let dir = tempdir().unwrap();
    {
        let store = open(&dir);
        for key in ["a", "b"] { store.write(key, vec![0; 10]).unwrap(); }
        store.touch("a");
    }
    let store = DiskStore::open(dir.path(), 15);
    assert_eq!(["a", "b"].map(|key| store.lookup(key).is_some()), [true, false]);
}

#[test]
fn a_failed_deletion_does_not_stop_eviction() {
    let dir = tempdir().unwrap();
    let store = open(&dir);
    let blocked = store.write("artwork:blocked", vec![b'b'; 10]).unwrap();
    store.write("artwork:removable", vec![b'r'; 10]).unwrap();
    fs::remove_file(&blocked).unwrap();
    fs::create_dir(&blocked).unwrap();
    store.set_max_bytes(1);
    assert_eq!(store.size(), 0);
    let stats = store.stats();
    assert!(stats.deletion_failures >= 1);
    assert_eq!((stats.evicted_entries, stats.evicted_bytes), (1, 10));
}

#[test]
fn a_corrupt_index_is_replaced() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("cache_index.db"), "not a sqlite database").unwrap();
    let orphan = dir.path().join("orphan-with-unsafe-name");
    fs::write(&orphan, "orphan").unwrap();
    let store = open(&dir);
    assert!(store.is_available());
    assert!(!orphan.exists());
    assert!(store.write("artwork:after-recovery", b"ok".to_vec()).is_some());
    assert!(store.stats().database_recoveries >= 1 && store.stats().recovery_actions >= 2);
}

#[test]
fn an_index_damaged_past_its_header_is_replaced() {
    let dir = tempdir().unwrap();
    {
        let store = open(&dir);
        for index in 0..200u8 { store.write(&format!("artwork:{index}"), vec![index; 10]).unwrap(); }
    }
    let path = dir.path().join("cache_index.db");
    let mut bytes = fs::read(&path).unwrap();
    assert!(bytes.len() > 3 * 4096);
    bytes[4096..].fill(0xa5);
    fs::write(&path, bytes).unwrap();
    let store = open(&dir);
    assert!(store.is_available());
    assert_eq!(store.size(), 0);
    assert!(store.stats().database_recoveries >= 1);
    // The index and nothing else: images it no longer knows would never be evicted.
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    assert!(store.write("artwork:after", b"ok".to_vec()).is_some());
    assert!(store.lookup("artwork:after").is_some());
}

#[test]
fn a_truncated_index_is_replaced() {
    for length in [0, 50, 100, 4096, 5000] {
        let dir = tempdir().unwrap();
        { open(&dir).write("artwork:one", vec![1; 10]).unwrap(); }
        let path = dir.path().join("cache_index.db");
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..length]).unwrap();
        let store = open(&dir);
        assert!(store.is_available(), "cut at {length}");
        assert!(store.write("artwork:two", vec![2; 10]).is_some(), "cut at {length}");
        assert!(store.lookup("artwork:two").is_some(), "cut at {length}");
        assert_eq!(store.size(), 10, "cut at {length}");
    }
}

#[test]
fn an_unusable_directory_only_costs_the_disk_cache() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("file");
    fs::write(&file, "in the way").unwrap();
    let store = DiskStore::open(&file, MIB);
    assert!(!store.is_available());
    assert_eq!((store.write("a", vec![1]), store.lookup("a"), store.size()), (None, None, 0));
    store.clear();
    assert_eq!(fs::read(&file).unwrap(), b"in the way");
}

#[test]
fn a_newer_schema_is_rebuilt() {
    let dir = tempdir().unwrap();
    let key = "artwork:future-schema";
    let path = dir.path().join(DiskStore::file_name(key));
    fs::write(&path, "future").unwrap();
    create_database(dir.path(), &[row(key, 6, 1)], 4);
    let store = open(&dir);
    assert!(store.is_available());
    assert_eq!(store.lookup(key), None);
    assert!(!path.exists());
    assert!(store.write("artwork:after-future-schema", b"ok".to_vec()).is_some());
    assert!(store.stats().recovery_actions >= 1);
}

#[test]
fn the_qt_apps_cache_is_kept() {
    let dir = tempdir().unwrap();
    let file = DiskStore::file_name("artwork:kept");
    fs::write(dir.path().join(&file), "image").unwrap();
    create_database(dir.path(), &[row("artwork:kept", 5, 7)], 3);
    let store = open(&dir);
    let kept = store.lookup("artwork:kept").unwrap();
    assert_eq!((kept.path, kept.revision, store.size()), (dir.path().join(file), 7, 5));
    assert_eq!(store.stats().recovery_actions, 0);
}

#[test]
fn a_replacement_outranks_a_revision_from_the_future() {
    let dir = tempdir().unwrap();
    let key = "artwork:future-revision";
    let future = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64 + 60_000;
    fs::write(dir.path().join(DiskStore::file_name(key)), "old").unwrap();
    create_database(dir.path(), &[row(key, 3, future)], 3);
    let store = open(&dir);
    let stale = store.lookup(key).unwrap();
    assert_eq!(stale.revision, future);
    assert_eq!(store.write(key, b"new".to_vec()), Some(stale.path));
    let replacement = store.lookup(key).unwrap();
    assert!(replacement.revision > stale.revision);
    store.invalidate_if_current(key, stale.revision);
    assert_eq!(store.lookup(key), Some(replacement));
}

#[test]
fn startup_reconciles_rows_and_files() {
    let dir = tempdir().unwrap();
    let present = dir.path().join(DiskStore::file_name("artwork:present"));
    fs::write(&present, "1234567").unwrap();
    let orphan = dir.path().join("0123456789abcdef0123456789abcdef");
    fs::write(&orphan, "orphan").unwrap();
    create_database(dir.path(), &[row("artwork:present", 99, 1), row("artwork:missing", 11, 2)], 3);
    let store = open(&dir);
    assert_eq!(store.size(), 7);
    assert_eq!(store.lookup("artwork:present").unwrap().path, present);
    assert_eq!(store.lookup("artwork:missing"), None);
    assert!(!orphan.exists());
    assert!(store.stats().recovery_actions >= 3);
}

#[test]
fn a_row_cannot_point_outside_the_cache() {
    let dir = tempdir().unwrap();
    let outside = dir.path().join("outside");
    fs::write(&outside, "precious").unwrap();
    let cache = dir.path().join("cache");
    fs::create_dir(&cache).unwrap();
    let mut entry = row("artwork:escape", 8, 1);
    entry.1 = "../outside".into();
    create_database(&cache, &[entry], 3);
    let store = DiskStore::open(&cache, 1);
    assert_eq!(store.lookup("artwork:escape"), None);
    store.clear();
    store.flush();
    assert_eq!(fs::read(outside).unwrap(), b"precious");
}

#[test]
fn clearing_removes_tracked_and_orphan_files() {
    let dir = tempdir().unwrap();
    let store = open(&dir);
    store.write("artwork:first", vec![b'1'; 9]).unwrap();
    store.write("artwork:second", vec![b'2'; 12]).unwrap();
    let orphan = dir.path().join("untracked.tmp");
    fs::write(&orphan, "orphan").unwrap();
    store.clear();
    assert_eq!(store.size(), 0);
    assert_eq!((store.lookup("artwork:first"), store.lookup("artwork:second")), (None, None));
    assert!(!orphan.exists());
}

#[test]
fn eviction_counts_the_bytes_it_removed() {
    let dir = tempdir().unwrap();
    let store = open(&dir);
    let changed = store.write("artwork:changed", vec![b'c'; 10]).unwrap();
    store.write("artwork:other", vec![b'o'; 30]).unwrap();
    fs::write(changed, [b'x'; 50]).unwrap();
    store.set_max_bytes(25);
    assert_eq!(store.size(), 0);
    assert_eq!((store.stats().evicted_entries, store.stats().evicted_bytes), (2, 80));
}

#[test]
fn the_index_holds_no_credentials() {
    let dir = tempdir().unwrap();
    let signed = "https://images.example.test/poster?X-Amz-Credential=secret&X-Amz-Signature=token";
    {
        let path = open(&dir).write(signed, b"image".to_vec()).unwrap();
        assert_eq!(path.file_name().unwrap().to_str(), Some(DiskStore::file_name(signed).as_str()));
    }
    let bytes = fs::read(dir.path().join("cache_index.db")).unwrap();
    for secret in ["X-Amz-Credential", "secret", "X-Amz-Signature", "token"] {
        assert!(!bytes.windows(secret.len()).any(|window| window == secret.as_bytes()), "{secret}");
    }
}
