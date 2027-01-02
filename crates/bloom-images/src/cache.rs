//! Requests, shared jobs and the threads that run them.
//!
//! One lock guards all bookkeeping and is never held while reading, downloading, decoding or
//! calling back. A job leaves the table before its result goes out, so whoever hears about a
//! failure can ask again at once.

use std::collections::HashMap;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use bloom_config::logging::category::IMAGE_CACHE as LOG;
use bloom_config::{Config, Setting};
use bloom_http::CancelToken;
use bloom_rt::{Executor, Notifier};
use log::{debug, warn};

use crate::memory::Memory;
use crate::{DecodedImage, DiskStats, DiskStore, FetchLimits, Fit, ImageError, ImageFetcher, ImageLimits, ImageRequest, ImageSource, Priority, Size, decode};

pub type ImageResult = Result<Arc<DecodedImage>, ImageError>;
type Callback = Box<dyn FnOnce(ImageResult) + Send>;

/// Threads reading files, and at most this many images decoding at once whatever they came from.
const LOAD_THREADS: usize = 4;
const NETWORK_THREADS: usize = 8;
/// Prefetches leave the other downloads to what is on screen.
const MAX_PREFETCH_DOWNLOADS: usize = 4;
/// Two or three screens of posters on a 4K display with their backdrops.
const MEMORY_BYTES: usize = 192 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct CacheOptions {
    pub directory: PathBuf,
    pub max_disk_bytes: u64,
    pub max_memory_bytes: usize,
    pub limits: ImageLimits,
}

impl CacheOptions {
    pub fn new(directory: impl Into<PathBuf>, max_disk_bytes: u64) -> Self {
        Self { directory: directory.into(), max_disk_bytes, max_memory_bytes: MEMORY_BYTES, limits: ImageLimits::default() }
    }

    /// The Qt app's directory and the configured size.
    pub fn from_config(config: &Config) -> Self {
        Self::new(config.paths().app_cache_dir.join("bloom_images"), disk_bytes(config))
    }
}

fn disk_bytes(config: &Config) -> u64 { u64::try_from(config.image_cache_size_mb()).unwrap_or_default().saturating_mul(1024 * 1024) }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub disk: DiskStats,
    pub disk_bytes: u64,
    pub memory_bytes: usize,
    pub memory_hits: u64,
    pub network_loads: u64,
    /// Requests that joined a job already under way.
    pub coalesced_requests: u64,
    pub decode_attempts: u64,
    pub decoded_images: u64,
    pub decode_time: Duration,
    pub jobs_in_flight: usize,
}

/// Loads and keeps images. Dropping it ends every open request with [`ImageError::Cleared`] and
/// waits for images on their way to disk.
pub struct ImageCache { shared: Arc<Shared> }

struct Shared {
    store: DiskStore,
    fetcher: Arc<dyn ImageFetcher>,
    limits: ImageLimits,
    notifier: Notifier,
    load: Executor,
    network: Executor,
    decoding: (Mutex<usize>, Condvar),
    state: Mutex<State>,
}

struct State {
    jobs: HashMap<JobKey, Job>,
    load_queue: Vec<JobId>,
    network_queue: Vec<JobId>,
    prefetch_downloads: usize,
    memory: Memory<JobKey>,
    /// Counts clears: work begun before one must not leave anything behind after it.
    generation: u64,
    next_id: u64,
    closed: bool,
    stats: CacheStats,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct JobKey { identity: Arc<str>, target: Option<(Size, Fit)> }

#[derive(Clone, PartialEq, Eq)]
struct JobId { number: u64, key: JobKey }

struct Job { number: u64, source: ImageSource, cancel: CancelToken, subscribers: Vec<(Arc<Subscriber>, Priority)> }

impl Job {
    fn priority(&self) -> Priority { self.subscribers.iter().map(|(_, priority)| *priority).max().unwrap_or_default() }
}

struct Subscriber { result: Mutex<Option<ImageResult>>, ready: Condvar, callback: Mutex<Option<Callback>> }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane { Load, Network }

/// What a thread needs to run one step of a job.
struct Step { id: JobId, source: ImageSource, cancel: CancelToken, generation: u64, prefetch: bool }

/// Panics are caught around each step, and every update of the state is complete on its own.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> { mutex.lock().unwrap_or_else(PoisonError::into_inner) }

impl ImageCache {
    /// Returns at once; the disk cache opens in the background. `notifier` fires whenever a request
    /// finishes.
    pub fn new(options: CacheOptions, fetcher: Arc<dyn ImageFetcher>, notifier: Notifier) -> Self {
        Self { shared: Arc::new(Shared {
            store: DiskStore::open(options.directory, options.max_disk_bytes),
            fetcher, limits: options.limits, notifier,
            load: Executor::new("bloom-image-load", LOAD_THREADS),
            network: Executor::new("bloom-image-net", NETWORK_THREADS),
            decoding: (Mutex::new(0), Condvar::new()),
            state: Mutex::new(State {
                jobs: HashMap::new(), load_queue: Vec::new(), network_queue: Vec::new(), prefetch_downloads: 0,
                memory: Memory::new(options.max_memory_bytes), generation: 0, next_id: 0, closed: false, stats: CacheStats::default(),
            }),
        }) }
    }

    /// Applies the configured disk size whenever it changes.
    pub fn follow_config(&self, config: &Config) {
        let (shared, source) = (Arc::downgrade(&self.shared), config.clone());
        config.changes().subscribe(move |setting| {
            if *setting == Setting::ImageCacheSize && let Some(shared) = shared.upgrade() { shared.store.set_max_bytes(disk_bytes(&source)); }
        }).forever();
    }

    /// Asks for an image; poll the ticket after the notifier fires. Dropping the ticket withdraws
    /// the request.
    pub fn request(&self, request: &ImageRequest) -> ImageTicket { self.start(request, None) }

    /// Like [`Self::request`], and also calls back once, on a loading thread, or on this one before
    /// returning when the image is in memory. Dropping the ticket prevents the call.
    pub fn request_with(&self, request: &ImageRequest, done: impl FnOnce(ImageResult) + Send + 'static) -> ImageTicket {
        self.start(request, Some(Box::new(done)))
    }

    /// The image if it is in memory. Never waits for a load.
    pub fn cached(&self, request: &ImageRequest) -> Option<Arc<DecodedImage>> { lock(&self.shared.state).recall(&JobKey::of(request)) }

    fn start(&self, request: &ImageRequest, callback: Option<Callback>) -> ImageTicket {
        let subscriber = Arc::new(Subscriber { result: Mutex::default(), ready: Condvar::new(), callback: Mutex::new(callback) });
        let key = JobKey::of(request);
        let mut state = lock(&self.shared.state);
        let known = if state.closed { Some(Err(ImageError::Cleared)) } else { state.recall(&key).map(Ok) };
        if let Some(result) = known {
            drop(state);
            deliver(vec![subscriber.clone()], result);
            return ImageTicket { shared: Weak::new(), id: JobId { number: 0, key }, subscriber };
        }
        let number = match state.jobs.get_mut(&key) {
            Some(job) => {
                job.subscribers.push((subscriber.clone(), request.priority));
                let number = job.number;
                state.stats.coalesced_requests += 1;
                self.shared.promoted(state, &JobId { number, key: key.clone() }, request.priority);
                number
            }
            None => {
                state.next_id += 1;
                let id = JobId { number: state.next_id, key: key.clone() };
                state.jobs.insert(key.clone(), Job {
                    number: id.number, source: request.source.clone(), cancel: CancelToken::new(),
                    subscribers: vec![(subscriber.clone(), request.priority)],
                });
                let number = id.number;
                self.shared.enqueue(state, Lane::Load, id);
                number
            }
        };
        ImageTicket { shared: Arc::downgrade(&self.shared), id: JobId { number, key }, subscriber }
    }

    /// Forgets every image, in memory and on disk, and ends open requests with
    /// [`ImageError::Cleared`]. Does not wait for the files to go.
    pub fn clear(&self) { self.shared.clear(false); }

    /// Forgets decoded images only.
    pub fn clear_memory(&self) { lock(&self.shared.state).memory.clear(); }

    pub fn set_max_disk_bytes(&self, bytes: u64) { self.shared.store.set_max_bytes(bytes); }
    pub fn set_max_memory_bytes(&self, bytes: usize) { lock(&self.shared.state).memory.set_budget(bytes); }

    /// Bytes on disk, once everything asked of the disk so far is done.
    pub fn disk_bytes(&self) -> u64 { self.shared.store.size() }

    /// Waits for the disk like [`Self::disk_bytes`].
    pub fn stats(&self) -> CacheStats {
        let (disk, disk_bytes) = (self.shared.store.stats(), self.shared.store.size());
        let state = lock(&self.shared.state);
        CacheStats { disk, disk_bytes, memory_bytes: state.memory.used(), jobs_in_flight: state.jobs.len(), ..state.stats }
    }

    pub fn store(&self) -> &DiskStore { &self.shared.store }
}

impl Drop for ImageCache {
    fn drop(&mut self) {
        self.shared.clear(true);
        self.shared.store.flush();
    }
}

impl JobKey {
    fn of(request: &ImageRequest) -> Self {
        Self { identity: request.source.key().into(), target: request.size.map(|size| (size, request.fit)) }
    }
}

impl State {
    fn recall(&mut self, key: &JobKey) -> Option<Arc<DecodedImage>> {
        let image = self.memory.get(key)?;
        self.stats.memory_hits += 1;
        Some(image)
    }

    fn job(&self, id: &JobId) -> Option<&Job> { self.jobs.get(&id.key).filter(|job| job.number == id.number) }

    fn queue(&mut self, lane: Lane) -> &mut Vec<JobId> {
        match lane { Lane::Load => &mut self.load_queue, Lane::Network => &mut self.network_queue }
    }

    /// Takes the most urgent waiting job, the oldest among equals.
    fn next(&mut self, lane: Lane) -> Option<Step> {
        let held_back = lane == Lane::Network && self.prefetch_downloads >= MAX_PREFETCH_DOWNLOADS;
        let mut queue = std::mem::take(self.queue(lane));
        queue.retain(|id| self.job(id).is_some());
        let mut best: Option<(usize, Priority)> = None;
        for (at, id) in queue.iter().enumerate() {
            let Some(priority) = self.job(id).map(Job::priority) else { continue };
            if (priority == Priority::Prefetch && held_back) || best.is_some_and(|(_, best)| best >= priority) { continue; }
            best = Some((at, priority));
        }
        let id = best.map(|(at, _)| queue.remove(at));
        *self.queue(lane) = queue;
        let (id, prefetch) = (id?, best?.1 == Priority::Prefetch && lane == Lane::Network);
        let job = self.job(&id)?;
        let step = Step { source: job.source.clone(), cancel: job.cancel.clone(), generation: self.generation, prefetch, id };
        if prefetch { self.prefetch_downloads += 1; }
        Some(step)
    }

    fn withdraw(&mut self, id: &JobId, subscriber: &Arc<Subscriber>) {
        let Some(job) = self.jobs.get_mut(&id.key).filter(|job| job.number == id.number) else { return };
        job.subscribers.retain(|(other, _)| !Arc::ptr_eq(other, subscriber));
        if job.subscribers.is_empty() && let Some(job) = self.jobs.remove(&id.key) { job.cancel.cancel(); }
    }
}

impl Shared {
    fn enqueue(self: &Arc<Self>, mut state: MutexGuard<'_, State>, lane: Lane, id: JobId) {
        state.queue(lane).push(id);
        drop(state);
        self.wake(lane);
    }

    /// A thread that was to run this download may have left, because prefetches had reached their
    /// share. Now that it is visible it needs one again.
    fn promoted(self: &Arc<Self>, state: MutexGuard<'_, State>, id: &JobId, priority: Priority) {
        let waiting = priority == Priority::Visible && state.network_queue.contains(id);
        drop(state);
        if waiting { self.wake(Lane::Network); }
    }

    /// Whoever starts takes the most urgent job, not one in particular.
    fn wake(self: &Arc<Self>, lane: Lane) {
        let shared = Arc::downgrade(self);
        let pool = match lane { Lane::Load => &self.load, Lane::Network => &self.network };
        pool.spawn(move || while let Some(shared) = shared.upgrade() { if !shared.run_next(lane) { break; } });
    }

    fn run_next(self: &Arc<Self>, lane: Lane) -> bool {
        let Some(step) = lock(&self.state).next(lane) else { return false };
        let outcome = catch_unwind(AssertUnwindSafe(|| match lane {
            Lane::Load => self.load(&step),
            Lane::Network => Some(self.download(&step)),
        }));
        if step.prefetch { lock(&self.state).prefetch_downloads -= 1; }
        match outcome {
            Ok(Some(result)) => self.finish(&step.id, result),
            Ok(None) => self.enqueue(lock(&self.state), Lane::Network, step.id),
            Err(_) => self.finish(&step.id, Err(ImageError::Internal)),
        }
        true
    }

    /// Makes the image from memory or disk. `None` when it has to be downloaded.
    fn load(&self, step: &Step) -> Option<ImageResult> {
        let key = &step.id.key;
        if let Some((size, fit)) = key.target {
            let original = lock(&self.state).memory.get(&JobKey { target: None, ..key.clone() });
            if let Some(original) = original {
                return Some(self.decode(|| decode::rescale(&original, size, fit, self.limits.max_decoded_bytes)));
            }
        }
        let stored = self.store.lookup(&key.identity)?;
        let bytes = std::fs::metadata(&stored.path).ok()
            .filter(|meta| meta.len() <= self.limits.max_network_bytes)
            .and_then(|_| std::fs::read(&stored.path).ok());
        if let Some(bytes) = bytes {
            match self.decode(|| decode::decode(&bytes, key.target, self.limits.max_decoded_bytes)) {
                Err(ImageError::Decode(reason)) => warn!(target: LOG, "Dropping a damaged cached image: {reason}"),
                result => {
                    if result.is_ok() { self.store.touch(&key.identity); }
                    return Some(result);
                }
            }
        }
        self.store.invalidate_if_current(&key.identity, stored.revision);
        None
    }

    fn download(&self, step: &Step) -> ImageResult {
        lock(&self.state).stats.network_loads += 1;
        let limits = FetchLimits { max_bytes: self.limits.max_network_bytes, deadline: self.limits.network_deadline };
        let bytes = self.fetcher.fetch(&step.source, limits, &step.cancel)?;
        let key = &step.id.key;
        let image = self.decode(|| decode::decode(&bytes, key.target, self.limits.max_decoded_bytes))?;
        {
            // Under the lock, so that a clear comes either before the check or after the write.
            let state = lock(&self.state);
            if state.generation == step.generation { self.store.write_later(&key.identity, bytes); }
        }
        self.store.wait_for_room();
        Ok(image)
    }

    fn decode(&self, work: impl FnOnce() -> Result<DecodedImage, ImageError>) -> ImageResult {
        let (count, free) = &self.decoding;
        *free.wait_while(lock(count), |count| *count >= LOAD_THREADS).unwrap_or_else(PoisonError::into_inner) += 1;
        struct Slot<'a>(&'a Mutex<usize>, &'a Condvar);
        impl Drop for Slot<'_> {
            fn drop(&mut self) {
                *lock(self.0) -= 1;
                self.1.notify_one();
            }
        }
        let slot = Slot(count, free);
        let started = Instant::now();
        let result = work();
        drop(slot);
        let mut state = lock(&self.state);
        state.stats.decode_attempts += 1;
        state.stats.decode_time += started.elapsed();
        if result.is_ok() { state.stats.decoded_images += 1; }
        result.map(Arc::new)
    }

    fn finish(&self, id: &JobId, result: ImageResult) {
        let mut state = lock(&self.state);
        if state.job(id).is_none() { return; }
        let Some(job) = state.jobs.remove(&id.key) else { return };
        match &result {
            Ok(image) => state.memory.insert(id.key.clone(), image.clone()),
            Err(error) => debug!(target: LOG, "{:?}: {error}", job.source),
        }
        drop(state);
        deliver(job.subscribers.into_iter().map(|(subscriber, _)| subscriber).collect(), result);
        self.notifier.notify();
    }

    fn clear(&self, close: bool) {
        let mut state = lock(&self.state);
        state.generation += 1;
        state.closed |= close;
        let jobs = std::mem::take(&mut state.jobs);
        state.load_queue.clear();
        state.network_queue.clear();
        state.memory.clear();
        if !close { self.store.clear(); }
        drop(state);
        let mut waiting = Vec::new();
        for job in jobs.into_values() {
            job.cancel.cancel();
            waiting.extend(job.subscribers.into_iter().map(|(subscriber, _)| subscriber));
        }
        if waiting.is_empty() { return; }
        deliver(waiting, Err(ImageError::Cleared));
        self.notifier.notify();
    }
}

/// Everyone can read the result before anyone's callback runs.
fn deliver(subscribers: Vec<Arc<Subscriber>>, result: ImageResult) {
    for subscriber in &subscribers {
        lock(&subscriber.result).get_or_insert_with(|| result.clone());
        subscriber.ready.notify_all();
    }
    for subscriber in subscribers {
        let callback = lock(&subscriber.callback).take();
        // The panic hook has logged it; the others still need their call.
        if let Some(callback) = callback { let _ = catch_unwind(AssertUnwindSafe(|| callback(result.clone()))); }
    }
}

/// One caller's interest in an image.
#[must_use = "dropping the ticket withdraws the request"]
pub struct ImageTicket { shared: Weak<Shared>, id: JobId, subscriber: Arc<Subscriber> }

impl ImageTicket {
    /// The result once there is one.
    pub fn poll(&self) -> Option<ImageResult> { lock(&self.subscriber.result).clone() }

    /// Blocks until the request finishes; `None` after `timeout`.
    pub fn wait(&self, timeout: Duration) -> Option<ImageResult> {
        self.subscriber.ready.wait_timeout_while(lock(&self.subscriber.result), timeout, |result| result.is_none())
            .unwrap_or_else(PoisonError::into_inner).0.clone()
    }

    /// Ends the request with [`ImageError::Canceled`], unless it has finished. The job goes on for
    /// others who want the image.
    pub fn cancel(&self) {
        self.withdraw();
        deliver(vec![self.subscriber.clone()], Err(ImageError::Canceled));
    }

    /// For a prefetched image that scrolled into view, or the reverse.
    pub fn set_priority(&self, priority: Priority) {
        let Some(shared) = self.shared.upgrade() else { return };
        let mut state = lock(&shared.state);
        let Some(job) = state.jobs.get_mut(&self.id.key).filter(|job| job.number == self.id.number) else { return };
        for (subscriber, current) in &mut job.subscribers { if Arc::ptr_eq(subscriber, &self.subscriber) { *current = priority; } }
        shared.promoted(state, &self.id, priority);
    }

    fn withdraw(&self) {
        if let Some(shared) = self.shared.upgrade() { lock(&shared.state).withdraw(&self.id, &self.subscriber); }
    }
}

impl Drop for ImageTicket {
    fn drop(&mut self) {
        let callback = lock(&self.subscriber.callback).take();
        self.withdraw();
        drop(callback);
    }
}

impl fmt::Debug for ImageTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.debug_struct("ImageTicket").field("finished", &self.poll().is_some()).finish_non_exhaustive() }
}
