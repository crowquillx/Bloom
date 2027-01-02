use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bloom_models::{MediaRef, PlaybackDescriptor, PlaybackMethod, StreamRequest};
use bloom_mpv::seek_preview::{HELPER_FLAG, LocalSeekPreview, SeekPreviewEvent, SeekPreviewOptions};
use bloom_rt::Timers;
use url::Url;

use super::support::{Log, TempDir, Test, assert_quick, this_program, wait_until};

macro_rules! tests { ($($name:ident),* $(,)?) => { pub const TESTS: &[Test] = &[$((concat!("seek_preview::", stringify!($name)), $name)),*]; } }

tests! {
    batches_start_at_the_centre, requests_wait_for_scrubbing_to_settle, scrolled_away_frames_are_dropped,
    suspension_holds_the_batch_until_resumed, frames_are_paced, a_failure_waits_before_retrying, three_failures_stop_generation,
    unsupported_sources_are_rejected, a_new_source_drops_old_images, a_missing_helper_disables_previews, a_stalled_helper_has_a_deadline,
    a_misbehaving_helper_is_stopped, header_injection_is_rejected, a_stream_refresh_keeps_images,
    a_refreshed_stream_is_tried_after_giving_up, shutdown_leaves_no_files,
    real_timeline, real_interframe_timeline, real_failures_keep_earlier_previews, real_source_change, real_decoder_failure,
    real_stalled_stream, real_authenticated_ranges, real_tone_mapping, real_self_test_with_a_utf8_locale,
}

pub const FAKE_FLAG: &str = "--fake-seek-preview";
pub const SHUTDOWN_FLAG: &str = "--preview-shutdown";

struct Preview { previews: Arc<LocalSeekPreview>, log: Log<SeekPreviewEvent>, dir: Arc<TempDir> }

fn options(dir: &TempDir, flag: &str) -> SeekPreviewOptions {
    // With a library from another system the tests need that system's loader for child processes too.
    let loader = std::env::var("BLOOM_TEST_LOADER").unwrap_or_default();
    let program = if loader.is_empty() { this_program() } else { std::env::args().next().unwrap() };
    let helper: Vec<OsString> = loader.split_whitespace().map(OsString::from).chain([program.into(), flag.into()]).collect();
    SeekPreviewOptions {
        helper, timeout: Duration::from_secs(10), cache_root: Some(dir.file("cache")), pace: Duration::ZERO,
        request_delay: Duration::ZERO, retry_delay: Duration::ZERO, timers: Timers::new(),
    }
}

impl Preview {
    fn fake(change: impl FnOnce(&mut SeekPreviewOptions)) -> Self { Self::new(FAKE_FLAG, change) }
    fn real(change: impl FnOnce(&mut SeekPreviewOptions)) -> Self { Self::new(HELPER_FLAG, change) }

    fn new(flag: &str, change: impl FnOnce(&mut SeekPreviewOptions)) -> Self {
        let dir = Arc::new(TempDir::new());
        let mut options = options(&dir, flag);
        change(&mut options);
        let previews = Arc::new(LocalSeekPreview::new(options));
        Self { log: Log::of(previews.events()), previews, dir }
    }

    fn request_to(&self, last: i64) { for second in (0..=last).step_by(10) { self.previews.request(second as f64); } }
    fn ready(&self) -> usize { self.log.count(|event| *event == SeekPreviewEvent::FramesChanged) }
    fn unavailable(&self) -> usize { self.log.count(|event| *event == SeekPreviewEvent::Unavailable) }
    fn finished(&self) -> Vec<bool> { self.log.pick(|event| if let SeekPreviewEvent::Finished { complete } = event { Some(*complete) } else { None }) }
    fn frame(&self, second: i64) -> Option<PathBuf> { self.previews.frame_at(second as f64) }
    fn brightness(&self, second: i64) -> i32 {
        let image = image::open(self.frame(second).unwrap()).unwrap().to_rgb8();
        assert_eq!(image.dimensions(), (320, 180));
        image.get_pixel(160, 90)[0].into()
    }

    /// Records the order in which frames up to `last` seconds appear.
    fn arrivals(&self, last: i64) -> Arc<Mutex<Vec<i64>>> {
        let arrivals = Arc::new(Mutex::new(Vec::new()));
        let (seen, previews) = (arrivals.clone(), Arc::downgrade(&self.previews));
        self.previews.events().subscribe(move |_| {
            let Some(previews) = previews.upgrade() else { return };
            let mut seen = seen.lock().unwrap();
            for second in (0..=last).step_by(10) {
                if !seen.contains(&second) && previews.frame_at(second as f64).is_some() { seen.push(second); }
            }
        }).forever();
        arrivals
    }
}

fn source(url: &str, seconds: i64) -> PlaybackDescriptor {
    PlaybackDescriptor {
        media: MediaRef::new("connection", "item"),
        media_version_id: "version".into(),
        stream: StreamRequest { url: Some(Url::parse(url).unwrap()), method: PlaybackMethod::DirectPlay, ..Default::default() },
        duration_ms: seconds * 1000,
        ..Default::default()
    }
}

fn file(path: &Path, seconds: i64) -> PlaybackDescriptor { source(Url::from_file_path(path).unwrap().as_str(), seconds) }
fn sleep(ms: u64) { std::thread::sleep(Duration::from_millis(ms)); }

fn batches_start_at_the_centre() {
    let preview = Preview::fake(|_| {});
    preview.previews.set_source(&source("http://fake.test/a", 121), false);
    assert!(preview.previews.is_available() && preview.frame(0).is_none());
    let arrivals = preview.arrivals(120);
    sleep(50);
    assert!(!preview.previews.is_running(), "nothing is read unless asked for");
    preview.request_to(120);
    preview.request_to(120);
    wait_until("all frames exist", || preview.ready() == 13);
    wait_until("the helper ended", || preview.finished().last() == Some(&true));
    let arrivals = arrivals.lock().unwrap().clone();
    assert_eq!(arrivals.len(), 13);
    // The first requests may already have settled into a batch of their own.
    if preview.finished().len() == 1 && arrivals[0] == 60 { assert_eq!(arrivals[..3], [60, 50, 70]); }
    assert_eq!(preview.previews.frame_at(9.9), preview.frame(0));
    assert!(preview.frame(-1).is_none() && preview.frame(121).is_none() && preview.previews.frame_at(f64::NAN).is_none());
    let cached = preview.frame(120).unwrap();
    preview.previews.clear();
    wait_until("the images are gone", || !cached.exists());
    assert!(!preview.previews.is_available() && preview.frame(0).is_none());
}

fn requests_wait_for_scrubbing_to_settle() {
    let timers = Timers::manual();
    let preview = Preview::fake(|options| { options.timers = timers.clone(); options.request_delay = Duration::from_millis(300); });
    preview.previews.set_source(&source("http://fake.test/a", 41), false);
    let arrivals = preview.arrivals(40);
    preview.previews.request(0.0);
    timers.advance(Duration::from_millis(299));
    preview.previews.request(10.0);
    timers.advance(Duration::from_millis(299));
    assert!(!preview.previews.is_running(), "a new frame restarts the delay");
    // Asking again for a waiting frame counts as well: it is not in a batch yet.
    preview.previews.request(20.0);
    timers.advance(Duration::from_millis(300));
    assert!(preview.previews.is_running());
    wait_until("the batch is done", || preview.finished() == [true]);
    assert_eq!(*arrivals.lock().unwrap(), [10, 0, 20], "centre first");
    assert!(preview.frame(30).is_none());
}

fn scrolled_away_frames_are_dropped() {
    let timers = Timers::manual();
    let preview = Preview::fake(|options| { options.timers = timers.clone(); options.request_delay = Duration::from_millis(400); });
    preview.previews.set_source(&source("http://fake.test/a", 121), false);
    preview.previews.request(0.0);
    for _ in 0..4 { timers.advance(Duration::from_millis(390)); preview.previews.request(50.0); }
    timers.advance(Duration::from_millis(400));
    wait_until("the batch is done", || preview.finished() == [true]);
    assert!(preview.frame(50).is_some() && preview.frame(0).is_none());
}

fn suspension_holds_the_batch_until_resumed() {
    let preview = Preview::fake(|options| options.pace = Duration::from_millis(50));
    preview.previews.set_source(&source("http://fake.test/a", 41), false);
    preview.previews.set_suspended(true);
    preview.request_to(40);
    sleep(150);
    assert!(!preview.previews.is_running() && preview.previews.is_suspended() && preview.ready() == 0);
    preview.previews.set_suspended(false);
    wait_until("a frame exists", || preview.ready() >= 1);
    preview.previews.set_suspended(true);
    assert!(!preview.previews.is_running());
    let before = preview.ready();
    sleep(100);
    assert_eq!(preview.ready(), before);
    preview.previews.set_suspended(false);
    wait_until("the rest exists", || preview.ready() == 5);
}

fn frames_are_paced() {
    let preview = Preview::fake(|options| options.pace = Duration::from_millis(300));
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let seen = arrivals.clone();
    preview.previews.events().subscribe(move |event| if *event == SeekPreviewEvent::FramesChanged { seen.lock().unwrap().push(Instant::now()); }).forever();
    preview.previews.set_source(&source("http://fake.test/a", 41), false);
    preview.previews.set_suspended(true);
    preview.request_to(20);
    sleep(50);
    preview.previews.set_suspended(false);
    wait_until("three frames exist", || arrivals.lock().unwrap().len() == 3);
    for pair in arrivals.lock().unwrap().windows(2) { assert!(pair[1] - pair[0] >= Duration::from_millis(280), "{:?}", pair[1] - pair[0]); }
}

fn a_failure_waits_before_retrying() {
    let timers = Timers::manual();
    let preview = Preview::fake(|options| { options.timers = timers.clone(); options.retry_delay = Duration::from_secs(60); });
    preview.previews.set_source(&source("http://fake.test/a?end=5", 121), false);
    // The centre of this batch is past the end, so it fails first.
    preview.previews.request(0.0);
    preview.previews.request(120.0);
    timers.advance(Duration::ZERO);
    wait_until("the first frame failed", || preview.finished() == [false]);
    timers.advance(Duration::from_secs(59));
    sleep(50);
    assert!(!preview.previews.is_running() && preview.previews.is_available() && preview.frame(0).is_none());
    timers.advance(Duration::from_secs(1));
    wait_until("the rest is done", || preview.finished() == [false, true]);
    assert!(preview.frame(0).is_some());
    preview.previews.request(120.0);
    timers.advance(Duration::ZERO);
    assert!(!preview.previews.is_running(), "a frame that failed is not tried again");
}

fn three_failures_stop_generation() {
    let preview = Preview::fake(|_| {});
    preview.previews.set_source(&source("http://fake.test/a?end=5", 121), false);
    preview.previews.request(0.0);
    wait_until("the first batch is done", || preview.finished() == [true]);
    preview.previews.set_suspended(true);
    for second in [100, 110, 120, 90] { preview.previews.request(f64::from(second)); }
    sleep(50);
    preview.previews.set_suspended(false);
    wait_until("it gave up", || preview.finished() == [true, false, false, false]);
    preview.previews.request(10.0);
    sleep(100);
    assert!(!preview.previews.is_running() && preview.finished().len() == 4);
    assert!(preview.unavailable() == 0 && preview.previews.is_available() && preview.frame(0).unwrap().exists());
}

fn unsupported_sources_are_rejected() {
    let preview = Preview::fake(|_| {});
    let good = source("https://media.test/video.mkv", 41);
    let mut transcode = good.clone();
    transcode.stream.method = PlaybackMethod::Transcode;
    let with_duration = |duration_ms| PlaybackDescriptor { duration_ms, ..good.clone() };
    for bad in [
        transcode, with_duration(0), with_duration(24 * 60 * 60 * 1000 + 1), PlaybackDescriptor::default(),
        source("https://user:password@media.test/video", 41), source("exec://invalid", 41),
    ] {
        preview.previews.set_source(&good, false);
        assert!(preview.previews.is_available());
        preview.previews.set_source(&bad, false);
        assert!(!preview.previews.is_available(), "{bad:?}");
    }
}

fn a_new_source_drops_old_images() {
    let preview = Preview::fake(|_| {});
    preview.previews.set_source(&source("http://fake.test/a", 41), false);
    preview.previews.request(0.0);
    wait_until("a frame exists", || preview.frame(0).is_some());
    let old = preview.frame(0).unwrap();
    preview.previews.set_source(&source("http://fake.test/b", 41), false);
    assert!(preview.frame(0).is_none());
    preview.request_to(40);
    wait_until("all frames exist", || (0..5).all(|index| preview.frame(index * 10).is_some()));
    wait_until("the old images are gone", || !old.exists());
    assert_ne!(preview.frame(0), Some(old));
    assert_eq!(preview.unavailable(), 0);
}

fn a_missing_helper_disables_previews() {
    let preview = Preview::fake(|options| options.helper = vec!["/missing/bloom".into()]);
    preview.previews.set_source(&source("http://fake.test/a", 41), false);
    assert!(!preview.previews.is_available());
}

fn a_stalled_helper_has_a_deadline() {
    for seconds in [1, 41] {
        let preview = Preview::fake(|options| options.timeout = Duration::from_millis(250));
        preview.previews.set_source(&source("http://fake.test/a?mode=stall", seconds), false);
        assert_quick("request", || preview.previews.request(0.0));
        wait_until("the deadline passed", || preview.finished() == [false]);
        assert!(!preview.previews.is_running() && preview.frame(0).is_none());
    }
}

fn a_misbehaving_helper_is_stopped() {
    std::thread::scope(|scope| for mode in ["early-exit", "wrong-stage", "wrong-frame", "large", "broken"] {
        scope.spawn(move || {
            let preview = Preview::fake(|_| {});
            preview.previews.set_source(&source(&format!("http://fake.test/a?mode={mode}"), 41), false);
            preview.previews.request(0.0);
            wait_until(mode, || preview.finished() == [false]);
            assert_eq!(preview.unavailable(), 1, "{mode}");
            assert!(!preview.previews.is_available() && preview.frame(0).is_none(), "{mode}");
        });
    });
}

/// The real helper refuses the request before it needs libmpv.
fn header_injection_is_rejected() {
    let preview = Preview::real(|_| {});
    let mut descriptor = source("https://media.test/video", 41);
    descriptor.stream.headers.insert("Authorization", "value\r\nInjected: yes");
    preview.previews.set_source(&descriptor, false);
    preview.previews.request(0.0);
    wait_until("it was refused", || preview.unavailable() == 1);
}

fn a_stream_refresh_keeps_images() {
    let preview = Preview::fake(|options| options.pace = Duration::from_millis(30));
    preview.previews.set_source(&source("http://fake.test/a", 41), false);
    preview.previews.set_suspended(true);
    preview.request_to(40);
    sleep(50);
    preview.previews.set_suspended(false);
    wait_until("a frame exists", || preview.ready() >= 1);
    let first = (0..5).map(|index| index * 10).find(|second| preview.frame(*second).is_some()).unwrap();
    let image = preview.frame(first);
    preview.previews.update_stream(&source("http://fake.test/refreshed", 41).stream);
    wait_until("the batch is done", || preview.finished() == [true]);
    assert_eq!((preview.ready(), preview.frame(first)), (5, image));
    let last = preview.frame(40);
    preview.previews.update_stream(&file(&preview.dir.file("missing-audio-only-replacement"), 41).stream);
    assert_eq!((preview.frame(40), preview.finished().len()), (last, 1), "nothing left to make");
    preview.previews.update_stream(&StreamRequest::default());
    assert!(!preview.previews.is_available());
}

fn a_refreshed_stream_is_tried_after_giving_up() {
    let preview = Preview::fake(|_| {});
    preview.previews.set_source(&source("http://fake.test/a?mode=early-exit", 41), false);
    preview.previews.request(0.0);
    wait_until("it gave up", || preview.unavailable() == 1);
    assert!(!preview.previews.is_available());
    preview.previews.update_stream(&source("http://fake.test/a", 41).stream);
    assert!(preview.previews.is_available());
    preview.previews.request(0.0);
    wait_until("the frame exists", || preview.frame(0).is_some());
}

/// The other side of [`shutdown_leaves_no_files`], run by a process of its own.
pub fn shut_down_while_running(directory: &str) {
    let dir = TempDir(directory.into());
    let previews = LocalSeekPreview::new(options(&dir, FAKE_FLAG));
    previews.set_source(&source("http://fake.test/a?mode=stall", 41), false);
    previews.request(0.0);
    let started = || std::fs::read_dir(dir.file("cache")).is_ok_and(|mut entries| entries.next().is_some());
    wait_until("the helper runs", || previews.is_running() && started());
    drop(previews);
    std::mem::forget(dir);
}

fn shutdown_leaves_no_files() {
    let dir = TempDir::new();
    let mut command = child(&[SHUTDOWN_FLAG, dir.0.to_str().unwrap()]);
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(std::fs::read_dir(dir.file("cache")).unwrap().count(), 0);
}

fn child(args: &[&str]) -> Command {
    let helper = options(&TempDir::new(), "").helper;
    let mut command = Command::new(&helper[0]);
    command.args(&helper[1..helper.len() - 1]).args(args).stdin(Stdio::null());
    command
}

// The rest needs libmpv.

fn has_libmpv() -> bool {
    let set = std::env::var_os("BLOOM_LIBMPV").is_some();
    if !set { println!("  skipped: BLOOM_LIBMPV is not set"); }
    set
}

fn fixture(name: &str) -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures").join(name).canonicalize().unwrap() }

/// A frame per second, each brighter than the one before.
fn video(dir: &TempDir, name: &str, offset: usize, frames: usize) -> PathBuf {
    let mut content = b"YUV4MPEG2 W64 H36 F1:1 Ip A1:1 C420jpeg\n".to_vec();
    for frame in 0..frames {
        content.extend_from_slice(b"FRAME\n");
        let luma = 40 + frame * if frames > 70 { 1 } else { 3 } + offset;
        content.resize(content.len() + 64 * 36, luma as u8);
        content.resize(content.len() + 64 * 36 / 2, 128);
    }
    let path = dir.file(name);
    std::fs::write(&path, content).unwrap();
    path
}

fn real_timeline() {
    if !has_libmpv() { return; }
    let preview = Preview::real(|options| options.request_delay = Duration::from_millis(50));
    preview.previews.set_source(&file(&video(&preview.dir, "sample.y4m", 0, 121), 121), false);
    let arrivals = preview.arrivals(120);
    preview.request_to(120);
    wait_until("all frames exist", || preview.ready() == 13);
    assert_eq!(arrivals.lock().unwrap()[..3], [60, 50, 70]);
    assert_eq!(preview.unavailable(), 0);
    let levels: Vec<i32> = (0..13).map(|index| preview.brightness(index * 10)).collect();
    assert!(levels.windows(2).all(|pair| pair[1] > pair[0] + 5), "{levels:?}");
}

fn real_interframe_timeline() {
    if !has_libmpv() { return; }
    let preview = Preview::real(|options| options.request_delay = Duration::from_millis(50));
    preview.previews.set_source(&file(&fixture("seek-preview-h264.mkv"), 121), false);
    let arrivals = preview.arrivals(120);
    preview.request_to(120);
    wait_until("the batch is done", || preview.finished() == [true]);
    let arrivals = arrivals.lock().unwrap().clone();
    assert_eq!((arrivals.len(), arrivals[0]), (13, 60));
    let (first, last) = (preview.brightness(0), preview.brightness(120));
    let range = f64::from(last - first);
    assert!(range > 100.0);
    // Keyframe seeks can land up to one 15-second group from the requested time.
    let tolerance = (range * 15.0 / 120.0).ceil() as i32 + 3;
    let mut previous = -1;
    for second in (0..=120).step_by(10) {
        let (level, expected) = (preview.brightness(second), first + (range * second as f64 / 120.0).round() as i32);
        assert!((level - expected).abs() <= tolerance, "{level} instead of {expected} at {second} s");
        assert!(level >= previous - 2);
        previous = level;
    }
}

fn real_failures_keep_earlier_previews() {
    if !has_libmpv() { return; }
    let preview = Preview::real(|options| options.request_delay = Duration::from_millis(50));
    // The file is shorter than its stated length.
    preview.previews.set_source(&file(&video(&preview.dir, "short.y4m", 0, 41), 121), false);
    preview.previews.request(0.0);
    wait_until("the first batch is done", || preview.finished() == [true]);
    preview.request_to(120);
    wait_until("it gave up", || preview.finished().len() == 4);
    assert_eq!(preview.finished().last(), Some(&false));
    preview.previews.request(10.0);
    sleep(200);
    assert!(!preview.previews.is_running() && preview.finished().len() == 4);
    assert!(preview.unavailable() == 0 && preview.previews.is_available());
    preview.brightness(0);
}

fn real_source_change() {
    if !has_libmpv() { return; }
    let preview = Preview::real(|_| {});
    preview.previews.set_source(&file(&video(&preview.dir, "first.y4m", 0, 41), 41), false);
    preview.previews.request(0.0);
    wait_until("a frame exists", || preview.frame(0).is_some());
    let (old, level) = (preview.frame(0).unwrap(), preview.brightness(0));
    preview.previews.set_source(&file(&video(&preview.dir, "second.y4m", 30, 41), 41), false);
    preview.request_to(40);
    wait_until("all frames exist", || (0..5).all(|index| preview.frame(index * 10).is_some()));
    wait_until("the old images are gone", || !old.exists());
    assert_eq!(preview.unavailable(), 0);
    assert!(preview.brightness(0) > level + 20);
}

fn real_decoder_failure() {
    if !has_libmpv() { return; }
    let preview = Preview::real(|_| {});
    preview.previews.set_source(&file(&preview.dir.file("missing.mkv"), 41), false);
    preview.request_to(40);
    wait_until("it gave up", || preview.unavailable() == 1);
    assert!(!preview.previews.is_available() && preview.frame(0).is_none());
}

fn real_stalled_stream() {
    if !has_libmpv() { return; }
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let preview = Preview::real(|options| options.timeout = Duration::from_millis(250));
    preview.previews.set_source(&source(&format!("http://{}/stalled.mkv", server.local_addr().unwrap()), 41), false);
    preview.previews.request(0.0);
    wait_until("the deadline passed", || preview.finished() == [false]);
    assert!(!preview.previews.is_running() && preview.frame(0).is_none());
}

fn real_authenticated_ranges() {
    if !has_libmpv() { return; }
    let preview = Preview::real(|_| {});
    let media = std::fs::read(video(&preview.dir, "stream.y4m", 0, 41)).unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = server.local_addr().unwrap();
    let (requests, authenticated) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(true)));
    let (count, ok) = (requests.clone(), authenticated.clone());
    // Left waiting for connections until the tests end.
    std::thread::spawn(move || for stream in server.incoming().flatten() {
        let (media, count, ok) = (media.clone(), count.clone(), ok.clone());
        std::thread::spawn(move || {
            let request = serve(stream, &media);
            count.fetch_add(1, Ordering::Relaxed);
            let good = request.contains("Authorization: Bearer test-secret,comma\r\n") && request.starts_with("GET /video.y4m?opaque=preserved ");
            if !good { ok.store(false, Ordering::Relaxed); }
        });
    });
    let mut descriptor = source(&format!("http://{address}/video.y4m?opaque=preserved"), 41);
    descriptor.stream.headers.insert("Authorization", "Bearer test-secret,comma");
    preview.previews.set_source(&descriptor, false);
    preview.request_to(40);
    wait_until("all frames exist", || preview.ready() == 5);
    assert_eq!(preview.unavailable(), 0);
    assert!(requests.load(Ordering::Relaxed) > 0 && authenticated.load(Ordering::Relaxed));
}

/// Answers one request with the range it asks for and returns the request's head.
fn serve(mut stream: std::net::TcpStream, media: &[u8]) -> String {
    let (mut head, mut byte) = (Vec::new(), [0]);
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|count| count == 1) { head.push(byte[0]); }
    let head = String::from_utf8(head).unwrap();
    let range = head.to_lowercase().split("\r\nrange: bytes=").nth(1).and_then(|rest| {
        let (start, end) = rest.split("\r\n").next()?.split_once('-')?;
        Some((start.parse::<usize>().ok()?, end.parse().unwrap_or(usize::MAX).min(media.len() - 1)))
    });
    let (start, end) = range.unwrap_or((0, media.len() - 1));
    if start > end {
        let _ = stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nConnection: close\r\n\r\n");
        return head;
    }
    let status = if range.is_some() { "206 Partial Content" } else { "200 OK" };
    let mut reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n", end - start + 1);
    if range.is_some() { reply += &format!("Content-Range: bytes {start}-{end}/{}\r\n", media.len()); }
    let _ = stream.write_all((reply + "Connection: close\r\n\r\n").as_bytes()).and_then(|()| stream.write_all(&media[start..=end]));
    head
}

fn real_tone_mapping() {
    if !has_libmpv() { return; }
    let pixel = |tone_map| {
        let preview = Preview::real(|_| {});
        preview.previews.set_source(&file(&fixture("seek-preview-hdr.mkv"), 11), tone_map);
        preview.request_to(10);
        wait_until("both frames exist", || preview.ready() == 2);
        image::open(preview.frame(0).unwrap()).unwrap().to_rgb8().get_pixel(160, 90).0.map(i32::from)
    };
    let (raw, mapped) = (pixel(false), pixel(true));
    assert!((mapped[0] - raw[0]).abs() > 10, "{raw:?} {mapped:?}");
    assert!((mapped[0] - mapped[1]).abs() <= 2 && (mapped[0] - mapped[2]).abs() <= 2, "{mapped:?}");
}

fn real_self_test_with_a_utf8_locale() {
    if !has_libmpv() { return; }
    let output = child(&[HELPER_FLAG, "--self-test"]).env("LC_ALL", "en_US.UTF-8").output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(String::from_utf8(output.stdout).unwrap().contains("ready 0\n"));
}
