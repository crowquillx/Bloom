use std::time::{Duration, Instant};

use bloom_mpv::{
    AudioDevice, BackendEvent, BackendOptions, DiagnosticStage, EXTERNAL, ExternalMpvBackend, FormatFilterSupport, Launch, PlayerBackend,
    ProbeOptions, RendererKind, RuntimeProbe,
};
use bloom_rt::Timers;

use crate::support::*;

pub const TESTS: [Test; 10] = [
    ("runtime_probe_detects_enhancement_layer_support", runtime_probe_detects_enhancement_layer_support),
    ("runtime_probe_falls_back_to_dolby_vision_only", runtime_probe_falls_back_to_dolby_vision_only),
    ("runtime_probe_reports_missing_filter_options", runtime_probe_reports_missing_filter_options),
    ("runtime_probe_stage_deadline_is_bounded", runtime_probe_stage_deadline_is_bounded),
    ("runtime_probe_reports_missing_executable", runtime_probe_reports_missing_executable),
    ("runtime_probe_retries_after_failure", runtime_probe_retries_after_failure),
    ("external_backend_runtime_is_unknown_until_probed", external_backend_runtime_is_unknown_until_probed),
    ("external_backend_enumerates_audio_devices_while_idle", external_backend_enumerates_audio_devices_while_idle),
    ("a_running_player_reports_its_own_devices", a_running_player_reports_its_own_devices),
    ("diagnostics_follow_a_loaded_file", diagnostics_follow_a_loaded_file),
];

fn fake(extra: &[&str]) -> Vec<String> { ["--fake-mpv"].iter().chain(extra).map(|arg| arg.to_string()).collect() }

fn probed(options: ProbeOptions, extra: &[&str]) -> (RuntimeProbe, Log<bloom_mpv::MpvRuntimeInfo>) {
    let probe = RuntimeProbe::new(options);
    let log = Log::of(probe.finished());
    assert_quick("probe", || probe.probe(&this_program(), &fake(extra)));
    wait_until("the probe finished", || log.count(|_| true) == 1);
    (probe, log)
}

fn runtime_probe_detects_enhancement_layer_support() {
    let (probe, _) = probed(ProbeOptions::default(), &["--fake-probe=el"]);
    let info = probe.result().unwrap();
    assert_eq!(info.format_filter, FormatFilterSupport::DolbyVisionAndEnhancementLayer);
    assert_eq!(info.mpv_version.as_deref(), Some("mpv v0.42.0-269-gafd386480"));
    assert_eq!(info.libavcodec_version, Some((63, 1, 102)));
    assert_eq!(info.executable, Some(this_program().into()));
    // Probing the same executable again does nothing.
    probe.probe(&this_program(), &fake(&["--fake-probe=el"]));
    assert!(!probe.is_running());
}

fn runtime_probe_falls_back_to_dolby_vision_only() {
    let (probe, _) = probed(ProbeOptions::default(), &["--fake-probe=dv"]);
    let info = probe.result().unwrap();
    assert_eq!(info.format_filter, FormatFilterSupport::DolbyVisionOnly);
    assert_eq!(info.mpv_version.as_deref(), Some("mpv v0.41.0"));
    assert_eq!((info.libavcodec_version, info.libplacebo_version.as_deref()), (Some((62, 28, 100)), Some("v7.360.1")));
}

fn runtime_probe_reports_missing_filter_options() {
    let (probe, log) = probed(ProbeOptions::default(), &["--fake-probe=none"]);
    let info = probe.result().unwrap();
    assert_eq!(info.format_filter, FormatFilterSupport::Unsupported);
    assert!(info.mpv_version.is_some());
    assert_eq!(probe.failure(), None);
    probe.probe(&this_program(), &fake(&["--fake-probe=none"]));
    assert!(!probe.is_running());
    assert_eq!(log.count(|_| true), 1);
}

fn runtime_probe_stage_deadline_is_bounded() {
    let started = Instant::now();
    let (probe, _) = probed(ProbeOptions { stage_deadline: Duration::from_millis(150), ..Default::default() }, &["--fake-probe=hang"]);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(probe.result().unwrap().format_filter, FormatFilterSupport::Unknown);
    assert!(probe.failure().is_some());
}

fn runtime_probe_reports_missing_executable() {
    let probe = RuntimeProbe::default();
    probe.probe("bloom-definitely-missing-mpv", &[]);
    wait_until("the probe finished", || probe.result().is_some());
    assert_eq!(probe.result().unwrap().format_filter, FormatFilterSupport::Unknown);
    assert!(probe.failure().unwrap().contains("not found"));
}

fn runtime_probe_retries_after_failure() {
    let dir = TempDir::new();
    let ready = dir.file("ready");
    let args = ["--fake-probe=el", &format!("--fake-probe-ready={}", ready.display())];
    let (probe, log) = probed(ProbeOptions::default(), &args);
    assert_eq!(probe.result().unwrap().format_filter, FormatFilterSupport::Unknown);
    assert!(probe.failure().is_some());
    std::fs::write(&ready, "").unwrap();
    probe.probe(&this_program(), &fake(&args));
    assert_eq!(probe.failure(), None);
    wait_until("the second probe finished", || log.count(|_| true) == 2);
    assert_eq!(probe.result().unwrap().format_filter, FormatFilterSupport::DolbyVisionAndEnhancementLayer);
    assert_eq!(probe.failure(), None);
}

fn external_backend_runtime_is_unknown_until_probed() {
    let backend = ExternalMpvBackend::new(BackendOptions::default());
    assert!(!backend.is_running());
    let info = backend.runtime_info();
    assert_eq!((info.backend.as_str(), info.format_filter), (EXTERNAL, FormatFilterSupport::Unknown));
    assert_eq!(backend.renderer_kind(&["--vo=gpu-next".into()]), RendererKind::GpuNext);
    assert_eq!(backend.renderer_kind(&[]), RendererKind::Unknown);
}

fn devices(event: &BackendEvent) -> Option<Vec<AudioDevice>> { if let BackendEvent::AudioDevices(devices) = event { Some(devices.clone()) } else { None } }

fn external_backend_enumerates_audio_devices_while_idle() {
    let dir = TempDir::new();
    let script = dir.file("mpv");
    // Stand-in for `mpv --no-config --audio-device=help`. Another process writes it: a program that
    // a test beside this one starts would hold a file that is open here, and Linux runs no file
    // that is open for writing.
    let text = "#!/bin/sh\n[ \"$1\" = --no-config ] && [ \"$2\" = --audio-device=help ] || exit 0\n\
        echo 'List of detected audio devices:'\necho \"  'auto' (Autoselect device)\"\necho \"  'pipewire/dac' (USB DAC)\"\n";
    let written = std::process::Command::new("/bin/sh").args(["-c", "printf %s \"$1\" > \"$0\" && chmod 700 \"$0\""]).arg(&script).arg(text).status().unwrap();
    assert!(written.success());

    let backend = ExternalMpvBackend::new(BackendOptions::default());
    let log = Log::of(backend.events());
    backend.refresh_audio_devices(); // No executable yet, so nothing to run.
    backend.prepare_runtime(script.to_str().unwrap());
    backend.refresh_audio_devices();
    backend.refresh_audio_devices(); // Shares the query under way.
    wait_until("the devices arrived", || log.pick(devices).len() == 1);
    let found = log.pick(devices).remove(0);
    assert_eq!(found.len(), 2);
    assert_eq!(found[1], AudioDevice { name: "pipewire/dac".into(), description: "USB DAC".into() });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(log.pick(devices).len(), 1);
}

fn a_running_player_reports_its_own_devices() {
    let backend = ExternalMpvBackend::new(BackendOptions::default());
    let log = Log::of(backend.events());
    backend.start(Launch { executable: this_program(), args: fake(&["--fake-list-devices"]), url: "devices-media".into() });
    backend.refresh_audio_devices();
    wait_until("the live list arrived", || !log.pick(devices).is_empty());
    assert_eq!(log.pick(devices), [vec![AudioDevice { name: "live".into(), description: "Live".into() }]]);
    backend.stop();
    wait_until("mpv stopped", || !backend.is_running());
}

fn diagnostics_follow_a_loaded_file() {
    let timers = Timers::manual();
    let backend = ExternalMpvBackend::new(BackendOptions { timers: timers.clone(), ..Default::default() });
    let log = Log::of(backend.events());
    backend.start(Launch { executable: this_program(), args: fake(&["--fake-answer-properties", "--fake-file-loaded"]), url: "loaded-media".into() });
    wait_until("the file loaded", || log.count(|event| *event == BackendEvent::FileLoaded) == 1);
    let stages = || log.pick(|event| if let BackendEvent::Diagnostics { stage, properties } = event { Some((*stage, properties.contains_key("vo-passes"))) } else { None });
    timers.advance(Duration::from_millis(1499));
    assert_eq!(stages(), []);
    timers.advance(Duration::from_millis(1));
    wait_until("the first sample arrived", || stages() == [(DiagnosticStage::Startup, true)]);
    timers.advance(Duration::from_millis(6500));
    wait_until("the second sample arrived", || stages().len() == 2);
    assert_eq!(stages()[1], (DiagnosticStage::Steady, true));
    backend.request_audio_diagnostics(7);
    wait_until("the audio sample arrived", || stages().last() == Some(&(DiagnosticStage::Audio(7), false)));
    backend.stop();
    wait_until("mpv stopped", || !backend.is_running());
}
