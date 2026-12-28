//! An external mpv process controlled over JSON IPC.
//!
//! One worker thread owns the lifecycle: it starts the process, connects, watches every deadline
//! and sends events. Public calls only change state under a lock, so they never wait for mpv and
//! `is_running()` is exact as soon as a call returns.

mod endpoint;
mod message;
mod run;
mod stream;

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use bloom_rt::Signal;
use serde_json::Value;

use crate::args::strip_value_quotes;
use crate::child::{ChildHandle, Placement};
use crate::event::{BackendEvent, DiagnosticStage, EndFileReason, ErrorKind};
use endpoint::Endpoints;
use message::{Frame, Framer};
use run::{Link, Run};
use stream::IpcStream;

pub(crate) use endpoint::random_hex;

/// Undelivered events after which reading from mpv pauses.
const MAX_QUEUED_EVENTS: usize = 1024;
/// How long a finished process may still deliver its last messages.
const FINAL_MESSAGES: Duration = Duration::from_millis(250);
/// mpv's exit codes for a failed start, for a file it could not play and for some of several.
const MPV_BAD_START: i32 = 1;
const MPV_UNPLAYABLE: i32 = 2;
const MPV_PARTLY_UNPLAYABLE: i32 = 3;
/// How often to look for the socket mpv creates. mpv opens a local file within milliseconds of
/// that, and connecting later means missing what it says about it.
const SOCKET_POLL: Duration = Duration::from_millis(5);

#[derive(Clone, Debug)]
pub struct ProcessOptions {
    /// How long mpv may take to quit on request before it is terminated.
    pub graceful_quit: Duration,
    /// How long it may take to terminate before it is killed.
    pub terminate: Duration,
    pub ipc_retry: Duration,
    pub ipc_deadline: Duration,
    pub max_ipc_attempts: u32,
    /// Commands kept while mpv cannot take them. The oldest go first.
    pub max_pending_commands: usize,
    pub max_message_bytes: usize,
    pub max_buffered_write_bytes: usize,
    pub snapshot_deadline: Duration,
}

impl Default for ProcessOptions {
    fn default() -> Self {
        Self {
            graceful_quit: Duration::from_millis(750),
            terminate: Duration::from_millis(750),
            ipc_retry: Duration::from_millis(100),
            ipc_deadline: Duration::from_secs(5),
            max_ipc_attempts: 50,
            max_pending_commands: 256,
            max_message_bytes: 1024 * 1024,
            max_buffered_write_bytes: 1024 * 1024,
            snapshot_deadline: Duration::from_secs(2),
        }
    }
}

impl ProcessOptions {
    fn clamped(mut self) -> Self {
        let floor = Duration::from_millis(1);
        for time in [&mut self.graceful_quit, &mut self.terminate, &mut self.ipc_retry, &mut self.ipc_deadline, &mut self.snapshot_deadline] {
            *time = (*time).max(floor);
        }
        self.max_ipc_attempts = self.max_ipc_attempts.max(1);
        self.max_pending_commands = self.max_pending_commands.max(1);
        self.max_message_bytes = self.max_message_bytes.max(128);
        // A valid command must always fit, or it would wait forever.
        self.max_buffered_write_bytes = self.max_buffered_write_bytes.max(self.max_message_bytes);
        self
    }
}

/// What to play and how. The URL usually carries a credential, so `Debug` leaves it out.
#[derive(Clone, PartialEq, Eq)]
pub struct Launch { pub executable: String, pub args: Vec<String>, pub url: String }

impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launch").field("executable", &self.executable).field("args", &self.args.len()).finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StopStage { #[default] None, GracefulQuit, Terminating, Killing }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessDiagnostics {
    pub ipc_path: Option<PathBuf>,
    pub running: bool,
    pub stop_stage: StopStage,
    pub pending_commands: usize,
    pub dropped_pending_commands: u64,
    pub invalid_ipc_messages: u64,
    pub ipc_attempts: u32,
    pub terminate_escalations: u64,
    pub kill_escalations: u64,
    pub last_startup: Option<Duration>,
    pub last_ipc_connect: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProcessEvent {
    /// The process exists; the time it took to start.
    Started(Duration),
    /// IPC works; the time since the process started or the connection was lost.
    Connected(Duration),
    /// `code` is `None` when a signal ended it or it never started.
    Finished { code: Option<i32>, crashed: bool },
    Backend(BackendEvent),
}

/// One mpv process at a time. A new launch replaces the running one after it ended.
/// Dropping this kills the process without waiting for it.
pub struct PlayerProcess(Arc<Shared>);

struct Shared { options: ProcessOptions, state: Mutex<State>, changed: Condvar, events: Signal<ProcessEvent> }

struct State {
    endpoints: Endpoints,
    ipc_path: Option<PathBuf>,
    sequence: u64,
    /// Replaces the current run once that ended.
    queued: Option<Launch>,
    run: Option<Run>,
    events: VecDeque<ProcessEvent>,
    counters: ProcessDiagnostics,
    closed: bool,
}

enum Step { Emit(ProcessEvent), Spawn(u64, Launch), Connect(u64, PathBuf), Wait(Option<Instant>), Exit }

impl Default for PlayerProcess {
    fn default() -> Self { Self::new(ProcessOptions::default()) }
}

impl PlayerProcess {
    pub fn new(options: ProcessOptions) -> Self {
        let endpoints = Endpoints::new();
        let state = State {
            ipc_path: endpoints.path(0), endpoints, sequence: 0, queued: None, run: None,
            events: VecDeque::new(), counters: ProcessDiagnostics::default(), closed: false,
        };
        let shared = Arc::new(Shared {
            options: options.clamped(), state: Mutex::new(state), changed: Condvar::new(), events: Signal::new(),
        });
        let worker = shared.clone();
        std::thread::Builder::new().name("bloom-mpv-process".into()).spawn(move || worker.work()).expect("start the mpv worker thread");
        Self(shared)
    }

    /// Slots run on the worker thread, in order, with no lock held.
    pub fn events(&self) -> &Signal<ProcessEvent> { &self.0.events }

    /// Plays `launch`, replacing whatever runs now after it quit.
    pub fn start(&self, mut launch: Launch) {
        let mut state = self.0.lock();
        if launch.executable.trim().is_empty() || launch.url.is_empty() {
            state.error(ErrorKind::Startup, "Cannot start mpv: executable or media URL is empty");
        } else {
            for arg in &mut launch.args { *arg = strip_value_quotes(arg); }
            if state.run.is_some() {
                log::info!("Queueing replacement mpv playback after process exit");
                state.begin_stop(&self.0.options);
            }
            if state.run.is_some() { state.queued = Some(launch) } else { state.activate(launch) }
        }
        self.0.changed.notify_all();
    }

    /// Adds entries behind the current one.
    pub fn append(&self, urls: &[String]) {
        for url in urls.iter().filter(|url| !url.is_empty()) {
            self.send(vec!["loadfile".into(), url.as_str().into(), "append-play".into()]);
        }
    }

    /// Ends playback and forgets a queued replacement.
    pub fn stop(&self) {
        let mut state = self.0.lock();
        state.queued = None;
        state.begin_stop(&self.0.options);
        self.0.changed.notify_all();
    }

    /// True from `start` until the process ended.
    pub fn is_running(&self) -> bool { self.0.lock().run.is_some() }

    /// Sends one mpv command, for example `["seek", 10, "relative"]`. Before IPC is up it waits in
    /// a bounded queue.
    pub fn send(&self, command: Vec<Value>) {
        let options = &self.0.options;
        let Some(line) = message::encode(&command, None, options.max_message_bytes) else {
            log::warn!("Rejected invalid or oversized mpv IPC command");
            return;
        };
        let mut state = self.0.lock();
        let State { run: Some(run), counters, .. } = &mut *state else { return };
        if let Link::Connected(_) = run.link {
            if let Err(line) = run.write(line, options) {
                log::warn!("Deferring mpv IPC command until write capacity is available");
                run.enqueue(line, options, counters);
            }
        } else if run.stop == StopStage::None {
            run.enqueue(line, options, counters);
        }
        self.0.changed.notify_all();
    }

    /// Reads properties once. Those mpv cannot give are left out of the resulting
    /// [`BackendEvent::Diagnostics`]. Does nothing without a connection.
    pub fn request_snapshot(&self, stage: DiagnosticStage, properties: &[&str]) {
        let mut state = self.0.lock();
        if let Some(run) = &mut state.run { run.request_snapshot(stage, properties, &self.0.options); }
        self.0.changed.notify_all();
    }

    /// Sends an event through the worker, in line with mpv's own.
    #[cfg(not(windows))]
    pub(crate) fn post(&self, event: BackendEvent) {
        self.0.lock().emit(event);
        self.0.changed.notify_all();
    }

    pub fn ipc_path(&self) -> Option<PathBuf> { self.0.lock().ipc_path.clone() }

    pub fn diagnostics(&self) -> ProcessDiagnostics {
        let state = self.0.lock();
        let run = state.run.as_ref();
        ProcessDiagnostics {
            ipc_path: state.ipc_path.clone(),
            running: run.is_some(),
            stop_stage: run.map_or(StopStage::None, |run| run.stop),
            pending_commands: run.map_or(0, |run| run.pending.len()),
            ipc_attempts: run.map_or(0, |run| run.attempts),
            ..state.counters.clone()
        }
    }
}

impl Drop for PlayerProcess {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.closed = true;
        state.queued = None;
        if let Some(run) = state.run.take() { run.abandon(); }
        if let Some(path) = &state.ipc_path { endpoint::remove(path); }
        self.0.changed.notify_all();
    }
}

impl State {
    fn emit(&mut self, event: BackendEvent) { self.events.push_back(ProcessEvent::Backend(event)); }

    fn error(&mut self, kind: ErrorKind, message: impl Into<String>) {
        let message = message.into();
        log::warn!("{message}");
        self.emit(BackendEvent::error(kind, message));
    }

    fn current(&mut self, id: u64) -> Option<&mut Run> { self.run.as_mut().filter(|run| run.id == id) }

    fn activate(&mut self, launch: Launch) {
        self.sequence += 1;
        self.run = Some(Run::new(self.sequence, launch));
    }

    fn begin_stop(&mut self, options: &ProcessOptions) {
        let Some(run) = &mut self.run else { return };
        if run.stop != StopStage::None { return; }
        run.stop = StopStage::GracefulQuit;
        if run.launch.is_some() {
            // Nothing was started yet, so there is nothing to shut down.
            self.finish(None, false);
            return;
        }
        run.pending.clear();
        match run.link {
            Link::Connected(_) => {
                let quit = message::encode(&["quit".into()], None, options.max_message_bytes);
                if let Some(quit) = quit { let _ = run.write(quit, options); }
            }
            _ => run.link = Link::Idle,
        }
        log::info!("Requested graceful mpv shutdown");
        run.stop_deadline = Some(Instant::now() + options.graceful_quit);
    }

    fn fail_ipc(&mut self, reason: &str, options: &ProcessOptions) {
        if self.run.as_ref().is_none_or(|run| run.stop != StopStage::None) { return; }
        self.error(ErrorKind::Playback, format!("mpv IPC connection failed: {reason}"));
        self.begin_stop(options);
    }

    fn finish(&mut self, code: Option<i32>, crashed: bool) {
        let Some(run) = self.run.take() else { return };
        run.close_link();
        if let Some(path) = &self.ipc_path { endpoint::remove(path); }
        if crashed || code.is_some_and(|code| code != 0) {
            log::warn!("mpv process exited abnormally: code {code:?}, crashed {crashed}");
        } else {
            log::info!("mpv process exited normally");
        }
        self.events.push_back(ProcessEvent::Finished { code, crashed });
        self.emit(BackendEvent::Running(false));
    }

    /// Escalates, times out and finishes whatever is due, then says what the worker does next.
    fn step(&mut self, options: &ProcessOptions) -> Step {
        loop {
            if self.closed { return Step::Exit; }
            if let Some(event) = self.events.pop_front() { return Step::Emit(event); }
            let Some(run) = &mut self.run else {
                match self.queued.take() {
                    Some(launch) => { self.activate(launch); continue; }
                    None => return Step::Wait(None),
                }
            };
            if let Some(launch) = run.launch.take() { return Step::Spawn(run.id, launch); }

            let now = Instant::now();
            if let Some((status, drain_until)) = run.exit
                && (now >= drain_until || !matches!(run.link, Link::Connected(_))) {
                self.finish_exited(status);
                continue;
            }
            if run.stop_deadline.is_some_and(|at| now >= at) {
                run.escalate(options, &mut self.counters);
                continue;
            }
            if let Some(event) = run.expired_snapshot(now) {
                self.emit(event);
                continue;
            }
            if let Link::Connecting { deadline, next, eager, .. } = &mut run.link {
                if now >= *deadline {
                    self.fail_ipc("connection deadline exceeded", options);
                    continue;
                }
                if *eager > 0 && let Some(path) = self.ipc_path.as_ref().filter(|path| path.exists()) {
                    *eager -= 1;
                    return Step::Connect(run.id, path.clone());
                }
                if now >= *next {
                    if run.attempts >= options.max_ipc_attempts {
                        self.fail_ipc("maximum reconnect attempts reached", options);
                        continue;
                    }
                    run.attempts += 1;
                    *next = now + options.ipc_retry;
                    if let Some(path) = &self.ipc_path { return Step::Connect(run.id, path.clone()); }
                }
            }
            let poll = matches!(run.link, Link::Connecting { eager: 1.., .. }).then(|| now + SOCKET_POLL);
            return Step::Wait(run.next_deadline().into_iter().chain(poll).min());
        }
    }

    fn finish_exited(&mut self, status: ExitStatus) {
        let code = status.code();
        let crashed = code.is_none_or(|code| cfg!(windows) && code < 0);
        // Terminating or killing mpv ends it by signal; that is Bloom's own doing.
        if crashed && self.run.as_ref().is_some_and(|run| run.stop == StopStage::None) {
            self.error(ErrorKind::Playback, format!("mpv process crashed: {status}"));
        }
        // mpv may give up before Bloom could connect. Without this the failure would look like a stop.
        let gave_up = matches!(code, Some(MPV_BAD_START | MPV_UNPLAYABLE | MPV_PARTLY_UNPLAYABLE));
        if gave_up && self.run.as_ref().is_some_and(|run| run.stop == StopStage::None && !run.ended) {
            self.emit(BackendEvent::PlaybackEnded { reason: EndFileReason::Error, detail: format!("mpv ended with {status}") });
        }
        self.finish(code, crashed);
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) }

    fn work(self: Arc<Self>) {
        loop {
            let mut state = self.lock();
            match state.step(&self.options) {
                Step::Exit => return,
                Step::Emit(event) => {
                    drop(state);
                    // Reading resumes once there is room again.
                    self.changed.notify_all();
                    if catch_unwind(AssertUnwindSafe(|| self.events.emit(event))).is_err() {
                        log::error!("A playback event handler panicked");
                    }
                }
                Step::Spawn(id, launch) => { drop(state); self.spawn(id, launch); }
                Step::Connect(id, path) => { drop(state); self.connect(id, &path); }
                Step::Wait(None) => drop(self.changed.wait(state)),
                Step::Wait(Some(at)) => {
                    let left = at.saturating_duration_since(Instant::now());
                    drop(self.changed.wait_timeout(state, left));
                }
            }
        }
    }

    fn spawn(self: &Arc<Self>, id: u64, launch: Launch) {
        let path = {
            let mut state = self.lock();
            if let Some(old) = &state.ipc_path { endpoint::remove(old); }
            state.ipc_path = state.endpoints.path(id);
            state.ipc_path.clone()
        };
        let Some(path) = path else {
            let mut state = self.lock();
            if state.current(id).is_some() {
                state.error(ErrorKind::Startup, "Cannot start mpv: no private IPC runtime directory");
                state.finish(None, false);
            }
            return;
        };
        let mut server = std::ffi::OsString::from("--input-ipc-server=");
        server.push(&path);
        let mut command = Command::new(&launch.executable);
        command.args(&launch.args).arg(server).arg(&launch.url);
        // Its output may name media URLs, so Bloom neither reads nor logs it.
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());

        log::info!("Starting external mpv process: {}", launch.executable);
        let (started, owner) = (Instant::now(), Arc::downgrade(self));
        let child = ChildHandle::spawn(command, Placement::Plain, move |status| exited(&owner, id, status));
        let took = started.elapsed();

        let mut state = self.lock();
        match child {
            Ok(child) => {
                let Some(run) = state.current(id) else { child.kill(); return };
                run.started(child, &self.options);
                state.counters.last_startup = Some(took);
                state.events.push_back(ProcessEvent::Started(took));
                state.emit(BackendEvent::Running(true));
            }
            Err(error) => {
                if state.current(id).is_none() { return; }
                state.error(ErrorKind::Startup, format!("Failed to start mpv: {error}"));
                state.finish(None, true);
            }
        }
    }

    fn connect(self: &Arc<Self>, id: u64, path: &std::path::Path) {
        let Ok(stream) = IpcStream::connect(path) else { return };
        let stream = Arc::new(stream);
        let mut state = self.lock();
        let State { run: Some(run), counters, events, .. } = &mut *state else { return };
        let Link::Connecting { since, .. } = run.link else { return };
        if run.id != id || run.stop != StopStage::None { return; }
        let took = since.elapsed();
        for (name, work) in [("bloom-mpv-read", Self::read as fn(Arc<Self>, u64, Arc<IpcStream>)), ("bloom-mpv-write", Self::write)] {
            let (shared, ours) = (self.clone(), stream.clone());
            if std::thread::Builder::new().name(name.into()).spawn(move || work(shared, id, ours)).is_err() {
                stream.close();
                return;
            }
        }
        log::info!("mpv IPC connected in {} ms after {} attempts", took.as_millis(), run.attempts);
        run.connected(stream, &self.options);
        counters.last_ipc_connect = Some(took);
        events.push_back(ProcessEvent::Connected(took));
        self.changed.notify_all();
    }

    fn read(self: Arc<Self>, id: u64, stream: Arc<IpcStream>) {
        let options = &self.options;
        let (mut framer, mut chunk) = (Framer::default(), vec![0; 64 * 1024]);
        while let Ok(count @ 1..) = stream.read(&mut chunk) {
            let bounded = framer.push(&chunk[..count], options.max_message_bytes, |frame| {
                let message = match &frame {
                    Frame::Message(line) => message::decode(line),
                    Frame::TooLong => Err("message exceeds size limit"),
                };
                let state = self.lock();
                let mut state = self.changed.wait_while(state, |state| {
                    !state.closed && state.events.len() >= MAX_QUEUED_EVENTS
                }).unwrap_or_else(|poisoned| poisoned.into_inner());
                match message {
                    Ok(message) => if let Some(event) = state.current(id).and_then(|run| run.handle(message)) { state.emit(event) },
                    Err(reason) => state.invalid(reason),
                }
                self.changed.notify_all();
            });
            if !bounded {
                framer = Framer::default();
                let mut state = self.lock();
                state.invalid("unterminated message exceeds size limit");
                if state.current(id).is_some() { state.fail_ipc("received oversized IPC message", options); }
                self.changed.notify_all();
            }
        }
        stream.close();
        if let Some(run) = self.lock().current(id) { run.disconnected(&stream, options); }
        self.changed.notify_all();
    }

    fn write(self: Arc<Self>, id: u64, stream: Arc<IpcStream>) {
        let mut state = self.lock();
        loop {
            let Some(run) = state.current(id).filter(|run| run.uses(&stream)) else { return };
            let Some(line) = run.outbox.pop_front() else {
                state = self.changed.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
                continue;
            };
            drop(state);
            let written = stream.write_all(&line);
            state = self.lock();
            // The reader notices the broken stream and takes care of reconnecting.
            if written.is_err() { stream.close(); return; }
            if let Some(run) = state.current(id).filter(|run| run.uses(&stream)) {
                run.buffered -= line.len();
                run.flush_pending(&self.options);
            }
        }
    }
}

impl State {
    fn invalid(&mut self, reason: &str) {
        self.counters.invalid_ipc_messages += 1;
        log::warn!("Ignored invalid mpv IPC message: {reason}");
    }
}

fn exited(owner: &Weak<Shared>, id: u64, status: ExitStatus) {
    let Some(shared) = owner.upgrade() else { return };
    if let Some(run) = shared.lock().current(id) { run.exit = Some((status, Instant::now() + FINAL_MESSAGES)); }
    shared.changed.notify_all();
}

