//! The `external-mpv-ipc` backend: mpv as its own process with its own window.

use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bloom_rt::{Generation, Signal, TimerHandle, Timers};
use serde_json::Value;

use crate::backend::{BackendOptions, PlayerBackend};
use crate::child::{Cancel, Finished, Placement, RunError, RunLimits, run};
use crate::event::{BackendEvent, DiagnosticStage};
use crate::factory::EXTERNAL;
use crate::probe::RuntimeProbe;
use crate::process::{Launch, PlayerProcess, ProcessEvent};
use crate::runtime::{
    AUDIO_DIAGNOSTIC_PROPERTIES, MpvRuntimeInfo, PLAYBACK_DIAGNOSTIC_PROPERTIES, PROVENANCE_PROPERTIES, parse_device_help,
};

/// `vo-passes` fills once frames are on screen; drop counters mean something a while later.
const SNAPSHOTS: [(Duration, DiagnosticStage); 2] =
    [(Duration::from_millis(1500), DiagnosticStage::Startup), (Duration::from_secs(8), DiagnosticStage::Steady)];
/// `--audio-device=help` lists every driver's endpoints and exits.
const DEVICE_LIST: RunLimits = RunLimits { deadline: Duration::from_secs(4), output: 256 * 1024, placement: Placement::Isolated };

pub struct ExternalMpvBackend(Arc<Inner>);

struct Inner {
    events: Signal<BackendEvent>,
    process: PlayerProcess,
    probe: RuntimeProbe,
    timers: Timers,
    /// Changes with every file, so a snapshot never describes the wrong one.
    file: Generation,
    state: Mutex<State>,
}

#[derive(Default)]
struct State { executable: String, snapshots: Vec<TimerHandle>, device_query: Option<Cancel> }

impl ExternalMpvBackend {
    pub fn new(options: BackendOptions) -> Self {
        let inner = Arc::new(Inner {
            events: Signal::new(), process: PlayerProcess::new(options.process), probe: RuntimeProbe::default(),
            timers: options.timers, file: Generation::new(), state: Mutex::default(),
        });
        let owner = Arc::downgrade(&inner);
        inner.process.events().subscribe(move |event| {
            let (ProcessEvent::Backend(event), Some(inner)) = (event, owner.upgrade()) else { return };
            match event {
                BackendEvent::FileLoaded => inner.schedule_snapshots(),
                BackendEvent::Running(false) => inner.file.cancel(),
                _ => {}
            }
            inner.events.emit(event.clone());
        }).forever();
        let owner = Arc::downgrade(&inner);
        inner.probe.finished().subscribe(move |_| {
            if let Some(inner) = owner.upgrade() { inner.process.post(BackendEvent::RuntimeInfo); }
        }).forever();
        Self(inner)
    }
}

impl Inner {
    fn schedule_snapshots(self: &Arc<Self>) {
        let token = self.file.begin();
        let properties: Vec<&str> = PROVENANCE_PROPERTIES.into_iter().chain(PLAYBACK_DIAGNOSTIC_PROPERTIES).collect();
        let timers = SNAPSHOTS.map(|(delay, stage)| {
            let (owner, token, properties) = (Arc::downgrade(self), token.clone(), properties.clone());
            self.timers.after(delay, move || {
                let Some(inner) = owner.upgrade().filter(|_| token.is_current()) else { return };
                inner.process.request_snapshot(stage, &properties);
            })
        });
        let replaced = std::mem::replace(&mut self.state.lock().unwrap().snapshots, timers.into());
        drop(replaced);
    }

    fn devices_listed(&self, done: Result<Finished, RunError>) {
        self.state.lock().unwrap().device_query = None;
        let devices = match done {
            Ok(done) if done.status.success() => parse_device_help(&String::from_utf8_lossy(&done.output)),
            Err(RunError::TimedOut) => { log::warn!("mpv audio device enumeration exceeded {:?}", DEVICE_LIST.deadline); return }
            _ => return,
        };
        // A session that started meanwhile reports its own live list.
        if !devices.is_empty() && !self.process.is_running() { self.process.post(BackendEvent::AudioDevices(devices)); }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(query) = &state.device_query { query.cancel(); }
    }
}

impl PlayerBackend for ExternalMpvBackend {
    fn name(&self) -> &'static str { EXTERNAL }
    fn events(&self) -> &Signal<BackendEvent> { &self.0.events }

    fn start(&self, launch: Launch) {
        self.prepare_runtime(&launch.executable);
        self.0.file.cancel();
        self.0.process.start(launch);
    }

    fn append(&self, urls: &[String]) { self.0.process.append(urls); }
    fn stop(&self) { self.0.process.stop(); }
    fn is_running(&self) -> bool { self.0.process.is_running() }
    fn send(&self, command: Vec<Value>) { self.0.process.send(command); }

    fn request_audio_diagnostics(&self, tag: u64) {
        self.0.process.request_snapshot(DiagnosticStage::Audio(tag), &AUDIO_DIAGNOSTIC_PROPERTIES);
    }

    fn refresh_audio_devices(&self) {
        if self.is_running() { return; }
        let (executable, cancel) = {
            let mut state = self.0.state.lock().unwrap();
            if state.device_query.is_some() || state.executable.is_empty() { return; }
            let cancel = Cancel::default();
            state.device_query = Some(cancel.clone());
            (state.executable.clone(), cancel)
        };
        // The thread holds no strong reference while mpv runs: dropping the backend must end it.
        let owner = Arc::downgrade(&self.0);
        let work = move || {
            // --no-config keeps user scripts and profiles out of a list-only query.
            let mut command = Command::new(executable);
            command.args(["--no-config", "--audio-device=help"]);
            let done = run(command, DEVICE_LIST, &cancel);
            if let Some(inner) = owner.upgrade() { inner.devices_listed(done); }
        };
        if std::thread::Builder::new().name("bloom-audio-list".into()).spawn(work).is_err() {
            self.0.state.lock().unwrap().device_query = None;
        }
    }

    fn prepare_runtime(&self, executable: &str) {
        self.0.state.lock().unwrap().executable = executable.trim().to_owned();
        self.0.probe.probe(executable, &[]);
    }

    fn runtime_info(&self) -> MpvRuntimeInfo {
        self.0.probe.result().unwrap_or_else(|| MpvRuntimeInfo {
            backend: EXTERNAL.to_owned(), executable: self.0.probe.executable(), ..Default::default()
        })
    }
}
