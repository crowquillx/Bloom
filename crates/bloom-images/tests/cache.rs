//! Loading through the whole cache, with a scripted server and temporary directories.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use bloom_config::{Config, Paths};
use bloom_http::testing::{FakeHttp, Reply};
use bloom_http::{CancelToken, NetworkFailure};
use bloom_images::{CacheOptions, DecodedImage, FetchLimits, HttpImageFetcher, ImageCache, ImageError, ImageFetcher, ImageRequest,
    ImageResult, ImageSource, ImageTicket, PlaybackTrimmer, Priority, Size};
use bloom_models::provider::ArtworkProvider;
use bloom_models::{ArtworkKind, ArtworkRef, ProviderHttpRequest};
use bloom_rt::{Notifier, Timers};
use image::{ImageFormat, Rgba, RgbaImage};
use tempfile::{TempDir, tempdir};

const SOON: Duration = Duration::from_secs(10);
const SERVER: &str = "http://images.test";

fn encode(picture: RgbaImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    picture.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

fn png() -> Vec<u8> { encode(RgbaImage::from_pixel(4, 4, Rgba([61, 174, 233, 255]))) }
fn image_reply() -> Reply { Reply::new(200, png()) }
fn artwork() -> ArtworkRef { ArtworkRef::new("connection", "item", ArtworkKind::Primary, "tag") }

/// Resolves everything to `/old`, and renews to `/new`.
#[derive(Default)]
struct Artwork { resolved: Mutex<Vec<ArtworkRef>>, renewals: AtomicUsize, missing: bool, renewal_hangs: Option<Gate> }

impl ArtworkProvider for Artwork {
    fn resolve_artwork(&self, artwork: &ArtworkRef) -> Option<ProviderHttpRequest> {
        self.resolved.lock().unwrap().push(artwork.clone());
        (!self.missing).then(|| http(&format!("{SERVER}/old")))
    }
    fn refresh_artwork(&self, _: &ArtworkRef) -> Option<ProviderHttpRequest> {
        self.renewals.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.renewal_hangs { gate.pass(); }
        Some(http(&format!("{SERVER}/new")))
    }
}

fn http(url: &str) -> ProviderHttpRequest { ProviderHttpRequest::new(url.parse().unwrap()) }

/// Holds threads until it is opened.
#[derive(Clone, Default)]
struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    fn open(&self) { *self.0.0.lock().unwrap() = true; self.0.1.notify_all(); }
    fn pass(&self) { drop(self.0.1.wait_timeout_while(self.0.0.lock().unwrap(), SOON, |open| !*open).unwrap()); }
}

struct Setup { cache: ImageCache, fake: FakeHttp, artwork: Arc<Artwork>, dir: TempDir }

fn setup() -> Setup { setup_with(Artwork::default(), |_| {}) }

fn setup_with(artwork: Artwork, change: impl FnOnce(&mut CacheOptions)) -> Setup {
    let (dir, fake, artwork) = (tempdir().unwrap(), FakeHttp::new(), Arc::new(artwork));
    let mut options = CacheOptions::new(dir.path(), 1024 * 1024);
    change(&mut options);
    let cache = ImageCache::new(options, Arc::new(HttpImageFetcher::new(fake.transport(), artwork.clone())), Notifier::new());
    Setup { cache, fake, artwork, dir }
}

fn get(cache: &ImageCache, request: &ImageRequest) -> ImageResult { cache.request(request).wait(SOON).expect("a result") }
fn url(path: &str) -> ImageRequest { ImageRequest::url(format!("{SERVER}{path}")) }
fn size(image: &DecodedImage) -> (u32, u32) { (image.width, image.height) }
fn until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + SOON;
    while !done() {
        assert!(Instant::now() < end, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn an_image_comes_from_the_network_then_memory_then_disk() {
    let s = setup();
    s.fake.on("GET", "/a.png", image_reply());
    let first = get(&s.cache, &url("/a.png")).unwrap();
    assert_eq!((size(&first), &first.rgba[..4]), ((4, 4), &[61, 174, 233, 255][..]));
    assert!(Arc::ptr_eq(&first, &s.cache.cached(&url("/a.png")).unwrap()));
    // A request for something in memory is finished before it returns.
    assert!(s.cache.request(&url("/a.png")).poll().is_some());
    s.cache.clear_memory();
    assert!(s.cache.cached(&url("/a.png")).is_none());
    assert_eq!(get(&s.cache, &url("/a.png")).unwrap(), first);
    let stats = s.cache.stats();
    assert_eq!((stats.network_loads, stats.memory_hits, stats.disk.disk_hits, stats.disk.writes), (1, 2, 1, 1));
    assert_eq!((stats.decode_attempts, stats.decoded_images, stats.jobs_in_flight, stats.memory_bytes), (2, 2, 0, 64));
}

#[test]
fn images_survive_a_restart() {
    let dir = tempdir().unwrap();
    let fake = FakeHttp::new();
    fake.on("GET", "/a.png", image_reply());
    for _ in 0..2 {
        let fetcher = HttpImageFetcher::new(fake.transport(), Arc::new(Artwork::default()));
        let cache = ImageCache::new(CacheOptions::new(dir.path(), 1024 * 1024), Arc::new(fetcher), Notifier::new());
        get(&cache, &url("/a.png")).unwrap();
    }
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn missing_artwork_degrades_without_a_renewal() {
    let s = setup_with(Artwork { missing: true, ..Default::default() }, |_| {});
    assert_eq!(get(&s.cache, &ImageRequest::new(artwork())), Err(ImageError::Unresolved));
    assert_eq!((s.artwork.resolved.lock().unwrap().len(), s.artwork.renewals.load(Ordering::SeqCst)), (1, 0));
}

#[test]
fn a_cache_miss_passes_the_signed_address_on_without_storing_it() {
    let s = setup();
    s.fake.on("GET", "/old", Reply::new(500, "no"));
    let signed = format!("{SERVER}/poster.jpg?X-Amz-Signature=transient");
    let reference = artwork().with_source_url(&signed);
    assert!(!reference.cache_key().contains("X-Amz-Signature"));
    let request = ImageRequest::new(ArtworkRef::from_cache_key(&reference.cache_key()).unwrap());
    assert_eq!(get(&s.cache, &request), Err(ImageError::Http(500)));
    assert_eq!(s.artwork.resolved.lock().unwrap()[0].source_url(), Some(signed));
}

#[test]
fn identical_requests_share_a_job_across_cancellation() {
    let s = setup();
    let gate = Gate::default();
    let held = gate.clone();
    s.fake.handle(move |_| { held.pass(); Some(image_reply()) });
    let request = url("/shared.png").size(4, 4);
    let first = s.cache.request(&request);
    let second = s.cache.request(&request);
    let third = s.cache.request(&request);
    s.fake.wait_for_requests(1);
    first.cancel();
    drop(third);
    assert_eq!(first.poll(), Some(Err(ImageError::Canceled)));
    assert_eq!(second.poll(), None);
    gate.open();
    assert!(second.wait(SOON).unwrap().is_ok());
    assert_eq!(first.poll(), Some(Err(ImageError::Canceled)));
    let stats = s.cache.stats();
    assert_eq!((s.fake.requests().len(), stats.coalesced_requests, stats.jobs_in_flight, stats.decode_attempts), (1, 2, 0, 1));
}

#[test]
fn concurrent_subscribers_share_a_job() {
    let s = setup();
    let gate = Gate::default();
    let held = gate.clone();
    s.fake.handle(move |_| { held.pass(); Some(image_reply()) });
    let (request, called) = (url("/crowd.png"), Arc::new(AtomicUsize::new(0)));
    let tickets: Mutex<Vec<ImageTicket>> = Mutex::default();
    std::thread::scope(|scope| for _ in 0..16 {
        scope.spawn(|| for _ in 0..10 {
            let count = called.clone();
            let ticket = s.cache.request_with(&request, move |result| { result.unwrap(); count.fetch_add(1, Ordering::SeqCst); });
            tickets.lock().unwrap().push(ticket);
        });
    });
    // Withdraw some while the rest stay on.
    let mut tickets = tickets.into_inner().unwrap();
    tickets.truncate(100);
    gate.open();
    for ticket in &tickets { assert!(ticket.wait(SOON).unwrap().is_ok()); }
    until("every callback ran", || called.load(Ordering::SeqCst) == 100);
    let stats = s.cache.stats();
    assert_eq!((s.fake.requests().len(), stats.network_loads, stats.coalesced_requests, stats.disk.writes), (1, 1, 159, 1));
}

#[test]
fn subscribers_may_come_and_go_at_any_moment() {
    let s = setup();
    s.fake.handle(|_| Some(image_reply()));
    std::thread::scope(|scope| for thread in 0..8usize {
        let cache = &s.cache;
        scope.spawn(move || for round in 0..60usize {
            let ticket = cache.request(&url(&format!("/{}.png", (thread + round) % 5)).size(2, 2));
            match (thread + round) % 4 {
                0 => ticket.cancel(),
                1 => drop(ticket),
                2 if round % 20 == 2 => { cache.clear(); }
                _ => match ticket.wait(SOON).expect("a stuck request") {
                    Ok(image) => assert_eq!(size(&image), (2, 2)),
                    Err(error) => assert_eq!(error, ImageError::Cleared),
                },
            }
        });
    });
    until("no job is left", || s.cache.stats().jobs_in_flight == 0);
}

#[test]
fn sized_images_keep_their_shape() {
    let s = setup();
    let bands = RgbaImage::from_fn(400, 800, |_, y| match y * 3 / 800 {
        0 => Rgba([255, 0, 0, 255]), 1 => Rgba([0, 255, 0, 255]), _ => Rgba([0, 0, 255, 255]),
    });
    s.fake.on("GET", "/portrait.png", Reply::new(200, encode(bands)));
    let request = url("/portrait.png").size(160, 90);
    // From the network, then from disk.
    for _ in 0..2 {
        assert_eq!(size(&get(&s.cache, &request).unwrap()), (160, 320));
        let cropped = get(&s.cache, &request.clone().crop()).unwrap();
        assert_eq!(size(&cropped), (160, 90));
        for y in [2, 45, 87] { assert_eq!(cropped.rgba[(y * 160 + 80) * 4..][..4], [0, 255, 0, 255], "row {y}"); }
        s.cache.clear_memory();
    }
    // With the original in memory, neither disk nor network is needed.
    get(&s.cache, &url("/portrait.png")).unwrap();
    let (hits, loads) = (s.cache.stats().disk.disk_hits, s.cache.stats().network_loads);
    assert_eq!(size(&get(&s.cache, &url("/portrait.png").size(80, 45)).unwrap()), (80, 160));
    assert_eq!((s.cache.stats().disk.disk_hits, s.cache.stats().network_loads), (hits, loads));
}

#[test]
fn a_finished_callback_may_ask_again_at_once() {
    let s = setup();
    s.fake.on("GET", "/reentrant.png", image_reply());
    let cache = Arc::new(s.cache);
    let (again, nested) = (Arc::downgrade(&cache), Arc::new(Mutex::new(None)));
    let slot = nested.clone();
    let first = cache.request_with(&url("/reentrant.png"), move |_| {
        *slot.lock().unwrap() = Some(again.upgrade().unwrap().request(&url("/reentrant.png")));
    });
    first.wait(SOON).unwrap().unwrap();
    until("the nested request ran", || nested.lock().unwrap().is_some());
    assert!(nested.lock().unwrap().take().unwrap().wait(SOON).unwrap().is_ok());
    assert_eq!((s.fake.requests().len(), cache.stats().jobs_in_flight), (1, 0));
}

#[test]
fn a_failure_is_not_remembered() {
    let s = setup();
    s.fake.on("GET", "/flaky.png", Reply::fail(NetworkFailure::ConnectionRefused)).on("GET", "/flaky.png", Reply::new(404, "gone"))
        .on("GET", "/flaky.png", Reply::new(200, "")).on("GET", "/flaky.png", image_reply());
    let mut failures = Vec::new();
    for _ in 0..3 { failures.push(get(&s.cache, &url("/flaky.png")).unwrap_err()); }
    assert_eq!(failures, [ImageError::Network(NetworkFailure::ConnectionRefused), ImageError::Http(404), ImageError::EmptyResponse]);
    assert!(get(&s.cache, &url("/flaky.png")).is_ok());
    // One attempt each: the next frame that needs the image is the retry.
    assert_eq!(s.fake.requests().len(), 4);
}

#[test]
fn the_last_subscriber_leaving_ends_the_job() {
    let s = setup();
    s.fake.on("GET", "/canceled.png", Reply::hang()).on("GET", "/canceled.png", image_reply());
    let ticket = s.cache.request(&url("/canceled.png"));
    s.fake.wait_for_requests(1);
    ticket.cancel();
    assert_eq!(s.cache.stats().jobs_in_flight, 0);
    assert!(get(&s.cache, &url("/canceled.png")).is_ok());
    assert_eq!((s.fake.requests().len(), s.cache.stats().jobs_in_flight, s.cache.stats().disk.writes), (2, 0, 1));
}

/// Hands out bytes when told to, whatever happened to the request in the meantime.
struct Stubborn { gate: Gate, started: AtomicUsize }

impl ImageFetcher for Stubborn {
    fn fetch(&self, _: &ImageSource, _: FetchLimits, _: &CancelToken) -> Result<Vec<u8>, ImageError> {
        if self.started.fetch_add(1, Ordering::SeqCst) == 0 { self.gate.pass(); }
        Ok(png())
    }
}

#[test]
fn clearing_ends_jobs_without_stale_writes() {
    let dir = tempdir().unwrap();
    let fetcher = Arc::new(Stubborn { gate: Gate::default(), started: AtomicUsize::new(0) });
    let cache = ImageCache::new(CacheOptions::new(dir.path(), 1024 * 1024), fetcher.clone(), Notifier::new());
    let cleared = cache.request(&url("/active.png"));
    until("the download began", || fetcher.started.load(Ordering::SeqCst) == 1);
    cache.clear();
    assert_eq!(cleared.poll(), Some(Err(ImageError::Cleared)));
    assert_eq!((cache.stats().jobs_in_flight, cache.disk_bytes()), (0, 0));
    assert!(get(&cache, &url("/active.png")).is_ok());
    let decoded = cache.stats().decoded_images;
    fetcher.gate.open();
    until("the old download was decoded", || cache.stats().decoded_images > decoded);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(cache.stats().disk.writes, 1);
    assert_eq!(cache.disk_bytes(), png().len() as u64);
}

#[test]
fn dropping_the_cache_ends_open_requests() {
    let s = setup();
    s.fake.on("GET", "/hang.png", Reply::hang());
    let heard = Arc::new(Mutex::new(None));
    let slot = heard.clone();
    let ticket = s.cache.request_with(&url("/hang.png"), move |result| *slot.lock().unwrap() = Some(result));
    s.fake.wait_for_requests(1);
    drop(s.cache);
    assert_eq!(ticket.poll(), Some(Err(ImageError::Cleared)));
    assert_eq!(*heard.lock().unwrap(), Some(Err(ImageError::Cleared)));
}

fn quick(options: &mut CacheOptions) { options.limits.network_deadline = Duration::from_millis(80); }

#[test]
fn the_network_wait_is_bounded() {
    let s = setup_with(Artwork::default(), quick);
    s.fake.on("GET", "/hang.png", Reply::hang()).on("GET", "/stall.png", Reply::stalled(200));
    let started = Instant::now();
    assert_eq!(get(&s.cache, &url("/hang.png")), Err(ImageError::TimedOut));
    assert_eq!(get(&s.cache, &url("/stall.png")), Err(ImageError::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn the_renewal_wait_is_bounded() {
    let gate = Gate::default();
    let s = setup_with(Artwork { renewal_hangs: Some(gate.clone()), ..Default::default() }, quick);
    s.fake.on("GET", "/old", Reply::new(401, "expired"));
    let started = Instant::now();
    assert_eq!(get(&s.cache, &ImageRequest::new(artwork())), Err(ImageError::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!((s.fake.requests().len(), s.cache.stats().jobs_in_flight), (1, 0));
    gate.open();
}

#[test]
fn the_download_size_is_bounded() {
    let s = setup_with(Artwork::default(), |options| options.limits.max_network_bytes = 1024);
    s.fake.on("GET", "/large.png", Reply::new(200, vec![b'x'; 1025]))
        .on("GET", "/honest.png", Reply::stalled(200).header("Content-Length", "1025"));
    // Again after the failure: nothing of it was kept.
    for sent in 1..=2 {
        assert_eq!(get(&s.cache, &url("/large.png")), Err(ImageError::ResponseTooLarge));
        assert_eq!(s.fake.requests().len(), sent);
    }
    // The announced size is enough to refuse; the body never arrives.
    assert_eq!(get(&s.cache, &url("/honest.png")), Err(ImageError::ResponseTooLarge));
    assert_eq!(s.cache.stats().disk.writes, 0);
}

#[test]
fn decoded_memory_is_bounded() {
    let s = setup_with(Artwork::default(), |options| options.limits.max_decoded_bytes = 1024);
    s.fake.on("GET", "/bomb.png", Reply::new(200, encode(RgbaImage::new(64, 64))));
    assert_eq!(get(&s.cache, &url("/bomb.png")), Err(ImageError::DecodedTooLarge));
    assert_eq!(get(&s.cache, &url("/bomb.png").size(500, 500)), Err(ImageError::RequestTooLarge));
    assert_eq!(s.cache.stats().disk.writes, 0);
}

#[test]
fn the_decoded_limit_leaves_a_valid_file_alone() {
    let s = setup_with(Artwork::default(), |options| options.limits.max_decoded_bytes = 1024);
    let request = url("/valid.png");
    s.cache.store().write(&request.source.key(), encode(RgbaImage::new(64, 64))).unwrap();
    for _ in 0..2 { assert_eq!(get(&s.cache, &request), Err(ImageError::DecodedTooLarge)); }
    assert!(s.fake.requests().is_empty());
    assert!(s.cache.store().lookup(&request.source.key()).is_some());
    assert_eq!(size(&get(&s.cache, &request.size(8, 8)).unwrap()), (8, 8));
}

#[test]
fn damaged_files_are_downloaded_again() {
    let s = setup();
    s.fake.handle(|_| Some(image_reply()));
    let whole = encode(RgbaImage::from_fn(64, 64, |x, y| Rgba([(x * y) as u8, x as u8, y as u8, 255])));
    for (at, damaged) in [b"not an image".to_vec(), whole[..whole.len() / 2].to_vec(), whole[..20].to_vec()].into_iter().enumerate() {
        let request = url(&format!("/damaged-{at}.png"));
        s.cache.store().write(&request.source.key(), damaged).unwrap();
        assert_eq!(size(&get(&s.cache, &request).unwrap()), (4, 4));
        assert_eq!(s.fake.requests().len(), at + 1);
        s.cache.clear_memory();
        assert!(get(&s.cache, &request).is_ok());
        assert_eq!(s.fake.requests().len(), at + 1, "the good copy was kept");
    }
}

#[test]
fn damaged_downloads_are_not_stored() {
    let s = setup();
    s.fake.on("GET", "/broken.png", Reply::new(200, "<html>Sign in</html>"));
    assert!(matches!(get(&s.cache, &url("/broken.png")), Err(ImageError::Decode(_))));
    assert_eq!(s.cache.stats().disk.writes, 0);
}

#[test]
fn a_refused_address_is_renewed_exactly_once() {
    for status in [401, 403] {
        let s = setup();
        s.fake.on("GET", "/old", Reply::new(status, "expired")).on("GET", "/new", image_reply());
        assert!(get(&s.cache, &ImageRequest::new(artwork())).is_ok());
        assert_eq!((s.fake.requests().len(), s.artwork.renewals.load(Ordering::SeqCst)), (2, 1));

        let s = setup();
        s.fake.on("GET", "/old", Reply::new(status, "expired")).on("GET", "/new", Reply::new(status, "still"));
        assert_eq!(get(&s.cache, &ImageRequest::new(artwork())), Err(ImageError::Http(status)));
        assert_eq!((s.fake.requests().len(), s.artwork.renewals.load(Ordering::SeqCst)), (2, 1));

        // Nobody can renew a plain address.
        s.fake.on("GET", "/plain", Reply::new(status, "no"));
        assert_eq!(get(&s.cache, &url("/plain")), Err(ImageError::Http(status)));
        assert_eq!(s.artwork.renewals.load(Ordering::SeqCst), 1);
    }
}

/// Records the order downloads begin in, and holds each until its gate opens.
#[derive(Default)]
struct Ordered { begun: Mutex<Vec<String>>, gates: HashMap<String, Gate>, everything: Gate }

impl ImageFetcher for Ordered {
    fn fetch(&self, source: &ImageSource, _: FetchLimits, _: &CancelToken) -> Result<Vec<u8>, ImageError> {
        self.begun.lock().unwrap().push(source.key());
        self.gates.get(&source.key()).unwrap_or(&self.everything).pass();
        Ok(png())
    }
}

#[test]
fn visible_images_go_before_prefetches() {
    let dir = tempdir().unwrap();
    let gates = ["v0", "v1"].map(|key| (key.to_owned(), Gate::default())).into();
    let fetcher = Arc::new(Ordered { gates, ..Default::default() });
    let cache = ImageCache::new(CacheOptions::new(dir.path(), 1024 * 1024), fetcher.clone(), Notifier::new());
    let begun = || fetcher.begun.lock().unwrap().clone();
    let ask = |key: String, visible: bool| {
        let request = ImageRequest::url(key);
        cache.request(&if visible { request } else { request.prefetch() })
    };
    // Prefetches take half the threads and no more.
    let prefetches: Vec<_> = (0..8).map(|at| {
        let ticket = ask(format!("p{at}"), false);
        until("it queued up", || cache.stats().disk.disk_misses == at + 1);
        ticket
    }).collect();
    until("four prefetches run", || begun().len() == 4);
    let visible: Vec<_> = (0..4).map(|at| ask(format!("v{at}"), true)).collect();
    until("the visible ones run beside them", || begun().len() == 8);
    assert!(begun()[4..].iter().all(|key| key.starts_with('v')), "{:?}", begun());

    // Scrolling p7 into view lets it overtake the older prefetches.
    prefetches[7].set_priority(Priority::Visible);
    fetcher.gates["v0"].open();
    until("one more runs", || begun().len() == 9);
    assert_eq!(begun()[8], "p7");
    // And so does a visible request for an image already being prefetched.
    let seen = ask("p6".into(), true);
    fetcher.gates["v1"].open();
    until("one more runs", || begun().len() == 10);
    assert_eq!(begun()[9], "p6");
    fetcher.everything.open();
    seen.wait(SOON).unwrap().unwrap();
    for ticket in prefetches.iter().chain(&visible) { assert!(ticket.wait(SOON).unwrap().is_ok()); }
}

struct Panics(AtomicBool);

impl ImageFetcher for Panics {
    fn fetch(&self, _: &ImageSource, _: FetchLimits, _: &CancelToken) -> Result<Vec<u8>, ImageError> {
        if !self.0.swap(true, Ordering::SeqCst) { panic!("expected by this test"); }
        Ok(png())
    }
}

#[test]
fn a_bug_in_loading_fails_one_request() {
    let dir = tempdir().unwrap();
    let cache = ImageCache::new(CacheOptions::new(dir.path(), 1024), Arc::new(Panics(AtomicBool::new(false))), Notifier::new());
    assert_eq!(get(&cache, &url("/a")), Err(ImageError::Internal));
    assert!(get(&cache, &url("/a")).is_ok());
}

#[test]
fn the_notifier_wakes_the_ui_after_the_result_is_there() {
    let (dir, fake, notifier) = (tempdir().unwrap(), FakeHttp::new(), Notifier::new());
    fake.on("GET", "/a.png", image_reply());
    let ticket: Arc<Mutex<Option<ImageTicket>>> = Arc::default();
    let (seen, polled) = (Arc::new(AtomicBool::new(false)), ticket.clone());
    let done = seen.clone();
    notifier.install(move || if polled.lock().unwrap().as_ref().unwrap().poll().is_some() { done.store(true, Ordering::SeqCst); });
    let fetcher = HttpImageFetcher::new(fake.transport(), Arc::new(Artwork::default()));
    let cache = ImageCache::new(CacheOptions::new(dir.path(), 1024 * 1024), Arc::new(fetcher), notifier);
    {
        let mut slot = ticket.lock().unwrap();
        *slot = Some(cache.request(&url("/a.png")));
    }
    until("the notifier saw the image", || seen.load(Ordering::SeqCst));
}

#[test]
fn addresses_stay_out_of_debug_output_and_errors() {
    let signed = ImageRequest::url("https://images.test/poster?X-Amz-Signature=topsecret&token=topsecret");
    assert!(!format!("{signed:?}").contains("topsecret"));
    let s = setup();
    s.fake.handle(|_| Some(Reply::fail(NetworkFailure::Tls)));
    let error = get(&s.cache, &signed).unwrap_err();
    assert!(!format!("{error} {error:?}").contains("images.test"));
    assert_eq!(ImageRequest::url("x").size(0, 5).size, None);
    assert_eq!(ImageRequest::url("x").size(3, 5).size, Some(Size { width: 3, height: 5 }));
}

#[test]
fn the_configured_size_applies_at_once() {
    let home = tempdir().unwrap();
    let config = Config::new(Paths::under(home.path()), Timers::manual());
    let options = CacheOptions::from_config(&config);
    assert_eq!(options.directory, config.paths().app_cache_dir.join("bloom_images"));
    assert_eq!(options.max_disk_bytes, 500 * 1024 * 1024);
    config.set_image_cache_size_mb(100);
    let fetcher = HttpImageFetcher::new(FakeHttp::new().transport(), Arc::new(Artwork::default()));
    let cache = ImageCache::new(options, Arc::new(fetcher), Notifier::new());
    cache.follow_config(&config);
    let store = cache.store();
    for index in 0..3 { store.write(&format!("big-{index}"), vec![0; 20 * 1024 * 1024]).unwrap(); }
    assert_eq!(cache.disk_bytes(), 60 * 1024 * 1024);
    config.set_image_cache_size_mb(50);
    assert_eq!(cache.disk_bytes(), 40 * 1024 * 1024);
}

#[test]
fn playback_gives_memory_back() {
    let home = tempdir().unwrap();
    let config = Config::new(Paths::under(home.path()), Timers::manual());
    let s = setup();
    s.fake.handle(|_| Some(image_reply()));
    let _dir = s.dir;
    let cache = Arc::new(s.cache);
    let trimmer = PlaybackTrimmer::new(cache.clone(), config.clone());
    let request = url("/a.png");
    get(&cache, &request).unwrap();
    trimmer.set_playback_active(true);
    assert!(cache.cached(&request).is_none());
    assert!(cache.disk_bytes() > 0);
    // Once per playback: what loads during it stays.
    get(&cache, &request).unwrap();
    trimmer.set_playback_active(true);
    assert!(cache.cached(&request).is_some());
    trimmer.set_playback_active(false);
    config.set_performance_mode_enabled(true);
    trimmer.set_playback_active(true);
    assert_eq!((cache.cached(&request), cache.disk_bytes()), (None, 0));
}
