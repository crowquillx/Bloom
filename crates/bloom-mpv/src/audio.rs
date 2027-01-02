//! The audio output: which endpoint Bloom uses, what it can take, and when either changes. The
//! decisions themselves are in `bloom_policy::audio`.

mod endpoint;
#[cfg(windows)]
mod wasapi;
mod watch;

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use bloom_models::{AudioDeviceResolution, AudioOutputCapabilities, AudioOutputPlan, AudioPreferences, AudioSourceMetadata, MediaSource};
use bloom_policy::audio::{self as policy, AudioDevice, AudioDeviceOption, AudioDevices};
use bloom_rt::{Signal, TimerHandle, Timers};

pub use endpoint::probe_endpoint;

const AUTO: &str = "auto";
const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
/// A gap this long between refreshes means the machine slept.
const SLEEP_GAP: Duration = Duration::from_secs(12);
/// One change of the system's outputs comes as a burst of events.
const SYSTEM_SETTLE: Duration = Duration::from_millis(250);
/// A driver that hangs must not collect ever more waiting threads.
const MAX_WAITERS: usize = 32;

/// The user's audio settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioSettings {
    /// mpv's device name; empty or `auto` for the system's default.
    pub device: String,
    /// The device's label when it was chosen, which finds it again under a new name.
    pub device_description: String,
    pub preferences: AudioPreferences,
}

pub type EndpointProbe = Arc<dyn Fn(&str) -> AudioOutputCapabilities + Send + Sync>;

#[derive(Clone)]
pub struct AudioOptions {
    /// Asks the driver what an endpoint takes. May hang; it runs on a thread nobody joins.
    pub probe: EndpointProbe,
    /// When to go on without the probe's answer.
    pub deadline: Duration,
    pub timers: Timers,
    /// Listen for outputs that appear, disappear or become the default.
    pub watch_system: bool,
}

impl Default for AudioOptions {
    fn default() -> Self {
        Self { probe: Arc::new(probe_endpoint), deadline: Duration::from_millis(1500), timers: Timers::new(), watch_system: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioOutputEvent {
    /// A plan made now may differ from an earlier one.
    CapabilitiesChanged,
    /// The device list, the resolved device or the driver changed.
    DevicesChanged,
    /// The operating system's outputs changed; mpv's list may be outdated.
    SystemOutputsChanged,
}

/// Knows the current output. Only [`AudioOutputService::prepare`] blocks; events come from the
/// thread that caused them.
pub struct AudioOutputService { shared: Arc<Shared>, _watch: Option<watch::SystemWatch> }

struct Shared {
    options: AudioOptions,
    clock: Box<dyn Fn() -> SystemTime + Send + Sync>,
    events: Signal<AudioOutputEvent>,
    state: Mutex<State>,
    finished: Condvar,
}

struct State {
    settings: AudioSettings,
    /// `None` until mpv reported a list.
    devices: Option<Vec<AudioDevice>>,
    /// What mpv reports through `current-ao`.
    running_driver: String,
    failed: Vec<String>,
    /// Playback has the endpoint to itself.
    held: bool,
    capabilities: AudioOutputCapabilities,
    probe: Probe,
    /// When whoever waits hears that nothing is known. Outlives a probe that could not be started.
    deadline: Option<Deadline>,
    /// How many results came in, including timeouts.
    results: u64,
    waiters: usize,
    next_id: u64,
    last_tick: SystemTime,
    tick: Option<TimerHandle>,
    settle: Option<TimerHandle>,
}

/// At most one probe runs, because a driver may hang.
enum Probe { Idle, Running { device: String, answer: Answer } }

/// What the running probe's answer is good for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Wanted,
    /// Nobody waited any longer. It is dropped.
    Late,
    /// It is about other circumstances, or was asked for again after it was late. It is dropped,
    /// and the next probe starts.
    Repeat,
}

struct Deadline { id: u64, _handle: TimerHandle }

type Events = Vec<AudioOutputEvent>;

impl State {
    fn list(&self) -> &[AudioDevice] { self.devices.as_deref().unwrap_or_default() }

    fn resolution(&self) -> AudioDeviceResolution {
        let known = AudioDevices { list: self.list(), is_known: self.devices.is_some(), running_driver: &self.running_driver, failed: &self.failed };
        policy::resolve_device(&self.settings.device, &self.settings.device_description, known)
    }

    fn driver(&self) -> Option<&str> {
        // mpv tries WASAPI first on Windows.
        policy::active_driver(self.list(), &self.running_driver).or(cfg!(windows).then_some("wasapi"))
    }

    fn capabilities(&self) -> AudioOutputCapabilities {
        let device = self.resolution().device;
        let mut result = if self.capabilities.device == device { self.capabilities.clone() } else { unknown(device.clone()) };
        if device != AUTO && self.devices.as_ref().is_some_and(|list| !list.iter().any(|entry| entry.name == device)) {
            result.endpoint_available = false;
        }
        result.exclusive_mode_supported = policy::device_driver(&device).or(self.driver()).is_some_and(policy::supports_exclusive);
        result
    }

    /// Forgets what is known about the endpoint.
    fn invalidate(&mut self, events: &mut Events) {
        if let Probe::Running { answer, .. } = &mut self.probe { *answer = Answer::Repeat; }
        self.capabilities = unknown(self.resolution().device);
        events.push(AudioOutputEvent::CapabilitiesChanged);
    }

    fn finish(&mut self, mut result: AudioOutputCapabilities, events: &mut Events) {
        let known = &mut self.capabilities;
        // A driver may reject every format while Bloom itself holds the endpoint. That says
        // nothing about the endpoint, and believing it would reopen the audio over and over.
        if self.held && result.endpoint_available && result.endpoint_id == known.endpoint_id && result.evidence == known.evidence
            && result.passthrough_codecs.is_empty() && result.pcm_layouts.is_empty()
        {
            result.passthrough_codecs = std::mem::take(&mut known.passthrough_codecs);
            result.pcm_layouts = std::mem::take(&mut known.pcm_layouts);
            *known = result;
        } else if *known != result {
            *known = result;
            events.push(AudioOutputEvent::CapabilitiesChanged);
        }
        self.results += 1;
    }
}

fn unknown(device: String) -> AudioOutputCapabilities { AudioOutputCapabilities { device, ..Default::default() } }

impl AudioOutputService {
    /// Starts watching the output and probes it for the first time.
    pub fn new(settings: AudioSettings, options: AudioOptions) -> Self { Self::with_clock(settings, options, Box::new(SystemTime::now)) }

    fn with_clock(settings: AudioSettings, options: AudioOptions, clock: Box<dyn Fn() -> SystemTime + Send + Sync>) -> Self {
        let state = State {
            settings, devices: None, running_driver: String::new(), failed: Vec::new(), held: false, capabilities: Default::default(),
            probe: Probe::Idle, deadline: None, results: 0, waiters: 0, next_id: 0,
            last_tick: clock(), tick: None, settle: None,
        };
        let watch_system = options.watch_system;
        let shared = Arc::new(Shared { options, clock, events: Signal::new(), state: Mutex::new(state), finished: Condvar::new() });
        shared.schedule_tick(&mut shared.lock());
        shared.refresh();
        let owner = Arc::downgrade(&shared);
        let watch = watch_system.then(|| watch::SystemWatch::start(move || if let Some(shared) = owner.upgrade() { shared.system_event(); }));
        Self { shared, _watch: watch }
    }

    pub fn events(&self) -> &Signal<AudioOutputEvent> { &self.shared.events }

    /// Waits for a fresh look at the current output, at most until the probe's deadline.
    pub fn prepare(&self) {
        let mut state = self.shared.lock();
        if state.waiters >= MAX_WAITERS { return; }
        state.waiters += 1;
        let before = state.results;
        self.shared.refresh_locked(&mut state);
        let mut state = self.shared.finished.wait_while(state, |state| state.results == before).unwrap();
        state.waiters -= 1;
    }

    /// Whether a look at the output has not been answered yet.
    pub fn is_probing(&self) -> bool { matches!(self.shared.lock().probe, Probe::Running { .. }) }

    /// Looks at the output again without waiting.
    pub fn refresh(&self) { self.shared.refresh(); }

    pub fn set_settings(&self, settings: AudioSettings) {
        self.shared.update(|state, events| {
            let old = std::mem::replace(&mut state.settings, settings);
            let device = (&old.device, &old.device_description) != (&state.settings.device, &state.settings.device_description);
            if device {
                // A new choice is a new attempt.
                state.failed.clear();
                self.shared.start_over(state, events);
            } else if old.preferences != state.settings.preferences {
                events.push(AudioOutputEvent::CapabilitiesChanged);
            }
        });
    }

    /// Takes mpv's current device list.
    pub fn set_devices(&self, devices: Vec<AudioDevice>) {
        self.shared.update(|state, events| {
            let view = |state: &State| {
                let now = state.capabilities();
                (now.device, now.endpoint_available, now.exclusive_mode_supported)
            };
            let before = view(state);
            let changed = state.devices.as_ref() != Some(&devices);
            state.devices = Some(devices);
            // Something was plugged in or out, so endpoints that failed to open may work now.
            if changed { state.failed.clear(); }
            if view(state) != before { events.push(AudioOutputEvent::CapabilitiesChanged); }
            if changed { events.push(AudioOutputEvent::DevicesChanged); }
            self.shared.refresh_locked(state);
        });
    }

    /// Takes mpv's `current-ao`.
    pub fn set_running_driver(&self, driver: &str) {
        self.shared.update(|state, events| {
            if driver.is_empty() || driver == "null" || driver == state.running_driver { return; }
            state.running_driver = driver.to_owned();
            events.push(AudioOutputEvent::DevicesChanged);
        });
    }

    /// Avoids a device that did not open, until the device list or the user's choice changes.
    pub fn mark_device_failed(&self, device: &str) {
        self.shared.update(|state, events| {
            if device.is_empty() || device == AUTO || state.failed.iter().any(|failed| failed == device) { return; }
            state.failed.push(device.to_owned());
            self.shared.start_over(state, events);
        });
    }

    pub fn clear_device_failures(&self) {
        self.shared.update(|state, events| {
            if state.failed.is_empty() { return; }
            state.failed.clear();
            self.shared.start_over(state, events);
        });
    }

    /// Whether playback has the endpoint to itself: exclusive PCM or passthrough.
    pub fn set_endpoint_held(&self, held: bool) { self.shared.lock().held = held; }

    /// Call this when the system's outputs changed and [`AudioOptions::watch_system`] is off.
    pub fn system_outputs_changed(&self) { self.shared.system_outputs_changed(); }

    pub fn capabilities(&self) -> AudioOutputCapabilities { self.shared.lock().capabilities() }
    /// The saved device matched against mpv's list.
    pub fn device_resolution(&self) -> AudioDeviceResolution { self.shared.lock().resolution() }
    pub fn active_driver(&self) -> Option<String> { self.shared.lock().driver().map(str::to_owned) }
    pub fn devices(&self) -> Vec<AudioDevice> { self.shared.lock().list().to_vec() }

    /// The entries of the output selector.
    pub fn output_options(&self) -> Vec<AudioDeviceOption> {
        let state = self.shared.lock();
        policy::device_options(state.list(), state.driver(), &state.resolution(), &state.settings.device_description)
    }

    /// How to play a source here. Without `allow_exclusive` it plans shared output, for use after
    /// exclusive access failed.
    pub fn plan(&self, source: &AudioSourceMetadata, allow_exclusive: bool) -> AudioOutputPlan {
        let state = self.shared.lock();
        let mut preferences = state.settings.preferences.clone();
        preferences.exclusive &= allow_exclusive;
        policy::plan(source, &state.capabilities(), &preferences)
    }

    /// The same for an audio stream of a file, its default one without a `track`.
    pub fn plan_for(&self, source: &MediaSource, track: Option<i32>) -> AudioOutputPlan { self.plan(&policy::selected_source(source, track), true) }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap() }

    /// Changes the state, then sends what happened without holding the lock.
    fn update(&self, change: impl FnOnce(&mut State, &mut Events)) {
        let mut events = Events::new();
        change(&mut self.lock(), &mut events);
        for event in events { self.events.emit(event); }
    }

    fn refresh(self: &Arc<Self>) { self.refresh_locked(&mut self.lock()); }

    fn start_over(self: &Arc<Self>, state: &mut State, events: &mut Events) {
        state.invalidate(events);
        self.refresh_locked(state);
        events.push(AudioOutputEvent::DevicesChanged);
    }

    fn refresh_locked(self: &Arc<Self>, state: &mut State) {
        let device = state.resolution().device;
        if let Probe::Running { device: probed, answer } = &mut state.probe {
            if *probed != device || *answer == Answer::Late { *answer = Answer::Repeat; }
            if state.deadline.is_none() { self.start_deadline(state); }
            return;
        }
        state.probe = Probe::Running { device: device.clone(), answer: Answer::Wanted };
        self.start_deadline(state);
        let shared = self.clone();
        let started = std::thread::Builder::new().name("bloom-audio-probe".into()).spawn(move || {
            // Only the answer goes back, so a probe that hangs keeps nothing but itself alive.
            let (probe, owner) = (shared.options.probe.clone(), Arc::downgrade(&shared));
            drop(shared);
            let result = probe(&device);
            if let Some(shared) = owner.upgrade() { shared.probed(result); }
        });
        if let Err(error) = started { log::warn!("cannot probe the audio output: {error}"); state.probe = Probe::Idle; }
    }

    fn probed(self: &Arc<Self>, result: AudioOutputCapabilities) {
        self.update(|state, events| {
            let Probe::Running { answer, .. } = std::mem::replace(&mut state.probe, Probe::Idle) else { return };
            match answer {
                Answer::Wanted => { state.deadline = None; state.finish(result, events); }
                Answer::Late => {}
                Answer::Repeat => self.refresh_locked(state),
            }
        });
        self.finished.notify_all();
    }

    fn start_deadline(self: &Arc<Self>, state: &mut State) {
        state.next_id += 1;
        let (id, owner) = (state.next_id, Arc::downgrade(self));
        let handle = self.options.timers.after(self.options.deadline, move || {
            let Some(shared) = owner.upgrade() else { return };
            shared.update(|state, events| {
                if state.deadline.take_if(|deadline| deadline.id == id).is_none() { return; }
                if let Probe::Running { answer: answer @ Answer::Wanted, .. } = &mut state.probe { *answer = Answer::Late; }
                state.finish(unknown(state.resolution().device), events);
            });
            shared.finished.notify_all();
        });
        state.deadline = Some(Deadline { id, _handle: handle });
    }

    fn schedule_tick(self: &Arc<Self>, state: &mut State) {
        let owner = Arc::downgrade(self);
        state.tick = Some(self.options.timers.after(REFRESH_INTERVAL, move || {
            let Some(shared) = owner.upgrade() else { return };
            shared.update(|state, events| {
                // Wall time, because the timers' clock stops while the machine sleeps.
                let now = (shared.clock)();
                let gap = now.duration_since(std::mem::replace(&mut state.last_tick, now)).unwrap_or_default();
                if gap > SLEEP_GAP { state.invalidate(events); }
                shared.refresh_locked(state);
                shared.schedule_tick(state);
            });
        }));
    }

    fn system_event(self: &Arc<Self>) {
        let owner = Arc::downgrade(self);
        let timer = self.options.timers.after(SYSTEM_SETTLE, move || if let Some(shared) = owner.upgrade() { shared.system_outputs_changed(); });
        self.lock().settle = Some(timer);
    }

    fn system_outputs_changed(self: &Arc<Self>) {
        self.update(|state, events| {
            state.invalidate(events);
            self.refresh_locked(state);
            events.push(AudioOutputEvent::SystemOutputsChanged);
        });
    }
}

#[cfg(test)]
#[path = "audio/tests.rs"]
mod tests;
