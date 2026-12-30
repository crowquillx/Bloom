use super::*;
use bloom_mpv::audio::{AudioOptions, AudioSettings};
use bloom_rt::Signal;
use serde_json::Value;
use std::sync::atomic::AtomicBool;

#[derive(Default)]
struct Fake { events: Signal<BackendEvent>, running: AtomicBool, started: Mutex<Vec<Launch>>, sent: Mutex<Vec<Vec<Value>>> }

impl PlayerBackend for Fake {
    fn name(&self) -> &'static str { "fake" }
    fn events(&self) -> &Signal<BackendEvent> { &self.events }
    fn start(&self, launch: Launch) { self.running.store(true, Ordering::Relaxed); self.started.lock().unwrap().push(launch); }
    fn append(&self, _: &[String]) {}
    fn stop(&self) { self.running.store(false, Ordering::Relaxed); }
    fn is_running(&self) -> bool { self.running.load(Ordering::Relaxed) }
    fn send(&self, command: Vec<Value>) { self.sent.lock().unwrap().push(command); }
    fn request_audio_diagnostics(&self, _: u64) {}
    fn refresh_audio_devices(&self) {}
    fn prepare_runtime(&self, _: &str) {}
    fn runtime_info(&self) -> bloom_mpv::MpvRuntimeInfo { Default::default() }
}

fn sounds() -> (Arc<Fake>, UiSounds) {
    let fake = Arc::new(Fake::default());
    let output = Arc::new(AudioOutputService::new(AudioSettings::default(), AudioOptions::default()));
    (fake.clone(), UiSounds::new(fake, "mpv".into(), output))
}

#[test]
fn one_mpv_plays_every_sound() {
    let (fake, sounds) = sounds();
    sounds.play(0);
    assert!(fake.started.lock().unwrap().is_empty(), "silent");
    sounds.play(3);
    sounds.play(3);
    {
        let started = fake.started.lock().unwrap();
        assert_eq!(started.len(), 1);
        assert!(started[0].args.contains(&"--idle=yes".to_owned()));
        assert_eq!(std::fs::read(&started[0].url).unwrap(), SOUND);
    }
    assert!(fake.sent.lock().unwrap().is_empty(), "too soon after the first");
    std::thread::sleep(COOLDOWN * 2);
    sounds.play(4);
    let sent = fake.sent.lock().unwrap().clone();
    assert_eq!(sent.iter().map(|command| command[0].as_str().unwrap()).collect::<Vec<_>>(), ["set_property", "loadfile"]);
    sounds.stop();
    assert!(!fake.is_running());
}

#[test]
fn a_missing_mpv_is_not_tried_again() {
    let (fake, sounds) = sounds();
    sounds.play(3);
    fake.running.store(false, Ordering::Relaxed);
    fake.events.emit(BackendEvent::Error { kind: bloom_mpv::ErrorKind::Startup, message: String::new() });
    std::thread::sleep(COOLDOWN * 2);
    sounds.play(3);
    assert_eq!(fake.started.lock().unwrap().len(), 1);
}

#[test]
fn an_mpv_that_breaks_off_is_started_again_a_few_times() {
    let (fake, sounds) = sounds();
    for _ in 0..5 {
        sounds.play(3);
        if !fake.is_running() { break; }
        fake.stop();
        fake.events.emit(BackendEvent::Error { kind: bloom_mpv::ErrorKind::Playback, message: String::new() });
        std::thread::sleep(COOLDOWN * 2);
    }
    assert_eq!(fake.started.lock().unwrap().len(), MAX_FAILURES as usize);
}
