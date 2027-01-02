//! State of one launch, from the request to play until its process ended. Dropping it with the
//! launch means nothing can leak into the next one.

use std::collections::{HashMap, VecDeque};
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Instant;

use serde_json::json;

use super::message::{self, Message};
use super::stream::IpcStream;
use super::program::{OPENED, Program};
use super::{ProcessDiagnostics, ProcessOptions, StopStage};
use crate::child::ChildHandle;
use crate::event::{BackendEvent, DiagnosticStage, Playlist, Properties};

const OBSERVED: [&str; 12] = [
    "time-pos", "duration", "pause", "aid", "sid", "paused-for-cache", "volume", "mute", "playlist-pos",
    "playlist-count", "demuxer-cache-time", "audio-device-list",
];

/// Asks whether a file is already open. Property replies count from 1, plain commands get 0.
const LOADED_CHECK: u64 = 1 << 40;

const EAGER_ATTEMPTS: u32 = 10;

pub(super) enum Link {
    Idle,
    /// `eager` attempts are left to make as soon as the socket exists, besides the regular ones.
    Connecting { since: Instant, deadline: Instant, next: Instant, eager: u32 },
    Connected(Arc<IpcStream>),
}

/// Whether the current file's `file-loaded` was reported. mpv may open one while the connection is
/// lost, and that event does not come again.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Loaded { No, /** Concluded from its state; the event may still follow. */ Assumed, Reported }

struct Snapshot { stage: DiagnosticStage, values: Properties, outstanding: HashMap<u64, String>, deadline: Instant }

pub(super) struct Run {
    pub id: u64,
    /// Taken when the worker starts the process.
    pub program: Option<Program>,
    /// Opens the media. Kept until mpv took it, so a connection lost before that loses nothing.
    opening: Vec<Vec<u8>>,
    child: Option<ChildHandle>,
    /// How it ended and until when its last messages may arrive.
    pub exit: Option<(ExitStatus, Instant)>,
    pub stop: StopStage,
    pub stop_deadline: Option<Instant>,
    pub link: Link,
    pub attempts: u32,
    /// Encoded commands waiting for a connection or for room in the outbox.
    pub pending: VecDeque<Vec<u8>>,
    /// Encoded commands the writer thread sends next.
    pub outbox: VecDeque<Vec<u8>>,
    /// Bytes in the outbox and in the write under way.
    pub buffered: usize,
    loaded: Loaded,
    /// The end of playback was reported.
    pub ended: bool,
    playlist: Playlist,
    snapshots: Vec<Snapshot>,
    next_request: u64,
}

impl Run {
    pub fn new(id: u64, program: Program) -> Self {
        Self {
            id, program: Some(program), opening: Vec::new(), child: None, exit: None, stop: StopStage::None, stop_deadline: None,
            link: Link::Idle, attempts: 0, pending: VecDeque::new(), outbox: VecDeque::new(), buffered: 0,
            loaded: Loaded::No, ended: false, playlist: Playlist::default(), snapshots: Vec::new(), next_request: 1,
        }
    }

    pub fn started(&mut self, child: ChildHandle, opening: Vec<Vec<u8>>, options: &ProcessOptions) {
        self.opening = opening;
        match self.stop {
            // Only a Unix socket shows up as a file. Looking for a Windows pipe would use it up.
            StopStage::None => self.start_connecting(options, if cfg!(unix) { EAGER_ATTEMPTS } else { 0 }),
            StopStage::GracefulQuit => {}
            StopStage::Terminating => child.terminate(),
            StopStage::Killing => child.kill(),
        }
        self.child = Some(child);
    }

    fn start_connecting(&mut self, options: &ProcessOptions, eager: u32) {
        let now = Instant::now();
        self.attempts = 0;
        self.link = Link::Connecting { since: now, deadline: now + options.ipc_deadline, next: now, eager };
    }

    pub fn connected(&mut self, stream: Arc<IpcStream>, options: &ProcessOptions) {
        self.link = Link::Connected(stream);
        self.outbox.clear();
        self.buffered = 0;
        // mpv has a playback time from the moment it announces a file.
        let check = message::encode(&[json!("get_property"), json!("time-pos")], Some(LOADED_CHECK), options.max_message_bytes);
        let observe = OBSERVED.iter().enumerate().map(|(index, name)| {
            message::encode(&[json!("observe_property"), json!(index + 1), json!(name)], None, options.max_message_bytes)
        });
        // In front of what queued up, so a file's first events are not missed.
        let setup: Vec<_> = observe.chain([check]).flatten().chain(self.opening.iter().cloned()).collect();
        for line in setup.into_iter().rev() { self.pending.push_front(line); }
        self.flush_pending(options);
    }

    pub fn disconnected(&mut self, stream: &Arc<IpcStream>, options: &ProcessOptions) {
        if !self.uses(stream) { return; }
        self.link = Link::Idle;
        if self.stop == StopStage::None && self.exit.is_none() {
            log::warn!("mpv IPC disconnected; reconnecting within deadline");
            self.start_connecting(options, 0);
        }
    }

    pub fn uses(&self, stream: &Arc<IpcStream>) -> bool {
        matches!(&self.link, Link::Connected(current) if Arc::ptr_eq(current, stream))
    }

    pub fn close_link(&self) { if let Link::Connected(stream) = &self.link { stream.close(); } }

    /// Ends everything without waiting.
    pub fn abandon(&self) {
        self.close_link();
        if let Some(child) = &self.child { child.kill(); }
    }

    /// Hands the line to the writer, or back when the write buffer is full.
    pub fn write(&mut self, line: Vec<u8>, options: &ProcessOptions) -> Result<(), Vec<u8>> {
        if self.buffered + line.len() > options.max_buffered_write_bytes { return Err(line); }
        self.buffered += line.len();
        self.outbox.push_back(line);
        Ok(())
    }

    pub fn enqueue(&mut self, line: Vec<u8>, options: &ProcessOptions, counters: &mut ProcessDiagnostics) {
        if self.pending.len() >= options.max_pending_commands {
            self.pending.pop_front();
            counters.dropped_pending_commands += 1;
            log::warn!("mpv IPC pending-command limit reached; dropped oldest command");
        }
        self.pending.push_back(line);
    }

    pub fn flush_pending(&mut self, options: &ProcessOptions) {
        while let Some(line) = self.pending.pop_front() {
            if let Err(line) = self.write(line, options) { self.pending.push_front(line); return; }
        }
    }

    /// A process that is still being started gets the signal in `started`.
    pub fn terminate(&mut self, options: &ProcessOptions) {
        (self.stop, self.stop_deadline) = (StopStage::Terminating, Some(Instant::now() + options.terminate));
        if let Some(child) = &self.child { child.terminate(); }
    }

    pub fn escalate(&mut self, options: &ProcessOptions, counters: &mut ProcessDiagnostics) {
        if self.stop == StopStage::GracefulQuit {
            log::warn!("mpv did not quit within the grace period; terminating");
            counters.terminate_escalations += 1;
            self.terminate(options);
        } else {
            log::warn!("mpv did not terminate within the deadline; killing");
            self.stop = StopStage::Killing;
            self.stop_deadline = None;
            counters.kill_escalations += 1;
            if let Some(child) = &self.child { child.kill(); }
        }
    }

    pub fn request_snapshot(&mut self, stage: DiagnosticStage, properties: &[&str], options: &ProcessOptions) {
        if self.stop != StopStage::None || !matches!(self.link, Link::Connected(_)) { return; }
        let mut outstanding = HashMap::new();
        for name in properties {
            let id = self.next_request;
            self.next_request += 1;
            let line = message::encode(&[json!("get_property"), json!(name)], Some(id), options.max_message_bytes);
            if line.is_some_and(|line| self.write(line, options).is_ok()) { outstanding.insert(id, name.to_string()); }
        }
        if outstanding.is_empty() { return; }
        self.snapshots.push(Snapshot { stage, values: Properties::new(), outstanding, deadline: Instant::now() + options.snapshot_deadline });
    }

    pub fn expired_snapshot(&mut self, now: Instant) -> Option<BackendEvent> {
        let at = self.snapshots.iter().position(|snapshot| now >= snapshot.deadline)?;
        Some(self.take_snapshot(at))
    }

    fn take_snapshot(&mut self, at: usize) -> BackendEvent {
        let Snapshot { stage, values, .. } = self.snapshots.remove(at);
        BackendEvent::Diagnostics { stage, properties: values }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        let connect = match &self.link { Link::Connecting { deadline, next, .. } => Some(*deadline.min(next)), _ => None };
        let exit = self.exit.map(|(_, until)| until);
        self.snapshots.iter().map(|snapshot| snapshot.deadline).chain(connect).chain(exit).chain(self.stop_deadline).min()
    }

    pub fn handle(&mut self, message: Message) -> Option<BackendEvent> {
        match message {
            Message::Reply { request: LOADED_CHECK, data } => {
                if data.is_none() || self.loaded != Loaded::No { return None; }
                self.loaded = Loaded::Assumed;
                Some(BackendEvent::FileLoaded)
            }
            Message::Reply { request: OPENED, .. } => { self.opening.clear(); None }
            Message::Reply { request, data } => {
                let at = self.snapshots.iter().position(|snapshot| snapshot.outstanding.contains_key(&request))?;
                let snapshot = &mut self.snapshots[at];
                let name = snapshot.outstanding.remove(&request)?;
                if let Some(data) = data { snapshot.values.insert(name, data); }
                snapshot.outstanding.is_empty().then(|| self.take_snapshot(at))
            }
            Message::Event(BackendEvent::FileLoaded) => {
                let known = std::mem::replace(&mut self.loaded, Loaded::Reported) == Loaded::Assumed;
                (!known).then_some(BackendEvent::FileLoaded)
            }
            Message::Event(event) => {
                if let BackendEvent::PlaylistPosition(position) = event { self.playlist.moved_to(position); }
                Some(event)
            }
            Message::PlaylistCount(count) => { self.playlist.count = count; None }
            Message::EndFile { reason, detail } => {
                self.loaded = Loaded::No;
                if !reason.is_terminal(self.playlist.entries_remain()) { return None; }
                // Interface sounds and theme songs end all the time.
                log::log!(if reason == crate::EndFileReason::Eof { log::Level::Debug } else { log::Level::Info }, "mpv end-file: reason {}, error {detail:?}", reason.name());
                self.ended = true;
                Some(BackendEvent::PlaybackEnded { reason, detail })
            }
            Message::Other => None,
        }
    }
}
