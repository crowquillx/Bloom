//! Finds out what an external mpv can do by asking it.
//!
//! mpv parses its options before it prints `--version` and refuses filter options it does not
//! know. So the first of these that succeeds names the supported Dolby Vision options:
//! `format=dolbyvision=yes:enhancement-layer=yes`, `format=dolbyvision=yes`, no filter at all.

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bloom_rt::Signal;

use crate::child::{Cancel, Placement, RunError, RunLimits, find_executable, run};
use crate::factory::EXTERNAL;
use crate::runtime::{FormatFilterSupport, MpvRuntimeInfo, parse_version_output};

const STAGES: [(&[&str], FormatFilterSupport); 3] = [
    (&["--no-config", "--vf=format=dolbyvision=yes:enhancement-layer=yes", "--version"], FormatFilterSupport::DolbyVisionAndEnhancementLayer),
    (&["--no-config", "--vf=format=dolbyvision=yes", "--version"], FormatFilterSupport::DolbyVisionOnly),
    (&["--no-config", "--version"], FormatFilterSupport::Unsupported),
];

#[derive(Clone, Debug)]
pub struct ProbeOptions { pub stage_deadline: Duration, pub max_output_bytes: usize }

impl Default for ProbeOptions {
    fn default() -> Self { Self { stage_deadline: Duration::from_secs(4), max_output_bytes: 64 * 1024 } }
}

/// Probes one executable at a time in the background and remembers the last answer.
pub struct RuntimeProbe(Arc<Shared>);

struct Shared { options: ProbeOptions, state: Mutex<State>, finished: Signal<MpvRuntimeInfo> }

#[derive(Default)]
struct State {
    executable: String,
    extra: Vec<String>,
    generation: u64,
    running: Option<Cancel>,
    result: Option<MpvRuntimeInfo>,
    failure: Option<String>,
}

impl Default for RuntimeProbe {
    fn default() -> Self { Self::new(ProbeOptions::default()) }
}

impl RuntimeProbe {
    pub fn new(options: ProbeOptions) -> Self {
        let options = ProbeOptions {
            stage_deadline: options.stage_deadline.max(Duration::from_millis(1)),
            max_output_bytes: options.max_output_bytes.max(1024),
        };
        Self(Arc::new(Shared { options, state: Mutex::default(), finished: Signal::new() }))
    }

    /// Sent from the probe's thread.
    pub fn finished(&self) -> &Signal<MpvRuntimeInfo> { &self.0.finished }

    /// Starts probing unless the same query runs or already succeeded. A failed one may be tried
    /// again. `extra` goes in front of the probe's own arguments.
    pub fn probe(&self, executable: &str, extra: &[String]) {
        let executable = executable.trim();
        if executable.is_empty() { return; }
        let cancel = Cancel::default();
        let generation = {
            let mut state = self.lock();
            let same = state.executable == executable && state.extra == extra;
            if same && (state.running.is_some() || (state.result.is_some() && state.failure.is_none())) { return; }
            if let Some(old) = &state.running { old.cancel(); }
            *state = State {
                executable: executable.to_owned(), extra: extra.to_vec(), generation: state.generation + 1,
                running: Some(cancel.clone()), result: None, failure: None,
            };
            state.generation
        };
        let (shared, executable, extra) = (self.0.clone(), executable.to_owned(), extra.to_vec());
        let work = move || {
            let Some((info, failure)) = query(&executable, &extra, &shared.options, &cancel) else { return };
            {
                let mut state = shared.state.lock().unwrap();
                if state.generation != generation { return; }
                if let Some(reason) = &failure { log::warn!("mpv runtime probe failed for {executable}: {reason}"); }
                (state.running, state.result, state.failure) = (None, Some(info.clone()), failure);
            }
            shared.finished.emit(info);
        };
        if std::thread::Builder::new().name("bloom-mpv-probe".into()).spawn(work).is_err() { self.lock().running = None; }
    }

    fn lock(&self) -> MutexGuard<'_, State> { self.0.state.lock().unwrap() }

    pub fn is_running(&self) -> bool { self.lock().running.is_some() }

    /// The answer, once there is one. A failed probe leaves the filter support unknown.
    pub fn result(&self) -> Option<MpvRuntimeInfo> { self.lock().result.clone() }

    pub fn failure(&self) -> Option<String> { self.lock().failure.clone() }

    /// The executable as it was asked for.
    pub fn executable(&self) -> Option<PathBuf> {
        let state = self.lock();
        (!state.executable.is_empty()).then(|| PathBuf::from(&state.executable))
    }
}

impl Drop for RuntimeProbe {
    fn drop(&mut self) { if let Some(cancel) = &self.lock().running { cancel.cancel(); } }
}

/// `None` when cancelled.
fn query(executable: &str, extra: &[String], options: &ProbeOptions, cancel: &Cancel) -> Option<(MpvRuntimeInfo, Option<String>)> {
    let resolved = find_executable(executable);
    let info = |output: &[u8], format_filter| MpvRuntimeInfo {
        backend: EXTERNAL.to_owned(),
        executable: Some(resolved.clone().unwrap_or_else(|| executable.into())),
        format_filter,
        ..parse_version_output(&String::from_utf8_lossy(output))
    };
    let failed = |reason: String| Some((info(b"", FormatFilterSupport::Unknown), Some(reason)));
    let Some(program) = &resolved else { return failed("executable not found on PATH".into()) };
    let limits = RunLimits { deadline: options.stage_deadline, output: options.max_output_bytes, placement: Placement::Isolated };
    for (stage, (args, support)) in STAGES.into_iter().enumerate() {
        let mut command = Command::new(program);
        command.args(extra).args(args);
        match run(command, limits, cancel) {
            Ok(done) if done.status.success() => return Some((info(&done.output, support), None)),
            Ok(_) => {}
            Err(RunError::TimedOut) => log::warn!("mpv runtime probe stage {stage} exceeded {:?}", options.stage_deadline),
            Err(RunError::Cancelled) => return None,
            Err(RunError::Spawn(error)) => return failed(format!("failed to start: {error}")),
        }
    }
    failed("mpv --version did not succeed".into())
}
