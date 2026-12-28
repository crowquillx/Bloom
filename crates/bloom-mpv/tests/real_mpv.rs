//! Drives a real mpv. Set `BLOOM_TEST_MPV` to its executable; without it these tests do nothing.
//! See docs/rewrite/parity/bloom-mpv.md for the command.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bloom_mpv::{
    BackendEvent, BackendOptions, DiagnosticStage, EndFileReason, ExternalMpvBackend, FormatFilterSupport, Launch, PlayerBackend, PlayerProcess,
    ProcessEvent, RuntimeProbe,
};
use serde_json::{Value, json};

fn mpv() -> Option<String> {
    let path = std::env::var("BLOOM_TEST_MPV").ok().filter(|path| !path.is_empty());
    if path.is_none() { eprintln!("skipped: BLOOM_TEST_MPV is not set"); }
    path
}

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures").join(name);
    path.canonicalize().unwrap().to_str().unwrap().to_owned()
}

fn wait_for<T>(what: &str, check: impl Fn() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(found) = check() { return found; }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn args(extra: &[&str]) -> Vec<String> {
    ["--no-config", "--vo=null", "--ao=null", "--no-terminal"].iter().chain(extra).map(|arg| arg.to_string()).collect()
}

#[test]
fn a_real_mpv_plays_seeks_and_quits() {
    let Some(executable) = mpv() else { return };
    let process = PlayerProcess::default();
    let log: Arc<Mutex<Vec<ProcessEvent>>> = Arc::default();
    let target = log.clone();
    process.events().subscribe(move |event| target.lock().unwrap().push(event.clone())).forever();
    let find = |is: &dyn Fn(&BackendEvent) -> bool| log.lock().unwrap().iter().any(|event| matches!(event, ProcessEvent::Backend(event) if is(event))).then_some(());

    // Load, paused so that nothing ends early.
    process.start(Launch { executable, args: args(&["--pause", "--title=\"Quoted title\""]), url: fixture("seek-preview-h264.mkv") });
    wait_for("the file", || find(&|event| *event == BackendEvent::FileLoaded));

    assert_eq!(log.lock().unwrap().iter().filter(|event| **event == ProcessEvent::Backend(BackendEvent::FileLoaded)).count(), 1);

    // Observed properties.
    wait_for("the pause state", || find(&|event| *event == BackendEvent::Paused(true)));
    wait_for("the duration", || find(&|event| matches!(event, BackendEvent::Duration(length) if *length > 1.0)));
    wait_for("the volume", || find(&|event| *event == BackendEvent::Volume(100)));
    wait_for("the audio devices", || find(&|event| matches!(event, BackendEvent::AudioDevices(devices) if devices.iter().any(|device| device.name == "auto"))));

    // Seek and see the position follow.
    process.send(vec![json!("seek"), json!(1.0), json!("absolute+exact")]);
    wait_for("the new position", || find(&|event| matches!(event, BackendEvent::Position(at) if (at - 1.0).abs() < 0.2)));
    process.send(vec![json!("set_property"), json!("volume"), json!(40)]);
    wait_for("the new volume", || find(&|event| *event == BackendEvent::Volume(40)));

    // Track list through a property snapshot.
    process.request_snapshot(DiagnosticStage::Startup, &["track-list", "mpv-version", "title", "no-such-property"]);
    let properties = wait_for("the snapshot", || log.lock().unwrap().iter().find_map(|event| match event {
        ProcessEvent::Backend(BackendEvent::Diagnostics { properties, .. }) => Some(properties.clone()),
        _ => None,
    }));
    let tracks = properties["track-list"].as_array().unwrap();
    assert!(tracks.iter().any(|track| track["type"] == "video" && track["codec"] == "h264"), "{tracks:?}");
    assert!(properties["mpv-version"].as_str().unwrap().starts_with("mpv "));
    assert_eq!(properties["title"], Value::from("Quoted title"));
    assert!(!properties.contains_key("no-such-property"));

    // Script messages reach every client, including this one.
    process.send(vec![json!("script-message"), json!("bloom-test"), json!("one"), json!("two")]);
    let message = BackendEvent::ScriptMessage { name: "bloom-test".into(), args: vec!["one".into(), "two".into()] };
    wait_for("the script message", || find(&|event| *event == message));

    // Quit without escalation.
    let endpoint = process.ipc_path().unwrap();
    process.stop();
    wait_for("the end of mpv", || (!process.is_running()).then_some(()));
    wait_for("the end of playback", || find(&|event| matches!(event, BackendEvent::PlaybackEnded { reason: EndFileReason::Quit, .. })));
    wait_for("the final state", || find(&|event| *event == BackendEvent::Running(false)));
    let diagnostics = process.diagnostics();
    assert_eq!((diagnostics.terminate_escalations, diagnostics.kill_escalations, diagnostics.invalid_ipc_messages), (0, 0, 0));
    assert!(log.lock().unwrap().contains(&ProcessEvent::Finished { code: Some(0), crashed: false }));
    assert!(!endpoint.exists());
}

#[test]
fn a_real_mpv_reports_failures_and_natural_ends() {
    let Some(executable) = mpv() else { return };
    let backend = ExternalMpvBackend::new(BackendOptions::default());
    let log: Arc<Mutex<Vec<BackendEvent>>> = Arc::default();
    let target = log.clone();
    backend.events().subscribe(move |event| target.lock().unwrap().push(event.clone())).forever();
    let ended = |wanted: EndFileReason| log.lock().unwrap().iter().any(|event| matches!(event, BackendEvent::PlaybackEnded { reason, .. } if *reason == wanted)).then_some(());

    backend.start(Launch { executable: executable.clone(), args: args(&[]), url: "/definitely/missing.mkv".into() });
    wait_for("the failure", || ended(EndFileReason::Error));
    wait_for("the end of mpv", || (!backend.is_running()).then_some(()));

    backend.start(Launch { executable, args: args(&["--start=-2", "--speed=4"]), url: fixture("seek-preview-h264.mkv") });
    wait_for("the end of the file", || ended(EndFileReason::Eof));
    wait_for("the end of mpv", || (!backend.is_running()).then_some(()));
    let errors: Vec<_> = log.lock().unwrap().iter().filter(|event| matches!(event, BackendEvent::Error { .. })).cloned().collect();
    assert_eq!(errors, []);
}

#[test]
fn a_real_mpv_answers_the_runtime_probe_and_lists_devices() {
    let Some(executable) = mpv() else { return };
    let probe = RuntimeProbe::default();
    probe.probe(&executable, &[]);
    let info = wait_for("the probe", || probe.result());
    assert_eq!(probe.failure(), None);
    assert!(info.mpv_version.is_some() && info.ffmpeg_version.is_some() && info.libplacebo_version.is_some() && info.libavcodec_version.is_some(), "{info:?}");
    assert_ne!(info.format_filter, FormatFilterSupport::Unknown);
    eprintln!("{info:?}");

    let backend = ExternalMpvBackend::new(BackendOptions::default());
    let devices: Arc<Mutex<usize>> = Arc::default();
    let count = devices.clone();
    backend.events().subscribe(move |event| if let BackendEvent::AudioDevices(list) = event { *count.lock().unwrap() = list.len(); }).forever();
    backend.prepare_runtime(&executable);
    backend.refresh_audio_devices();
    wait_for("the device list", || (*devices.lock().unwrap() > 0).then_some(()));
}
