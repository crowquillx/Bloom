//! Switches the display to a film's refresh rate and dynamic range and puts it back afterwards.
//!
//! Calls block until the display settled, failed or missed its deadline, so run them on an
//! `Executor`. A new call replaces the running one, which returns [`DisplayError::Superseded`].
//! Linux uses the commands from the settings, Windows its display API, or a command for HDR.

mod command;
#[cfg(windows)]
mod native;
mod rates;
#[cfg(target_os = "linux")]
mod drm;

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::child::{Cancel, Placement, RunError, RunLimits, run_split};

/// Assumed when neither the system nor the UI knows better.
const FALLBACK_RATE: f64 = 60.0;

/// The user's display settings for the platform Bloom runs on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplaySettings {
    /// `{STATE}` becomes `on` or `off`. Without one Windows uses its own API and Linux cannot switch.
    pub hdr_command: String,
    /// `{RATE}` becomes a rate such as `23.976`, `{RATE_INT}` the rounded one. Not used on Windows.
    pub refresh_rate_command: String,
    /// Stay at 120 Hz for 24 fps, for example, where every frame shows equally long anyway.
    pub skip_compatible_multiple: bool,
}

#[derive(Clone)]
pub struct DisplayOptions {
    pub deadline: Duration,
    /// What to keep of a command's stdout, and of its stderr.
    pub max_output_bytes: usize,
    /// The primary screen's refresh rate as the UI toolkit knows it. Windows is asked directly.
    pub current_refresh_rate: Option<Arc<dyn Fn() -> Option<f64> + Send + Sync>>,
}

impl Default for DisplayOptions {
    fn default() -> Self { Self { deadline: Duration::from_secs(5), max_output_bytes: 64 * 1024, current_refresh_rate: None } }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayOperation { EnableHdr, RestoreHdr, SetRefreshRate, RestoreRefreshRate }

impl fmt::Display for DisplayOperation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EnableHdr => "enable-hdr",
            Self::RestoreHdr => "restore-hdr",
            Self::SetRefreshRate => "set-refresh-rate",
            Self::RestoreRefreshRate => "restore-refresh-rate",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayError {
    /// A newer operation, a cancel or the shutdown took over. Ignore the outcome.
    Superseded,
    TimedOut,
    /// The settings hold no command for this.
    NotConfigured,
    Failed(String),
}

impl fmt::Display for DisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Superseded => f.write_str("replaced by a newer display operation"),
            Self::TimedOut => f.write_str("the display did not switch in time"),
            Self::NotConfigured => f.write_str("no display command is configured"),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for DisplayError {}

/// How a successful refresh rate request ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RefreshSwitch {
    /// The mode really changed.
    pub changed: bool,
    pub skipped_compatible_multiple: bool,
    /// The rate now shown. Windows names 23.976 Hz modes 23; that comes back as 23.976.
    pub effective_rate: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayDiagnostics {
    pub active: Option<DisplayOperation>,
    pub generation: u64,
    pub started: u64,
    pub succeeded: u64,
    pub timed_out: u64,
    pub cancelled: u64,
    pub last_latency: Option<Duration>,
    pub captured_stdout_bytes: usize,
    pub captured_stderr_bytes: usize,
}

pub struct DisplayManager { options: DisplayOptions, baseline: f64, state: Mutex<State> }

#[derive(Default)]
struct State {
    settings: DisplaySettings,
    diagnostics: DisplayDiagnostics,
    running: Option<Cancel>,
    /// An HDR switch under way. If it gets replaced the display may still have changed.
    pending_hdr: Option<HdrSwitch>,
    /// The state to return to, while the display differs from it.
    original_hdr: Option<bool>,
    original_rate: Option<f64>,
    rate_changed: bool,
    closed: bool,
}

#[derive(Clone, Copy)]
struct HdrSwitch { requested: bool, before: bool }

impl State {
    fn track_hdr(&mut self, switch: HdrSwitch) {
        let original = self.original_hdr.unwrap_or(switch.before);
        self.original_hdr = (switch.requested != original).then_some(original);
    }

    fn cancel(&mut self) {
        if let Some(switch) = self.pending_hdr.take() { self.track_hdr(switch); }
        if self.diagnostics.active.take().is_some() { self.diagnostics.cancelled += 1; }
        self.diagnostics.generation += 1;
        if let Some(running) = self.running.take() { running.cancel(); }
    }

    fn needs_refresh_restore(&self) -> bool { self.rate_changed || self.original_rate.is_some() }
}

/// One operation's claim on the display.
struct Turn { operation: DisplayOperation, generation: u64, started: Instant, cancel: Cancel }

impl DisplayManager {
    pub fn new(settings: DisplaySettings, options: DisplayOptions) -> Self {
        let options = DisplayOptions {
            deadline: options.deadline.max(Duration::from_millis(1)),
            max_output_bytes: options.max_output_bytes.max(1024),
            ..options
        };
        let baseline = current_rate(&options);
        Self { options, baseline, state: Mutex::new(State { settings, ..State::default() }) }
    }

    /// Takes effect with the next operation.
    pub fn set_settings(&self, settings: DisplaySettings) { self.lock().settings = settings; }

    pub fn current_refresh_rate(&self) -> f64 { current_rate(&self.options) }

    /// Remembers the rate to return to. Call it before switching HDR, which may change the mode.
    /// Only the first call before a restore counts.
    pub fn capture_original_refresh_rate(&self) {
        if self.lock().original_rate.is_some() { return; }
        let current = self.current_refresh_rate();
        // HDR that is already on may have forced a mode of its own.
        #[cfg(windows)]
        let current = if self.baseline > 0.0 && native::is_hdr_enabled() { self.baseline } else { current };
        if current <= 0.0 { log::warn!("cannot tell the display's original refresh rate"); return; }
        log::info!("original refresh rate is {current} Hz");
        self.lock().original_rate.get_or_insert(current);
    }

    pub fn set_hdr(&self, enabled: bool) -> Result<(), DisplayError> {
        let operation = if enabled { DisplayOperation::EnableHdr } else { DisplayOperation::RestoreHdr };
        let turn = self.begin(operation)?;
        #[cfg(windows)]
        let system_state = Some(native::is_hdr_enabled());
        #[cfg(not(windows))]
        let system_state = None;

        let (switch, command) = {
            let mut state = self.lock();
            if state.diagnostics.generation != turn.generation { return Err(DisplayError::Superseded); }
            // Linux has no way to ask, so assume SDR until Bloom switched itself.
            let before = system_state.or(state.original_hdr).unwrap_or(false);
            let switch = HdrSwitch { requested: enabled, before };
            let command = command::hdr_command(&state.settings.hdr_command, enabled);
            if cfg!(windows) || !command.is_empty() { state.pending_hdr = Some(switch); }
            (switch, command)
        };
        let result = if cfg!(windows) && command.is_empty() { self.set_native_hdr(&turn, switch) }
            else { self.run_command(&turn, &command).map(|()| switch) };
        self.finish(&turn, result, |state, result| {
            state.pending_hdr = None;
            match result {
                Ok(switch) => state.track_hdr(*switch),
                // It may still have switched just before it was killed.
                Err(DisplayError::TimedOut) => state.track_hdr(switch),
                Err(_) => {}
            }
        }).map(drop)
    }

    pub fn set_refresh_rate(&self, hz: f64) -> Result<RefreshSwitch, DisplayError> {
        let turn = self.begin(DisplayOperation::SetRefreshRate)?;
        let result = self.switch_rate(&turn, hz);
        self.finish(&turn, result, |state, result| {
            if let Ok(RefreshSwitch { changed: true, .. }) = result { state.rate_changed = true; }
        })
    }

    fn switch_rate(&self, turn: &Turn, hz: f64) -> Result<RefreshSwitch, DisplayError> {
        if hz.is_nan() || hz <= 0.0 { return Err(DisplayError::Failed(format!("{hz} is no refresh rate"))); }
        let current = self.current_refresh_rate();
        let same = |current| rates::is_same_rate(current, hz, cfg!(windows));
        let unchanged = |skipped_compatible_multiple, effective_rate| RefreshSwitch { changed: false, skipped_compatible_multiple, effective_rate };
        if same(current) { return Ok(unchanged(false, hz)); }
        let command = {
            let mut state = self.lock();
            if state.diagnostics.generation != turn.generation { return Err(DisplayError::Superseded); }
            if state.settings.skip_compatible_multiple && rates::is_compatible_multiple(current, hz) { return Ok(unchanged(true, current)); }
            if !state.rate_changed && current > 0.0 { state.original_rate.get_or_insert(current); }
            command::refresh_command(&state.settings.refresh_rate_command, hz)
        };
        self.apply_rate(turn, &command, hz)?;
        let current = self.current_refresh_rate();
        Ok(RefreshSwitch { changed: true, skipped_compatible_multiple: false, effective_rate: if same(current) { hz } else { current } })
    }

    /// Returns to the captured rate. A failure keeps it, so the restore can be tried again.
    pub fn restore_refresh_rate(&self) -> Result<(), DisplayError> {
        let turn = self.begin(DisplayOperation::RestoreRefreshRate)?;
        let (needed, target, command) = {
            let state = self.lock();
            let target = state.original_rate.unwrap_or(self.baseline);
            (state.needs_refresh_restore(), target, command::refresh_command(&state.settings.refresh_rate_command, target))
        };
        let result = if needed { self.restore_rate(&turn, &command, target) } else { Ok(()) };
        self.finish(&turn, result, |state, result| {
            if result.is_ok() { (state.rate_changed, state.original_rate) = (false, None); }
        })
    }

    /// Abandons the running operation. Its command is dead when this returns.
    pub fn cancel_pending(&self) { self.lock().cancel(); }

    /// Bloom switched the refresh rate and has not switched it back.
    pub fn has_refresh_override(&self) -> bool { self.lock().rate_changed }
    /// Also true once a rate was captured, since an HDR switch alone can change the mode.
    pub fn needs_refresh_restore(&self) -> bool { self.lock().needs_refresh_restore() }
    pub fn needs_hdr_restore(&self) -> bool { self.lock().original_hdr.is_some() }
    pub fn diagnostics(&self) -> DisplayDiagnostics { self.lock().diagnostics }

    /// Hands what is left to restore, HDR first, to the system without waiting for it. Dropping
    /// the manager does the same. Later operations fail with [`DisplayError::Superseded`].
    pub fn shutdown(&self) {
        let mut state = self.lock();
        if std::mem::replace(&mut state.closed, true) { return; }
        state.cancel();
        if state.original_hdr.is_none() && !state.needs_refresh_restore() { return; }
        log::warn!("restoring the display while shutting down: hdr={} refresh={}", state.original_hdr.is_some(), state.needs_refresh_restore());
        self.restore_detached(&state);
    }

    fn lock(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap() }

    fn begin(&self, operation: DisplayOperation) -> Result<Turn, DisplayError> {
        let mut state = self.lock();
        if state.closed { return Err(DisplayError::Superseded); }
        state.cancel();
        let cancel = Cancel::default();
        state.running = Some(cancel.clone());
        state.diagnostics.active = Some(operation);
        state.diagnostics.started += 1;
        log::info!("display operation {operation} started");
        Ok(Turn { operation, generation: state.diagnostics.generation, started: Instant::now(), cancel })
    }

    fn finish<T>(
        &self, turn: &Turn, result: Result<T, DisplayError>, apply: impl FnOnce(&mut State, &Result<T, DisplayError>),
    ) -> Result<T, DisplayError> {
        let mut state = self.lock();
        if state.diagnostics.generation != turn.generation { return Err(DisplayError::Superseded); }
        let elapsed = turn.started.elapsed();
        (state.running, state.diagnostics.active, state.diagnostics.last_latency) = (None, None, Some(elapsed));
        match &result {
            Ok(_) => { state.diagnostics.succeeded += 1; log::info!("display operation {} done in {elapsed:?}", turn.operation); }
            Err(error) => {
                if *error == DisplayError::TimedOut { state.diagnostics.timed_out += 1; }
                log::warn!("display operation {} failed after {elapsed:?}: {error}", turn.operation);
            }
        }
        apply(&mut state, &result);
        result
    }

    fn run_command(&self, turn: &Turn, command: &str) -> Result<(), DisplayError> {
        let command = command::parse(command).ok_or(DisplayError::NotConfigured)?;
        let limits = RunLimits { deadline: self.options.deadline, output: self.options.max_output_bytes, placement: Placement::Isolated };
        match run_split(command, limits, &turn.cancel) {
            Ok(done) => {
                let mut state = self.lock();
                if state.diagnostics.generation == turn.generation {
                    state.diagnostics.captured_stdout_bytes = done.output.len();
                    state.diagnostics.captured_stderr_bytes = done.errors.len();
                }
                if done.status.success() { Ok(()) } else { Err(DisplayError::Failed(format!("the display command ended with {}", done.status))) }
            }
            Err(RunError::Spawn(error)) => Err(DisplayError::Failed(format!("the display command did not start: {error}"))),
            Err(RunError::TimedOut) => Err(DisplayError::TimedOut),
            Err(RunError::Cancelled) => Err(DisplayError::Superseded),
        }
    }
}

#[cfg(not(windows))]
impl DisplayManager {
    fn set_native_hdr(&self, _: &Turn, _: HdrSwitch) -> Result<HdrSwitch, DisplayError> { Err(DisplayError::NotConfigured) }
    fn apply_rate(&self, turn: &Turn, command: &str, _: f64) -> Result<(), DisplayError> { self.run_command(turn, command) }
    fn restore_rate(&self, turn: &Turn, command: &str, _: f64) -> Result<(), DisplayError> { self.run_command(turn, command) }

    fn restore_detached(&self, state: &State) {
        let mut commands = Vec::new();
        if let Some(original) = state.original_hdr { commands.push(command::hdr_command(&state.settings.hdr_command, original)); }
        if state.needs_refresh_restore() {
            commands.push(command::refresh_command(&state.settings.refresh_rate_command, state.original_rate.unwrap_or(self.baseline)));
        }
        if let Err(error) = command::start_detached(&commands) { log::warn!("could not restore the display: {error}"); }
    }
}

#[cfg(windows)]
impl DisplayManager {
    fn set_native_hdr(&self, turn: &Turn, switch: HdrSwitch) -> Result<HdrSwitch, DisplayError> {
        let (enabled, deadline) = (switch.requested, self.options.deadline);
        // Asked again on the worker, where an earlier switch can no longer be under way.
        native::run(&turn.cancel, deadline, move |guard| {
            let before = native::is_hdr_enabled();
            native::set_hdr(enabled, deadline, guard).map(|()| HdrSwitch { requested: enabled, before })
        })
    }

    fn apply_rate(&self, turn: &Turn, _: &str, hz: f64) -> Result<(), DisplayError> {
        native::run(&turn.cancel, self.options.deadline, move |guard| native::set_refresh_rate(hz, guard))
    }

    fn restore_rate(&self, turn: &Turn, _: &str, target: f64) -> Result<(), DisplayError> {
        native::run(&turn.cancel, self.options.deadline, move |guard| native::restore_refresh_rate(target, guard))
    }

    fn restore_detached(&self, state: &State) {
        let (original_hdr, settings, limits) = (state.original_hdr, state.settings.clone(),
            RunLimits { deadline: self.options.deadline, output: 0, placement: Placement::Isolated });
        let rate = state.needs_refresh_restore().then(|| state.original_rate.unwrap_or(self.baseline));
        native::queue(move || {
            if let Some(original) = original_hdr {
                let command = command::hdr_command(&settings.hdr_command, original);
                match command::parse(&command) {
                    Some(command) => { let _ = run_split(command, limits, &Cancel::default()); }
                    None => { let _ = native::set_hdr(original, limits.deadline, &|| true); }
                }
            }
            if let Some(rate) = rate { let _ = native::restore_refresh_rate(rate, &|| true); }
        });
    }
}

impl Drop for DisplayManager {
    fn drop(&mut self) { self.shutdown(); }
}

fn current_rate(options: &DisplayOptions) -> f64 {
    #[cfg(windows)]
    if let Some(rate) = native::refresh_rate() { return rate; }
    let known = options.current_refresh_rate.as_ref().and_then(|rate| rate());
    // Tests bring a rate of their own.
    #[cfg(all(target_os = "linux", not(test)))]
    let known = known.or_else(drm::refresh_rate);
    known.unwrap_or(FALLBACK_RATE)
}

#[cfg(all(test, unix))]
#[path = "display/tests.rs"]
mod tests;
