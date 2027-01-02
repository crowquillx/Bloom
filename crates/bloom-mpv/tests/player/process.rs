use std::time::{Duration, Instant};

use bloom_mpv::{BackendEvent, DiagnosticStage, EndFileReason, Launch, PlayerProcess, ProcessEvent, ProcessOptions};
use serde_json::json;

use crate::support::*;

pub const TESTS: [Test; 18] = [
    ("replacement_waits_for_finished_without_blocking", replacement_waits_for_finished_without_blocking),
    ("stop_forgets_a_queued_replacement", stop_forgets_a_queued_replacement),
    ("graceful_stop_escalates_without_blocking", graceful_stop_escalates_without_blocking),
    ("stopping_without_ipc_terminates_at_once", stopping_without_ipc_terminates_at_once),
    ("a_replacement_does_not_wait_for_an_mpv_without_ipc", a_replacement_does_not_wait_for_an_mpv_without_ipc),
    ("dropping_does_not_block_on_a_running_process", dropping_does_not_block_on_a_running_process),
    ("kill_escalation_is_bounded", kill_escalation_is_bounded),
    ("ipc_connection_deadline_is_bounded", ipc_connection_deadline_is_bounded),
    ("ipc_reconnect_attempts_are_bounded", ipc_reconnect_attempts_are_bounded),
    ("pending_commands_are_bounded", pending_commands_are_bounded),
    ("command_larger_than_initial_write_limit_is_delivered", command_larger_than_initial_write_limit_is_delivered),
    ("batched_ipc_messages_are_fully_drained", batched_ipc_messages_are_fully_drained),
    ("disconnected_ipc_reconnects_within_deadline", disconnected_ipc_reconnects_within_deadline),
    ("malformed_ipc_is_ignored_before_valid_event", malformed_ipc_is_ignored_before_valid_event),
    ("end_file_carries_reason_and_redacted_error", end_file_carries_reason_and_redacted_error),
    ("startup_failure_and_crash_are_clear", startup_failure_and_crash_are_clear),
    ("property_snapshot_collects_replies_by_id", property_snapshot_collects_replies_by_id),
    ("handlers_may_call_back_into_the_player", handlers_may_call_back_into_the_player),
];

fn ms(value: u64) -> Duration { Duration::from_millis(value) }

fn fast_options() -> ProcessOptions {
    ProcessOptions {
        graceful_quit: ms(80), terminate: ms(80), ipc_retry: ms(15), ipc_deadline: PATIENCE, max_ipc_attempts: 1000,
        max_pending_commands: 3, max_message_bytes: 4096, max_buffered_write_bytes: 64 * 1024, ..Default::default()
    }
}

fn fake(extra: &[&str], url: &str) -> Launch {
    Launch { executable: this_program(), args: ["--fake-mpv"].iter().chain(extra).map(|arg| arg.to_string()).collect(), url: url.into() }
}

fn player(options: ProcessOptions) -> (PlayerProcess, Log<ProcessEvent>) {
    let process = PlayerProcess::new(options);
    let log = Log::of(process.events());
    (process, log)
}

fn is_connected(event: &ProcessEvent) -> bool { matches!(event, ProcessEvent::Connected(_)) }
fn is_finished(event: &ProcessEvent) -> bool { matches!(event, ProcessEvent::Finished { .. }) }
fn running(event: &ProcessEvent) -> Option<bool> { if let ProcessEvent::Backend(BackendEvent::Running(running)) = event { Some(*running) } else { None } }
fn error(event: &ProcessEvent) -> Option<String> {
    if let ProcessEvent::Backend(BackendEvent::Error { message, .. }) = event { Some(message.clone()) } else { None }
}
fn position(event: &ProcessEvent) -> Option<f64> { if let ProcessEvent::Backend(BackendEvent::Position(at)) = event { Some(*at) } else { None } }

fn stop(process: &PlayerProcess, log: &Log<ProcessEvent>) {
    process.stop();
    wait_until("mpv stopped", || !process.is_running());
    wait_until("the end was reported", || log.pick(running).last() == Some(&false));
}

fn replacement_waits_for_finished_without_blocking() {
    let dir = TempDir::new();
    let path = dir.file("launches.log");
    let log_arg = format!("--fake-log={}", path.display());
    let launches = || std::fs::read_to_string(&path).unwrap_or_default();
    let (process, log) = player(fast_options());
    process.start(fake(&[&log_arg], "first-media"));
    assert!(process.is_running());
    wait_until("the first media was opened", || launches() == "first-media\n");
    let first_endpoint = process.ipc_path();

    assert_quick("replacement start", || process.start(fake(&[&log_arg], "second-media")));
    wait_until("the replacement connected", || log.count(is_connected) == 2);
    assert_eq!(log.count(is_finished), 1);
    wait_until("the second media was opened", || launches() == "first-media\nsecond-media\n");
    assert_ne!(process.ipc_path(), first_endpoint);
    assert!(!first_endpoint.unwrap().exists());
    stop(&process, &log);
    assert_eq!(log.pick(running), [true, false, true, false]);
}

fn stop_forgets_a_queued_replacement() {
    let (process, log) = player(fast_options());
    process.start(fake(&["--fake-ignore-quit"], "first-media"));
    wait_until("IPC connected", || log.count(is_connected) == 1);
    process.start(fake(&[], "second-media"));
    stop(&process, &log);
    std::thread::sleep(ms(50));
    assert!(!process.is_running());
    assert_eq!(log.pick(running), [true, false]);
}

fn graceful_stop_escalates_without_blocking() {
    // Grace periods well above the call limit, so a blocking stop cannot pass.
    let (process, log) = player(ProcessOptions { graceful_quit: ms(1000), terminate: ms(1000), ..fast_options() });
    process.start(fake(&["--fake-ignore-quit"], "stubborn-media"));
    wait_until("IPC connected", || log.count(is_connected) == 1);
    assert_quick("stop", || process.stop());
    wait_until("mpv stopped", || !process.is_running());
    assert!(process.diagnostics().terminate_escalations >= 1);
    assert_eq!(log.pick(error), [""; 0]);
    wait_until("both states were reported", || log.pick(running).len() >= 2);
}

/// Longer than any test waits, so only a stop without a grace period can end in time.
fn patient_options() -> ProcessOptions { ProcessOptions { graceful_quit: PATIENCE * 2, ..fast_options() } }

fn stopping_without_ipc_terminates_at_once() {
    let (process, log) = player(patient_options());
    process.start(fake(&["--fake-no-ipc"], "no-ipc-media"));
    wait_until("mpv started", || log.pick(running) == [true]);
    stop(&process, &log);
    let diagnostics = process.diagnostics();
    assert_eq!((diagnostics.terminate_escalations, diagnostics.kill_escalations), (0, 0));
    assert_eq!(log.pick(error), [""; 0]);
}

fn a_replacement_does_not_wait_for_an_mpv_without_ipc() {
    let (process, log) = player(patient_options());
    process.start(fake(&["--fake-no-ipc"], "first-media"));
    wait_until("mpv started", || log.pick(running) == [true]);
    process.start(fake(&[], "second-media"));
    wait_until("the replacement connected", || log.count(is_connected) == 1);
    stop(&process, &log);
    assert_eq!(log.pick(running), [true, false, true, false]);
}

fn dropping_does_not_block_on_a_running_process() {
    let (process, log) = player(fast_options());
    process.start(fake(&["--fake-no-ipc", "--fake-ignore-terminate"], "destructor-media"));
    wait_until("mpv started", || log.pick(running) == [true]);
    assert_quick("dropping the player", || drop(process));
}

fn kill_escalation_is_bounded() {
    let (process, log) = player(fast_options());
    process.start(fake(&["--fake-ignore-quit", "--fake-ignore-terminate"], "unkillable-media"));
    wait_until("IPC connected", || log.count(is_connected) == 1);
    stop(&process, &log);
    assert!(process.diagnostics().kill_escalations >= 1);
    assert_eq!(log.pick(error), [""; 0]);
}

fn ipc_connection_deadline_is_bounded() {
    let (process, log) = player(ProcessOptions { ipc_deadline: ms(120), ..fast_options() });
    let started = Instant::now();
    process.start(fake(&["--fake-no-ipc"], "no-ipc-media"));
    wait_until("the failure was reported", || !log.pick(error).is_empty());
    assert!(started.elapsed() < ms(1000), "the IPC connection deadline was not bounded");
    assert_eq!(log.pick(error)[0], "mpv IPC connection failed: connection deadline exceeded");
    wait_until("mpv stopped", || !process.is_running());
}

fn ipc_reconnect_attempts_are_bounded() {
    let options = ProcessOptions { terminate: ms(500), ipc_deadline: ms(2000), max_ipc_attempts: 3, ..fast_options() };
    let (process, log) = player(options);
    let started = Instant::now();
    // It lingers, so its counters can still be read.
    process.start(fake(&["--fake-no-ipc", "--fake-ignore-terminate"], "attempt-limit-media"));
    wait_until("the failure was reported", || !log.pick(error).is_empty());
    assert!(started.elapsed() < ms(1000), "the reconnect attempt limit was not bounded");
    assert!(log.pick(error)[0].contains("maximum reconnect attempts"));
    assert_eq!(process.diagnostics().ipc_attempts, 3);
    wait_until("mpv stopped", || !process.is_running());
}

fn pending_commands_are_bounded() {
    let (process, log) = player(fast_options());
    process.start(fake(&["--fake-no-ipc"], "queued-command-media"));
    wait_until("mpv started", || log.pick(running) == [true]);
    process.send(vec![]);
    process.send(vec![json!(42), json!("not-a-command")]);
    for index in 0..10 { process.send(vec![json!("set_property"), json!("volume"), json!(index)]); }
    let diagnostics = process.diagnostics();
    assert_eq!((diagnostics.pending_commands, diagnostics.dropped_pending_commands), (3, 7));
    stop(&process, &log);
}

fn command_larger_than_initial_write_limit_is_delivered() {
    let (process, log) = player(ProcessOptions { max_buffered_write_bytes: 128, max_pending_commands: 16, ..fast_options() });
    process.start(fake(&["--fake-ack-commands"], "large-command-media"));
    wait_until("IPC connected", || log.count(is_connected) == 1);
    for _ in 0..6 { process.send(vec![json!("script-message"), json!("x".repeat(1024))]); }
    let acks = || log.count(|event| matches!(event, ProcessEvent::Backend(BackendEvent::ScriptMessage { name, .. }) if name == "command-ack"));
    wait_until("every command arrived", || acks() == 6);
    stop(&process, &log);
}

fn batched_ipc_messages_are_fully_drained() {
    let (process, log) = player(ProcessOptions { max_message_bytes: 512, ..fast_options() });
    process.start(fake(&["--fake-send-burst"], "burst-media"));
    wait_until("the burst arrived", || log.pick(position).len() == 100);
    assert_eq!(log.pick(position).last(), Some(&99.0));
    stop(&process, &log);
}

fn disconnected_ipc_reconnects_within_deadline() {
    let dir = TempDir::new();
    let path = dir.file("launches.log");
    let (process, log) = player(fast_options());
    // It hangs up without reading, so what opens the media has to be sent again.
    process.start(fake(&["--fake-disconnect-once", &format!("--fake-log={}", path.display())], "reconnect-media"));
    wait_until("IPC reconnected", || log.count(is_connected) == 2);
    wait_until("the media was opened", || std::fs::read_to_string(&path).is_ok_and(|text| text == "reconnect-media\n"));
    assert!(process.is_running());
    stop(&process, &log);
}

fn malformed_ipc_is_ignored_before_valid_event() {
    let (process, log) = player(fast_options());
    process.start(fake(&["--fake-send-events"], "event-media"));
    wait_until("the position arrived", || log.pick(position) == [12.5]);
    assert!(process.diagnostics().invalid_ipc_messages >= 2);
    stop(&process, &log);
}

fn end_file_carries_reason_and_redacted_error() {
    let (process, log) = player(fast_options());
    process.start(fake(&["--fake-end-file-error"], "missing-media"));
    let ended = || log.pick(|event| if let ProcessEvent::Backend(BackendEvent::PlaybackEnded { reason, detail }) = event { Some((*reason, detail.clone())) } else { None });
    wait_until("playback ended", || !ended().is_empty());
    assert_eq!(ended(), [(EndFileReason::Error, "loading failed [URL]".to_owned())]);
    stop(&process, &log);
    // The last words of a quitting mpv come before its end.
    assert_eq!(ended().len(), 2);
}

fn startup_failure_and_crash_are_clear() {
    let (process, log) = player(fast_options());
    process.start(Launch { executable: "/definitely/missing/bloom-mpv".into(), args: vec![], url: "failure-media".into() });
    wait_until("the failure was reported", || log.pick(error).len() == 1);
    assert!(log.pick(error)[0].starts_with("Failed to start mpv:"));
    wait_until("mpv is gone", || !process.is_running());
    process.start(Launch { executable: " ".into(), args: vec![], url: "x".into() });
    wait_until("the empty launch was refused", || log.pick(error).len() == 2);
    assert_eq!(log.pick(error)[1], "Cannot start mpv: executable or media URL is empty");
    process.start(fake(&["--fake-crash"], "crash-media"));
    wait_until("the crash was reported", || log.pick(error).len() == 3);
    assert!(log.pick(error)[2].starts_with("mpv process crashed:"));
}

fn property_snapshot_collects_replies_by_id() {
    let (process, log) = player(fast_options());
    process.start(fake(&["--fake-answer-properties"], "snapshot-media"));
    wait_until("IPC connected", || log.count(is_connected) == 1);
    process.request_snapshot(DiagnosticStage::Startup, &["mpv-version", "vo-passes", "hwdec-current"]);
    let snapshots = || log.pick(|event| if let ProcessEvent::Backend(BackendEvent::Diagnostics { stage, properties }) = event { Some((*stage, properties.clone())) } else { None });
    wait_until("the snapshot arrived", || snapshots().len() == 1);
    let (stage, properties) = snapshots().remove(0);
    assert_eq!(stage, DiagnosticStage::Startup);
    assert_eq!(properties["mpv-version"], "mpv v0.42.0-269-gafd386480");
    assert!(properties.contains_key("vo-passes"));
    // Failed replies are left out rather than reported as empty values.
    assert!(!properties.contains_key("hwdec-current"));
    stop(&process, &log);
}

fn handlers_may_call_back_into_the_player() {
    let process = std::sync::Arc::new(PlayerProcess::new(fast_options()));
    let log = Log::of(process.events());
    let owner = std::sync::Arc::downgrade(&process);
    process.events().subscribe(move |event| {
        let Some(process) = owner.upgrade() else { return };
        if position(event).is_some() { process.stop(); }
        if running(event) == Some(false) { assert!(!process.is_running()); }
    }).forever();
    process.start(fake(&["--fake-send-events"], "callback-media"));
    wait_until("the handler stopped playback", || log.pick(running) == [true, false]);
    assert!(!process.is_running());
}
