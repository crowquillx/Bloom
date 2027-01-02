//! The whole player on one thread: a scripted mpv, a scripted server and a clock that only moves
//! when a test says so.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use bloom_config::track_preferences::TrackPreferences;
use bloom_config::{Config, Paths};
use bloom_models::provider::{PlaybackReplan, PlaybackReport, PlaybackReportEvent, PlaybackSessionLoss, TrackPreferenceWrite};
use bloom_models::{
    AudioOutputCapabilities, Chapter, MediaItem, MediaRef, MediaSegment, MediaSource, MediaStream, MediaStreamKind, MediaType, NetworkError,
    PlaybackDescriptor, PlaybackInfo, PlaybackMethod, Shuffle, ShufflePage, ShuffleScope, TrickplayInfo, TrickplayTileInfo,
};
use bloom_mpv::audio::{AudioOptions, AudioOutputService, EndpointProbe};
use bloom_mpv::seek_preview::{LocalSeekPreview, SeekPreviewOptions};
use bloom_mpv::trickplay::TrickplayProcessor;
use bloom_mpv::{BackendEvent, DisplayManager, DisplayOptions, EndFileReason, Launch, MpvRuntimeInfo, PlayerBackend, VideoOutput};
use bloom_rt::{Notifier, Signal, Subscription, Timers};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::api::{ApiResult, DescriptorRequest, PlaybackApi, Reachability};
use crate::controller::{Controller, Job, Lane, PlayerOptions, lock};
use crate::state::{PlaybackState, PlayerEvent, PlayerState};
use crate::{PlaybackRequest, Player};

// --- What plays ---

pub const HOME: &str = "connection-1";

pub fn video() -> MediaStream { MediaStream { kind: MediaStreamKind::Video, index: 0, ..MediaStream::default() } }
pub fn audio(index: i32, language: &str) -> MediaStream {
    MediaStream { kind: MediaStreamKind::Audio, index, language: language.into(), ..MediaStream::default() }
}
pub fn subtitle(index: i32, language: &str, title: &str) -> MediaStream {
    MediaStream { kind: MediaStreamKind::Subtitle, index, language: language.into(), title: title.into(), ..MediaStream::default() }
}

/// 100 seconds long.
pub fn source(id: &str, streams: Vec<MediaStream>) -> MediaSource {
    MediaSource { id: id.into(), name: id.into(), path: format!("/library/{id}.mkv"), duration_ms: 100_000, media_streams: streams, ..MediaSource::default() }
}

/// English and Japanese sound at 1 and 2, English subtitles and signs at 3 and 4.
pub fn plain_source(id: &str) -> MediaSource {
    source(id, vec![video(), audio(1, "eng"), audio(2, "jpn"), subtitle(3, "eng", "Full"), subtitle(4, "eng", "Signs")])
}

pub fn item(id: &str, media_type: MediaType) -> MediaItem { MediaItem { media: MediaRef::new(HOME, id), media_type, ..MediaItem::default() } }

pub fn episode(id: &str, season: &str, season_number: i32, number: i32) -> MediaItem {
    MediaItem {
        name: format!("Episode {id}"),
        series_id: "series-1".into(),
        series_name: "Show".into(),
        season_id: season.into(),
        parent_index_number: Some(season_number),
        index_number: Some(number),
        ..item(id, MediaType::Episode)
    }
}

pub fn season(id: &str, number: i32) -> MediaItem { MediaItem { index_number: Some(number), ..item(id, MediaType::Season) } }

pub fn movie_request(id: &str) -> PlaybackRequest {
    PlaybackRequest { item_id: id.into(), is_movie: true, allow_version_prompt: false, ..PlaybackRequest::default() }
}

pub fn episode_request(id: &str) -> PlaybackRequest {
    PlaybackRequest {
        item_id: id.into(),
        series_id: "series-1".into(),
        season_id: "season-1".into(),
        library_id: "library-1".into(),
        allow_version_prompt: false,
        ..PlaybackRequest::default()
    }
}

pub fn offline() -> NetworkError { NetworkError { user_message: "offline".into(), ..NetworkError::default() } }

// --- The server ---

/// A test that forgets a call it holds fails rather than hangs.
const HOLD_LIMIT: Duration = Duration::from_secs(10);

/// Lets a test decide when a call is answered.
#[derive(Default)]
struct Gate { state: Mutex<GateState>, changed: Condvar }

#[derive(Default)]
struct GateState { held: HashSet<&'static str>, waiting: Vec<(u64, &'static str)>, counter: u64, active: usize, is_open: bool }

impl Gate {
    fn pass(&self, call: &'static str) {
        let mut state = lock(&self.state);
        if state.is_open || !state.held.contains(call) { return; }
        state.counter += 1;
        let ticket = state.counter;
        state.waiting.push((ticket, call));
        self.changed.notify_all();
        while state.waiting.iter().any(|(waiting, _)| *waiting == ticket) {
            let (next, waited) = self.changed.wait_timeout(state, HOLD_LIMIT).unwrap();
            assert!(!waited.timed_out(), "nobody released {call}");
            state = next;
        }
    }

    /// Until everything finished or waits for the test.
    fn wait_until_quiet(&self) {
        let mut state = lock(&self.state);
        while state.active > state.waiting.len() { state = self.changed.wait(state).unwrap(); }
    }

    fn open(&self) {
        let mut state = lock(&self.state);
        state.is_open = true;
        state.waiting.clear();
        self.changed.notify_all();
    }
}

type Describe = Box<dyn Fn(&DescriptorRequest) -> ApiResult<PlaybackDescriptor> + Send>;

/// What the server knows, and what it was asked.
pub struct Library {
    pub connection: String,
    pub infos: HashMap<String, ApiResult<PlaybackInfo>>,
    pub parts: ApiResult<Vec<MediaItem>>,
    pub describe: Option<Describe>,
    pub sessions_expire: bool,
    /// `None`: this server changes no streams.
    pub replan: Option<ApiResult<PlaybackDescriptor>>,
    pub loss: PlaybackSessionLoss,
    pub chapters: Vec<Chapter>,
    pub segments: Vec<MediaSegment>,
    pub trickplay: ApiResult<TrickplayInfo>,
    pub tile: ApiResult<Vec<u8>>,
    pub identity: Option<String>,
    pub library: ApiResult<String>,
    pub items: HashMap<String, MediaItem>,
    pub seasons: ApiResult<Vec<MediaItem>>,
    pub episodes: HashMap<String, Vec<MediaItem>>,
    pub next: ApiResult<Option<MediaItem>>,
    pub reachability: Reachability,
    pub server_shuffle: bool,
    pub picks: Vec<MediaItem>,

    /// Calls by name with their arguments, except the ones kept below.
    pub calls: Vec<String>,
    pub descriptors: Vec<DescriptorRequest>,
    pub replans: Vec<PlaybackReplan>,
    pub reports: Vec<PlaybackReport>,
    pub writes: Vec<TrackPreferenceWrite>,
}

pub struct FakeServer { gate: Gate, library: Mutex<Library> }

impl FakeServer {
    fn new() -> Self {
        let library = Library {
            connection: HOME.into(),
            infos: HashMap::new(),
            parts: Ok(vec![]),
            describe: None,
            sessions_expire: false,
            replan: None,
            loss: PlaybackSessionLoss::None,
            chapters: vec![],
            segments: vec![],
            trickplay: Ok(TrickplayInfo::default()),
            tile: Err(offline()),
            identity: None,
            library: Ok("library-1".into()),
            items: HashMap::new(),
            seasons: Ok(vec![]),
            episodes: HashMap::new(),
            next: Ok(None),
            reachability: Reachability::Reachable,
            server_shuffle: true,
            picks: vec![],
            calls: vec![],
            descriptors: vec![],
            replans: vec![],
            reports: vec![],
            writes: vec![],
        };
        Self { gate: Gate::default(), library: Mutex::new(library) }
    }

    pub fn edit<T>(&self, change: impl FnOnce(&mut Library) -> T) -> T { change(&mut lock(&self.library)) }

    pub fn hold(&self, call: &'static str) { lock(&self.gate.state).held.insert(call); }
    pub fn stop_holding(&self, call: &'static str) { lock(&self.gate.state).held.remove(call); }
    /// Lets the oldest waiting call go on.
    pub fn release(&self, call: &'static str) {
        let mut state = lock(&self.gate.state);
        let position = state.waiting.iter().position(|(_, waiting)| *waiting == call).unwrap_or_else(|| panic!("nobody waits for {call}"));
        state.waiting.remove(position);
        self.gate.changed.notify_all();
    }

    pub fn set_info(&self, item: &str, sources: Vec<MediaSource>) {
        let info = PlaybackInfo { play_session_id: format!("session-{item}"), media_sources: sources, ..PlaybackInfo::default() };
        self.edit(|library| library.infos.insert(item.into(), Ok(info)));
    }

    pub fn calls(&self, name: &str) -> Vec<String> {
        self.edit(|library| library.calls.iter().filter_map(|call| call.strip_prefix(name)?.strip_prefix(' ')).map(str::to_owned).collect())
    }
    pub fn descriptors(&self) -> Vec<DescriptorRequest> { self.edit(|library| library.descriptors.clone()) }
    pub fn last_descriptor(&self) -> DescriptorRequest { self.descriptors().pop().expect("no stream was asked for") }
    pub fn replans(&self) -> Vec<PlaybackReplan> { self.edit(|library| library.replans.clone()) }
    pub fn take_reports(&self) -> Vec<PlaybackReport> { self.edit(|library| std::mem::take(&mut library.reports)) }
    pub fn reports(&self, event: PlaybackReportEvent) -> Vec<PlaybackReport> {
        self.edit(|library| library.reports.iter().filter(|report| report.event == event).cloned().collect())
    }
    pub fn take_writes(&self) -> Vec<TrackPreferenceWrite> { self.edit(|library| std::mem::take(&mut library.writes)) }

    fn asked<T>(&self, call: &'static str, arguments: &str, answer: impl FnOnce(&mut Library) -> T) -> T {
        self.edit(|library| library.calls.push(format!("{call} {arguments}")));
        self.gate.pass(call);
        self.edit(answer)
    }

    fn shuffle(&self, call: &'static str, arguments: &str) -> ApiResult<Shuffle> {
        self.asked(call, arguments, |library| {
            // "read" and "skip" keep the current item.
            if call == "advance_shuffle" && library.picks.len() > 1 { library.picks.remove(0); }
            if call == "skip_shuffle_item" && library.picks.len() > 2 { library.picks.remove(1); }
            let mut picks = library.picks.iter().cloned();
            let (Some(current), Some(next)) = (picks.next(), picks.next()) else { return Err(offline()) };
            Ok(Shuffle { shuffle_id: "shuffle-1".into(), scope_title: "Show".into(), current, next })
        })
    }
}

/// The stream a server gives for a request when a test does not say otherwise.
pub fn describe(request: &DescriptorRequest) -> PlaybackDescriptor {
    let mut descriptor = PlaybackDescriptor {
        media: MediaRef::new(HOME, &request.item_id),
        media_version_id: request.source.id.clone(),
        playback_session_id: request.play_session_id.clone(),
        duration_ms: request.source.duration_ms,
        start_position_ms: request.selection.start_position_ms,
        ..PlaybackDescriptor::default()
    };
    descriptor.stream.url = format!("https://example.invalid/{}", request.item_id).parse().ok();
    descriptor.stream.method = PlaybackMethod::DirectPlay;
    descriptor
}

impl PlaybackApi for FakeServer {
    fn connection_id(&self) -> String { self.edit(|library| library.connection.clone()) }
    fn playback_info(&self, item: &str) -> ApiResult<PlaybackInfo> {
        self.asked("playback_info", item, |library| {
            let plain = || PlaybackInfo { play_session_id: format!("session-{item}"), media_sources: vec![plain_source("file-1")], ..PlaybackInfo::default() };
            library.infos.get(item).cloned().unwrap_or_else(|| Ok(plain()))
        })
    }
    fn additional_parts(&self, item: &str) -> ApiResult<Vec<MediaItem>> { self.asked("additional_parts", item, |library| library.parts.clone()) }
    fn descriptor(&self, request: &DescriptorRequest) -> ApiResult<PlaybackDescriptor> {
        self.edit(|library| library.descriptors.push(request.clone()));
        self.asked("descriptor", &request.item_id, |library| library.describe.as_ref().map_or_else(|| Ok(describe(request)), |describe| describe(request)))
    }
    fn queued_sessions_expire(&self) -> bool { self.edit(|library| library.sessions_expire) }
    fn can_replan(&self) -> bool { self.edit(|library| library.replan.is_some()) }
    fn replan(&self, item: &str, session: &str, replan: &PlaybackReplan) -> ApiResult<PlaybackDescriptor> {
        self.edit(|library| library.replans.push(replan.clone()));
        self.asked("replan", &format!("{item} {session}"), |library| library.replan.clone().unwrap())
    }
    fn report(&self, report: &PlaybackReport) -> PlaybackSessionLoss {
        self.edit(|library| library.reports.push(report.clone()));
        self.asked("report", &format!("{:?}", report.event), |library| std::mem::take(&mut library.loss))
    }
    fn chapters(&self, item: &str) -> ApiResult<Vec<Chapter>> { self.asked("chapters", item, |library| Ok(library.chapters.clone())) }
    fn media_segments(&self, item: &str, _: &str, _: &dyn Fn(Vec<MediaSegment>)) -> ApiResult<Vec<MediaSegment>> { self.asked("media_segments", item, |library| Ok(library.segments.clone())) }
    fn trickplay_info(&self, item: &str, source: &str) -> ApiResult<TrickplayInfo> {
        self.asked("trickplay_info", &format!("{item} {source}"), |library| library.trickplay.clone())
    }
    fn trickplay_tile(&self, item: &str, _: &str, _: &TrickplayTileInfo, tile: u32) -> ApiResult<Vec<u8>> {
        self.asked("trickplay_tile", &format!("{item} {tile}"), |library| library.tile.clone())
    }
    fn track_preference_identity(&self) -> Option<String> { self.edit(|library| library.identity.clone()) }
    fn write_track_preference(&self, write: &TrackPreferenceWrite) -> ApiResult<()> {
        self.edit(|library| library.writes.push(write.clone()));
        Ok(())
    }
    fn library_of(&self, item: &str) -> ApiResult<String> { self.asked("library_of", item, |library| library.library.clone()) }
    fn item(&self, id: &str) -> ApiResult<MediaItem> { self.asked("item", id, |library| library.items.get(id).cloned().ok_or_else(offline)) }
    fn seasons(&self, series: &str) -> ApiResult<Vec<MediaItem>> { self.asked("seasons", series, |library| library.seasons.clone()) }
    fn episodes(&self, season: &str) -> ApiResult<Vec<MediaItem>> {
        self.asked("episodes", season, |library| library.episodes.get(season).cloned().ok_or_else(offline))
    }
    fn next_episode(&self, series: &str, after: &str) -> ApiResult<Option<MediaItem>> {
        self.asked("next_episode", &format!("{series} {after}"), |library| library.next.clone())
    }
    fn ping(&self) -> Reachability { self.asked("ping", "", |library| library.reachability) }

    fn can_shuffle(&self, _: &ShuffleScope) -> bool { self.edit(|library| !library.picks.is_empty()) }
    fn has_server_shuffle(&self) -> bool { self.edit(|library| library.server_shuffle) }
    fn create_shuffle(&self, scope: &ShuffleScope) -> ApiResult<Shuffle> { self.shuffle("create_shuffle", &scope.id) }
    fn read_shuffle(&self, id: &str) -> ApiResult<Shuffle> { self.shuffle("read_shuffle", id) }
    fn advance_shuffle(&self, _: &str, current: &str) -> ApiResult<Shuffle> { self.shuffle("advance_shuffle", current) }
    fn skip_shuffle_item(&self, _: &str, next: &str) -> ApiResult<Shuffle> { self.shuffle("skip_shuffle_item", next) }
    fn delete_shuffle(&self, id: &str) -> ApiResult<()> { self.asked("delete_shuffle", id, |_| Ok(())) }
    fn shuffle_page(&self, scope: &ShuffleScope, _: usize) -> ApiResult<ShufflePage> {
        self.asked("shuffle_page", &scope.id, |library| Ok(ShufflePage { items: library.picks.clone(), total: library.picks.len() as i32 }))
    }
}

// --- mpv ---

#[derive(Default)]
pub struct MpvLog {
    pub starts: Vec<Launch>,
    pub appended: Vec<String>,
    pub commands: Vec<Value>,
    pub stops: usize,
    pub device_refreshes: usize,
    pub audio_checks: Vec<u64>,
    pub is_running: bool,
}

pub struct FakeMpv {
    name: &'static str,
    output: VideoOutput,
    /// Stopping ends it at once. Otherwise the test reports the end.
    stops_at_once: bool,
    events: Signal<BackendEvent>,
    log: Mutex<MpvLog>,
}

impl FakeMpv {
    pub fn new(name: &'static str) -> Self {
        Self { name, output: VideoOutput::OwnWindow, stops_at_once: true, events: Signal::new(), log: Mutex::default() }
    }
    /// The test reports its end.
    pub fn slow(self) -> Self { Self { stops_at_once: false, ..self } }
    pub fn edit<T>(&self, change: impl FnOnce(&mut MpvLog) -> T) -> T { change(&mut lock(&self.log)) }

    pub fn starts(&self) -> usize { self.edit(|log| log.starts.len()) }
    pub fn stops(&self) -> usize { self.edit(|log| log.stops) }
    pub fn url(&self) -> String { self.edit(|log| log.starts.last().map(|launch| launch.url.clone()).unwrap_or_default()) }
    pub fn args(&self) -> Vec<String> { self.edit(|log| log.starts.last().map(|launch| launch.args.clone()).unwrap_or_default()) }
    pub fn has_arg(&self, arg: &str) -> bool { self.args().iter().any(|known| known == arg) }
    pub fn appended(&self) -> Vec<String> { self.edit(|log| log.appended.clone()) }
    pub fn commands(&self) -> Vec<Value> { self.edit(|log| log.commands.clone()) }
    pub fn take_commands(&self) -> Vec<Value> { self.edit(|log| std::mem::take(&mut log.commands)) }
    pub fn count(&self, command: &Value) -> usize { self.commands().iter().filter(|known| *known == command).count() }
    pub fn was_told(&self, command: &Value) -> bool { self.count(command) > 0 }
    pub fn was_set(&self, property: &str, value: Value) -> bool { self.was_told(&json!(["set_property", property, value])) }
    /// The commands with this name.
    pub fn named(&self, name: &str) -> Vec<Value> { self.commands().into_iter().filter(|command| command[0] == name).collect() }
}

impl PlayerBackend for FakeMpv {
    fn name(&self) -> &'static str { self.name }
    fn events(&self) -> &Signal<BackendEvent> { &self.events }
    fn start(&self, launch: Launch) {
        self.edit(|log| {
            assert!(!log.is_running, "mpv was started while it ran");
            log.starts.push(launch);
            log.is_running = true;
        });
        self.events.emit(BackendEvent::Running(true));
    }
    fn append(&self, urls: &[String]) { self.edit(|log| log.appended.extend_from_slice(urls)); }
    fn stop(&self) {
        self.edit(|log| log.stops += 1);
        if self.stops_at_once { self.finish(); }
    }
    fn is_running(&self) -> bool { self.edit(|log| log.is_running) }
    fn send(&self, command: Vec<Value>) { self.edit(|log| log.commands.push(command.into())); }
    fn video_output(&self) -> VideoOutput { self.output }
    fn request_audio_diagnostics(&self, tag: u64) { self.edit(|log| log.audio_checks.push(tag)); }
    fn refresh_audio_devices(&self) { self.edit(|log| log.device_refreshes += 1); }
    fn prepare_runtime(&self, _: &str) {}
    fn runtime_info(&self) -> MpvRuntimeInfo { MpvRuntimeInfo::default() }
}

impl FakeMpv {
    /// The process is gone.
    pub fn finish(&self) {
        if self.edit(|log| std::mem::replace(&mut log.is_running, false)) { self.events.emit(BackendEvent::Running(false)); }
    }
}

// --- Everything together ---

type Held = Arc<Mutex<(HashSet<Lane>, Vec<(Lane, Box<dyn FnOnce() + Send>)>)>>;

pub struct Rig {
    pub player: Player,
    pub c: Controller,
    jobs: Receiver<Job>,
    pub server: Arc<FakeServer>,
    pub mpv: Arc<FakeMpv>,
    /// What replaces an embedded player that cannot draw.
    pub spare: Arc<FakeMpv>,
    pub config: Config,
    pub tracks: TrackPreferences,
    pub timers: Timers,
    pub display: Arc<DisplayManager>,
    pub seek_previews: Arc<LocalSeekPreview>,
    events: Arc<Mutex<Vec<PlayerEvent>>>,
    held: Held,
    probes: Probes,
    pub directory: TempDir,
    _subscription: Subscription,
}

impl Drop for Rig {
    fn drop(&mut self) { self.server.gate.open(); }
}

pub struct Setup { pub mpv: FakeMpv, pub display: DisplayOptions, pub configure: Box<dyn FnOnce(&Config)>, pub preview_helper: Vec<OsString> }

impl Default for Setup {
    fn default() -> Self {
        let display = DisplayOptions { deadline: Duration::from_secs(10), max_output_bytes: 1024, current_refresh_rate: Some(Arc::new(|| Some(60.0))), desktop: None };
        Self { mpv: FakeMpv::new("fake"), display, configure: Box::new(|_| {}), preview_helper: vec!["/nonexistent/helper".into()] }
    }
}

/// Counts the threads that look at the audio output. Each sends its news after its answer, so only
/// its end tells that everything is queued.
#[derive(Clone, Default)]
pub struct Probes(Arc<AtomicUsize>);

struct ProbeThread(Probes);
impl Drop for ProbeThread {
    fn drop(&mut self) { self.0.0.fetch_sub(1, Ordering::SeqCst); }
}

thread_local! { static PROBE_THREAD: RefCell<Option<ProbeThread>> = const { RefCell::new(None) }; }

impl Probes {
    fn probe(&self, answer: impl Fn(&str) -> AudioOutputCapabilities + Send + Sync + 'static) -> EndpointProbe {
        let probes = self.clone();
        Arc::new(move |device| {
            probes.0.fetch_add(1, Ordering::SeqCst);
            PROBE_THREAD.set(Some(ProbeThread(probes.clone())));
            answer(device)
        })
    }

    /// The order matters: an answered probe has been counted before.
    fn wait_until_quiet(&self, output: &AudioOutputService) {
        while output.is_probing() || self.0.load(Ordering::SeqCst) > 0 { std::thread::sleep(Duration::from_micros(20)); }
    }
}

impl Rig {
    pub fn new() -> Self { Self::with(Setup::default()) }
    pub fn slow_to_stop() -> Self { Self::with(Setup { mpv: FakeMpv::new("fake").slow(), ..Setup::default() }) }
    pub fn configured(configure: impl FnOnce(&Config) + 'static) -> Self { Self::with(Setup { configure: Box::new(configure), ..Setup::default() }) }

    pub fn with(setup: Setup) -> Self {
        let (directory, timers) = (tempfile::tempdir().unwrap(), Timers::manual());
        let config = Config::open(Paths::under(directory.path()), timers.clone());
        config.set_local_seek_previews_enabled(false);
        (setup.configure)(&config);
        let (server, mpv, spare) = (Arc::new(FakeServer::new()), Arc::new(setup.mpv), Arc::new(FakeMpv::new("spare")));
        let tracks = TrackPreferences::at(directory.path().join("tracks.json"), timers.clone());
        let display = Arc::new(DisplayManager::new(Default::default(), setup.display));
        let output = config.audio_output();
        let settings = bloom_mpv::audio::AudioSettings { device: output.device, device_description: output.description, preferences: config.audio_preferences() };
        let probes = Probes::default();
        let audio_output = Arc::new(AudioOutputService::new(settings, AudioOptions {
            probe: probes.probe(|device| AudioOutputCapabilities { device: device.into(), endpoint_id: device.into(), ..AudioOutputCapabilities::default() }),
            // The probe answers on a real thread, which the test's clock would overtake.
            deadline: Duration::from_secs(1_000_000),
            timers: timers.clone(),
            watch_system: false,
        }));
        let seek_previews = Arc::new(LocalSeekPreview::new(SeekPreviewOptions {
            helper: setup.preview_helper,
            cache_root: Some(directory.path().join("previews")),
            timers: timers.clone(),
            ..SeekPreviewOptions::default()
        }));
        let held = Held::default();
        let options = PlayerOptions {
            api: server.clone(),
            config: config.clone(),
            track_preferences: tracks.clone(),
            backend: mpv.clone(),
            external_backend: Box::new({ let spare = spare.clone(); move || spare.clone() }),
            display: display.clone(),
            audio_output,
            trickplay: Arc::new(TrickplayProcessor::new(Some(directory.path().join("trickplay")))),
            seek_previews: seek_previews.clone(),
            timers: timers.clone(),
            notifier: Notifier::new(),
            mpv: "mpv".into(),
            spawn: Arc::new({
                let (server, held) = (server.clone(), held.clone());
                move |lane, job| {
                    {
                        let mut held = lock(&held);
                        if held.0.contains(&lane) { return held.1.push((lane, job)); }
                    }
                    if lane != Lane::Server { return job(); }
                    lock(&server.gate.state).active += 1;
                    let gate = server.clone();
                    std::thread::spawn(move || {
                        job();
                        lock(&gate.gate.state).active -= 1;
                        gate.gate.changed.notify_all();
                    });
                    server.gate.wait_until_quiet();
                }
            }),
        };
        let (player, c, jobs) = Player::build(options);
        let events = Arc::new(Mutex::new(Vec::new()));
        let subscription = player.events().subscribe({ let events = events.clone(); move |event| lock(&events).push(event.clone()) });
        let mut rig = Self { player, c, jobs, server, mpv, spare, config, tracks, timers, display, seek_previews, events, held, probes, directory, _subscription: subscription };
        rig.pump();
        rig
    }

    // --- Letting things happen ---

    /// Runs what is queued, and what comes of it.
    pub fn pump(&mut self) {
        loop {
            self.server.gate.wait_until_quiet();
            self.probes.wait_until_quiet(&self.c.audio_output);
            let Ok(job) = self.jobs.try_recv() else { return };
            self.c.run(job);
        }
    }

    /// Runs one queued job. False when there is none.
    pub fn step(&mut self) -> bool {
        self.server.gate.wait_until_quiet();
        self.probes.wait_until_quiet(&self.c.audio_output);
        let job = self.jobs.try_recv();
        if let Ok(job) = job { self.c.run(job); true } else { false }
    }

    pub fn act(&mut self, action: impl FnOnce(&Player)) {
        action(&self.player);
        self.pump();
    }

    /// mpv said something; nothing has reacted yet.
    pub fn queue(&self, event: BackendEvent) { self.mpv.events.emit(event); }

    pub fn emit(&mut self, event: BackendEvent) {
        self.queue(event);
        self.pump();
    }

    pub fn at(&mut self, seconds: f64) { self.emit(BackendEvent::Position(seconds)); }
    pub fn end(&mut self, reason: EndFileReason) { self.emit(BackendEvent::PlaybackEnded { reason, detail: String::new() }); }
    pub fn finish_mpv(&mut self) {
        self.mpv.finish();
        self.pump();
    }
    pub fn release(&mut self, call: &'static str) {
        self.server.release(call);
        self.pump();
    }

    /// Time passes, second by second.
    pub fn pass(&mut self, seconds: u64) {
        for _ in 0..seconds { self.pass_ms(1000); }
    }
    pub fn pass_ms(&mut self, milliseconds: u64) {
        self.timers.advance(Duration::from_millis(milliseconds));
        self.pump();
    }

    pub fn hold_lane(&self, lane: Lane) { lock(&self.held).0.insert(lane); }
    pub fn run_lane(&mut self, lane: Lane) {
        for job in self.take_lane(lane) { job(); }
        self.pump();
    }
    /// What waits on the lane, for the test to run where it likes. The lane is open again.
    pub fn take_lane(&self, lane: Lane) -> Vec<Box<dyn FnOnce() + Send>> {
        let mut held = lock(&self.held);
        held.0.remove(&lane);
        let (run, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut held.1).into_iter().partition(|(of, _)| *of == lane);
        held.1 = keep;
        run.into_iter().map(|(_, job)| job).collect()
    }

    /// Waits for something another thread does.
    pub fn wait_for(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..2000 {
            self.pump();
            if done(self) { return; }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for {what}");
    }

    // --- Playback in one step ---

    pub fn play(&mut self, request: PlaybackRequest) { self.act(|player| player.play(request)); }

    /// Plays until pictures move.
    pub fn watch(&mut self, request: PlaybackRequest) {
        self.play(request);
        self.start_pictures();
    }

    pub fn start_pictures(&mut self) {
        assert_eq!(self.state().playback, PlaybackState::Loading, "{}", self.state().error);
        self.at(0.0);
        assert_eq!(self.state().playback, PlaybackState::Buffering);
        self.emit(BackendEvent::PausedForCache(false));
        assert_eq!(self.state().playback, PlaybackState::Playing);
    }

    /// Watches the title to its end.
    pub fn watch_to_end(&mut self, request: PlaybackRequest) {
        self.watch(request);
        self.at(99.0);
        self.end(EndFileReason::Eof);
    }

    // --- What came of it ---

    pub fn state(&self) -> PlayerState { self.player.state().get() }
    pub fn playback(&self) -> PlaybackState { self.state().playback }
    pub fn events(&self) -> Vec<PlayerEvent> { std::mem::take(&mut lock(&self.events)) }
}
