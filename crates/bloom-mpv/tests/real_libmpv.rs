//! Drives a real libmpv through the embedded backend. Set `BLOOM_LIBMPV` to the library; without it
//! these tests do nothing. The engine is the same one the Windows backend uses.
#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bloom_mpv::{
    BackendEvent, BackendKind, BackendOptions, DiagnosticStage, EndFileReason, ErrorKind, FormatFilterSupport, LINUX_LIBMPV, Launch, PlayerBackend,
    RendererKind, VideoOutput, Viewport, create_kind,
};
use serde_json::json;

type Log = Arc<Mutex<Vec<BackendEvent>>>;

fn backend() -> Option<(Arc<dyn PlayerBackend>, Log)> {
    if std::env::var_os("BLOOM_LIBMPV").is_none() { eprintln!("skipped: BLOOM_LIBMPV is not set"); return None; }
    let backend = create_kind(BackendKind::LinuxLibmpv, BackendOptions::default());
    assert_eq!(backend.name(), LINUX_LIBMPV);
    let log = Log::default();
    let target = log.clone();
    backend.events().subscribe(move |event| target.lock().unwrap().push(event.clone())).forever();
    Some((backend, log))
}

fn launch(name: &str, extra: &[&str]) -> Launch {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures").join(name);
    let args = ["--ao=null", "--config=no"].iter().chain(extra).map(|arg| arg.to_string()).collect();
    Launch { executable: String::new(), args, url: path.to_str().unwrap().to_owned() }
}

fn wait_for<T>(what: &str, check: impl Fn() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(found) = check() { return found; }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn seen(log: &Log, is: impl Fn(&BackendEvent) -> bool) -> Option<()> { log.lock().unwrap().iter().any(is).then_some(()) }
fn running(log: &Log) -> Vec<bool> { log.lock().unwrap().iter().filter_map(|event| if let BackendEvent::Running(on) = event { Some(*on) } else { None }).collect() }
fn stopped(backend: &Arc<dyn PlayerBackend>, log: &Log) {
    wait_for("the end", || (!backend.is_running() && running(log).last() == Some(&false)).then_some(()));
}

#[test]
fn it_renders_seeks_and_stops() {
    let Some((backend, log)) = backend() else { return };
    assert_eq!((backend.video_output(), backend.renderer_kind(&["--vo=gpu-next".into()])), (VideoOutput::Frames, RendererKind::LibmpvRenderApi));
    backend.set_viewport(Viewport { width: 160.0, height: 90.0, scale: 2.0, ..Default::default() });
    let started = Instant::now();
    backend.start(launch("seek-preview-h264.mkv", &["--pause", "--vf-append=@test:format=gamma=bt.1886", "--vo=gpu"]));
    assert!(backend.is_running());
    // Sent before the core exists.
    backend.send(vec![json!("set_property"), json!("volume"), json!(35)]);
    assert!(started.elapsed() < Duration::from_millis(250), "start blocked the caller");

    wait_for("the file", || seen(&log, |event| *event == BackendEvent::FileLoaded));
    wait_for("the volume", || seen(&log, |event| *event == BackendEvent::Volume(35)));
    let frames = backend.frames().unwrap();
    let frame = wait_for("a frame", || frames.get());
    assert_eq!((frame.width, frame.height, frame.rgba.len()), (320, 180, 320 * 180 * 4));
    assert!(frame.rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
    assert!(frame.rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[..3] != frame.rgba[..3]), "the picture is one flat colour");

    backend.set_viewport(Viewport { width: 100.0, height: 100.0, scale: 1.0, ..Default::default() });
    wait_for("the resized frame", || frames.get().filter(|frame| (frame.width, frame.height) == (100, 100)));
    backend.set_viewport(Viewport { width: 1.0, height: 100.0, scale: 1.0, ..Default::default() });

    backend.send(vec![json!("seek"), json!(1.0), json!("absolute+exact")]);
    wait_for("the new position", || seen(&log, |event| matches!(event, BackendEvent::Position(at) if (at - 1.0).abs() < 0.2)));
    backend.send(vec![json!("script-message"), json!("bloom-test"), json!("one")]);
    wait_for("the message", || seen(&log, |event| *event == BackendEvent::ScriptMessage { name: "bloom-test".into(), args: vec!["one".into()] }));

    let info = backend.runtime_info();
    assert!(info.mpv_version.is_some() && info.client_api.is_some_and(|(major, _)| major == 2) && info.library.is_some(), "{info:?}");
    assert_ne!(info.format_filter, FormatFilterSupport::Unknown);

    // Sampled 1.5 s after the file loaded.
    let sample = |wanted| wait_for("the diagnostics", || log.lock().unwrap().iter().find_map(|event| match event {
        BackendEvent::Diagnostics { stage, properties } if *stage == wanted => Some(properties.clone()),
        _ => None,
    }));
    let properties = sample(DiagnosticStage::Startup);
    // Newer versions hold hardware decoders in a list.
    assert!(properties["current-vo"] == "libmpv" && [json!("no"), json!(["no"])].contains(&properties["options/hwdec"]), "{properties:?}");
    assert_eq!(properties["vf"][0]["label"], "test");
    assert!(properties["track-list"].as_array().unwrap().iter().any(|track| track["codec"] == "h264"));
    backend.request_audio_diagnostics(3);
    assert!(sample(DiagnosticStage::Audio(3)).contains_key("audio-spdif"));

    let started = Instant::now();
    backend.stop();
    assert!(started.elapsed() < Duration::from_millis(250), "stop blocked the caller");
    stopped(&backend, &log);
    assert_eq!(running(&log), [true, false]);
    assert!(frames.get().is_none());
    assert_eq!(seen(&log, |event| matches!(event, BackendEvent::PlaybackEnded { .. } | BackendEvent::Error { .. })), None);
}

#[test]
fn it_survives_a_stop_from_the_end_handler() {
    let Some((backend, log)) = backend() else { return };
    let owner = Arc::downgrade(&backend);
    backend.events().subscribe(move |event| if let (BackendEvent::PlaybackEnded { .. }, Some(backend)) = (event, owner.upgrade()) { backend.stop(); }).forever();
    backend.start(launch("missing.mkv", &[]));
    stopped(&backend, &log);
    let ends: Vec<_> = log.lock().unwrap().iter().filter(|event| matches!(event, BackendEvent::PlaybackEnded { .. })).cloned().collect();
    assert!(matches!(&ends[..], [BackendEvent::PlaybackEnded { reason: EndFileReason::Error, detail }] if !detail.is_empty()), "{ends:?}");
}

#[test]
fn a_replacement_waits_for_the_running_core() {
    let Some((backend, log)) = backend() else { return };
    backend.start(launch("seek-preview-h264.mkv", &["--pause"]));
    wait_for("the first file", || seen(&log, |event| *event == BackendEvent::FileLoaded));
    backend.start(launch("seek-preview-h264.mkv", &["--start=-1", "--speed=4"]));
    wait_for("the end of the second file", || seen(&log, |event| matches!(event, BackendEvent::PlaybackEnded { reason: EndFileReason::Eof, .. })));
    stopped(&backend, &log);
    assert_eq!(running(&log), [true, false, true, false]);

    // Replacing the entry inside one core keeps that core.
    log.lock().unwrap().clear();
    let next = launch("seek-preview-h264.mkv", &["--pause"]);
    backend.start(next.clone());
    wait_for("the third file", || seen(&log, |event| *event == BackendEvent::FileLoaded));
    backend.send(vec![json!("loadfile"), json!(next.url), json!("replace")]);
    wait_for("the reloaded file", || (log.lock().unwrap().iter().filter(|event| **event == BackendEvent::FileLoaded).count() == 2).then_some(()));
    assert_eq!(running(&log), [true]);
    // Dropping a playing backend ends it too.
    drop(backend);
    assert_eq!(seen(&log, |event| matches!(event, BackendEvent::Error { kind: ErrorKind::Playback, .. })), None);
}

#[test]
fn it_lists_audio_devices_while_idle() {
    let Some((backend, log)) = backend() else { return };
    backend.refresh_audio_devices();
    backend.refresh_audio_devices();
    let devices = wait_for("the devices", || log.lock().unwrap().iter().find_map(|event| if let BackendEvent::AudioDevices(devices) = event { Some(devices.clone()) } else { None }));
    assert_eq!(devices[0].name, "auto");
    backend.prepare_runtime("");
    wait_for("the runtime", || seen(&log, |event| *event == BackendEvent::RuntimeInfo));
    assert_ne!(backend.runtime_info().format_filter, FormatFilterSupport::Unknown);
}
