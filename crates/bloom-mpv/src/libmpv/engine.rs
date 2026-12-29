//! The embedded player: one thread that creates a core per playback, turns its events into
//! [`BackendEvent`]s and destroys it. Backends differ only in their [`Host`], which provides the
//! place mpv draws into.

use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use bloom_rt::Signal;
use serde_json::Value;

use super::api::{Api, Event, EventClientMessage, EventEndFile, EventLog, EventProperty, Handle, Node, c_string, event_id, format, text};
use super::node::{OwnedNode, read, read_property};
use super::options::{FilterEdit, Startup, plan, without_enhancement_layer};
use super::stream_failure::StreamFailures;
use super::devices;
use crate::event::{BackendEvent, DiagnosticStage, EndFileReason, ErrorKind, Properties, RECOVERABLE_STREAM_END, RENDER_UNAVAILABLE, SNAPSHOTS, Playlist, integer, property_event};
use crate::process::Launch;
use crate::redact::redact_network_text;
use crate::runtime::{
    AUDIO_DIAGNOSTIC_PROPERTIES, FormatFilterSupport, MpvRuntimeInfo, PLAYBACK_DIAGNOSTIC_PROPERTIES, PROVENANCE_PROPERTIES, is_packaged_version,
};

/// How long mpv may take to answer `stop` before its core is destroyed anyway.
const STOP_DEADLINE: Duration = Duration::from_millis(1500);
const SNAPSHOT_DEADLINE: Duration = Duration::from_secs(2);
const MAX_SNAPSHOTS: usize = 4;
/// Commands sent before the core exists.
const MAX_PENDING: usize = 256;

/// Reply tags. Everything else Bloom sends uses 0, whose failures are only logged.
const LOAD_REPLY: u64 = 1;
const STOP_REPLY: u64 = 2;
const SNAPSHOT_REPLY: u64 = 1 << 63;

const OBSERVED: [(&str, c_int); 12] = [
    ("time-pos", format::DOUBLE), ("duration", format::DOUBLE), ("pause", format::FLAG), ("paused-for-cache", format::FLAG),
    ("aid", format::NODE), ("sid", format::NODE), ("volume", format::DOUBLE), ("mute", format::FLAG), ("playlist-pos", format::INT64),
    ("playlist-count", format::INT64), ("demuxer-cache-time", format::DOUBLE), ("audio-device-list", format::NODE),
];

/// What mpv draws into while a core lives. Dropped before the core is destroyed; one that uses the
/// core holds a reference to it.
pub(crate) type Surface = Box<dyn Send>;

/// The platform side of an embedded backend. Every method runs on the engine's thread.
pub(crate) trait Host: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    fn log_level(&self) -> &'static CStr;
    /// Whether a failing stream may also explain an entry that ended with an error.
    fn recovers_errors(&self) -> bool;
    /// Options set before the user's, derived from the launch arguments.
    fn options(&self, args: &[String]) -> Vec<(&'static str, String)>;
    /// Options the user's arguments cannot change.
    fn forced_options(&self) -> &'static [(&'static str, &'static str)] { &[] }
    /// The core is initialized and nothing is loaded yet.
    fn attach(&self, core: Arc<Core>) -> Result<Surface, String>;
    /// The core is gone.
    fn closed(&self) {}
}

/// A live core, destroyed with its last owner.
pub(crate) struct Core { pub(super) api: &'static Api, pub(super) handle: *mut Handle }

// SAFETY: libmpv's client functions may be called from any thread, except that only one thread may
// wait for events, which is the engine's.
unsafe impl Send for Core {}
unsafe impl Sync for Core {}

impl Core {
    pub(super) fn create(api: &'static Api) -> Option<Self> {
        // libmpv refuses to work under a locale with a decimal comma.
        #[cfg(unix)]
        // SAFETY: "C" always exists. Rust code does not depend on the C locale.
        unsafe { libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr()) };
        // SAFETY: no preconditions.
        let handle = unsafe { (api.create)() };
        (!handle.is_null()).then_some(Self { api, handle })
    }

    pub(super) fn initialize(&self) -> Result<(), String> {
        // SAFETY: the handle is live until drop, here and in all methods below.
        self.api.check(unsafe { (self.api.initialize)(self.handle) })
    }

    pub(super) fn set_option(&self, name: &str, value: &str) -> Result<(), String> {
        let (name, value) = (c_string(name)?, c_string(value)?);
        self.api.check(unsafe { (self.api.set_option_string)(self.handle, name.as_ptr(), value.as_ptr()) })
    }

    pub(super) fn command(&self, words: &[&str]) -> Result<(), String> {
        let words = words.iter().map(|word| c_string(word)).collect::<Result<Vec<_>, _>>()?;
        let pointers: Vec<_> = words.iter().map(|word| word.as_ptr()).chain([std::ptr::null()]).collect();
        self.api.check(unsafe { (self.api.command)(self.handle, pointers.as_ptr()) })
    }

    /// Queues a command, or a property change written as `["set_property", name, value]`.
    pub(super) fn send(&self, reply: u64, command: &[Value]) -> Result<(), String> {
        if let [Value::String(verb), Value::String(name), value, ..] = command && verb == "set_property" {
            let (name, mut node) = (c_string(name)?, OwnedNode::new(value)?);
            // SAFETY: mpv copies the value before it returns.
            return self.api.check(unsafe { (self.api.set_property_async)(self.handle, reply, name.as_ptr(), format::NODE, node.as_ptr().cast()) });
        }
        let mut node = OwnedNode::new(&Value::Array(command.to_vec()))?;
        // SAFETY: as above.
        self.api.check(unsafe { (self.api.command_node_async)(self.handle, reply, node.as_ptr()) })
    }

    pub(super) fn property(&self, name: &str) -> Option<Value> {
        let (name, mut node) = (c_string(name).ok()?, Node::NONE);
        // SAFETY: mpv fills the node on success and it is freed exactly once.
        unsafe {
            if (self.api.get_property)(self.handle, name.as_ptr(), format::NODE, (&raw mut node).cast()) < 0 { return None; }
            let value = read(&node);
            (self.api.free_node_contents)(&raw mut node);
            Some(value)
        }
    }

    fn text_property(&self, name: &str) -> Option<String> { self.property(name)?.as_str().map(str::to_owned) }

    fn apply_filters(&self, edits: &[FilterEdit]) {
        for edit in edits {
            let run = |edit: &FilterEdit| self.command(&["vf", &edit.operation, &edit.value]);
            let mut done = run(edit);
            if done.is_err() && let Some(plain) = without_enhancement_layer(edit) {
                log::warn!("libmpv rejected the Dolby Vision enhancement layer; retrying without it");
                done = run(&plain);
            }
            if let Err(error) = done { log::warn!("Failed to apply video filter operation: vf {} {}: {error}", edit.operation, edit.value); }
        }
    }

    fn apply_shaders(&self, paths: &[String]) {
        if paths.is_empty() { return; }
        let change = |action: &str, path: &str| self.command(&["change-list", "glsl-shaders", action, path]);
        let done = change("clr", "").and_then(|()| paths.iter().try_for_each(|path| change("append", path)));
        match done {
            Ok(()) => log::info!("Applied embedded libmpv shaders: {paths:?}"),
            Err(error) => log::warn!("Failed to apply embedded libmpv shaders: {error}"),
        }
    }
}

impl Drop for Core {
    // SAFETY: whoever could use the handle borrows or owns the core, so nobody does any more.
    fn drop(&mut self) { unsafe { (self.api.terminate_destroy)(self.handle) } }
}

/// Which Dolby Vision filter options this libmpv parses. Needs a core but no playback.
fn format_filter_support(api: &'static Api) -> FormatFilterSupport {
    static SUPPORT: OnceLock<FormatFilterSupport> = OnceLock::new();
    *SUPPORT.get_or_init(|| {
        let Some(core) = Core::create(api) else { return FormatFilterSupport::Unknown };
        if core.set_option("vf", "format=dolbyvision=yes:enhancement-layer=yes").is_ok() {
            FormatFilterSupport::DolbyVisionAndEnhancementLayer
        } else if core.set_option("vf", "format=dolbyvision=yes").is_ok() {
            FormatFilterSupport::DolbyVisionOnly
        } else {
            FormatFilterSupport::Unsupported
        }
    })
}

fn runtime_info(api: &'static Api, name: &str, core: Option<&Core>) -> MpvRuntimeInfo {
    let read = |property: &str| core.and_then(|core| core.text_property(property));
    let mpv_version = read("mpv-version");
    MpvRuntimeInfo {
        backend: name.to_owned(),
        matches_packaged_stack: mpv_version.as_deref().is_some_and(is_packaged_version),
        mpv_version,
        ffmpeg_version: read("ffmpeg-version"),
        libplacebo_version: read("libplacebo-version"),
        library: api.library.clone(),
        client_api: Some(api.client_version()),
        format_filter: format_filter_support(api),
        ..Default::default()
    }
}

/// Dropping the engine ends playback without waiting for mpv.
pub(crate) struct Engine(Arc<Shared>);

struct Shared {
    api: &'static Api,
    host: Arc<dyn Host>,
    config_dir: PathBuf,
    events: Signal<BackendEvent>,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// Played once the current core is gone.
    next: Option<Launch>,
    /// From taking a launch until its core is destroyed.
    playing: bool,
    /// Only used under this lock, except for waiting for events and destroying it.
    core: Option<Arc<Core>>,
    /// Set by `stop`: when to give up waiting for mpv.
    stop: Option<Instant>,
    pending: VecDeque<Vec<Value>>,
    snapshots: Snapshots,
    posted: VecDeque<BackendEvent>,
    probe: bool,
    info: Option<MpvRuntimeInfo>,
    closed: bool,
}

#[derive(Default)]
struct Snapshots { next: u64, open: Vec<Snapshot> }

struct Snapshot { id: u64, stage: DiagnosticStage, names: HashMap<u64, &'static str>, values: Properties, deadline: Instant }

impl Snapshots {
    fn request(&mut self, core: &Core, stage: DiagnosticStage, names: impl IntoIterator<Item = &'static str>) {
        if self.open.len() >= MAX_SNAPSHOTS { return; }
        self.next = (self.next + 1) & 0xffff_ffff;
        let id = self.next;
        let names = names.into_iter().enumerate().filter_map(|(index, name)| {
            let property = c_string(name).ok()?;
            let reply = SNAPSHOT_REPLY | id << 16 | index as u64;
            // SAFETY: the core is live; mpv copies the name.
            let status = unsafe { (core.api.get_property_async)(core.handle, reply, property.as_ptr(), format::NODE) };
            (status >= 0).then_some((index as u64, name))
        }).collect::<HashMap<_, _>>();
        if names.is_empty() { return; }
        self.open.push(Snapshot { id, stage, names, values: Properties::new(), deadline: Instant::now() + SNAPSHOT_DEADLINE });
    }

    fn reply(&mut self, tag: u64, value: Option<Value>) -> Option<BackendEvent> {
        let (id, index) = ((tag & !SNAPSHOT_REPLY) >> 16, tag & 0xffff);
        let at = self.open.iter().position(|snapshot| snapshot.id == id)?;
        let snapshot = &mut self.open[at];
        if let (Some(name), Some(value)) = (snapshot.names.remove(&index), value) { snapshot.values.insert(name.to_owned(), value); }
        snapshot.names.is_empty().then(|| self.take(at))
    }

    fn take(&mut self, at: usize) -> BackendEvent {
        let snapshot = self.open.remove(at);
        BackendEvent::Diagnostics { stage: snapshot.stage, properties: snapshot.values }
    }
}

impl Engine {
    pub fn new(api: &'static Api, host: Arc<dyn Host>, config_dir: PathBuf) -> Self {
        let shared = Arc::new(Shared { api, host, config_dir, events: Signal::new(), state: Mutex::default(), changed: Condvar::new() });
        let worker = shared.clone();
        std::thread::Builder::new().name("bloom-libmpv".into()).spawn(move || worker.work()).expect("start the libmpv thread");
        Self(shared)
    }

    pub fn events(&self) -> &Signal<BackendEvent> { &self.0.events }

    pub fn start(&self, launch: Launch) {
        let mut state = self.0.lock();
        if launch.url.is_empty() {
            state.posted.push_back(BackendEvent::error(ErrorKind::Startup, "Cannot start mpv: media URL is empty"));
        } else {
            state.pending.clear();
            state.next = Some(launch);
        }
        self.0.wake(&state);
    }

    pub fn stop(&self) {
        let mut state = self.0.lock();
        // Something that never started still ends.
        if state.next.take().is_some() && !state.playing { state.posted.push_back(BackendEvent::Running(false)); }
        if state.playing && state.stop.is_none() {
            let asked = state.core.as_ref().is_some_and(|core| core.send(STOP_REPLY, &["stop".into()]).is_ok());
            state.stop = Some(Instant::now() + if asked { STOP_DEADLINE } else { Duration::ZERO });
        }
        self.0.wake(&state);
    }

    pub fn is_running(&self) -> bool { self.0.lock().is_running() }

    pub fn send(&self, command: Vec<Value>) {
        let mut state = self.0.lock();
        match &state.core {
            Some(core) if state.next.is_none() => {
                if let Err(error) = core.send(0, &command) { log::warn!("Failed libmpv command dispatch: {error}"); }
            }
            _ if state.next.is_some() || state.playing && state.stop.is_none() => {
                if state.pending.len() >= MAX_PENDING { state.pending.pop_front(); }
                state.pending.push_back(command);
            }
            _ => log::warn!("Dropped mpv command: nothing is playing"),
        }
    }

    pub fn request_audio_diagnostics(&self, tag: u64) {
        let mut state = self.0.lock();
        let State { core: Some(core), snapshots, .. } = &mut *state else { return };
        snapshots.request(core, DiagnosticStage::Audio(tag), AUDIO_DIAGNOSTIC_PROPERTIES);
        self.0.wake(&state);
    }

    pub fn refresh_audio_devices(&self) {
        if self.is_running() { return; }
        let owner = Arc::downgrade(&self.0);
        devices::list(self.0.api, move |devices| {
            let Some(shared) = owner.upgrade().filter(|_| !devices.is_empty()) else { return };
            let mut state = shared.lock();
            // A session that started meanwhile reports its own live list.
            if !state.is_running() { state.posted.push_back(BackendEvent::AudioDevices(devices)); }
            shared.wake(&state);
        });
    }

    pub fn prepare_runtime(&self) {
        let mut state = self.0.lock();
        // What a playing core reported says more than a probe.
        if state.info.is_none() { state.probe = true; }
        self.0.wake(&state);
    }

    pub fn runtime_info(&self) -> MpvRuntimeInfo {
        let known = self.0.lock().info.clone();
        known.unwrap_or_else(|| MpvRuntimeInfo { backend: self.0.host.name().to_owned(), ..Default::default() })
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.closed = true;
        self.0.wake(&state);
    }
}

impl State {
    fn is_running(&self) -> bool { self.playing || self.next.is_some() }
}

/// How a playback ended, sent after its core is gone and before `Running(false)`.
type Outcome = Option<BackendEvent>;

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) }

    /// Wakes the engine thread wherever it waits.
    fn wake(&self, state: &State) {
        // SAFETY: the core is live.
        if let Some(core) = &state.core { unsafe { (core.api.wakeup)(core.handle) }; }
        self.changed.notify_all();
    }

    fn emit(&self, event: BackendEvent) {
        if catch_unwind(AssertUnwindSafe(|| self.events.emit(event))).is_err() { log::error!("A playback event handler panicked"); }
    }

    fn work(self: Arc<Self>) {
        loop {
            let mut state = self.lock();
            if state.closed { return; }
            if let Some(event) = state.posted.pop_front() {
                drop(state);
                self.emit(event);
            } else if let Some(launch) = state.next.take() {
                (state.playing, state.stop) = (true, None);
                drop(state);
                self.play(&launch);
            } else if std::mem::take(&mut state.probe) {
                drop(state);
                let info = runtime_info(self.api, self.host.name(), None);
                self.lock().info.get_or_insert(info);
                self.emit(BackendEvent::RuntimeInfo);
            } else {
                drop(self.changed.wait(state));
            }
        }
    }

    fn play(&self, launch: &Launch) {
        let outcome = match self.open(launch) {
            Ok((core, surface)) => {
                self.emit(BackendEvent::Running(true));
                let outcome = Session::new(self, &core).run();
                self.close(core, surface);
                outcome
            }
            Err(error) => {
                log::warn!("{error:?}");
                Some(error)
            }
        };
        {
            let mut state = self.lock();
            (state.playing, state.stop) = (false, None);
        }
        self.host.closed();
        if let Some(event) = outcome { self.emit(event); }
        self.emit(BackendEvent::Running(false));
    }

    fn open(&self, launch: &Launch) -> Result<(Arc<Core>, Surface), BackendEvent> {
        let failed = |what: &str| BackendEvent::error(ErrorKind::Startup, format!("Failed to initialize libmpv backend: {what}"));
        let core = Arc::new(Core::create(self.api).ok_or_else(|| failed("mpv_create failed"))?);
        // SAFETY: the handle is live.
        unsafe { (self.api.request_log_messages)(core.handle, self.host.log_level().as_ptr()) };

        let Startup { options, shaders, filters } = plan(&launch.args, &self.config_dir);
        let own = self.host.options(&launch.args);
        let forced = self.host.forced_options();
        let all = own.iter().map(|(name, value)| (*name, value.as_str()))
            .chain(options.iter().map(|(name, value)| (name.as_str(), value.as_str())))
            .chain(forced.iter().copied());
        for (name, value) in all {
            // The value may hold a header with credentials, so only the name is logged.
            if let Err(error) = core.set_option(name, value) { log::warn!("Failed to set mpv option {name}: {error}"); }
        }
        core.initialize().map_err(|error| failed(&error))?;

        core.apply_shaders(&shaders);
        core.apply_filters(&filters);
        self.lock().info = Some(runtime_info(self.api, self.host.name(), Some(&core)));
        self.emit(BackendEvent::RuntimeInfo);

        let surface = self.host.attach(core.clone())
            .map_err(|error| BackendEvent::error(ErrorKind::RenderUnavailable, format!("{RENDER_UNAVAILABLE}: {error}")))?;
        for (name, kind) in OBSERVED {
            let Ok(name) = c_string(name) else { continue };
            // SAFETY: the handle is live; mpv copies the name.
            unsafe { (self.api.observe_property)(core.handle, 0, name.as_ptr(), kind) };
        }
        if let Err(error) = core.send(LOAD_REPLY, &["loadfile".into(), launch.url.as_str().into(), "replace".into()]) {
            destroy(core, surface);
            return Err(BackendEvent::error(ErrorKind::Startup, format!("Failed to load media with libmpv backend: {error}")));
        }

        let mut state = self.lock();
        // Commands for a launch that was replaced meanwhile belong to its successor.
        if state.next.is_none() {
            for command in std::mem::take(&mut state.pending) {
                if let Err(error) = core.send(0, &command) { log::warn!("Failed libmpv command dispatch: {error}"); }
            }
        }
        state.core = Some(core.clone());
        Ok((core, surface))
    }

    fn close(&self, core: Arc<Core>, surface: Surface) {
        {
            let mut state = self.lock();
            // From here on nobody else uses the core.
            state.core = None;
            state.snapshots.open.clear();
        }
        destroy(core, surface);
    }
}

/// `core` is the last reference once the surface let go of its own.
fn destroy(core: Arc<Core>, surface: Surface) {
    log::info!("Destroying the libmpv core");
    drop(surface);
    drop(core);
    log::info!("Destroyed the libmpv core");
}

/// The event loop of one core.
struct Session<'a> {
    shared: &'a Shared,
    core: &'a Core,
    playlist: Playlist,
    stream: StreamFailures,
    due: Vec<(Instant, DiagnosticStage)>,
}

/// What an `end-file` event means for the core.
#[derive(Debug, PartialEq, Eq)]
enum End {
    /// Playback goes on, or a pending stop completes it.
    Continue,
    /// The stream broke; playing again from the last position should work.
    Recover,
    /// The session is over.
    Finish,
    /// An entry was replaced in place: report it, but the core must survive to play the new one.
    Replaced,
}

struct EndContext { reason: EndFileReason, entries_remain: bool, stopping: bool, stream_failed: bool, recovers_errors: bool }

fn classify_end(end: &EndContext) -> End {
    if end.stopping || !end.reason.is_terminal(end.entries_remain) { return End::Continue; }
    let may_recover = end.reason == EndFileReason::Eof
        || end.recovers_errors && matches!(end.reason, EndFileReason::Error | EndFileReason::Unknown);
    if may_recover && end.stream_failed { return End::Recover; }
    // Nothing asked the backend to stop, so this STOP comes from `loadfile ... replace`.
    if end.reason == EndFileReason::Stop { End::Replaced } else { End::Finish }
}

enum Flow { Go, End(Outcome) }

impl<'a> Session<'a> {
    fn new(shared: &'a Shared, core: &'a Core) -> Self {
        Self { shared, core, playlist: Playlist::default(), stream: StreamFailures::default(), due: Vec::new() }
    }

    fn run(mut self) -> Outcome {
        loop {
            let timeout = match self.housekeeping() {
                Ok(timeout) => timeout,
                Err(outcome) => return outcome,
            };
            // SAFETY: this is the only thread waiting on this core, and the event is read before the
            // next call invalidates it.
            let flow = unsafe {
                let event = (self.core.api.wait_event)(self.core.handle, timeout);
                match event.as_ref() { Some(event) => self.handle(event), None => Flow::Go }
            };
            if let Flow::End(outcome) = flow { return outcome; }
        }
    }

    /// Does what is due and says how long to wait for mpv, or that the session is over.
    fn housekeeping(&mut self) -> Result<f64, Outcome> {
        let mut events = Vec::new();
        let now = Instant::now();
        let deadline = {
            let mut state = self.shared.lock();
            if state.closed || state.next.is_some() { return Err(None); }
            if state.stop.is_some_and(|at| now >= at) {
                log::warn!("mpv did not confirm the stop in time; destroying its core");
                return Err(None);
            }
            events.extend(state.posted.drain(..));
            while let Some(at) = state.snapshots.open.iter().position(|snapshot| now >= snapshot.deadline) {
                events.push(state.snapshots.take(at));
            }
            let (due, later): (Vec<_>, Vec<_>) = self.due.drain(..).partition(|(at, _)| now >= *at);
            self.due = later;
            for (_, stage) in due {
                state.snapshots.request(self.core, stage, PROVENANCE_PROPERTIES.into_iter().chain(PLAYBACK_DIAGNOSTIC_PROPERTIES));
            }
            let snapshots = state.snapshots.open.iter().map(|snapshot| snapshot.deadline);
            snapshots.chain(self.due.iter().map(|(at, _)| *at)).chain(state.stop).min()
        };
        let idle = events.is_empty();
        for event in events { self.shared.emit(event); }
        if !idle { return Ok(0.0); }
        Ok(deadline.map_or(-1.0, |at| at.saturating_duration_since(now).as_secs_f64()))
    }

    fn stopping(&self) -> bool { self.shared.lock().stop.is_some() }

    /// # Safety
    /// `event` comes from `mpv_wait_event` and is still valid.
    unsafe fn handle(&mut self, event: &Event) -> Flow {
        // SAFETY: the event id determines what `data` points to.
        unsafe {
            match event.id {
                event_id::NONE => {}
                event_id::SHUTDOWN => {
                    log::warn!("libmpv shut down by itself");
                    return Flow::End(None);
                }
                event_id::LOG_MESSAGE => if let Some(log) = event.data.cast::<EventLog>().as_ref() { self.log(log) },
                event_id::START_FILE => {
                    if !self.stopping() { self.stream = StreamFailures::default(); }
                }
                event_id::FILE_LOADED => {
                    if self.stopping() { return Flow::Go; }
                    let now = Instant::now();
                    self.due = SNAPSHOTS.map(|(delay, stage)| (now + delay, stage)).into();
                    self.shared.emit(BackendEvent::FileLoaded);
                }
                event_id::END_FILE => {
                    if let Some(end) = event.data.cast::<EventEndFile>().as_ref() { return self.end_file(end); }
                }
                // With a stop pending, idle means it took effect.
                event_id::IDLE if self.stopping() => return Flow::End(None),
                event_id::COMMAND_REPLY | event_id::SET_PROPERTY_REPLY => return self.command_reply(event),
                event_id::GET_PROPERTY_REPLY if event.userdata & SNAPSHOT_REPLY != 0 => {
                    let property = event.data.cast::<EventProperty>().as_ref().filter(|_| event.error >= 0);
                    let value = property.filter(|property| property.format != 0).map(|property| read_property(property.format, property.data));
                    let done = self.shared.lock().snapshots.reply(event.userdata, value);
                    if let Some(done) = done { self.shared.emit(done); }
                }
                event_id::CLIENT_MESSAGE => if let Some(message) = event.data.cast::<EventClientMessage>().as_ref() { self.client_message(message) },
                event_id::PROPERTY_CHANGE => if let Some(property) = event.data.cast::<EventProperty>().as_ref() { self.property(property) },
                _ => {}
            }
        }
        Flow::Go
    }

    unsafe fn log(&mut self, message: &EventLog) {
        // SAFETY: log events hold terminated strings.
        let (level, prefix, line) = unsafe { (text(message.level), text(message.prefix), text(message.text)) };
        let line = redact_network_text(line.trim());
        if line.is_empty() { return; }
        let severity = match level.as_str() {
            "fatal" | "error" => log::Level::Error,
            "warn" => log::Level::Warn,
            "info" | "status" => log::Level::Info,
            _ => log::Level::Debug,
        };
        log::log!(severity, "[libmpv][{level}][{prefix}] {line}");
        self.stream.record(&level, &prefix, &line, Instant::now());
    }

    fn end_file(&mut self, end: &EventEndFile) -> Flow {
        let reason = EndFileReason::from_libmpv(end.reason);
        let detail = if end.error < 0 { self.core.api.error_text(end.error) } else { String::new() };
        let failure = self.stream.explains_end(Instant::now()).map(str::to_owned);
        let context = EndContext {
            reason,
            entries_remain: self.playlist.entries_remain(),
            stopping: self.stopping(),
            stream_failed: failure.is_some(),
            recovers_errors: self.shared.host.recovers_errors(),
        };
        let decision = classify_end(&context);
        log::info!("mpv end-file: reason {}, error {detail:?}, stopping {}, {decision:?}", reason.name(), context.stopping);
        let ended = BackendEvent::PlaybackEnded { reason, detail };
        match decision {
            End::Continue => {}
            End::Replaced => self.shared.emit(ended),
            End::Finish => return Flow::End(Some(ended)),
            End::Recover => {
                let message = format!("{RECOVERABLE_STREAM_END}: {}", failure.unwrap_or_default());
                log::warn!("{message}");
                return Flow::End(Some(BackendEvent::error(ErrorKind::RecoverableStreamEnd, message)));
            }
        }
        Flow::Go
    }

    fn command_reply(&self, event: &Event) -> Flow {
        let result = self.core.api.check(event.error);
        match event.userdata {
            STOP_REPLY => return Flow::End(None),
            LOAD_REPLY => if let Err(error) = result {
                let message = format!("libmpv loadfile failed: {error}");
                log::warn!("{message}");
                return Flow::End(Some(BackendEvent::error(ErrorKind::Playback, message)));
            },
            // A failed auxiliary command, such as adding a missing subtitle, must not end playback.
            _ => if let Err(error) = result { log::warn!("libmpv command failed: {error}"); },
        }
        Flow::Go
    }

    unsafe fn client_message(&self, message: &EventClientMessage) {
        if message.count <= 0 || message.args.is_null() { return; }
        // SAFETY: `args` holds `count` terminated strings.
        let mut words = unsafe { std::slice::from_raw_parts(message.args, message.count as usize).iter().map(|word| text(*word)) };
        let Some(name) = words.next().filter(|name| !name.is_empty()) else { return };
        self.shared.emit(BackendEvent::ScriptMessage { name, args: words.collect() });
    }

    unsafe fn property(&mut self, property: &EventProperty) {
        // SAFETY: property events hold a value of the format they name.
        let (name, value) = unsafe { (text(property.name), read_property(property.format, property.data as *const c_void)) };
        if value.is_null() { return; }
        if name == "playlist-count" { self.playlist.count = integer(&value).unwrap_or(0); return; }
        let Some(event) = property_event(&name, &value) else { return };
        match event {
            BackendEvent::Position(at) => self.stream.position = Some(at),
            BackendEvent::Duration(length) => self.stream.duration = Some(length),
            BackendEvent::CacheEnd(end) => self.stream.cache_end = Some(end),
            BackendEvent::PlaylistPosition(position) => self.playlist.moved_to(position),
            _ => {}
        }
        self.shared.emit(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EOF: EndContext = EndContext { reason: EndFileReason::Eof, entries_remain: false, stopping: false, stream_failed: false, recovers_errors: false };

    #[test]
    fn a_broken_stream_is_recovered_but_a_real_end_is_not() {
        assert_eq!(classify_end(&EOF), End::Finish);
        assert_eq!(classify_end(&EndContext { stream_failed: true, ..EOF }), End::Recover);
        let error = EndContext { reason: EndFileReason::Error, stream_failed: true, ..EOF };
        assert_eq!(classify_end(&error), End::Finish);
        assert_eq!(classify_end(&EndContext { recovers_errors: true, ..error }), End::Recover);
    }

    #[test]
    fn replacing_an_entry_keeps_the_core() {
        assert_eq!(classify_end(&EndContext { reason: EndFileReason::Stop, stream_failed: true, recovers_errors: true, ..EOF }), End::Replaced);
        assert_eq!(classify_end(&EndContext { reason: EndFileReason::Redirect, ..EOF }), End::Continue);
        assert_eq!(classify_end(&EndContext { entries_remain: true, stream_failed: true, ..EOF }), End::Continue);
    }

    #[test]
    fn a_pending_stop_decides_the_end() {
        for reason in [EndFileReason::Eof, EndFileReason::Stop, EndFileReason::Error] {
            assert_eq!(classify_end(&EndContext { reason, stopping: true, stream_failed: true, recovers_errors: true, ..EOF }), End::Continue);
        }
    }

    /// Needs a real library in `BLOOM_LIBMPV`.
    #[test]
    fn filter_edits_keep_their_order_in_a_real_core() {
        if std::env::var_os("BLOOM_LIBMPV").is_none() { return; }
        let core = Core::create(Api::load().unwrap()).unwrap();
        for (name, value) in [("config", "no"), ("vo", "null"), ("ao", "null")] { core.set_option(name, value).unwrap(); }
        core.initialize().unwrap();
        let args = ["--vf-append=@discard:format=gamma=pq", "--vf=@user:format=gamma=bt.1886", "--vf-append=@bloom-dovi:format=dolbyvision=yes"];
        let filters = plan(&args.map(str::to_owned), std::path::Path::new("")).filters;
        core.apply_filters(&filters);
        core.apply_filters(&filters[2..]);
        let chain = core.property("vf").unwrap();
        let labels: Vec<_> = chain.as_array().unwrap().iter().map(|filter| filter["label"].as_str().unwrap()).collect();
        assert_eq!(labels, ["user", "bloom-dovi"]);
    }

    /// What an engine did with the core and what draws into it, in order.
    static STEPS: Mutex<Vec<&str>> = Mutex::new(Vec::new());

    struct Drawing(#[allow(dead_code)] Arc<Core>);
    impl Drop for Drawing {
        fn drop(&mut self) { STEPS.lock().unwrap().push("surface"); }
    }

    struct Recorder { fails: bool }
    impl Host for Recorder {
        fn name(&self) -> &'static str { "test" }
        fn log_level(&self) -> &'static CStr { c"no" }
        fn recovers_errors(&self) -> bool { false }
        fn options(&self, _: &[String]) -> Vec<(&'static str, String)> { Vec::new() }
        fn attach(&self, core: Arc<Core>) -> Result<Surface, String> { if self.fails { Err("no picture".into()) } else { Ok(Box::new(Drawing(core))) } }
        fn closed(&self) { STEPS.lock().unwrap().push("closed"); }
    }

    #[test]
    fn the_core_goes_after_its_surface_and_before_the_host_is_told() {
        use std::ffi::{c_char, c_ulong};
        unsafe extern "C" fn version() -> c_ulong { 2 << 16 }
        unsafe extern "C" fn create() -> *mut Handle { std::ptr::dangling_mut::<u8>().cast() }
        unsafe extern "C" fn initialize(_: *mut Handle) -> c_int { 0 }
        unsafe extern "C" fn destroy(_: *mut Handle) { STEPS.lock().unwrap().push("core"); }
        unsafe extern "C" fn option(_: *mut Handle, _: *const c_char, _: *const c_char) -> c_int { 0 }
        unsafe extern "C" fn send(_: *mut Handle, _: u64, _: *mut Node) -> c_int { 0 }
        unsafe extern "C" fn property(_: *mut Handle, _: *const c_char, _: c_int, _: *mut c_void) -> c_int { -1 }
        unsafe extern "C" fn observe(_: *mut Handle, _: u64, _: *const c_char, _: c_int) -> c_int { 0 }
        unsafe extern "C" fn log_level(_: *mut Handle, _: *const c_char) -> c_int { 0 }
        unsafe extern "C" fn wait(_: *mut Handle, _: f64) -> *mut Event { std::thread::sleep(Duration::from_millis(1)); std::ptr::null_mut() }
        unsafe extern "C" fn wakeup(_: *mut Handle) {}
        let api: &'static Api = Box::leak(Box::new(Api {
            client_api_version: version, create, initialize, terminate_destroy: destroy, set_option_string: option, command_node_async: send,
            get_property: property, observe_property: observe, request_log_messages: log_level, wait_event: wait, wakeup, ..Api::stub()
        }));
        // Asked once per process, with a core of its own.
        format_filter_support(api);
        for (fails, steps) in [(false, vec!["surface", "core", "closed"]), (true, vec!["core", "closed"])] {
            STEPS.lock().unwrap().clear();
            let engine = Engine::new(api, Arc::new(Recorder { fails }), PathBuf::new());
            let (ended, end) = std::sync::mpsc::channel();
            let (started, start) = std::sync::mpsc::channel();
            engine.events().subscribe(move |event| match event {
                BackendEvent::Running(true) => { let _ = started.send(()); }
                BackendEvent::Running(false) => { let _ = ended.send(()); }
                _ => {}
            }).forever();
            engine.start(Launch { executable: String::new(), args: Vec::new(), url: "media".into() });
            if !fails {
                start.recv_timeout(Duration::from_secs(10)).expect("playback starts");
                assert!(STEPS.lock().unwrap().is_empty());
                // Replies never come here, so the stop runs into its deadline.
                engine.stop();
            }
            end.recv_timeout(Duration::from_secs(10)).expect("playback ends");
            assert_eq!(*STEPS.lock().unwrap(), steps);
        }
    }
}
