use super::*;
use crate::api::ApiResult;
use bloom_config::Paths;
use bloom_models::NetworkError;

#[derive(Clone, Debug, PartialEq)]
enum Did { Play { bytes: usize, volume: f64, repeat: bool }, Volume(f64), Repeat(bool), Stop }

#[derive(Default)]
struct FakeAudio { did: Mutex<Vec<Did>>, events: Signal<ThemeAudioEvent> }

impl ThemeAudio for FakeAudio {
    fn play(&self, source: ThemeSource, volume: f64, repeat: bool) {
        let bytes = match source { ThemeSource::Url(_) => 0, ThemeSource::Bytes(bytes) => bytes.len() };
        self.did.lock().unwrap().push(Did::Play { bytes, volume, repeat });
    }
    fn set_volume(&self, volume: f64) { self.did.lock().unwrap().push(Did::Volume(volume)); }
    fn set_repeat(&self, repeat: bool) { self.did.lock().unwrap().push(Did::Repeat(repeat)); }
    fn stop(&self) { self.did.lock().unwrap().push(Did::Stop); }
    fn events(&self) -> &Signal<ThemeAudioEvent> { &self.events }
}

#[derive(Default)]
struct FakeApi { single_use: bool, no_songs: bool, song: Vec<u8>, asked: Mutex<Vec<String>> }

impl ThemeSongApi for FakeApi {
    fn theme_songs(&self, series_id: &str) -> ApiResult<ThemeSongs> {
        self.asked.lock().unwrap().push(series_id.into());
        let urls = if self.no_songs { vec![] } else { vec![Url::parse("http://server.test/theme").unwrap()] };
        Ok(ThemeSongs { urls, single_use: self.single_use })
    }
    fn download_theme(&self, _: &Url, _: usize, _: Duration) -> ApiResult<Vec<u8>> {
        if self.song.is_empty() { Err(NetworkError::default()) } else { Ok(self.song.clone()) }
    }
}

struct Fixture { player: ThemeSongPlayer, audio: Arc<FakeAudio>, api: Arc<FakeApi>, config: Config, timers: Timers, _directory: tempfile::TempDir }

fn fixture(api: FakeApi) -> Fixture {
    let (directory, timers) = (tempfile::tempdir().unwrap(), Timers::manual());
    let config = Config::open(Paths::under(directory.path()), timers.clone());
    config.set_theme_song_volume(2);
    let (audio, api) = (Arc::new(FakeAudio::default()), Arc::new(api));
    let player = ThemeSongPlayer::new(api.clone(), audio.clone(), config.clone(), timers.clone(), Executor::inline(), Notifier::new());
    Fixture { player, audio, api, config, timers, _directory: directory }
}

impl Fixture {
    fn did(&self) -> Vec<Did> { std::mem::take(&mut self.audio.did.lock().unwrap()) }
    fn asked(&self) -> usize { self.api.asked.lock().unwrap().len() }
    fn state(&self) -> ThemeSongState { self.player.state().get() }
}

const PLAYS: Did = Did::Play { bytes: 0, volume: 0.35, repeat: false };

#[test]
fn plays_a_series_once_and_fades_out() {
    let f = fixture(FakeApi::default());
    f.player.play("s1");
    assert_eq!(f.did(), [PLAYS]);
    f.player.play("s1");
    assert_eq!((f.did().len(), f.asked()), (0, 1), "the same song goes on");
    f.player.play("s2");
    assert_eq!(f.did(), [Did::Stop, PLAYS]);
    assert_eq!(f.state().series_id, "s2");

    f.player.fade_out_and_stop();
    f.timers.advance(Duration::from_millis(210));
    let steps = f.did();
    assert!(steps.len() == 7 && matches!(steps[6], Did::Volume(volume) if volume < 0.06), "{steps:?}");
    f.timers.advance(FADE);
    assert_eq!(f.did().last(), Some(&Did::Stop));
    assert_eq!(f.state(), ThemeSongState::default());
}

#[test]
fn follows_volume_and_repeat_settings() {
    let f = fixture(FakeApi::default());
    f.config.set_theme_song_loop(true);
    f.player.play("s1");
    assert_eq!(f.did(), [Did::Play { bytes: 0, volume: 0.35, repeat: true }]);
    f.config.set_theme_song_volume(4);
    f.config.set_theme_song_loop(false);
    assert_eq!(f.did(), [Did::Volume(0.75), Did::Repeat(false)]);
    f.config.set_theme_song_volume(0);
    assert_eq!(f.did(), [Did::Stop]);
    f.player.play("s1");
    assert_eq!((f.did().len(), f.asked()), (0, 1), "turned off: nothing is looked up");
}

#[test]
fn a_video_silences_it_at_once() {
    let f = fixture(FakeApi::default());
    f.player.play("s1");
    f.player.set_player(&PlayerState { is_active: true, ..PlayerState::default() });
    assert_eq!(f.did(), [PLAYS, Did::Stop]);
    f.player.play("s1");
    assert!(f.did().is_empty(), "and none starts over the video");
    f.player.set_player(&PlayerState::default());
    f.player.play("s1");
    assert_eq!(f.did(), [PLAYS]);
}

#[test]
fn single_use_songs_are_downloaded_and_asked_for_again_to_repeat() {
    let f = fixture(FakeApi { single_use: true, song: vec![1, 2, 3], ..FakeApi::default() });
    f.config.set_theme_song_loop(true);
    f.player.play("s1");
    let plays = Did::Play { bytes: 3, volume: 0.35, repeat: false };
    assert_eq!(f.did(), std::slice::from_ref(&plays));
    f.audio.events.emit(ThemeAudioEvent::Ended);
    assert_eq!(f.asked(), 2);
    assert_eq!(f.did(), [Did::Stop, plays]);
    f.config.set_theme_song_loop(false);
    f.did();
    f.audio.events.emit(ThemeAudioEvent::Ended);
    assert_eq!(f.asked(), 2);
    assert!(!f.state().is_playing);
}

#[test]
fn nothing_plays_without_a_usable_song() {
    for api in [FakeApi { no_songs: true, ..FakeApi::default() }, FakeApi { single_use: true, ..FakeApi::default() }, FakeApi { single_use: true, song: vec![0; MAX_BYTES + 1], ..FakeApi::default() }] {
        let f = fixture(api);
        f.player.play("s1");
        assert!(f.did().is_empty());
        assert_eq!(f.state(), ThemeSongState::default());
    }
}

#[test]
fn mpv_hears_the_same_loudness() {
    assert_eq!(mpv_volume(1.0), 100.0);
    assert_eq!(mpv_volume(0.35), 70.5);
    assert_eq!(mpv_volume(0.0), 0.0);
}

#[derive(Default)]
struct FakeMpv { events: Signal<BackendEvent>, started: Mutex<Vec<Launch>>, sent: Mutex<Vec<Vec<serde_json::Value>>> }

impl PlayerBackend for FakeMpv {
    fn name(&self) -> &'static str { "fake" }
    fn events(&self) -> &Signal<BackendEvent> { &self.events }
    fn start(&self, launch: Launch) { self.started.lock().unwrap().push(launch); }
    fn append(&self, _: &[String]) {}
    fn stop(&self) {}
    fn is_running(&self) -> bool { !self.started.lock().unwrap().is_empty() }
    fn send(&self, command: Vec<serde_json::Value>) { self.sent.lock().unwrap().push(command); }
    fn request_audio_diagnostics(&self, _: u64) {}
    fn refresh_audio_devices(&self) {}
    fn prepare_runtime(&self, _: &str) {}
    fn runtime_info(&self) -> bloom_mpv::MpvRuntimeInfo { Default::default() }
}

#[test]
fn a_song_moves_to_another_output() {
    use bloom_mpv::audio::{AudioOptions, AudioSettings};
    let output = Arc::new(AudioOutputService::new(AudioSettings::default(), AudioOptions::default()));
    let device = |name: &str| bloom_policy::audio::AudioDevice { name: name.into(), description: name.into() };
    output.set_devices(vec![device("auto"), device("pipewire/tv"), device("pipewire/desk")]);
    let mpv = Arc::new(FakeMpv::default());
    let audio = MpvThemeAudio::new(mpv.clone(), "mpv".into(), output.clone());
    let choose = |name: &str| output.set_settings(AudioSettings { device: name.into(), ..AudioSettings::default() });
    choose("pipewire/tv");
    assert!(mpv.sent.lock().unwrap().is_empty(), "nothing plays yet");
    audio.play(ThemeSource::Url(Url::parse("http://server.test/theme").unwrap()), 0.35, false);
    assert!(mpv.started.lock().unwrap()[0].args.contains(&"--audio-device=pipewire/tv".to_owned()));
    choose("pipewire/desk");
    assert_eq!(*mpv.sent.lock().unwrap(), [vec![json!("set_property"), json!("audio-device"), json!("pipewire/desk")]]);
}
