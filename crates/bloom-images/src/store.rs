//! The disk cache: image files under hashed names and a SQLite index beside them.
//!
//! One thread owns the connection and the files; everything here is a message to it, handled in
//! order. The format is the Qt app's: schema 3, `cache_index.db`, keys stored as SHA-256 only, so
//! no signed URL can be read back from the index.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fmt::Write, fs, io};

use bloom_config::logging::category::IMAGE_CACHE as LOG;
use bloom_config::storage::write_atomically;
use log::{info, warn};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

const SCHEMA_VERSION: i64 = 3;
const DATABASE: &str = "cache_index.db";
/// Reads are recorded together after a pause: scrolling a grid touches dozens of entries, and each
/// one would otherwise wait for the disk before the next lookup.
const TOUCH_DELAY: Duration = Duration::from_millis(500);
/// Past this much queued image data, writers wait for the disk instead of filling memory.
const MAX_QUEUED_BYTES: usize = 64 * 1024 * 1024;

/// A cached file, and which write it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredImage { pub path: PathBuf, pub revision: i64 }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiskStats {
    pub disk_hits: u64,
    pub disk_misses: u64,
    pub writes: u64,
    pub replacements: u64,
    pub evicted_entries: u64,
    pub evicted_bytes: u64,
    pub deletion_failures: u64,
    pub recovery_actions: u64,
    pub database_recoveries: u64,
}

type Task = Box<dyn FnOnce(&mut Worker) + Send>;

/// Handle to the worker thread. Methods wait for their turn unless they say otherwise. Dropping it
/// finishes the queued work.
pub struct DiskStore { tasks: Option<mpsc::Sender<Task>>, thread: Option<JoinHandle<()>>, queued: Arc<AtomicUsize> }

impl DiskStore {
    /// Returns at once; checking the index against the files happens on the worker.
    pub fn open(directory: impl Into<PathBuf>, max_bytes: u64) -> Self {
        let (tasks, inbox) = mpsc::channel::<Task>();
        let directory = directory.into();
        let thread = std::thread::Builder::new().name("bloom-image-store".into()).spawn(move || {
            let mut worker = Worker::new(directory, max_bytes);
            worker.initialize();
            loop {
                let next = if worker.touched.is_empty() { inbox.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected) }
                    else { inbox.recv_timeout(TOUCH_DELAY) };
                match next {
                    Ok(task) => task(&mut worker),
                    Err(mpsc::RecvTimeoutError::Timeout) => worker.flush_touches(),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break worker.flush_touches(),
                }
            }
        });
        if let Err(error) = &thread { warn!(target: LOG, "Image cache worker did not start: {error}"); }
        Self { tasks: Some(tasks), thread: thread.ok(), queued: Arc::default() }
    }

    /// The file name an image is stored under.
    pub fn file_name(key: &str) -> String { database_key(key)[..32].to_owned() }

    /// False when the index cannot be opened. Images then load without a disk cache.
    pub fn is_available(&self) -> bool { self.ask(|worker| worker.database.is_some()).unwrap_or_default() }

    pub fn lookup(&self, key: &str) -> Option<StoredImage> {
        let key = database_key(key);
        self.ask(move |worker| worker.lookup(&key)).flatten()
    }

    /// Stores `data`, replacing what the key had. `None` when it could not be kept.
    pub fn write(&self, key: &str, data: Vec<u8>) -> Option<PathBuf> {
        if key.is_empty() { return None; }
        let key = database_key(key);
        self.ask(move |worker| worker.write(&key, &data)).flatten()
    }

    /// Stores `data` without waiting. Later calls see it. Follow up with [`Self::wait_for_room`].
    pub fn write_later(&self, key: &str, data: Vec<u8>) {
        if key.is_empty() { return; }
        let (key, size, queued) = (database_key(key), data.len(), self.queued.clone());
        queued.fetch_add(size, Ordering::AcqRel);
        self.post(move |worker| {
            worker.write(&key, &data);
            queued.fetch_sub(size, Ordering::AcqRel);
        });
    }

    /// Waits for the disk when a lot of image data is queued for it.
    pub(crate) fn wait_for_room(&self) { if self.queued.load(Ordering::Acquire) > MAX_QUEUED_BYTES { self.ask(|_| ()); } }

    /// Finishes everything asked for so far.
    pub fn flush(&self) { self.ask(Worker::flush_touches); }

    /// Marks an entry as just used. Does not wait.
    pub fn touch(&self, key: &str) {
        let key = database_key(key);
        self.post(move |worker| worker.touch(key));
    }

    pub fn invalidate(&self, key: &str) {
        let key = database_key(key);
        self.ask(move |worker| worker.invalidate(&key, None));
    }

    /// Drops an entry unless it was replaced since `revision` was looked up.
    pub fn invalidate_if_current(&self, key: &str, revision: i64) {
        let key = database_key(key);
        self.ask(move |worker| worker.invalidate(&key, Some(revision)));
    }

    /// Deletes every image. Does not wait; later calls see an empty cache.
    pub fn clear(&self) { self.post(Worker::clear); }

    /// Does not wait for the images past the new limit to go.
    pub fn set_max_bytes(&self, bytes: u64) {
        self.post(move |worker| {
            worker.max_size = bytes;
            worker.evict();
        });
    }

    pub fn size(&self) -> u64 { self.ask(|worker| worker.size).unwrap_or_default() }
    pub fn stats(&self) -> DiskStats { self.ask(|worker| worker.stats).unwrap_or_default() }

    fn post(&self, task: impl FnOnce(&mut Worker) + Send + 'static) -> bool {
        self.tasks.as_ref().is_some_and(|tasks| tasks.send(Box::new(task)).is_ok())
    }

    fn ask<R: Send + 'static>(&self, task: impl FnOnce(&mut Worker) -> R + Send + 'static) -> Option<R> {
        let (reply, answer) = mpsc::sync_channel(1);
        if !self.post(move |worker| { let _ = reply.send(task(worker)); }) { return None; }
        answer.recv().ok()
    }
}

impl Drop for DiskStore {
    fn drop(&mut self) {
        self.tasks = None;
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
    }
}

struct Entry { key: String, file: String, size: u64, revision: i64 }

struct Worker {
    directory: PathBuf,
    database: Option<Connection>,
    max_size: u64,
    /// What the rows add up to, corrected whenever a file turns out different.
    size: u64,
    last_timestamp: i64,
    touched: HashMap<String, i64>,
    stats: DiskStats,
}

impl Worker {
    fn new(directory: PathBuf, max_size: u64) -> Self {
        Self { directory, database: None, max_size, size: 0, last_timestamp: 0, touched: HashMap::new(), stats: DiskStats::default() }
    }

    fn initialize(&mut self) {
        if let Err(error) = fs::create_dir_all(&self.directory) {
            warn!(target: LOG, "Unable to create the image cache directory: {error}");
            return;
        }
        let existed = self.path(DATABASE).exists();
        if !self.open_database() { self.recover_database(); }
        let version = self.database.as_ref().map(|db| db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)));
        match version {
            None => return,
            Some(Err(_)) => self.recover_database(),
            // Older indexes kept the caller's identities in the clear, and a newer one may have
            // tables this build cannot read. The cache fills again by itself.
            Some(Ok(version)) if existed && version != SCHEMA_VERSION => {
                self.stats.recovery_actions += 1;
                self.remove_database();
                self.remove_files(&HashSet::new());
                if !self.open_database() { self.recover_database(); }
            }
            Some(Ok(_)) => {}
        }
        self.set_version();
        if !self.seed_clock() {
            self.recover_database();
            if !self.seed_clock() { return; }
        }
        self.reconcile();
        self.evict();
        info!(target: LOG, "Image cache at {}: {} of {} bytes", self.directory.display(), self.size, self.max_size);
    }

    fn open_database(&mut self) -> bool {
        self.database = None;
        let opened = Connection::open(self.path(DATABASE)).and_then(|db| {
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS cache_entries (
                     url TEXT PRIMARY KEY,
                     filename TEXT NOT NULL,
                     size INTEGER NOT NULL,
                     last_accessed INTEGER NOT NULL,
                     created_at INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_last_accessed ON cache_entries(last_accessed);",
            )?;
            Ok(db)
        });
        match opened {
            Ok(db) => { self.database = Some(db); true }
            Err(error) => { warn!(target: LOG, "Failed to open the image cache index: {error}"); false }
        }
    }

    fn recover_database(&mut self) {
        self.stats.database_recoveries += 1;
        self.stats.recovery_actions += 1;
        self.remove_database();
        if self.open_database() { self.set_version(); } else { warn!(target: LOG, "Images are not kept on disk: no usable index"); }
    }

    fn set_version(&self) {
        if let Some(db) = &self.database { let _ = db.pragma_update(None, "user_version", SCHEMA_VERSION); }
    }

    fn remove_database(&mut self) {
        self.database = None;
        for name in database_files() {
            let path = self.path(&name);
            if path.exists() && fs::remove_file(path).is_err() { self.stats.deletion_failures += 1; }
        }
    }

    /// Deletes every file but the index and `keep`, and says how many went.
    fn remove_files(&mut self, keep: &HashSet<String>) -> u64 {
        let index = database_files();
        let mut removed = 0;
        for entry in fs::read_dir(&self.directory).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if index.contains(&name) || keep.contains(&name) || entry.path().is_dir() { continue; }
            if fs::remove_file(entry.path()).is_ok() { removed += 1; } else { self.stats.deletion_failures += 1; }
        }
        removed
    }

    /// Brings rows and files in line after a crash or a cleaner deleting files.
    fn reconcile(&mut self) {
        let entries = self.entries().unwrap_or_else(|_| {
            // Damage past the header only shows once the table is read.
            self.recover_database();
            Vec::new()
        });
        let recorded = entries.iter().filter(|entry| entry.is_valid()).map(|entry| entry.size).sum();
        let (mut referenced, mut size, mut repairs) = (HashSet::new(), 0, 0);
        let repaired = self.transaction(|db| {
            for entry in &entries {
                match if entry.is_valid() { file_size(&self.path(&entry.file)) } else { None } {
                    Some(actual) => {
                        referenced.insert(entry.file.clone());
                        size += actual;
                        if actual != entry.size { repairs += 1; set_size(db, &entry.key, actual)?; }
                    }
                    None => { repairs += 1; delete_row(db, &entry.key)?; }
                }
            }
            Ok(())
        });
        if !repaired {
            // Keep counting what the unchanged rows say: each is then corrected exactly once, when
            // it is looked up or evicted.
            warn!(target: LOG, "Failed to repair the image cache index");
            self.size = recorded;
            return;
        }
        self.size = size;
        self.stats.recovery_actions += repairs + self.remove_files(&referenced);
    }

    fn lookup(&mut self, key: &str) -> Option<StoredImage> {
        let Some(entry) = self.find(key) else { self.stats.disk_misses += 1; return None };
        let path = self.path(&entry.file);
        let actual = if entry.is_valid() { file_size(&path) } else { None };
        let Some(actual) = actual else {
            self.transaction(|db| delete_row(db, key));
            if entry.is_valid() { self.size = self.size.saturating_sub(entry.size); }
            self.stats.disk_misses += 1;
            self.stats.recovery_actions += 1;
            return None;
        };
        if actual != entry.size { self.correct_size(&entry, actual); }
        self.stats.disk_hits += 1;
        Some(StoredImage { path, revision: entry.revision })
    }

    fn write(&mut self, key: &str, data: &[u8]) -> Option<PathBuf> {
        if self.database.is_none() || data.is_empty() { return None; }
        let previous = self.find(key);
        let file = &key[..32];
        let path = self.path(file);
        // The row changes after the file, so a crash between them is repaired at the next start.
        if let Err(error) = write_atomically(&path, data) {
            warn!(target: LOG, "Failed to write an image cache file: {error}");
            return None;
        }
        let (now, size) = (self.next_timestamp(), data.len() as u64);
        let stored = self.transaction(|db| {
            db.prepare(
                "INSERT INTO cache_entries (url, filename, size, last_accessed, created_at) VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT(url) DO UPDATE SET filename = excluded.filename, size = excluded.size,
                     last_accessed = excluded.last_accessed, created_at = excluded.created_at",
            )?.execute(params![key, file, size as i64, now]).map(drop)
        });
        if !stored {
            warn!(target: LOG, "Failed to record an image cache entry");
            // With a previous row, leave it counted: the next lookup finds the file gone and
            // subtracts it once.
            if fs::remove_file(&path).is_err() { self.stats.deletion_failures += 1; }
            return None;
        }
        self.touched.remove(key);
        self.size = self.size.saturating_sub(previous.as_ref().map_or(0, |entry| entry.size)) + size;
        self.stats.writes += 1;
        if previous.is_some() { self.stats.replacements += 1; }
        self.evict();
        path.exists().then_some(path)
    }

    fn touch(&mut self, key: String) {
        let now = self.next_timestamp();
        self.touched.insert(key, now);
    }

    fn flush_touches(&mut self) {
        if self.touched.is_empty() { return; }
        let touched = std::mem::take(&mut self.touched);
        self.transaction(|db| {
            let mut update = db.prepare("UPDATE cache_entries SET last_accessed = ?1 WHERE url = ?2")?;
            for (key, at) in &touched { update.execute(params![at, key])?; }
            Ok(())
        });
    }

    fn invalidate(&mut self, key: &str, revision: Option<i64>) {
        let Some(entry) = self.find(key) else { return };
        if revision.is_none_or(|revision| revision == entry.revision) { self.remove(&entry, false); }
    }

    fn clear(&mut self) {
        self.touched.clear();
        let mut stuck = HashSet::new();
        for entry in self.entries().unwrap_or_default() { if !self.remove(&entry, false) { stuck.insert(entry.file); } }
        self.remove_files(&stuck);
        self.size = self.entries().unwrap_or_default().iter().filter(|entry| entry.is_valid())
            .filter_map(|entry| file_size(&self.path(&entry.file))).sum();
    }

    /// Past the limit, drops the least recently used images down to 80% of it.
    fn evict(&mut self) {
        if self.database.is_none() || self.size <= self.max_size { return; }
        self.flush_touches();
        let target = (u128::from(self.max_size) * 8 / 10) as u64;
        for entry in self.entries().unwrap_or_default() {
            if self.size <= target { return; }
            self.remove(&entry, true);
        }
        if self.size > target {
            warn!(target: LOG, "The image cache holds {} bytes after trying every entry; the target is {target}", self.size);
        }
    }

    /// False when the file or the row would not go.
    fn remove(&mut self, entry: &Entry, evicting: bool) -> bool {
        if !entry.is_valid() {
            self.transaction(|db| delete_row(db, &entry.key));
            self.stats.recovery_actions += 1;
            return true;
        }
        let path = self.path(&entry.file);
        let actual = file_size(&path).unwrap_or_default();
        if actual != entry.size { self.correct_size(entry, actual); }
        let existed = path.symlink_metadata().is_ok();
        if existed && let Err(error) = fs::remove_file(&path) && error.kind() != io::ErrorKind::NotFound {
            self.stats.deletion_failures += 1;
            return false;
        }
        if evicting && existed {
            self.stats.evicted_entries += 1;
            self.stats.evicted_bytes += actual;
        }
        // The file is gone either way; a row that stays is repaired by the next lookup.
        self.size = self.size.saturating_sub(actual);
        self.transaction(|db| delete_row(db, &entry.key))
    }

    fn correct_size(&mut self, entry: &Entry, actual: u64) {
        self.size = self.size.saturating_sub(entry.size) + actual;
        self.stats.recovery_actions += 1;
        self.transaction(|db| set_size(db, &entry.key, actual));
    }

    fn find(&self, key: &str) -> Option<Entry> {
        let mut query = self.database.as_ref()?.prepare("SELECT url, filename, size, created_at FROM cache_entries WHERE url = ?1").ok()?;
        query.query_row([key], Entry::read).optional().ok().flatten()
    }

    /// Every entry, least recently used first.
    fn entries(&self) -> rusqlite::Result<Vec<Entry>> {
        let Some(db) = &self.database else { return Ok(Vec::new()) };
        db.prepare("SELECT url, filename, size, created_at FROM cache_entries ORDER BY last_accessed ASC, rowid ASC")?
            .query_map([], Entry::read)?.collect::<rusqlite::Result<Vec<_>>>()
            .inspect_err(|error| warn!(target: LOG, "Failed to list the image cache index: {error}"))
    }

    /// Runs `work` in a transaction; false when it was rolled back.
    fn transaction(&self, work: impl FnOnce(&Connection) -> rusqlite::Result<()>) -> bool {
        let Some(db) = &self.database else { return false };
        db.unchecked_transaction().and_then(|transaction| {
            work(&transaction)?;
            transaction.commit()
        }).is_ok()
    }

    /// Revisions must grow even when the clock was set back since the last run.
    fn seed_clock(&mut self) -> bool {
        let Some(db) = &self.database else { return false };
        let newest = db.query_row("SELECT COALESCE(MAX(created_at), 0) FROM cache_entries", [], |row| row.get::<_, i64>(0));
        match newest {
            Ok(newest) if newest < i64::MAX => { self.last_timestamp = newest.max(0); true }
            _ => { warn!(target: LOG, "The image cache index has no usable revisions"); false }
        }
    }

    fn next_timestamp(&mut self) -> i64 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
        self.last_timestamp = now.max(self.last_timestamp.saturating_add(1));
        self.last_timestamp
    }

    fn path(&self, name: &str) -> PathBuf { self.directory.join(name) }
}

impl Entry {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        // A row edited by hand may hold any type; an unreadable one counts as invalid and goes.
        Ok(Self {
            key: row.get(0)?,
            file: row.get(1).unwrap_or_default(),
            size: row.get::<_, i64>(2).unwrap_or_default().max(0) as u64,
            revision: row.get(3).unwrap_or_default(),
        })
    }

    /// The name must be the key's own hash, so no row can point outside the cache.
    fn is_valid(&self) -> bool {
        self.key.len() == 64 && self.key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) && self.file == self.key[..32]
    }
}

fn database_key(key: &str) -> String {
    Sha256::digest(key.as_bytes()).iter().fold(String::with_capacity(64), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

fn database_files() -> [String; 4] { ["", "-journal", "-shm", "-wal"].map(|suffix| format!("{DATABASE}{suffix}")) }

/// The size of a regular file; `None` for anything else, links included.
fn file_size(path: &Path) -> Option<u64> { path.symlink_metadata().ok().filter(fs::Metadata::is_file).map(|meta| meta.len()) }

fn delete_row(db: &Connection, key: &str) -> rusqlite::Result<()> {
    db.prepare("DELETE FROM cache_entries WHERE url = ?1")?.execute([key]).map(drop)
}

fn set_size(db: &Connection, key: &str, size: u64) -> rusqlite::Result<()> {
    db.prepare("UPDATE cache_entries SET size = ?1 WHERE url = ?2")?.execute(params![size as i64, key]).map(drop)
}
