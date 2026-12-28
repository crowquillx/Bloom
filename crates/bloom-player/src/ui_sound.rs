//! The short sound on moving, selecting and going back, played by a picture-less mpv that waits
//! between sounds. mpv lets go of the audio device whenever it waits.

use crate::theme_song::mpv_volume;
use bloom_mpv::audio::AudioOutputService;
use bloom_mpv::{BackendEvent, Launch, PlayerBackend};
use bloom_rt::Subscription;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SOUND: &[u8] = include_bytes!("../assets/ui.opus");
const LEVELS: [f64; 5] = [0.0, 0.20, 0.35, 0.55, 0.75];
/// Keys pressed together make one sound.
const COOLDOWN: Duration = Duration::from_millis(35);

pub struct UiSounds {
    backend: Arc<dyn PlayerBackend>,
    executable: String,
    output: Arc<AudioOutputService>,
    inner: Mutex<Inner>,
    /// Without a working mpv no more is tried until Bloom starts again.
    broken: Arc<AtomicBool>,
    _events: Subscription,
}

#[derive(Default)]
struct Inner { file: Option<tempfile::NamedTempFile>, last: Option<Instant>, device: String }

impl UiSounds {
    /// `backend` must be one of its own, not the video player's.
    pub fn new(backend: Arc<dyn PlayerBackend>, executable: String, output: Arc<AudioOutputService>) -> Self {
        let broken = Arc::new(AtomicBool::new(false));
        let failed = broken.clone();
        let events = backend.events().subscribe(move |event| if matches!(event, BackendEvent::Error { .. }) { failed.store(true, Ordering::Relaxed); });
        Self { backend, executable, output, inner: Mutex::default(), broken, _events: events }
    }

    /// `level` is the setting, from 0 (silent) to 4.
    pub fn play(&self, level: usize) {
        let volume = LEVELS[level.min(LEVELS.len() - 1)];
        if volume <= 0.0 || self.broken.load(Ordering::Relaxed) { return; }
        let mut inner = self.inner.lock().unwrap();
        if inner.last.is_some_and(|last| last.elapsed() < COOLDOWN) { return; }
        inner.last = Some(Instant::now());
        if inner.file.is_none() {
            inner.file = tempfile::Builder::new().prefix("bloom-sound-").suffix(".opus").tempfile().and_then(|file| { std::fs::write(file.path(), SOUND)?; Ok(file) }).ok();
        }
        let Some(url) = inner.file.as_ref().map(|file| file.path().to_string_lossy().into_owned()) else { return };
        let (volume, device) = (mpv_volume(volume), self.output.device_resolution().device);
        if self.backend.is_running() {
            self.backend.send(vec![json!("set_property"), json!("volume"), json!(volume)]);
            if inner.device != device { self.backend.send(vec![json!("set_property"), json!("audio-device"), json!(device)]); }
            self.backend.send(vec![json!("loadfile"), json!(url), json!("replace")]);
        } else {
            let args = ["--no-config", "--no-video", "--force-window=no", "--no-terminal", "--idle=yes", "--audio-exclusive=no"].into_iter().map(str::to_owned)
                .chain([format!("--volume={volume}"), format!("--audio-device={device}")]).collect();
            self.backend.start(Launch { executable: self.executable.clone(), args, url });
        }
        inner.device = device;
    }

    /// Ends the waiting mpv; the next sound starts one again.
    pub fn stop(&self) { if self.backend.is_running() { self.backend.stop(); } }
}

#[cfg(test)]
mod tests;
