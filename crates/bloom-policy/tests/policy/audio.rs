use bloom_models::codecs::LOCAL_DECODE_CODECS;
use bloom_models::{
    AudioDeviceResolution, AudioFidelity, AudioOutputCapabilities, AudioOutputPath,
    AudioOutputPlan, AudioPassthroughMode, AudioPreferences, AudioSourceInput, AudioSourceMetadata,
    MediaStream,
};
use bloom_policy::audio::{
    AudioDevice, AudioDevices, AudioFallback, AudioFallbacks, AudioVerification, active_driver,
    device_options, mpv_arguments, next_fallback, plan, plan_with_fallbacks, resolve_device,
    selected_source, supports_exclusive, transport_codec, verify,
};
use serde_json::{Value, json};

use crate::{audio, source, subtitle};

fn codec(codec: &str) -> AudioSourceMetadata {
    AudioSourceMetadata::classify(&AudioSourceInput {
        codec,
        ..AudioSourceInput::default()
    })
}

fn pcm(codec: &str, channels: i32, channel_layout: &str) -> AudioSourceMetadata {
    AudioSourceMetadata::classify(&AudioSourceInput {
        codec,
        channels,
        channel_layout,
        ..AudioSourceInput::default()
    })
}

fn accepts(codecs: &[&str]) -> AudioOutputCapabilities {
    AudioOutputCapabilities {
        passthrough_codecs: codecs.iter().map(|codec| (*codec).to_owned()).collect(),
        evidence: "reported".into(),
        ..AudioOutputCapabilities::default()
    }
}

fn default_plan(source: &AudioSourceMetadata, output: &AudioOutputCapabilities) -> AudioOutputPlan {
    plan(source, output, &AudioPreferences::default())
}

fn passthrough(codec: &str) -> AudioOutputPlan {
    AudioOutputPlan {
        path: AudioOutputPath::Passthrough,
        passthrough_codec: codec.into(),
        ..AudioOutputPlan::default()
    }
}

fn verified(plan: &AudioOutputPlan, properties: &Value) -> AudioVerification {
    verify(plan, properties.as_object().expect("an object"))
}

fn exclusive() -> AudioPreferences {
    AudioPreferences {
        exclusive: true,
        ..AudioPreferences::default()
    }
}

fn wasapi() -> AudioOutputCapabilities {
    AudioOutputCapabilities {
        exclusive_mode_supported: true,
        evidence: "wasapi-exclusive-format-query".into(),
        ..AudioOutputCapabilities::default()
    }
}

#[test]
fn passthrough_codec_matrix() {
    // Codec, profile, spatial format; then the carrier, Atmos and DTS:X.
    for (name, profile, spatial_format, transport, atmos, dts_x) in [
        ("ac3", "", "", "ac3", false, false),
        ("eac3", "", "", "eac3", false, false),
        ("truehd", "", "", "truehd", false, false),
        ("eac3", "E-AC-3 JOC", "", "eac3", true, false),
        ("eac3", "", "DolbyAtmos", "eac3", true, false),
        ("truehd", "", "DolbyAtmos", "truehd", true, false),
        ("dts", "", "", "dts", false, false),
        ("dts", "DTS-HD MA", "", "dts-hd", false, false),
        ("dts", "DTS-HD HRA", "", "dts-hd", false, false),
        ("dts", "DTS:X", "", "dts-hd", false, true),
    ] {
        let source = AudioSourceMetadata::classify(&AudioSourceInput {
            codec: name,
            profile,
            spatial_format,
            ..AudioSourceInput::default()
        });
        assert_eq!(
            transport_codec(&source),
            Some(transport),
            "{name} {profile}"
        );

        let sent = default_plan(&source, &accepts(&[transport]));
        assert_eq!(sent.path, AudioOutputPath::Passthrough);
        assert_eq!(sent.passthrough_codec, transport);
        assert_eq!((sent.atmos_retained, sent.dts_x_retained), (atmos, dts_x));
        assert_eq!(
            sent.reason,
            "Endpoint reports encoded format support: reported"
        );

        let decoded = default_plan(&source, &accepts(&[]));
        assert_eq!(decoded.path, AudioOutputPath::Pcm);
        assert_eq!(decoded.passthrough_codec, "");
        assert_eq!(
            (decoded.atmos_retained, decoded.dts_x_retained),
            (false, false)
        );

        for plan in [sent, decoded] {
            assert!(plan.local_decode_supported);
            assert!(!plan.provider_conversion_required);
        }
    }
    assert_eq!(transport_codec(&codec(" E-AC-3 ")), Some("eac3"));
    assert_eq!(transport_codec(&codec("AC-3")), Some("ac3"));
    assert_eq!(transport_codec(&codec("flac")), None);
}

#[test]
fn pcm_plans_preserve_the_source_layout() {
    use AudioFidelity::{Lossless, Lossy};
    for (codec, channels, layout, fidelity) in [
        ("aac", 2, "stereo", Lossy),
        ("aac", 6, "5.1", Lossy),
        ("flac", 2, "stereo", Lossless),
        ("flac", 6, "5.1", Lossless),
    ] {
        let source = pcm(codec, channels, layout);
        let plan = default_plan(&source, &AudioOutputCapabilities::default());
        assert_eq!(source.fidelity, fidelity);
        assert_eq!(plan.path, AudioOutputPath::Pcm);
        assert_eq!((plan.pcm_channels, &*plan.pcm_layout), (channels, layout));
        assert!(plan.local_decode_supported);
        assert!(!plan.provider_conversion_required);
    }
}

#[test]
fn passthrough_follows_preferences_and_endpoint() {
    let ac3 = codec("ac3");
    let reported = accepts(&["ac3"]);
    let unknown = AudioOutputCapabilities::default();
    let with = |mode, codecs: &[&str]| AudioPreferences {
        mode,
        custom_codecs: codecs.iter().map(|codec| (*codec).to_owned()).collect(),
        ..AudioPreferences::default()
    };
    let disabled = plan(&ac3, &reported, &with(AudioPassthroughMode::Disabled, &[]));
    assert_eq!(disabled.path, AudioOutputPath::Pcm);
    assert_eq!(disabled.reason, "Passthrough disabled");

    // The user knows better than an endpoint that says nothing.
    let custom = plan(
        &ac3,
        &unknown,
        &with(AudioPassthroughMode::Custom, &["ac3"]),
    );
    assert_eq!(custom.path, AudioOutputPath::Passthrough);
    assert_eq!(custom.reason, "Explicit user passthrough override");
    let excluded = plan(
        &ac3,
        &unknown,
        &with(AudioPassthroughMode::Custom, &["eac3"]),
    );
    assert_eq!(excluded.path, AudioOutputPath::Pcm);
    assert_eq!(
        excluded.reason,
        "Encoded format unavailable or excluded; decode original audio locally"
    );

    let missing = AudioOutputCapabilities {
        endpoint_available: false,
        ..reported
    };
    assert_eq!(default_plan(&ac3, &missing).path, AudioOutputPath::Pcm);
    let unproven = default_plan(&ac3, &unknown);
    assert_eq!(unproven.path, AudioOutputPath::Pcm);
    assert!(!unproven.provider_conversion_required);
    assert!(unproven.reason.contains("support unknown"));
}

#[test]
fn decode_support_does_not_require_passthrough() {
    let output = AudioOutputCapabilities::default();
    for name in [
        "wmav2",
        "wmapro",
        "wmalossless",
        "mlp",
        "pcm_bluray",
        "pcm_alaw",
    ] {
        assert!(LOCAL_DECODE_CODECS.contains(&name), "{name}");
    }
    for name in LOCAL_DECODE_CODECS {
        let plan = default_plan(&codec(name), &output);
        assert!(plan.local_decode_supported, "{name}");
        assert!(!plan.provider_conversion_required, "{name}");
        assert_eq!(plan.path, AudioOutputPath::Pcm);
    }
    let unsupported = default_plan(&codec("made-up-codec"), &output);
    assert!(!unsupported.local_decode_supported);
    assert!(unsupported.provider_conversion_required);
    let absent = default_plan(&AudioSourceMetadata::default(), &output);
    assert!(!absent.local_decode_supported);
    assert!(!absent.provider_conversion_required);
}

#[test]
fn dts_hd_does_not_fall_back_to_the_dts_core() {
    let source = AudioSourceMetadata::classify(&AudioSourceInput {
        codec: "dts",
        profile: "DTS-HD MA",
        ..AudioSourceInput::default()
    });
    let plan = default_plan(&source, &accepts(&["dts"]));
    assert_eq!(plan.path, AudioOutputPath::Pcm);
    assert!(plan.local_decode_supported);
}

#[test]
fn mpv_arguments_keep_the_automatic_layout() {
    assert_eq!(
        mpv_arguments(&AudioOutputPlan::default()),
        [
            "--audio-spdif=",
            "--audio-device=auto",
            "--audio-channels=auto-safe",
            "--audio-exclusive=no",
            "--audio-fallback-to-null=yes",
        ]
    );
}

#[test]
fn verify_uses_the_runtime_format() {
    let playing = |driver: &str, format: &str| {
        json!({"current-ao": driver, "audio-codec-name": "truehd",
               "audio-out-params": {"format": format}})
    };
    let mut plan = passthrough("ac3");
    plan.atmos_retained = true;
    let actual = verified(&plan, &playing("alsa", "spdif-ac3"));
    assert!(actual.is_observable);
    assert_eq!(actual.encoded_format.as_deref(), Some("spdif-ac3"));
    assert!(actual.atmos_retained);
    assert!(!actual.differs_from_plan);

    let actual = verified(&plan, &playing("alsa", "spdif-eac3"));
    assert_eq!(actual.encoded_format.as_deref(), Some("spdif-eac3"));
    assert!(!actual.atmos_retained);
    assert!(actual.needs_pcm_fallback);
    assert!(actual.differs_from_plan);

    let mut plan = passthrough("dts-hd");
    plan.dts_x_retained = true;
    let actual = verified(&plan, &playing("alsa", "spdif-dtshd"));
    assert_eq!(actual.encoded_format.as_deref(), Some("spdif-dtshd"));
    assert!(!actual.needs_pcm_fallback);
    assert!(actual.dts_x_retained);

    let actual = verified(&plan, &playing("null", "spdif-dtshd"));
    assert_eq!(actual.encoded_format, None);
    assert!(actual.needs_pcm_fallback);

    let nothing_open = verified(&plan, &json!({"current-ao": "alsa"}));
    assert_eq!(nothing_open, AudioVerification::default());
}

#[test]
fn verify_reports_pcm_changes() {
    let source = AudioSourceMetadata {
        sample_rate: 96_000,
        ..pcm("flac", 6, "")
    };
    let planned = default_plan(&source, &AudioOutputCapabilities::default());
    let actual = verified(
        &planned,
        &json!({"current-ao": "pipewire", "audio-out-params": {
            "format": "float", "channel-count": 2, "samplerate": 48000}}),
    );
    assert!(actual.differs_from_plan);
    assert!(actual.channel_count_changed);
    assert!(actual.sample_rate_changed);
    assert!(!actual.needs_pcm_fallback);
}

#[test]
fn selected_source_uses_the_track_or_the_default() {
    let streams = vec![
        MediaStream {
            codec: "aac".into(),
            channels: 2,
            ..audio(1, "")
        },
        MediaStream {
            codec: "flac".into(),
            channels: 6,
            channel_layout: "5.1".into(),
            sample_rate: 96_000,
            is_default: true,
            ..audio(4, "")
        },
        subtitle(8, ""),
    ];
    let file = source("s", "", "", streams);
    let selected = selected_source(&file, Some(1));
    assert_eq!((&*selected.codec, selected.channels), ("aac", 2));
    for track in [Some(99), None, Some(8)] {
        let fallback = selected_source(&file, track);
        assert_eq!((&*fallback.codec, fallback.channels), ("flac", 6));
        assert_eq!(
            (&*fallback.channel_layout, fallback.sample_rate),
            ("5.1", 96_000)
        );
    }
    let none = selected_source(&source("s", "", "", vec![]), Some(1));
    assert_eq!(none, AudioSourceMetadata::default());
    assert_eq!(none.fidelity, AudioFidelity::Unknown);
}

#[test]
fn exclusive_plan_follows_preference_and_driver() {
    let (stereo, surround) = (pcm("flac", 2, "stereo"), pcm("flac", 6, "5.1"));
    let mut output = wasapi();
    let channels = |plan: AudioOutputPlan| (plan.exclusive_pcm, plan.mpv_channels);
    let is = |exclusive: bool, channels: &str| (exclusive, channels.to_owned());

    let result = plan(&stereo, &output, &exclusive());
    assert!(mpv_arguments(&result).contains(&"--audio-exclusive=yes".to_owned()));
    assert_eq!(channels(result), is(true, "stereo"));
    // Unknown layouts are left to the negotiation.
    assert_eq!(
        channels(plan(&surround, &output, &exclusive())),
        is(true, "auto")
    );
    output.pcm_layouts = vec!["stereo".into(), "5.1".into()];
    let layout = is(true, "5.1,stereo");
    assert_eq!(channels(plan(&surround, &output, &exclusive())), layout);
    // The channel count stands in for a missing layout.
    assert_eq!(
        channels(plan(&pcm("flac", 6, ""), &output, &exclusive())),
        layout
    );
    // Shared mode follows the system mixer.
    assert_eq!(
        channels(default_plan(&surround, &output)),
        is(false, "auto-safe")
    );
    // Other drivers have no exclusive mode.
    let pipewire = AudioOutputCapabilities::default();
    let result = plan(&pcm("flac", 8, "7.1"), &pipewire, &exclusive());
    assert_eq!(channels(result), is(false, "auto-safe"));
    output.endpoint_available = false;
    assert!(!plan(&stereo, &output, &exclusive()).exclusive_pcm);
}

#[test]
fn verify_reports_the_exclusive_state() {
    let planned = AudioOutputPlan {
        exclusive_pcm: true,
        ..AudioOutputPlan::default()
    };
    let open = json!({"format": "s32", "channel-count": 2});
    let state = |plan: &AudioOutputPlan, properties: Value| {
        let actual = verified(plan, &properties);
        (actual.exclusive_active, actual.exclusive_failed)
    };
    let with = |driver: &str, option: Value| json!({"current-ao": driver, "audio-exclusive": option, "audio-out-params": open});
    assert_eq!(state(&planned, with("wasapi", json!(true))), (true, false));
    assert_eq!(state(&planned, with("wasapi", json!("yes"))), (true, false));
    // A script or profile changed the option.
    assert_eq!(
        state(&planned, with("wasapi", json!(false))),
        (false, false)
    );
    let closed = json!({"current-ao": "wasapi", "audio-exclusive": true});
    assert_eq!(state(&planned, closed), (false, false));
    assert_eq!(state(&planned, with("null", json!(true))), (false, true));
    // WASAPI always opens an encoded carrier exclusively.
    let carrier = json!({"current-ao": "wasapi", "audio-out-params": {"format": "spdif-ac3"}});
    assert_eq!(state(&passthrough("ac3"), carrier), (true, false));
}

#[test]
fn falls_back_one_step_at_a_time() {
    let null = json!({"current-ao": "null", "audio-out-params": {"format": "s16"}});
    let output = AudioOutputCapabilities {
        device: "wasapi/{a}".into(),
        passthrough_codecs: vec!["ac3".into()],
        ..wasapi()
    };
    let source = pcm("ac3", 6, "5.1");
    let next = |used, available, may_reopen, output: &AudioOutputCapabilities| {
        let plan = plan_with_fallbacks(&source, output, &exclusive(), used);
        let actual = verified(&plan, &null);
        let step = next_fallback(&plan, &actual, used, available, may_reopen);
        (step, plan)
    };

    let mut used = AudioFallbacks::default();
    let (step, planned) = next(used, true, true, &output);
    assert_eq!(step, Some(AudioFallback::Pcm));
    assert_eq!(planned.path, AudioOutputPath::Passthrough);

    used.pcm = true;
    let (step, planned) = next(used, true, true, &output);
    assert_eq!(step, Some(AudioFallback::SharedMode));
    assert_eq!(
        (planned.path, planned.exclusive_pcm),
        (AudioOutputPath::Pcm, true)
    );
    assert_eq!(planned.passthrough_codec, "");
    assert_eq!(
        planned.reason,
        "Runtime rejected planned output; local PCM fallback"
    );
    // Sharing does not help a device that is gone.
    assert_eq!(
        next(used, false, true, &output).0,
        Some(AudioFallback::SystemDefault)
    );

    used.shared_mode = true;
    let (step, planned) = next(used, true, true, &output);
    assert_eq!(step, Some(AudioFallback::SystemDefault));
    assert!(!planned.exclusive_pcm);
    assert_eq!(planned.mpv_channels, "auto-safe");
    assert!(
        planned
            .reason
            .ends_with("; exclusive open failed, shared mode")
    );

    let default = AudioOutputCapabilities {
        device: "auto".into(),
        ..output
    };
    assert_eq!(
        next(used, true, true, &default).0,
        Some(AudioFallback::Reopen)
    );
    assert_eq!(next(used, true, false, &default).0, None);

    // Nothing to do while audio plays.
    let plan = AudioOutputPlan::default();
    let playing = json!({"current-ao": "alsa", "audio-out-params": {"format": "s16"}});
    let actual = verified(&plan, &playing);
    let unused = AudioFallbacks::default();
    assert_eq!(next_fallback(&plan, &actual, unused, true, true), None);
}

fn devices(devices: &[(&str, &str)]) -> Vec<AudioDevice> {
    let devices = devices.iter().map(|(name, description)| AudioDevice {
        name: (*name).into(),
        description: (*description).into(),
    });
    devices.collect()
}

fn known(list: &[AudioDevice]) -> AudioDevices<'_> {
    AudioDevices {
        list,
        is_known: true,
        ..AudioDevices::default()
    }
}

#[test]
fn a_missing_device_keeps_the_preference() {
    let list = devices(&[
        ("auto", "Autoselect device"),
        ("wasapi/{a}", "Speakers"),
        ("wasapi/{b}", "TV"),
        ("wasapi/{c}", "Headset"),
        ("wasapi/{d}", "Headset"),
    ]);
    let resolve = |preferred, label| resolve_device(preferred, label, known(&list));
    assert_eq!(resolve("auto", ""), AudioDeviceResolution::default());
    assert_eq!(resolve(" ", ""), AudioDeviceResolution::default());

    let found = resolve("wasapi/{b}", "Old name");
    assert_eq!((&*found.device, &*found.description), ("wasapi/{b}", "TV"));
    assert!(found.preferred_available);

    // Before the list is known, the preference is tried as it is.
    let early = resolve_device("wasapi/{x}", "", AudioDevices::default());
    assert_eq!(early.device, "wasapi/{x}");

    let missing = resolve("wasapi/{x}", "Receiver");
    assert_eq!(
        (&*missing.preferred, &*missing.device),
        ("wasapi/{x}", "auto")
    );
    assert!(!missing.preferred_available);

    // A changed ID is found by a unique label under the same driver.
    let renamed = resolve("wasapi/{old}", "TV");
    assert_eq!(renamed.device, "wasapi/{b}");
    assert!(renamed.rematched && renamed.preferred_available);
    for (preferred, label) in [
        ("wasapi/{old}", "Headset"),
        ("pipewire/old", "TV"),
        ("pulse/alsa_output.usb", ""),
    ] {
        let resolution = resolve(preferred, label);
        assert_eq!(resolution.device, "auto", "{preferred}");
        assert!(!resolution.preferred_available);
    }

    let failed = ["wasapi/{b}".to_owned()];
    let after_failure = AudioDevices {
        failed: &failed,
        ..known(&list)
    };
    let resolution = resolve_device("wasapi/{b}", "TV", after_failure);
    assert_eq!(resolution.device, "auto");
    assert!(!resolution.preferred_available);
    // Nor does a new ID lead back to it.
    assert_eq!(
        resolve_device("wasapi/{old}", "TV", after_failure).device,
        "auto"
    );
}

#[test]
fn options_show_the_active_driver() {
    let list = devices(&[
        ("auto", "Autoselect device"),
        ("pipewire", "Default (pipewire)"),
        ("pipewire/dac", "USB DAC"),
        ("pipewire/hdmi", "HDMI"),
        ("pulse/dac", "USB DAC"),
        ("alsa/hw:CARD=DAC", "DAC raw"),
    ]);
    // Each row is its ID, then available, selected and active.
    let rows = |preferred, label| {
        let resolution = resolve_device(preferred, label, known(&list));
        let options = device_options(&list, Some("pipewire"), &resolution, label).into_iter();
        options
            .map(|o| (o.id, [o.is_available, o.is_selected, o.is_active]))
            .collect::<Vec<_>>()
    };
    let row = |id: &str, flags| (id.to_owned(), flags);
    const IDLE: [bool; 3] = [true, false, false];
    const ACTIVE: [bool; 3] = [true, false, true];
    const CHOSEN: [bool; 3] = [true, true, true];
    const MISSING: [bool; 3] = [false, true, false];

    let hdmi = [
        row("auto", IDLE),
        row("pipewire/dac", IDLE),
        row("pipewire/hdmi", CHOSEN),
    ];
    assert_eq!(rows("pipewire/hdmi", ""), hdmi);
    let default = [
        row("auto", CHOSEN),
        row("pipewire/dac", IDLE),
        row("pipewire/hdmi", IDLE),
    ];
    assert_eq!(rows("auto", ""), default);
    // A saved device that is gone, or whose driver would bypass the sound server, keeps its row.
    for missing in ["pipewire/receiver", "alsa/hw:CARD=DAC"] {
        let expected = [
            row("auto", ACTIVE),
            row("pipewire/dac", IDLE),
            row("pipewire/hdmi", IDLE),
            row(missing, MISSING),
        ];
        assert_eq!(rows(missing, "AVR"), expected);
    }
    let resolution = resolve_device("pipewire/receiver", "AVR", known(&list));
    let options = device_options(&list, Some("pipewire"), &resolution, "AVR");
    assert_eq!(options.last().unwrap().description, "AVR");

    let renamed = [
        row("auto", IDLE),
        row("pipewire/dac", CHOSEN),
        row("pipewire/hdmi", IDLE),
    ];
    assert_eq!(rows("pipewire/old-dac", "USB DAC"), renamed);

    // The driver mpv really runs decides, not the first of the list.
    let pulse = AudioDevices {
        running_driver: "pulse",
        ..known(&list)
    };
    let resolution = resolve_device("pipewire/dac", "", pulse);
    assert_eq!(resolution.device, "auto");
    assert!(!resolution.preferred_available);
    assert!(!resolve_device("alsa/old-dac", "DAC raw", known(&list)).rematched);
}

#[test]
fn active_driver_prefers_the_running_one() {
    let list = devices(&[("auto", ""), ("pipewire", ""), ("pulse/sink", "")]);
    assert_eq!(active_driver(&list, ""), Some("pipewire"));
    assert_eq!(active_driver(&list, "pulse"), Some("pulse"));
    assert_eq!(active_driver(&list, "null"), Some("pipewire"));
    assert_eq!(active_driver(&[], ""), None);
    assert!(supports_exclusive("wasapi"));
    assert!(!supports_exclusive("pipewire"));
    assert!(!supports_exclusive("alsa"));
}
