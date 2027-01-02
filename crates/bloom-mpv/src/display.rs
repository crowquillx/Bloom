//! Switches the display to a film's refresh rate and dynamic range and puts it back afterwards.
//!
//! Calls block until the display settled, failed or missed its deadline, so run them on an
//! `Executor`. A new call replaces the running one, which returns [`DisplayError::Superseded`].
//! A command from the settings goes first. Without one, Linux asks its [`Desktop`] and Windows its
//! display API.

mod command;
mod desktop;
#[cfg(target_os = "linux")]
mod drm;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod native;
mod rates;
#[cfg(any(windows, test))]
mod several;
mod worker;

use std::fmt;
#[cfg(windows)]
use std::sync::PoisonError;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::child::{Cancel, Placement, RunError, RunLimits, run_split};

pub use desktop::{Desktop, Hdr, Mode, Screen};
#[cfg(target_os = "linux")]
pub use linux::SystemDesktop;

/// Assumed when neither the system nor the UI knows better.
const FALLBACK_RATE: f64 = 60.0;
/// How long a program that quits waits for its desktop to take the old settings back.
const FAREWELL: Duration = Duration::from_millis(1500);

/// The user's display settings for the platform Bloom runs on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplaySettings {
    /// `{STATE}` becomes `on` or `off`. Without one the system's own way is used.
    pub hdr_command: String,
    /// `{RATE}` becomes a rate such as `23.976`, `{RATE_INT}` the rounded one. Not used on Windows,
    /// and empty for the desktop's own way.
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
    /// Switches what the settings have no command for. Never on Windows, and absent by default, so
    /// that a test cannot touch a real screen.
    pub desktop: Option<Arc<dyn Desktop>>,
}

impl Default for DisplayOptions {
    fn default() -> Self { Self { deadline: Duration::from_secs(5), max_output_bytes: 64 * 1024, current_refresh_rate: None, desktop: None } }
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
    /// The screen to restore is off or unplugged. It is still to be restored once it is back.
    ScreenAway,
    Failed(String),
}

impl fmt::Display for DisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Superseded => f.write_str("replaced by a newer display operation"),
            Self::TimedOut => f.write_str("the display did not switch in time"),
            Self::ScreenAway => f.write_str("the screen to restore is off or unplugged"),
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

pub struct DisplayManager {
    options: DisplayOptions,
    baseline: f64,
    state: Mutex<State>,
    /// Bloom's own HDR switches, by display.
    #[cfg(windows)]
    switched: native::Switched,
}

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
    /// The desktop's screen that everything here is about, with the mode to return to.
    screen: Option<String>,
    original_mode: Option<Mode>,
    /// There is more than one screen, so mpv has to be told which.
    several_screens: bool,
    /// See [`DisplayManager::player_must_send_hdr`].
    hdr_unasked: bool,
    closed: bool,
    /// Counts [`DisplayManager::cancel_pending`], so that a [`DisplayClaim`] from before one is void.
    cancels: u64,
}

#[derive(Clone, Copy)]
struct HdrSwitch { requested: bool, before: bool }

impl State {
    fn track_hdr(&mut self, switch: HdrSwitch) {
        let original = self.original_hdr.unwrap_or(switch.before);
        self.original_hdr = (switch.requested != original).then_some(original);
    }

    /// The same for a switch that may or may not have happened. What may still have to go back stays.
    fn track_unclear_hdr(&mut self, switch: HdrSwitch) {
        if self.original_hdr.is_none() { self.track_hdr(switch); }
    }

    fn is_void(&self, claim: Option<u64>) -> bool { self.closed || claim.is_some_and(|claim| claim != self.cancels) }

    fn keep_mode(&mut self, screen: &Screen) {
        let Some(mode) = &screen.mode else { return };
        self.original_mode.get_or_insert_with(|| mode.clone());
        self.original_rate.get_or_insert(mode.hz());
    }

    fn cancel(&mut self) {
        if let Some(switch) = self.pending_hdr.take() { self.track_unclear_hdr(switch); }
        if self.diagnostics.active.take().is_some() { self.diagnostics.cancelled += 1; }
        self.diagnostics.generation += 1;
        if let Some(running) = self.running.take() { running.cancel(); }
    }

    fn needs_refresh_restore(&self) -> bool { self.rate_changed || self.original_rate.is_some() }
    fn needs_restore(&self) -> bool { self.original_hdr.is_some() || self.needs_refresh_restore() }

    /// The screen to restore is gone while another is used, and what it showed went with it.
    fn forget_screen(&mut self) {
        (self.screen, self.original_mode, self.original_hdr, self.original_rate, self.rate_changed) = (None, None, None, None, false);
    }
}

/// How a desktop took a request.
enum Answer {
    Switched(Screen),
    /// It shows the screen as it was.
    Refused(String),
    /// It cannot be asked any more, so the screen may have changed.
    Unclear(String),
}

impl Answer {
    fn into_result(self) -> Result<Screen, DisplayError> {
        match self {
            Self::Switched(screen) => Ok(screen),
            Self::Refused(reason) | Self::Unclear(reason) => Err(DisplayError::Failed(reason)),
        }
    }
}

/// One operation's hold on the display.
struct Turn { operation: DisplayOperation, generation: u64, started: Instant, cancel: Cancel }

impl DisplayManager {
    pub fn new(settings: DisplaySettings, options: DisplayOptions) -> Self {
        let options = DisplayOptions {
            deadline: options.deadline.max(Duration::from_millis(1)),
            max_output_bytes: options.max_output_bytes.max(1024),
            ..options
        };
        let baseline = current_rate(&options);
        Self {
            options, baseline, state: Mutex::new(State { settings, ..State::default() }),
            #[cfg(windows)]
            switched: native::Switched::default(),
        }
    }

    /// Takes effect with the next operation.
    pub fn set_settings(&self, settings: DisplaySettings) { self.lock().settings = settings; }

    pub fn current_refresh_rate(&self) -> f64 { current_rate(&self.options) }

    /// Remembers the rate to return to. Call it before switching HDR, which may change the mode.
    /// Only the first call before a restore counts.
    pub fn capture_original_refresh_rate(&self) { self.capture_rate(None); }

    fn capture_rate(&self, claim: Option<u64>) {
        let desktop = {
            let state = self.lock();
            if state.original_rate.is_some() || state.is_void(claim) { return; }
            self.desktop_without(&state.settings.refresh_rate_command)
        };
        if let Some(desktop) = desktop {
            match self.look(&Cancel::default(), desktop, false) {
                Ok(screen) => { let mut state = self.lock(); if !state.is_void(claim) { state.keep_mode(&screen); } }
                Err(error) => log::warn!("cannot tell the display's original mode: {error}"),
            }
            return;
        }
        let current = self.current_refresh_rate();
        // HDR that is already on may have forced a mode of its own.
        #[cfg(windows)]
        let current = if self.baseline > 0.0 && native::is_hdr_enabled() { self.baseline } else { current };
        if current <= 0.0 { log::warn!("cannot tell the display's original refresh rate"); return; }
        log::info!("original refresh rate is {current} Hz");
        let mut state = self.lock();
        if !state.is_void(claim) { state.original_rate.get_or_insert(current); }
    }

    pub fn set_hdr(&self, enabled: bool) -> Result<(), DisplayError> { self.switch_hdr(None, enabled) }

    fn switch_hdr(&self, claim: Option<u64>, enabled: bool) -> Result<(), DisplayError> {
        let operation = if enabled { DisplayOperation::EnableHdr } else { DisplayOperation::RestoreHdr };
        let turn = self.begin(operation, claim)?;
        let desktop = {
            let mut state = self.lock();
            state.hdr_unasked = false;
            self.desktop_without(&state.settings.hdr_command)
        };
        if let Some(desktop) = desktop { return self.set_desktop_hdr(&turn, desktop, enabled); }
        // Without a command only the displays that Bloom switches go back, so one that had HDR
        // before does not count.
        #[cfg(windows)]
        let system_state = (!self.lock().settings.hdr_command.trim().is_empty()).then(native::is_hdr_enabled);
        #[cfg(not(windows))]
        let system_state = None;

        let (switch, command) = {
            let mut state = self.lock();
            if state.diagnostics.generation != turn.generation { return Err(DisplayError::Superseded); }
            // A command cannot be asked, so assume SDR until Bloom switched itself.
            let before = system_state.or(state.original_hdr).unwrap_or(false);
            let switch = HdrSwitch { requested: enabled, before };
            let command = command::hdr_command(&state.settings.hdr_command, enabled);
            if cfg!(windows) || !command.is_empty() { state.pending_hdr = Some(switch); }
            (switch, command)
        };
        // Windows may have switched one display and failed at the next. A command that says it failed
        // is believed.
        let result = if cfg!(windows) && command.is_empty() { self.set_native_hdr(&turn, switch) }
            else {
                let result = self.run_command(&turn, &command);
                if matches!(result, Err(DisplayError::Failed(_))) { self.forget_pending_hdr(&turn); }
                result.map(|()| switch)
            };
        self.finish_hdr(&turn, result)
    }

    /// The running switch is known not to have happened.
    fn forget_pending_hdr(&self, turn: &Turn) {
        let mut state = self.lock();
        if state.diagnostics.generation == turn.generation { state.pending_hdr = None; }
    }

    fn finish_hdr(&self, turn: &Turn, result: Result<HdrSwitch, DisplayError>) -> Result<(), DisplayError> {
        self.finish(turn, result, |state, result| {
            match (result, state.pending_hdr.take()) {
                (Ok(switch), _) => state.track_hdr(*switch),
                // Asked, so it may have switched all the same.
                (Err(DisplayError::TimedOut | DisplayError::Failed(_)), Some(switch)) => state.track_unclear_hdr(switch),
                _ => {}
            }
        }).map(drop)
    }

    // --- Through the desktop ---

    fn desktop_without(&self, command: &str) -> Option<Arc<dyn Desktop>> { self.options.desktop.clone().filter(|_| command.trim().is_empty()) }

    /// The screen Bloom is on. While something is to be restored, the screen that is about. If that
    /// one is gone, a film goes on with another; to `restore` it, it has to come back.
    fn look(&self, cancel: &Cancel, desktop: Arc<dyn Desktop>, restore: bool) -> Result<Screen, DisplayError> {
        let screens = worker::run(cancel, self.options.deadline, move |_| desktop.screens().map_err(DisplayError::Failed))?;
        let mut state = self.lock();
        state.several_screens = screens.len() > 1;
        let known = state.screen.clone().filter(|_| state.needs_restore());
        let screen = match known {
            Some(name) => match screens.iter().find(|screen| screen.name == name) {
                None if restore => return Err(DisplayError::ScreenAway),
                None => {
                    log::info!("{name} is gone, and what was to be restored with it");
                    state.forget_screen();
                    desktop::own_screen(&screens)
                }
                found => found,
            },
            None => desktop::own_screen(&screens),
        };
        let screen = screen.ok_or_else(|| DisplayError::Failed("no screen is on".into()))?;
        state.screen = Some(screen.name.clone());
        Ok(screen.clone())
    }

    /// Runs `ask` and waits until the desktop reports a screen that is `done`. Desktops say yes
    /// first and find out later that the display or the driver will not.
    fn change(
        &self, turn: &Turn, desktop: Arc<dyn Desktop>, screen: String,
        ask: impl FnOnce(&dyn Desktop) -> Result<(), String> + Send + 'static, done: impl Fn(&Screen) -> bool + Send + 'static,
    ) -> Result<Answer, DisplayError> {
        // Short of the operation's own deadline, so that a refusal is not taken for a hang.
        let patience = self.options.deadline.mul_f64(0.6);
        worker::run(&turn.cancel, self.options.deadline, move |guard| {
            worker::check(guard)?;
            let refusal = ask(&*desktop).err();
            let until = Instant::now() + patience;
            loop {
                worker::check(guard)?;
                let seen = desktop.screens().map(|screens| screens.into_iter().find(|now| now.name == screen));
                if let Ok(Some(now)) = &seen && done(now) { return Ok(Answer::Switched(now.clone())); }
                // A desktop can be out of reach for a moment while it switches.
                if refusal.is_some() || Instant::now() >= until {
                    let reason = refusal.unwrap_or_else(|| format!("{screen} did not switch"));
                    return Ok(match seen {
                        Ok(Some(_)) => Answer::Refused(reason),
                        Ok(None) => Answer::Unclear(reason),
                        Err(error) => Answer::Unclear(format!("{reason}: {error}")),
                    });
                }
                std::thread::sleep(worker::SETTLE_POLL);
            }
        })
    }

    fn set_desktop_hdr(&self, turn: &Turn, desktop: Arc<dyn Desktop>, enabled: bool) -> Result<(), DisplayError> {
        let mut switch = HdrSwitch { requested: enabled, before: false };
        let result = self.look(&turn.cancel, desktop.clone(), !enabled).and_then(|screen| {
            let asked = desktop.clone();
            let announced = worker::run(&turn.cancel, self.options.deadline, move |_| Ok(asked.announces_hdr()))?;
            {
                let mut state = self.lock();
                if state.diagnostics.generation != turn.generation { return Err(DisplayError::Superseded); }
                switch.before = state.original_hdr.unwrap_or(matches!(screen.hdr, Hdr::On | Hdr::Automatic));
                match screen.hdr {
                    Hdr::Unsupported if enabled => return Err(DisplayError::Failed(format!("{} does not do HDR here", screen.name))),
                    Hdr::On if enabled => { state.hdr_unasked = !announced; return Ok(switch); }
                    Hdr::Automatic if enabled => { state.hdr_unasked = true; return Ok(switch); }
                    // Never switched, so what the screen shows is the user's own choice.
                    _ if !enabled && state.original_hdr.is_none() => return Ok(HdrSwitch { requested: enabled, before: enabled }),
                    _ => state.pending_hdr = Some(switch),
                }
            }
            log::info!("HDR {} for {}", if enabled { "on" } else { "off" }, screen.name);
            let name = screen.name.clone();
            let done = move |now: &Screen| matches!(now.hdr, Hdr::On | Hdr::Automatic) == enabled;
            let answer = self.change(turn, desktop, screen.name, move |desktop| desktop.set_hdr(&name, enabled), done)?;
            if matches!(answer, Answer::Refused(_)) { self.forget_pending_hdr(turn); }
            let now = answer.into_result()?;
            self.lock().hdr_unasked = enabled && (now.hdr == Hdr::Automatic || !announced);
            Ok(switch)
        });
        self.finish_hdr(turn, result)
    }

    fn switch_desktop_rate(&self, turn: &Turn, desktop: Arc<dyn Desktop>, hz: f64) -> Result<RefreshSwitch, DisplayError> {
        let screen = self.look(&turn.cancel, desktop.clone(), false)?;
        let current = screen.mode.clone().ok_or_else(|| DisplayError::Failed(format!("{} does not say its refresh rate", screen.name)))?;
        let stays = |skipped_compatible_multiple| Ok(RefreshSwitch { changed: false, skipped_compatible_multiple, effective_rate: current.hz() });
        if rates::is_same_rate(current.hz(), hz, false) { return stays(false); }
        if self.lock().settings.skip_compatible_multiple && rates::is_compatible_multiple(current.hz(), hz) { return stays(true); }
        let mode = desktop::mode_for(&screen, hz).cloned().ok_or_else(|| DisplayError::Failed(format!("{} has no mode for {hz:.3} Hz", screen.name)))?;
        let is_multiple = rates::is_compatible_multiple(mode.hz(), hz);
        if mode == current { return stays(is_multiple); }
        {
            let mut state = self.lock();
            if state.diagnostics.generation != turn.generation { return Err(DisplayError::Superseded); }
            state.keep_mode(&screen);
        }
        log::info!("{} from {:.3} to {:.3} Hz for {hz:.3}", screen.name, current.hz(), mode.hz());
        self.set_desktop_mode(turn, desktop, screen.name, &mode)?;
        Ok(RefreshSwitch { changed: true, skipped_compatible_multiple: is_multiple, effective_rate: mode.hz() })
    }

    fn set_desktop_mode(&self, turn: &Turn, desktop: Arc<dyn Desktop>, screen: String, mode: &Mode) -> Result<(), DisplayError> {
        let (name, asked, wanted) = (screen.clone(), mode.clone(), mode.clone());
        self.change(turn, desktop, screen, move |desktop| desktop.set_mode(&name, &asked), move |now| now.mode.as_ref() == Some(&wanted))?.into_result().map(drop)
    }

    fn restore_desktop_mode(&self, turn: &Turn, desktop: Arc<dyn Desktop>) -> Result<(), DisplayError> {
        let screen = self.look(&turn.cancel, desktop.clone(), true)?;
        let Some(mode) = self.lock().original_mode.clone().filter(|mode| screen.mode.as_ref() != Some(mode)) else { return Ok(()) };
        self.set_desktop_mode(turn, desktop, screen.name, &mode)
    }

    /// The player has to send HDR although the screen looks like SDR to it: the desktop switches
    /// when it sees HDR, or does not tell mpv in time that the screen already did.
    pub fn player_must_send_hdr(&self) -> bool { self.lock().hdr_unasked }

    /// The screen that was switched, when the player could also open on another one.
    pub fn player_screen(&self) -> Option<String> { let state = self.lock(); state.screen.clone().filter(|_| state.several_screens && state.needs_restore()) }

    pub fn set_refresh_rate(&self, hz: f64) -> Result<RefreshSwitch, DisplayError> { self.change_rate(None, hz) }

    fn change_rate(&self, claim: Option<u64>, hz: f64) -> Result<RefreshSwitch, DisplayError> {
        let turn = self.begin(DisplayOperation::SetRefreshRate, claim)?;
        let result = self.switch_rate(&turn, hz);
        self.finish(&turn, result, |state, result| {
            if let Ok(RefreshSwitch { changed: true, .. }) = result { state.rate_changed = true; }
        })
    }

    fn switch_rate(&self, turn: &Turn, hz: f64) -> Result<RefreshSwitch, DisplayError> {
        if hz.is_nan() || hz <= 0.0 { return Err(DisplayError::Failed(format!("{hz} is no refresh rate"))); }
        let desktop = self.desktop_without(&self.lock().settings.refresh_rate_command);
        if let Some(desktop) = desktop { return self.switch_desktop_rate(turn, desktop, hz); }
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
    pub fn restore_refresh_rate(&self) -> Result<(), DisplayError> { self.bring_rate_back(None) }

    fn bring_rate_back(&self, claim: Option<u64>) -> Result<(), DisplayError> {
        let turn = self.begin(DisplayOperation::RestoreRefreshRate, claim)?;
        let (needed, target, command, desktop) = {
            let state = self.lock();
            let target = state.original_rate.unwrap_or(self.baseline);
            let command = &state.settings.refresh_rate_command;
            (state.needs_refresh_restore(), target, command::refresh_command(command, target), self.desktop_without(command))
        };
        let result = match desktop {
            _ if !needed => Ok(()),
            Some(desktop) => self.restore_desktop_mode(&turn, desktop),
            None => self.restore_rate(&turn, &command, target),
        };
        self.finish(&turn, result, |state, result| {
            if result.is_ok() { (state.rate_changed, state.original_rate, state.original_mode) = (false, None, None); }
        })
    }

    /// Abandons the running operation and voids every [`DisplayClaim`]. Its command is dead when this
    /// returns, and what [`needs_hdr_restore`](Self::needs_hdr_restore) says includes it.
    pub fn cancel_pending(&self) {
        let mut state = self.lock();
        state.cancels += 1;
        state.cancel();
    }

    /// For work of several steps on another thread, which a cancel has to stop between two steps, too.
    pub fn claim(self: &Arc<Self>) -> DisplayClaim { DisplayClaim { cancels: self.lock().cancels, manager: self.clone() } }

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
        if !state.needs_restore() { return; }
        log::warn!("restoring the display while shutting down: hdr={} refresh={}", state.original_hdr.is_some(), state.needs_refresh_restore());
        if self.options.desktop.is_some() { self.restore_in_a_hurry(&state); } else { self.restore_detached(&state); }
    }

    /// A desktop is asked from this process, so it has to stay for a moment.
    fn restore_in_a_hurry(&self, state: &State) {
        let Some(desktop) = self.options.desktop.clone() else { return };
        let rate = state.needs_refresh_restore().then(|| state.original_rate.unwrap_or(self.baseline));
        let (hdr, mode, screen, settings) = (state.original_hdr, state.original_mode.clone(), state.screen.clone().unwrap_or_default(), state.settings.clone());
        let limits = RunLimits { deadline: self.options.deadline, output: 0, placement: Placement::Isolated };
        let (done, finished) = std::sync::mpsc::channel::<()>();
        worker::queue(move || {
            let _done = done;
            let run = |command: String| { if let Some(command) = command::parse(&command) { let _ = run_split(command, limits, &Cancel::default()); } };
            let tell = |result: Result<(), String>| if let Err(error) = result { log::warn!("could not restore the display: {error}"); };
            if let Some(on) = hdr {
                if settings.hdr_command.trim().is_empty() { tell(desktop.set_hdr(&screen, on)); } else { run(command::hdr_command(&settings.hdr_command, on)); }
            }
            match (rate, mode) {
                (Some(rate), _) if !settings.refresh_rate_command.trim().is_empty() => run(command::refresh_command(&settings.refresh_rate_command, rate)),
                (Some(_), Some(mode)) => tell(desktop.set_mode(&screen, &mode)),
                _ => {}
            }
        });
        // Ends when the job drops its end, too.
        let _ = finished.recv_timeout(FAREWELL);
    }

    fn lock(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap() }

    fn begin(&self, operation: DisplayOperation, claim: Option<u64>) -> Result<Turn, DisplayError> {
        let mut state = self.lock();
        if state.is_void(claim) { return Err(DisplayError::Superseded); }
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

/// The display until the next [`DisplayManager::cancel_pending`]. After it nothing here touches the
/// display any more, and what can fail does so with [`DisplayError::Superseded`].
pub struct DisplayClaim { manager: Arc<DisplayManager>, cancels: u64 }

impl DisplayClaim {
    pub fn capture_original_refresh_rate(&self) { self.manager.capture_rate(Some(self.cancels)); }
    pub fn set_hdr(&self, enabled: bool) -> Result<(), DisplayError> { self.manager.switch_hdr(Some(self.cancels), enabled) }
    pub fn set_refresh_rate(&self, hz: f64) -> Result<RefreshSwitch, DisplayError> { self.manager.change_rate(Some(self.cancels), hz) }
    pub fn restore_refresh_rate(&self) -> Result<(), DisplayError> { self.manager.bring_rate_back(Some(self.cancels)) }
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
        let (enabled, deadline, switched) = (switch.requested, self.options.deadline, self.switched.clone());
        worker::run(&turn.cancel, deadline, move |guard| {
            native::set_hdr(enabled, &switched, deadline, guard)?;
            // With nothing switched there is nothing to go back to.
            let is_ours = !switched.lock().unwrap_or_else(PoisonError::into_inner).is_empty();
            Ok(HdrSwitch { requested: enabled, before: enabled && !is_ours })
        })
    }

    fn apply_rate(&self, turn: &Turn, _: &str, hz: f64) -> Result<(), DisplayError> {
        worker::run(&turn.cancel, self.options.deadline, move |guard| native::set_refresh_rate(hz, guard))
    }

    fn restore_rate(&self, turn: &Turn, _: &str, target: f64) -> Result<(), DisplayError> {
        worker::run(&turn.cancel, self.options.deadline, move |guard| native::restore_refresh_rate(target, guard))
    }

    fn restore_detached(&self, state: &State) {
        let (original_hdr, settings, limits) = (state.original_hdr, state.settings.clone(),
            RunLimits { deadline: self.options.deadline, output: 0, placement: Placement::Isolated });
        let rate = state.needs_refresh_restore().then(|| state.original_rate.unwrap_or(self.baseline));
        let switched = self.switched.clone();
        let (done, finished) = std::sync::mpsc::channel::<()>();
        worker::queue(move || {
            let _done = done;
            if let Some(original) = original_hdr {
                let command = command::hdr_command(&settings.hdr_command, original);
                match command::parse(&command) {
                    Some(command) => { let _ = run_split(command, limits, &Cancel::default()); }
                    None => { let _ = native::set_hdr(original, &switched, limits.deadline, &|| true); }
                }
            }
            if let Some(rate) = rate { let _ = native::restore_refresh_rate(rate, &|| true); }
        });
        // The worker ends with Bloom, and Windows takes nothing back by itself.
        let _ = finished.recv_timeout(FAREWELL);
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
