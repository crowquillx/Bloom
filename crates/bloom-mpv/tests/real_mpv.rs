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

/// The command lines of the processes started with `mark` on theirs.
#[cfg(target_os = "linux")]
fn command_lines(mark: &str) -> Vec<String> {
    let read = |entry: std::fs::DirEntry| std::fs::read(entry.path().join("cmdline")).ok();
    let lines = std::fs::read_dir("/proc").unwrap().flatten().filter_map(read).map(|line| String::from_utf8_lossy(&line).into_owned());
    lines.filter(|line| line.contains(mark)).collect()
}

#[cfg(target_os = "linux")]
#[test]
fn credentials_reach_the_server_and_no_command_line() {
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;

    let Some(executable) = mpv() else { return };
    let dir = std::env::temp_dir().join(format!("bloom-real-mpv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Stands in for yt-dlp, which mpv runs when it cannot open an address.
    let (downloader, asked) = (dir.join("yt-dlp"), dir.join("asked"));
    std::fs::write(&downloader, format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n", asked.display())).unwrap();
    std::fs::set_permissions(&downloader, std::fs::Permissions::from_mode(0o700)).unwrap();

    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v.mkv?api_key=address-secret", server.local_addr().unwrap());
    let requests: Arc<Mutex<Vec<String>>> = Arc::default();
    let (seen, mark) = (requests.clone(), format!("--title=mark-{}", std::process::id()));
    let (lines, wanted) = (Arc::new(Mutex::new(Vec::new())), mark.clone());
    let found = lines.clone();
    std::thread::spawn(move || for mut socket in server.incoming().flatten() {
        let (mut request, mut chunk) = (Vec::new(), [0; 4096]);
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            let Ok(count @ 1..) = socket.read(&mut chunk) else { break };
            request.extend_from_slice(&chunk[..count]);
        }
        // mpv waits for the answer, so it is there to look at.
        found.lock().unwrap().extend(command_lines(&wanted));
        seen.lock().unwrap().push(String::from_utf8_lossy(&request).into_owned());
        let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    });

    let backend = ExternalMpvBackend::new(BackendOptions::default());
    let ended: Arc<Mutex<Vec<EndFileReason>>> = Arc::default();
    let target = ended.clone();
    backend.events().subscribe(move |event| if let BackendEvent::PlaybackEnded { reason, .. } = event { target.lock().unwrap().push(*reason); }).forever();
    let hook = format!("--script-opts-append=ytdl_hook-ytdl_path={}", downloader.display());
    let extra = [mark.as_str(), &hook, "--http-header-fields-append=Authorization: Bearer header-secret, with a comma"];
    backend.start(Launch { executable, args: args(&extra), url });
    wait_for("the failure", || ended.lock().unwrap().contains(&EndFileReason::Error).then_some(()));
    // It started idle, yet it does not stay.
    wait_for("the end of mpv", || (!backend.is_running()).then_some(()));

    let requests = requests.lock().unwrap();
    assert!(requests[0].contains("api_key=address-secret") && requests[0].contains("Authorization: Bearer header-secret, with a comma"), "{requests:?}");
    let lines = lines.lock().unwrap();
    assert!(!lines.is_empty() && lines.iter().all(|line| !line.contains("secret")), "{lines:?}");
    let asked = std::fs::read_to_string(&asked).unwrap_or_default();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(asked, "", "mpv ran a downloader");
}
