//! Decides which frames to make and runs the helper for them.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use bloom_models::{Headers, PlaybackDescriptor, PlaybackMethod, StreamRequest};
use bloom_rt::{Signal, TimerHandle, Timers};
use url::Url;

use super::cache::{SessionCache, remove_stale};
use super::{ExitCode, frame_name, is_supported_url};
use crate::child::{Cancel, ChildHandle, Placement, read_retrying};

/// How long closing waits for the helper to die and its images to be deleted.
const CLOSE_PATIENCE: Duration = Duration::from_secs(1);
/// Requests this much older than the settle delay belong to frames that scrolled away.
const REQUEST_AGE: Duration = Duration::from_secs(1);
const MAX_FAILURES: u32 = 3;

pub struct SeekPreviewOptions {
    /// The helper program and the arguments that come before the output directory.
    pub helper: Vec<OsString>,
    /// For each image, including the helper's startup.
    pub timeout: Duration,
    /// Defaults to `seek-previews` in Bloom's cache directory.
    pub cache_root: Option<PathBuf>,
    pub pace: Duration,
    /// Scrubbing must pause this long before anything is read.
    pub request_delay: Duration,
    /// Rest after a failed frame, which usually means the server is struggling.
    pub retry_delay: Duration,
    pub timers: Timers,
}

impl Default for SeekPreviewOptions {
    fn default() -> Self {
        let program = std::env::current_exe().unwrap_or_default().into_os_string();
        Self {
            helper: vec![program, super::HELPER_FLAG.into()],
            timeout: Duration::from_secs(10),
            cache_root: None,
            pace: super::FRAME_PACE,
            request_delay: Duration::from_millis(400),
            retry_delay: Duration::from_secs(30),
            timers: Timers::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekPreviewEvent {
    FramesChanged,
    /// Generation stopped before it made any image for this source.
    Unavailable,
    /// The helper ended. `complete` when it made every frame of its batch.
    Finished { complete: bool },
}

/// Previews for the current playback. No call waits for the helper, except dropping this, which
/// gives it up to a second to go and take its images with it.
pub struct LocalSeekPreview(Arc<Shared>);

struct Shared { options: SeekPreviewOptions, cache_root: Option<PathBuf>, events: Signal<SeekPreviewEvent>, state: Mutex<State>, idle: Condvar }

struct Source { url: Url, headers: Headers, duration_ms: i64, tone_map: bool }

#[derive(Default)]
struct State {
    source: Option<Source>,
    work: Work,
    suspended: bool,
    /// Cancelled helpers that may still live. Only one may touch the cache at a time.
    exiting: usize,
    /// Threads that may hold the cache.
    busy: usize,
    settle: Option<Timer>,
    cache: Option<Arc<SessionCache>>,
    total_bytes: u64,
    frames: HashMap<i64, PathBuf>,
    skipped: HashSet<i64>,
    requested_at: HashMap<i64, Duration>,
    /// What the current batch still has to make, in order.
    order: Vec<i64>,
    failures: u32,
    next_id: u64,
}

/// What the generation of frames is up to.
#[derive(Default)]
enum Work {
    #[default]
    Idle,
    Running(Run),
    /// A frame failed; the timer goes on with the others.
    Resting(Timer),
    /// Failed for good until the source or its stream changes.
    Stopped,
}

struct Run { id: u64, cancel: Cancel, frame: Option<i64>, deadline: Option<Timer>, exited: bool }

/// The id tells a timer that fired from one that replaced it at the same moment.
struct Timer { id: u64, _handle: TimerHandle }

type Events = Vec<SeekPreviewEvent>;

/// Why a run ended early. `skip` when only the current frame is to blame.
struct Failure { stage: &'static str, detail: i32, skip: bool }

impl Failure {
    fn at(stage: &'static str) -> Self { Self { stage, detail: 0, skip: false } }
}

impl State {
    fn id(&mut self) -> u64 { self.next_id += 1; self.next_id }
    fn is_pending(&self, index: i64) -> bool { !self.frames.contains_key(&index) && !self.skipped.contains(&index) }
    fn run(&self) -> Option<&Run> { if let Work::Running(run) = &self.work { Some(run) } else { None } }
    fn run_mut(&mut self) -> Option<&mut Run> { if let Work::Running(run) = &mut self.work { Some(run) } else { None } }
    fn is_current(&self, run: u64) -> bool { self.run().is_some_and(|current| current.id == run) }
    fn is_stopped(&self) -> bool { matches!(self.work, Work::Stopped) }
    fn is_available(&self) -> bool { self.source.is_some() && (!self.is_stopped() || !self.frames.is_empty()) }

    fn index(&self, seconds: f64) -> Option<i64> {
        let source = self.source.as_ref().filter(|_| self.is_available())?;
        let ms = seconds * 1000.0;
        (seconds.is_finite() && seconds >= 0.0 && ms < source.duration_ms as f64).then_some(ms as i64 / super::INTERVAL_MS)
    }

    fn cancel_run(&mut self) {
        if self.run().is_none() { return; }
        let Work::Running(run) = std::mem::take(&mut self.work) else { return };
        if !run.exited { self.exiting += 1; }
        run.cancel.cancel();
    }
}

impl Default for LocalSeekPreview {
    fn default() -> Self { Self::new(SeekPreviewOptions::default()) }
}

impl LocalSeekPreview {
    pub fn new(mut options: SeekPreviewOptions) -> Self {
        options.timeout = options.timeout.max(Duration::from_millis(1));
        options.pace = options.pace.min(super::MAX_FRAME_PACE);
        let cache_root = options.cache_root.clone().or_else(|| Some(crate::paths::cache_dir()?.join("seek-previews")));
        if let Some(root) = cache_root.clone() {
            let _ = std::thread::Builder::new().name("bloom-preview-clean".into()).spawn(move || remove_stale(&root));
        }
        Self(Arc::new(Shared { options, cache_root, events: Signal::new(), state: Mutex::default(), idle: Condvar::new() }))
    }

    /// Sent from whichever thread caused it.
    pub fn events(&self) -> &Signal<SeekPreviewEvent> { &self.0.events }

    /// Replaces the source and drops its images. Only direct-play files of a known length of at
    /// most a day are supported; anything else leaves previews unavailable.
    pub fn set_source(&self, descriptor: &PlaybackDescriptor, tone_map: bool) {
        self.clear();
        if !descriptor.is_valid() || !(1..=super::MAX_DURATION_MS).contains(&descriptor.duration_ms) { return; }
        let Some(url) = supported(&descriptor.stream) else { return };
        if !self.0.options.helper.first().is_some_and(|program| Path::new(program).exists()) {
            log::warn!("Local seek previews unavailable: helper is missing");
            return;
        }
        self.0.lock().source = Some(Source { url, headers: descriptor.stream.headers.clone(), duration_ms: descriptor.duration_ms, tone_map });
    }

    /// The same media under a new address. Keeps the images and restarts a running batch.
    pub fn update_stream(&self, stream: &StreamRequest) {
        let updated = self.0.update(|state, events| {
            let (Some(source), Some(url)) = (&mut state.source, supported(stream)) else { return false };
            (source.url, source.headers) = (url, stream.headers.clone());
            state.failures = 0;
            state.skipped.clear();
            match state.work {
                Work::Running(_) => { state.cancel_run(); self.0.launch(state, events); }
                Work::Stopped => state.work = Work::Idle,
                Work::Idle | Work::Resting(_) => {}
            }
            true
        });
        if !updated { self.clear(); }
    }

    pub fn clear(&self) {
        self.0.update(|state, events| if self.0.reset(state) { events.push(SeekPreviewEvent::FramesChanged); });
    }

    /// Asks for the frame at `seconds`. Requests made close together form one batch, which starts
    /// once they settle, from its centre outwards. Ask again for frames that are still on screen.
    pub fn request(&self, seconds: f64) {
        let mut state = self.0.lock();
        let Some(index) = state.index(seconds).filter(|index| !state.is_stopped() && state.is_pending(*index)) else { return };
        state.requested_at.insert(index, self.0.options.timers.now());
        // A queued frame keeps its place. Only a new one restarts the delay, so continuous
        // scrubbing reads nothing.
        if !state.order.contains(&index) {
            let timer = self.0.timer(&mut state, self.0.options.request_delay, |shared, state, events, id| {
                if state.settle.take_if(|timer| timer.id == id).is_some() { shared.launch_batch(state, events); }
            });
            state.settle = Some(timer);
        }
    }

    /// Stops the helper and keeps its unfinished frames for later, so playback gets the bandwidth.
    pub fn set_suspended(&self, suspended: bool) {
        self.0.update(|state, events| {
            if std::mem::replace(&mut state.suspended, suspended) == suspended { return; }
            if suspended { state.cancel_run(); } else { self.0.launch(state, events); }
        });
    }

    pub fn is_suspended(&self) -> bool { self.0.lock().suspended }
    pub fn is_running(&self) -> bool { self.0.lock().run().is_some() }
    /// Whether frames can be asked for, or exist already.
    pub fn is_available(&self) -> bool { self.0.lock().is_available() }

    /// The JPEG file for a position, once it exists. It is deleted with the source.
    pub fn frame_at(&self, seconds: f64) -> Option<PathBuf> {
        let state = self.0.lock();
        state.frames.get(&state.index(seconds)?).cloned()
    }
}

impl Drop for LocalSeekPreview {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        self.0.reset(&mut state);
        let _ = self.0.idle.wait_timeout_while(state, CLOSE_PATIENCE, |state| state.busy > 0);
    }
}

fn supported(stream: &StreamRequest) -> Option<Url> {
    stream.url.clone().filter(|url| stream.method == PlaybackMethod::DirectPlay && is_supported_url(url))
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap() }

    /// Changes the state, then sends what happened without holding the lock.
    fn update<R>(&self, change: impl FnOnce(&mut State, &mut Events) -> R) -> R {
        let mut events = Events::new();
        let result = change(&mut self.lock(), &mut events);
        for event in events { self.events.emit(event); }
        result
    }

    fn timer(
        self: &Arc<Self>, state: &mut State, delay: Duration, fire: impl FnOnce(&Arc<Self>, &mut State, &mut Events, u64) + Send + 'static,
    ) -> Timer {
        let (id, owner) = (state.id(), Arc::downgrade(self));
        let handle = self.options.timers.after(delay, move || {
            if let Some(shared) = owner.upgrade() { shared.update(|state, events| fire(&shared, state, events, id)); }
        });
        Timer { id, _handle: handle }
    }

    /// Forgets the source. Returns whether there were images.
    fn reset(self: &Arc<Self>, state: &mut State) -> bool {
        state.cancel_run();
        let had_frames = !state.frames.is_empty();
        if let Some(cache) = state.cache.take() {
            state.busy += 1;
            let shared = self.clone();
            // Deletes the files, unless a dying helper still uses them; then its thread does.
            let remove = move || { drop(cache); shared.release(); };
            if std::thread::Builder::new().name("bloom-preview-clean".into()).spawn(remove).is_err() { state.busy -= 1; }
        }
        *state = State { suspended: state.suspended, exiting: state.exiting, busy: state.busy, next_id: state.next_id, ..State::default() };
        had_frames
    }

    fn release(&self) {
        self.lock().busy -= 1;
        self.idle.notify_all();
    }

    fn launch_batch(self: &Arc<Self>, state: &mut State, events: &mut Events) {
        let oldest = self.options.timers.now().saturating_sub(self.options.request_delay + REQUEST_AGE);
        let State { requested_at, frames, skipped, .. } = state;
        requested_at.retain(|index, at| *at >= oldest && !frames.contains_key(index) && !skipped.contains(index));
        let mut wanted: Vec<i64> = requested_at.keys().copied().collect();
        if wanted.is_empty() { return; }
        wanted.sort_unstable();
        // The strip centres on the previewed position.
        let centre = wanted[wanted.len() / 2];
        wanted.sort_by_key(|index| (index - centre).abs());
        if wanted == state.order { return; }
        state.order = wanted;
        state.cancel_run();
        self.launch(state, events);
    }

    /// Starts the helper for the current batch unless something speaks against it. Whatever that
    /// is calls again when it is over.
    fn launch(self: &Arc<Self>, state: &mut State, events: &mut Events) {
        if !matches!(state.work, Work::Idle) || state.exiting > 0 || state.suspended { return; }
        let mut order = std::mem::take(&mut state.order);
        order.retain(|index| state.is_pending(*index));
        state.order = order;
        let Some(source) = state.source.as_ref().filter(|_| !state.order.is_empty()) else { return };
        let headers: serde_json::Map<_, _> = source.headers.iter().map(|(name, value)| (name.to_owned(), value.into())).collect();
        let request = serde_json::json!({
            "url": source.url.as_str(), "headers": headers, "durationMs": source.duration_ms, "toneMap": source.tone_map,
            "order": state.order, "paceMs": self.options.pace.as_millis() as u64,
        }).to_string();

        let (id, cancel) = (state.id(), Cancel::default());
        state.work = Work::Running(Run { id, cancel: cancel.clone(), frame: None, deadline: None, exited: false });
        self.set_deadline(state, self.options.timeout);
        state.busy += 1;
        let shared = self.clone();
        let work = move || {
            let result = shared.work(id, &cancel, &request);
            shared.ended(id, result);
            shared.release();
        };
        if std::thread::Builder::new().name("bloom-seek-preview".into()).spawn(work).is_err() {
            state.busy -= 1;
            if let Some(run) = state.run_mut() { run.exited = true; }
            self.fail(state, events, Failure::at("thread"));
        }
    }

    fn set_deadline(self: &Arc<Self>, state: &mut State, after: Duration) {
        let timer = self.timer(state, after, |shared, state, events, id| {
            let expired = state.run().and_then(|run| run.deadline.as_ref()).is_some_and(|timer| timer.id == id);
            if expired { shared.fail(state, events, Failure { stage: "deadline", detail: 0, skip: true }); }
        });
        if let Some(run) = state.run_mut() { run.deadline = Some(timer); }
    }

    /// One helper from start to exit, on its own thread. That thread has to outlive the process:
    /// Linux ends the helper together with the thread that started it.
    fn work(self: &Arc<Self>, id: u64, cancel: &Cancel, request: &str) -> Result<(), Failure> {
        if request.len() > super::MAX_REQUEST_BYTES { return Err(Failure::at("request")); }
        let cache = self.cache(id).ok_or(Failure::at("cache"))?;
        let mut command = Command::new(&self.options.helper[0]);
        command.args(&self.options.helper[1..]).arg(&cache.path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let (exited, exit) = channel();
        let child = ChildHandle::spawn(command, Placement::Background, move |status| { let _ = exited.send(status); })
            .map_err(|error| Failure { stage: "process", detail: error.raw_os_error().unwrap_or_default(), skip: false })?;
        cancel.attach(&child);
        // A helper that quits without reading says why with its exit code.
        if let Some(mut stdin) = child.stdin() { let _ = stdin.write_all(request.as_bytes()); }
        let progress = child.stdout().map_or(Ok(()), |stdout| self.follow(id, &cache, stdout));
        if progress.is_err() { child.kill(); }
        let status = exit.recv().ok();
        progress?;
        let code = status.and_then(|status| status.code()).unwrap_or(-1);
        if code == ExitCode::Success as i32 { return Ok(()); }
        Err(Failure { stage: "helper-exit", detail: code, skip: code == ExitCode::Frame as i32 || code == ExitCode::FrameTimeout as i32 })
    }

    /// The session's cache, created by its first run.
    fn cache(&self, id: u64) -> Option<Arc<SessionCache>> {
        if let Some(cache) = &self.lock().cache { return Some(cache.clone()); }
        let cache = SessionCache::create(self.cache_root.as_ref()?).inspect_err(|error| log::warn!("no seek preview cache: {error}")).ok()?;
        let cache = Arc::new(cache);
        let mut state = self.lock();
        // Otherwise this run was cancelled and takes the directory with it.
        if state.is_current(id) { state.cache = Some(cache.clone()); }
        Some(cache)
    }

    fn follow(self: &Arc<Self>, id: u64, cache: &SessionCache, mut from: impl std::io::Read) -> Result<(), Failure> {
        let (mut text, mut chunk) = (Vec::new(), [0; 1024]);
        while let Ok(count @ 1..) = read_retrying(&mut from, &mut chunk) {
            text.extend_from_slice(&chunk[..count]);
            while let Some(end) = text.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = text.drain(..=end).collect();
                self.progress(id, cache, std::str::from_utf8(&line[..end]).unwrap_or_default())?;
            }
            if text.len() > super::MAX_REQUEST_BYTES { return Err(Failure::at("progress-size")); }
        }
        Ok(())
    }

    fn progress(self: &Arc<Self>, id: u64, cache: &SessionCache, line: &str) -> Result<(), Failure> {
        let (stage, index) = line.split_once(' ').and_then(|(stage, index)| Some((stage, index.parse::<i64>().ok()?))).ok_or(Failure::at("progress-index"))?;
        {
            let mut state = self.lock();
            if !state.is_current(id) { return Ok(()); }
            if state.order.first() != Some(&index) { return Err(Failure::at("progress-index")); }
            let Some(run) = state.run_mut() else { return Ok(()) };
            match (stage, run.frame) {
                ("begin", None) => {
                    run.frame = Some(index);
                    self.set_deadline(&mut state, self.options.timeout);
                    return Ok(());
                }
                ("ready", Some(frame)) if frame == index => {}
                _ => return Err(Failure::at("progress-stage")),
            }
        }
        let path = cache.path.join(frame_name(index));
        let size = checked_image(&path).ok_or(Failure::at("image-validation"))?;
        self.update(|state, events| {
            if !state.is_current(id) { return Ok(()); }
            if state.total_bytes + size > super::MAX_TOTAL_IMAGE_BYTES { return Err(Failure::at("image-validation")); }
            if let Some(run) = state.run_mut() { run.frame = None; }
            state.order.remove(0);
            state.requested_at.remove(&index);
            state.total_bytes += size;
            state.frames.insert(index, path);
            // The helper rests before the next frame.
            self.set_deadline(state, self.options.timeout + self.options.pace);
            events.push(SeekPreviewEvent::FramesChanged);
            Ok(())
        })
    }

    /// The process is gone and its thread is about to follow.
    fn ended(self: &Arc<Self>, id: u64, result: Result<(), Failure>) {
        self.update(|state, events| {
            let Some(run) = state.run_mut().filter(|run| run.id == id) else {
                state.exiting -= 1;
                return self.launch(state, events);
            };
            run.exited = true;
            let result = result.and_then(|()| if state.order.is_empty() { Ok(()) } else { Err(Failure::at("helper-exit")) });
            if let Err(failure) = result { return self.fail(state, events, failure); }
            state.work = Work::Idle;
            events.push(SeekPreviewEvent::Finished { complete: true });
            // Frames asked for in the meantime start the next batch.
            if state.settle.is_none() { self.launch_batch(state, events); }
        });
    }

    fn fail(self: &Arc<Self>, state: &mut State, events: &mut Events, failure: Failure) {
        let Failure { stage, detail, skip } = failure;
        log::warn!("Local seek preview generation stopped at {stage}, detail {detail}, cached frames {}", state.frames.len());
        let frame = state.run().and_then(|run| run.frame).filter(|_| skip);
        if frame.is_some() { state.failures += 1; }
        let retry = frame.filter(|_| state.failures < MAX_FAILURES);
        if let Some(frame) = retry {
            state.skipped.insert(frame);
            state.order.retain(|index| *index != frame);
            state.requested_at.remove(&frame);
        }
        state.cancel_run();
        state.work = if retry.is_some() {
            Work::Resting(self.timer(state, self.options.retry_delay, |shared, state, events, id| {
                if !matches!(&state.work, Work::Resting(timer) if timer.id == id) { return; }
                state.work = Work::Idle;
                shared.launch(state, events);
            }))
        } else {
            // Frames left in it would count as asked for already once a new stream lifts this.
            state.order.clear();
            Work::Stopped
        };
        if !state.is_available() { events.push(SeekPreviewEvent::Unavailable); }
        events.push(SeekPreviewEvent::Finished { complete: false });
    }
}

/// Decodes the image, so the UI never meets a broken one. Returns the file's size.
fn checked_image(path: &Path) -> Option<u64> {
    let file = std::fs::symlink_metadata(path).ok().filter(|file| file.is_file() && file.len() <= super::MAX_IMAGE_BYTES)?;
    let open = || {
        let file = std::fs::File::open(path).ok()?;
        Some(image::ImageReader::with_format(std::io::BufReader::new(file), image::ImageFormat::Jpeg))
    };
    let (width, height) = open()?.into_dimensions().ok()?;
    if width == 0 || height == 0 || width > super::MAX_WIDTH || height > super::MAX_HEIGHT { return None; }
    open()?.decode().ok()?;
    Some(file.len())
}
