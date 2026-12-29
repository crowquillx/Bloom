use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use bloom_models::AudioOutputPath;

use super::*;

const PATIENCE: Duration = Duration::from_secs(10);
const DEADLINE: Duration = Duration::from_secs(1);
const EVIDENCE: &str = "wasapi-exclusive-format-query";

/// The test's side of one probe: it waits for the probe to start and lets it answer.
struct Reply { entered: Receiver<()>, release: Sender<()> }

impl Reply {
    fn entered(&self) { self.entered.recv_timeout(PATIENCE).expect("the probe did not start"); }
    fn release(&self) { self.release.send(()).unwrap(); }
}

struct Scripted { capabilities: AudioOutputCapabilities, entered: Sender<()>, release: Receiver<()> }

#[derive(Default)]
struct Driver { replies: Mutex<HashMap<String, VecDeque<Scripted>>>, calls: AtomicUsize, active: AtomicUsize, most: AtomicUsize }

impl Driver {
    /// Probes without a script answer at once that nothing is known.
    fn script(&self, capabilities: AudioOutputCapabilities) -> Reply {
        let ((entered, entered_rx), (release_tx, release)) = (channel(), channel());
        let device = capabilities.device.clone();
        self.replies.lock().unwrap().entry(device).or_default().push_back(Scripted { capabilities, entered, release });
        Reply { entered: entered_rx, release: release_tx }
    }

    fn probe(&self, device: &str) -> AudioOutputCapabilities {
        self.most.fetch_max(self.active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        self.calls.fetch_add(1, Ordering::SeqCst);
        let reply = self.replies.lock().unwrap().get_mut(device).and_then(VecDeque::pop_front);
        let result = reply.map_or_else(|| unknown(device.to_owned()), |reply| {
            let _ = reply.entered.send(());
            // Also ends when the test does.
            let _ = reply.release.recv();
            reply.capabilities
        });
        self.active.fetch_sub(1, Ordering::SeqCst);
        result
    }
}

struct Fixture { driver: Arc<Driver>, timers: Timers }

impl Fixture {
    fn new() -> Self { Self { driver: Arc::default(), timers: Timers::manual() } }

    fn options(&self) -> AudioOptions {
        let driver = self.driver.clone();
        AudioOptions { probe: Arc::new(move |device| driver.probe(device)), deadline: DEADLINE, timers: self.timers.clone(), watch_system: false }
    }

    fn service(&self, device: &str) -> Arc<AudioOutputService> { Arc::new(AudioOutputService::new(settings(device), self.options())) }
}

fn settings(device: &str) -> AudioSettings {
    let preferences = AudioPreferences { exclusive: true, ..Default::default() };
    AudioSettings { device: device.into(), device_description: String::new(), preferences }
}

fn ac3_at(device: &str, endpoint_id: &str) -> AudioOutputCapabilities {
    AudioOutputCapabilities { device: device.into(), endpoint_id: endpoint_id.into(), evidence: EVIDENCE.into(), passthrough_codecs: vec!["ac3".into()], ..Default::default() }
}

fn device(name: &str, description: &str) -> AudioDevice { AudioDevice { name: name.into(), description: description.into() } }

fn wait_until(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !check() { assert!(Instant::now() < deadline, "timed out waiting until {what}"); std::thread::sleep(Duration::from_millis(1)); }
}

fn log(service: &AudioOutputService) -> Arc<Mutex<Vec<AudioOutputEvent>>> {
    let log = Arc::new(Mutex::new(Vec::new()));
    let target = log.clone();
    service.events().subscribe(move |event| target.lock().unwrap().push(*event)).forever();
    log
}

/// Calls `prepare` on a thread and returns once it waits.
fn prepare(service: &Arc<AudioOutputService>) -> std::thread::JoinHandle<AudioOutputCapabilities> {
    let (before, other) = (service.shared.lock().waiters, service.clone());
    let thread = std::thread::spawn(move || { other.prepare(); other.capabilities() });
    wait_until("prepare waits", || thread.is_finished() || service.shared.lock().waiters > before);
    thread
}

#[test]
fn prepare_waits_for_the_probe() {
    let fixture = Fixture::new();
    let reply = fixture.driver.script(ac3_at("wasapi/a", "endpoint"));
    let service = fixture.service("wasapi/a");
    let prepared = prepare(&service);
    reply.entered();
    assert!(!prepared.is_finished());
    assert_eq!(service.capabilities().evidence, "unknown");
    reply.release();
    let found = prepared.join().unwrap();
    assert_eq!((found.endpoint_id.as_str(), found.device.as_str()), ("endpoint", "wasapi/a"));
}

#[test]
fn the_deadline_publishes_unknown_and_drops_the_late_answer() {
    let fixture = Fixture::new();
    let reply = fixture.driver.script(ac3_at("wasapi/a", "late"));
    let service = fixture.service("wasapi/a");
    let prepared = prepare(&service);
    reply.entered();
    fixture.timers.advance(DEADLINE);
    let found = prepared.join().unwrap();
    assert_eq!((found.device.as_str(), found.evidence.as_str(), found.endpoint_available), ("wasapi/a", "unknown", true));
    reply.release();
    wait_until("the probe is over", || !service.is_probing());
    assert_eq!((service.capabilities().evidence.as_str(), service.capabilities().endpoint_id.as_str()), ("unknown", ""));
}

#[test]
fn asking_again_after_the_deadline_gets_a_new_answer() {
    let fixture = Fixture::new();
    let (stuck, next) = (fixture.driver.script(ac3_at("wasapi/a", "late")), fixture.driver.script(ac3_at("wasapi/a", "next")));
    let service = fixture.service("wasapi/a");
    stuck.entered();
    fixture.timers.advance(DEADLINE);
    let prepared = prepare(&service);
    assert!(!prepared.is_finished());
    stuck.release();
    next.entered();
    next.release();
    assert_eq!(prepared.join().unwrap().endpoint_id, "next");
}

#[test]
fn a_stalled_probe_keeps_nothing_alive() {
    let fixture = Fixture::new();
    let reply = fixture.driver.script(ac3_at("auto", "stalled"));
    let service = fixture.service("auto");
    reply.entered();
    let shared = Arc::downgrade(&service.shared);
    let started = Instant::now();
    drop(service);
    assert!(started.elapsed() < Duration::from_millis(250));
    assert!(shared.upgrade().is_none());
    reply.release();
}

#[test]
fn a_stale_probe_cannot_describe_the_new_device() {
    let fixture = Fixture::new();
    let old = fixture.driver.script(ac3_at("wasapi/old", "old"));
    let new = fixture.driver.script(AudioOutputCapabilities { endpoint_available: false, ..ac3_at("wasapi/new", "new") });
    let service = fixture.service("wasapi/old");
    let prepared = prepare(&service);
    old.entered();
    service.set_settings(settings("wasapi/new"));
    assert_eq!(service.capabilities().device, "wasapi/new");
    old.release();
    new.entered();
    assert!(!prepared.is_finished());
    assert_eq!((service.capabilities().device.as_str(), service.capabilities().evidence.as_str()), ("wasapi/new", "unknown"));
    new.release();
    let found = prepared.join().unwrap();
    assert_eq!((found.device.as_str(), found.evidence.as_str(), found.endpoint_id.as_str(), found.endpoint_available), ("wasapi/new", EVIDENCE, "new", false));
}

#[test]
fn only_one_probe_runs_at_a_time() {
    let fixture = Fixture::new();
    let reply = fixture.driver.script(ac3_at("wasapi/a", "serial"));
    let service = fixture.service("wasapi/a");
    reply.entered();
    service.refresh();
    service.refresh();
    let prepared = prepare(&service);
    assert_eq!(fixture.driver.calls.load(Ordering::SeqCst), 1);
    reply.release();
    assert_eq!(prepared.join().unwrap().endpoint_id, "serial");
    assert_eq!(fixture.driver.most.load(Ordering::SeqCst), 1);
}

#[test]
fn waiters_are_bounded() {
    let fixture = Fixture::new();
    let reply = fixture.driver.script(ac3_at("auto", "a"));
    let service = fixture.service("auto");
    reply.entered();
    let waiting: Vec<_> = (0..MAX_WAITERS).map(|_| prepare(&service)).collect();
    service.prepare();
    assert!(waiting.iter().all(|thread| !thread.is_finished()));
    reply.release();
    for thread in waiting { thread.join().unwrap(); }
}

#[test]
fn a_device_disappears_and_reconnects() {
    let fixture = Fixture::new();
    let reply = fixture.driver.script(ac3_at("wasapi/a", "endpoint"));
    let service = fixture.service("wasapi/a");
    reply.entered();
    reply.release();
    wait_until("the endpoint is known", || service.capabilities().endpoint_id == "endpoint");
    assert!(service.capabilities().endpoint_available);
    let source = AudioSourceMetadata { codec: "ac3".into(), channels: 6, channel_layout: "5.1".into(), ..Default::default() };

    let events = log(&service);
    service.set_devices(Vec::new());
    // The choice stays saved while playback uses the default output.
    let resolution = service.device_resolution();
    assert_eq!((resolution.preferred.as_str(), resolution.preferred_available, resolution.device.as_str()), ("wasapi/a", false, "auto"));
    assert_eq!(service.capabilities().device, "auto");
    let plan = service.plan(&source, true);
    assert_eq!((plan.device.as_str(), plan.path, plan.local_decode_supported, plan.provider_conversion_required), ("auto", AudioOutputPath::Pcm, true, false));
    assert!(events.lock().unwrap().contains(&AudioOutputEvent::CapabilitiesChanged));

    service.set_devices(vec![device("wasapi/a", "")]);
    assert!(service.device_resolution().preferred_available && service.capabilities().endpoint_available);
    assert_eq!(service.capabilities().device, "wasapi/a");
    let plan = service.plan(&source, true);
    assert_eq!((plan.device.as_str(), plan.local_decode_supported, plan.provider_conversion_required), ("wasapi/a", true, false));
}

#[test]
fn a_failed_device_is_avoided_until_hotplug() {
    let fixture = Fixture::new();
    let service = fixture.service("wasapi/tv");
    let named = AudioSettings { device_description: "TV".into(), ..settings("wasapi/tv") };
    service.set_settings(named.clone());
    let list = vec![device("auto", ""), device("wasapi/tv", "TV")];
    service.set_devices(list.clone());
    assert_eq!(service.device_resolution().device, "wasapi/tv");
    assert!(service.capabilities().exclusive_mode_supported);
    let stereo = AudioSourceMetadata { codec: "aac".into(), channels: 2, ..Default::default() };
    assert!(service.plan(&stereo, true).exclusive_pcm && !service.plan(&stereo, false).exclusive_pcm);

    let events = log(&service);
    service.set_settings(AudioSettings { preferences: AudioPreferences::default(), ..named });
    assert_eq!(*events.lock().unwrap(), [AudioOutputEvent::CapabilitiesChanged]);
    assert!(!service.plan(&stereo, true).exclusive_pcm);

    service.mark_device_failed("wasapi/tv");
    assert_eq!(service.device_resolution().device, "auto");
    assert_eq!(service.plan(&stereo, true).device, "auto");
    assert_eq!(service.device_resolution().preferred, "wasapi/tv");
    assert!(events.lock().unwrap().contains(&AudioOutputEvent::DevicesChanged));

    service.set_devices(list.clone());
    assert_eq!(service.device_resolution().device, "auto", "the same list is no hotplug");
    service.set_devices(vec![list[1].clone(), list[0].clone()]);
    assert_eq!(service.device_resolution().device, "wasapi/tv");

    service.mark_device_failed("wasapi/tv");
    service.clear_device_failures();
    assert_eq!(service.device_resolution().device, "wasapi/tv");
}

#[test]
fn a_held_endpoint_keeps_its_formats() {
    let fixture = Fixture::new();
    let rejected = AudioOutputCapabilities { passthrough_codecs: Vec::new(), ..ac3_at("auto", "endpoint") };
    let first = fixture.driver.script(ac3_at("auto", "endpoint"));
    let (second, third) = (fixture.driver.script(rejected.clone()), fixture.driver.script(rejected));
    let service = fixture.service("auto");
    first.entered();
    first.release();
    wait_until("the formats are known", || service.capabilities().passthrough_codecs == ["ac3"]);

    service.set_endpoint_held(true);
    let events = log(&service);
    let prepared = prepare(&service);
    second.entered();
    second.release();
    assert_eq!(prepared.join().unwrap().passthrough_codecs, ["ac3"]);
    assert!(events.lock().unwrap().is_empty());

    service.set_endpoint_held(false);
    let prepared = prepare(&service);
    third.entered();
    third.release();
    assert!(prepared.join().unwrap().passthrough_codecs.is_empty(), "now the answer is real");
}

#[test]
fn a_new_default_endpoint_is_announced() {
    let fixture = Fixture::new();
    let (first, second) = (fixture.driver.script(ac3_at("auto", "a")), fixture.driver.script(ac3_at("auto", "b")));
    let service = fixture.service("auto");
    let events = log(&service);
    first.entered();
    first.release();
    wait_until("the first endpoint is known", || service.capabilities().endpoint_id == "a");
    service.refresh();
    second.entered();
    second.release();
    wait_until("the second endpoint is known", || service.capabilities().endpoint_id == "b");
    wait_until("both were announced", || events.lock().unwrap().len() == 2);
}

#[test]
fn a_refresh_recovers_the_endpoint_after_resume() {
    let fixture = Fixture::new();
    let gone = fixture.driver.script(AudioOutputCapabilities { endpoint_available: false, ..ac3_at("auto", "") });
    let back = fixture.driver.script(ac3_at("auto", "back"));
    let service = fixture.service("auto");
    gone.entered();
    gone.release();
    wait_until("the endpoint is gone", || !service.capabilities().endpoint_available);
    service.refresh();
    back.entered();
    assert!(!service.capabilities().endpoint_available);
    back.release();
    wait_until("the endpoint is back", || service.capabilities().endpoint_available);
    assert_eq!(service.capabilities().endpoint_id, "back");
}

#[test]
fn it_looks_again_every_five_seconds_and_forgets_after_sleep() {
    let fixture = Fixture::new();
    let wall = Arc::new(Mutex::new(SystemTime::UNIX_EPOCH));
    let clock = wall.clone();
    let first = fixture.driver.script(ac3_at("auto", "a"));
    let service = AudioOutputService::with_clock(settings("auto"), fixture.options(), Box::new(move || *clock.lock().unwrap()));
    first.entered();
    first.release();
    wait_until("the endpoint is known", || service.capabilities().endpoint_id == "a");
    let same = fixture.driver.script(ac3_at("auto", "a"));
    let after_sleep = fixture.driver.script(ac3_at("auto", "a"));
    let pass = |seconds| { *wall.lock().unwrap() += Duration::from_secs(seconds); fixture.timers.advance(REFRESH_INTERVAL); };

    pass(5);
    same.entered();
    assert_eq!(service.capabilities().endpoint_id, "a");
    same.release();
    wait_until("the probe is over", || !service.is_probing());
    pass(3600);
    assert_eq!(service.capabilities().evidence, "unknown");
    after_sleep.entered();
    after_sleep.release();
    wait_until("the endpoint is known again", || service.capabilities().endpoint_id == "a");
}

#[test]
fn system_changes_are_collected() {
    let fixture = Fixture::new();
    let service = fixture.service("auto");
    wait_until("the first probe is over", || !service.is_probing());
    let events = log(&service);
    for _ in 0..3 { service.shared.system_event(); fixture.timers.advance(SYSTEM_SETTLE / 2); }
    assert!(events.lock().unwrap().is_empty());
    fixture.timers.advance(SYSTEM_SETTLE);
    let system = |events: &[AudioOutputEvent]| events.iter().filter(|event| **event == AudioOutputEvent::SystemOutputsChanged).count();
    assert_eq!(system(&events.lock().unwrap()), 1);
    service.system_outputs_changed();
    assert_eq!(system(&events.lock().unwrap()), 2);
}

#[test]
fn the_driver_selects_the_offered_devices() {
    let fixture = Fixture::new();
    let service = fixture.service("auto");
    assert_eq!(service.active_driver().as_deref(), cfg!(windows).then_some("wasapi"));
    service.set_devices(vec![device("auto", ""), device("pipewire/dac", "DAC"), device("alsa/hw:0", "Raw")]);
    let ids = || service.output_options().into_iter().map(|option| option.id).collect::<Vec<_>>();
    assert_eq!((service.active_driver().as_deref(), ids()), (Some("pipewire"), vec!["auto".into(), "pipewire/dac".into()]));
    let events = log(&service);
    for driver in ["", "null", "alsa", "alsa"] { service.set_running_driver(driver); }
    assert_eq!(*events.lock().unwrap(), [AudioOutputEvent::DevicesChanged]);
    assert_eq!(ids(), ["auto", "alsa/hw:0"]);
}
