//! Plays a small file with a real mpv through the whole player. Set `BLOOM_TEST_MPV` to its
//! executable; without it these tests do nothing. See docs/rewrite/parity/bloom-player.md.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bloom_config::config::MpvProfile;
use bloom_config::track_preferences::TrackPreferences;
use bloom_config::{Config, Paths};
use bloom_models::provider::{PlaybackReport, PlaybackReportEvent as Report, PlaybackSessionLoss};
use bloom_models::{
    AudioOutputCapabilities, Chapter, MediaItem, MediaRef, MediaSegment, MediaSource, MediaStream, MediaStreamKind, NetworkError, PlaybackDescriptor,
    PlaybackInfo, PlaybackMethod, PlaybackTrack, TrickplayInfo, TrickplayTileInfo,
};
use bloom_mpv::audio::{AudioOptions, AudioOutputService, AudioSettings};
use bloom_mpv::seek_preview::{LocalSeekPreview, SeekPreviewOptions};
use bloom_mpv::trickplay::TrickplayProcessor;
use bloom_mpv::{BackendEvent, BackendOptions, DisplayManager, DisplayOptions, ExternalMpvBackend, PlayerBackend};
use bloom_player::{ApiResult, DescriptorRequest, PlaybackApi, PlaybackRequest, PlaybackState, Player, PlayerEvent, PlayerOptions, Reachability, worker_threads};
use bloom_rt::{Notifier, Timers};
use tempfile::TempDir;
use url::Url;

fn mpv() -> Option<String> {
    let path = std::env::var("BLOOM_TEST_MPV").ok().filter(|path| !path.is_empty());
    if path.is_none() { eprintln!("skipped: BLOOM_TEST_MPV is not set"); }
    path
}

fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(found) = check() { return found; }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A server with one file, and a subtitle beside it.
struct Server { file: PathBuf, subtitle: PathBuf, reports: Mutex<Vec<PlaybackReport>> }

fn stream(kind: MediaStreamKind, index: i32, language: &str) -> MediaStream { MediaStream { kind, index, language: language.into(), ..MediaStream::default() } }

impl PlaybackApi for Server {
    fn connection_id(&self) -> String { "connection".into() }
    fn playback_info(&self, _: &str) -> ApiResult<PlaybackInfo> {
        let media_streams = vec![stream(MediaStreamKind::Video, 0, ""), stream(MediaStreamKind::Audio, 1, "eng"), stream(MediaStreamKind::Audio, 2, "jpn")];
        let source = MediaSource { id: "file".into(), duration_ms: 121_000, media_streams, ..MediaSource::default() };
        Ok(PlaybackInfo { play_session_id: "session".into(), media_sources: vec![source], ..PlaybackInfo::default() })
    }
    fn additional_parts(&self, _: &str) -> ApiResult<Vec<MediaItem>> { Ok(vec![]) }
    fn descriptor(&self, request: &DescriptorRequest) -> ApiResult<PlaybackDescriptor> {
        let subtitle = PlaybackTrack { track_id: "s".into(), language: "eng".into(), is_external: true, external_url: Url::from_file_path(&self.subtitle).ok(), ..PlaybackTrack::default() };
        let mut descriptor = PlaybackDescriptor {
            media: MediaRef::new("connection", &request.item_id),
            media_version_id: request.source.id.clone(),
            playback_session_id: "session".into(),
            duration_ms: request.source.duration_ms,
            start_position_ms: request.selection.start_position_ms,
            subtitle_tracks: vec![subtitle],
            ..PlaybackDescriptor::default()
        };
        descriptor.stream.url = Url::from_file_path(&self.file).ok();
        descriptor.stream.method = PlaybackMethod::DirectPlay;
        Ok(descriptor)
    }
    fn report(&self, report: &PlaybackReport) -> PlaybackSessionLoss {
        self.reports.lock().unwrap().push(report.clone());
        PlaybackSessionLoss::None
    }
    fn chapters(&self, _: &str) -> ApiResult<Vec<Chapter>> { Ok(vec![]) }
    fn media_segments(&self, _: &str, _: &str, _: &dyn Fn(Vec<MediaSegment>)) -> ApiResult<Vec<MediaSegment>> { Ok(vec![]) }
    fn trickplay_info(&self, _: &str, _: &str) -> ApiResult<TrickplayInfo> { Ok(TrickplayInfo::default()) }
    fn trickplay_tile(&self, _: &str, _: &str, _: &TrickplayTileInfo, _: u32) -> ApiResult<Vec<u8>> { Err(NetworkError::default()) }
    fn library_of(&self, _: &str) -> ApiResult<String> { Ok("library".into()) }
    fn item(&self, _: &str) -> ApiResult<MediaItem> { Err(NetworkError::default()) }
    fn seasons(&self, _: &str) -> ApiResult<Vec<MediaItem>> { Ok(vec![]) }
    fn episodes(&self, _: &str) -> ApiResult<Vec<MediaItem>> { Ok(vec![]) }
    fn next_episode(&self, _: &str, _: &str) -> ApiResult<Option<MediaItem>> { Ok(None) }
    fn ping(&self) -> Reachability { Reachability::Unreachable }
}

struct Setup {
    player: Player,
    server: Arc<Server>,
    backend: Arc<ExternalMpvBackend>,
    timers: Timers,
    /// What mpv said and what the player said.
    heard: Arc<Mutex<Vec<BackendEvent>>>,
    events: Arc<Mutex<Vec<PlayerEvent>>>,
    _directory: TempDir,
}

/// Silence as a WAV file. The sample has no sound of its own.
fn write_silence(path: &Path, seconds: u32) {
    let (rate, size) = (8000u32, 8000 * seconds);
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(b"\x01\0\x08\0data");
    wav.extend_from_slice(&size.to_le_bytes());
    wav.resize(wav.len() + size as usize, 128);
    std::fs::write(path, wav).unwrap();
}

fn set_up(executable: String, with_sound: bool) -> Setup {
    let directory = tempfile::tempdir().unwrap();
    // The player's clock stands still unless a test moves it; mpv's side runs in real time.
    let timers = Timers::manual();
    let config = Config::open(Paths::under(directory.path()), timers.clone());
    config.set_local_seek_previews_enabled(false);
    let mut args: Vec<String> = ["--no-config", "--ao=null", "--no-terminal"].map(Into::into).into();
    if with_sound {
        for name in ["one.wav", "two.wav"] {
            let path = directory.path().join(name);
            write_silence(&path, 121);
            args.push(format!("--audio-file={}", path.display()));
        }
    }
    config.set_mpv_profile(&MpvProfile { video_output: "null".into(), hwdec_enabled: false, extra_args: args, ..MpvProfile::new("Test") });
    config.set_default_mpv_profile("Test");

    let subtitle = directory.path().join("subtitle.srt");
    std::fs::write(&subtitle, "1\n00:00:00,000 --> 00:00:05,000\nHello\n").unwrap();
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/seek-preview-h264.mkv").canonicalize().unwrap();
    let server = Arc::new(Server { file, subtitle, reports: Mutex::default() });
    let backend = Arc::new(ExternalMpvBackend::new(BackendOptions::default()));
    let heard: Arc<Mutex<Vec<BackendEvent>>> = Arc::default();
    backend.events().subscribe({ let heard = heard.clone(); move |event| heard.lock().unwrap().push(event.clone()) }).forever();
    let player = Player::new(PlayerOptions {
        api: server.clone(),
        track_preferences: TrackPreferences::at(directory.path().join("tracks.json"), timers.clone()),
        backend: backend.clone(),
        external_backend: Box::new({ let backend = backend.clone(); move || backend.clone() }),
        display: Arc::new(DisplayManager::new(Default::default(), DisplayOptions { current_refresh_rate: None, ..DisplayOptions::default() })),
        audio_output: Arc::new(AudioOutputService::new(
            AudioSettings { device: "auto".into(), device_description: String::new(), preferences: config.audio_preferences() },
            AudioOptions {
                probe: Arc::new(|device| AudioOutputCapabilities { device: device.into(), ..AudioOutputCapabilities::default() }),
                watch_system: false,
                ..AudioOptions::default()
            },
        )),
        trickplay: Arc::new(TrickplayProcessor::new(None)),
        seek_previews: Arc::new(LocalSeekPreview::new(SeekPreviewOptions { helper: vec!["/nonexistent".into()], cache_root: Some(directory.path().join("previews")), ..SeekPreviewOptions::default() })),
        config,
        timers: timers.clone(),
        notifier: Notifier::new(),
        mpv: executable,
        spawn: worker_threads(),
    })
    .unwrap();
    let events: Arc<Mutex<Vec<PlayerEvent>>> = Arc::default();
    player.events().subscribe({ let events = events.clone(); move |event| events.lock().unwrap().push(event.clone()) }).forever();
    Setup { player, server, backend, timers, heard, events, _directory: directory }
}

impl Setup {
    fn wait_for_state(&self, state: PlaybackState) {
        wait_for(&format!("{state:?}"), || { let now = self.player.state().get(); assert!(now.error.is_empty(), "{}", now.error); (now.playback == state).then_some(()) });
    }
    fn wait_for_mpv(&self, wanted: &BackendEvent) { wait_for(&format!("{wanted:?}"), || self.heard.lock().unwrap().contains(wanted).then_some(())); }
    fn wait_for_report(&self, event: Report, is: impl Fn(&PlaybackReport) -> bool) -> PlaybackReport {
        wait_for(&format!("the {event:?} report"), || self.server.reports.lock().unwrap().iter().find(|report| report.event == event && is(report)).cloned())
    }
}

#[test]
fn a_real_mpv_is_driven_from_start_to_stop() {
    let Some(executable) = mpv() else { return };
    let setup = set_up(executable, true);
    let player = &setup.player;
    player.play(PlaybackRequest { item_id: "movie".into(), is_movie: true, ..PlaybackRequest::default() });
    setup.wait_for_state(PlaybackState::Playing);
    let start = setup.wait_for_report(Report::Start, |_| true);
    assert_eq!((start.media.item_id.as_str(), start.playback_session_id.as_str(), start.audio_track_id.as_str()), ("movie", "session", "1"));

    player.seek(60.0);
    wait_for("the new position", || (player.state().get().position_seconds >= 60.0).then_some(()));
    setup.wait_for_report(Report::Progress, |report| report.position_ms >= Some(60_000));

    player.pause();
    setup.wait_for_state(PlaybackState::Paused);
    assert!(setup.wait_for_report(Report::Pause, |_| true).is_paused);

    player.set_audio_track(Some(2));
    setup.wait_for_mpv(&BackendEvent::AudioTrack(Some(2)));
    let file = player.state().get().subtitle_tracks[0].index;
    player.set_subtitle_track(Some(file));
    setup.wait_for_mpv(&BackendEvent::SubtitleTrack(Some(1)));
    wait_for("the subtitle file", || setup.events.lock().unwrap().contains(&PlayerEvent::ExternalSubtitleLoaded { index: file }).then_some(()));
    let state = player.state().get();
    assert_eq!((state.audio_track, state.subtitle_track), (Some(2), Some(file)));

    player.resume();
    setup.wait_for_state(PlaybackState::Playing);
    let before = setup.server.reports.lock().unwrap().len();
    // The regular report, with what plays now.
    setup.timers.advance(Duration::from_secs(10));
    let progress = wait_for("the regular report", || setup.server.reports.lock().unwrap().get(before..)?.iter().rfind(|report| report.event == Report::Progress).cloned());
    assert_eq!(progress.audio_track_id, "2");

    let asked = Instant::now();
    assert!(player.shutdown(Duration::from_secs(5)), "the player did not finish in time");
    assert!(asked.elapsed() < Duration::from_secs(5) && !setup.backend.is_running());
    let stops: Vec<_> = setup.server.reports.lock().unwrap().iter().filter(|report| report.event == Report::Stop).map(|report| report.position_ms).collect();
    assert!(stops.len() == 1 && stops[0] >= Some(60_000), "{stops:?}");
    assert_eq!(player.state().get().playback, PlaybackState::Idle);
}

#[test]
fn a_real_mpv_plays_a_movie_to_its_end() {
    let Some(executable) = mpv() else { return };
    let setup = set_up(executable, false);
    // Resumed shortly before the end.
    setup.player.play(PlaybackRequest { item_id: "movie".into(), is_movie: true, start_ms: 119_500, ..PlaybackRequest::default() });
    let movie = wait_for("the end", || setup.events.lock().unwrap().iter().find_map(|event| match event { PlayerEvent::AfterMovie(movie) => Some(movie.media.item_id.clone()), _ => None }));
    assert_eq!((movie.as_str(), setup.player.state().get().playback), ("movie", PlaybackState::Idle));
    setup.wait_for_report(Report::Stop, |report| report.position_ms >= Some(119_500));
    assert!(setup.player.shutdown(Duration::from_secs(5)));
}
