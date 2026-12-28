//! How audio leaves the machine: PCM or passthrough, which device, and what to do when mpv could
//! not open what was planned. See `docs/audio.md`.

use bloom_models::{
    AudioDeviceResolution, AudioOutputCapabilities, AudioOutputPath, AudioOutputPlan,
    AudioPassthroughMode, AudioPreferences, AudioSourceMetadata, MediaSource, MediaStreamKind,
};

use crate::properties::{Properties, flag, number, object, text};

/// mpv resolves this name itself.
const AUTO: &str = "auto";

/// Codecs the bundled mpv decodes, as providers are told.
#[rustfmt::skip]
pub const LOCAL_DECODE_CODECS: [&str; 46] = [
    "aac", "aac_latm", "ac3", "eac3", "dts", "dts-hd", "truehd", "mlp",
    "flac", "alac", "ape", "wavpack", "tta", "tak", "shorten",
    "opus", "vorbis", "speex", "mp1", "mp2", "mp3", "wmav1", "wmav2",
    "wmapro", "wmalossless", "wmavoice", "atrac3", "atrac3plus",
    "pcm_alaw", "pcm_mulaw", "pcm_bluray", "pcm_dvd", "pcm_s8", "pcm_u8",
    "pcm_s16le", "pcm_s16be", "pcm_s24le", "pcm_s24be", "pcm_s32le",
    "pcm_s32be", "pcm_s64le", "pcm_s64be", "pcm_f32le", "pcm_f32be",
    "pcm_f64le", "pcm_f64be",
];

/// The name mpv's `audio-spdif` knows a source by, when it can be sent undecoded.
pub fn transport_codec(source: &AudioSourceMetadata) -> Option<&'static str> {
    let profile = source.profile.to_lowercase();
    match source.codec.trim().to_lowercase().as_str() {
        "ac3" | "ac-3" => Some("ac3"),
        "eac3" | "e-ac-3" | "e-ac3" => Some("eac3"),
        "truehd" => Some("truehd"),
        "dts-hd" | "dtshd" | "dts_hd_ma" | "dts-hd ma" | "dts-hd hra" | "dts:x" => Some("dts-hd"),
        "dts" => {
            let is_hd = source.dts_x || ["hd", "ma", "hra"].iter().any(|p| profile.contains(p));
            Some(if is_hd { "dts-hd" } else { "dts" })
        }
        _ => None,
    }
}

/// How to send one source to one endpoint.
pub fn plan(
    source: &AudioSourceMetadata,
    output: &AudioOutputCapabilities,
    preferences: &AudioPreferences,
) -> AudioOutputPlan {
    let transport = transport_codec(source);
    let codec = source.codec.trim().to_lowercase();
    let exclusive_pcm =
        preferences.exclusive && output.exclusive_mode_supported && output.endpoint_available;
    let local_decode_supported =
        LOCAL_DECODE_CODECS.contains(&codec.as_str()) || transport.is_some() || codec == "pcm";
    let mut plan = AudioOutputPlan {
        source: source.clone(),
        device: output.device.clone(),
        pcm_channels: source.channels,
        pcm_layout: source.channel_layout.clone(),
        mpv_channels: mpv_channels(source, output, exclusive_pcm),
        exclusive_pcm,
        local_decode_supported,
        // Not knowing the codec is no evidence that the server must convert it.
        provider_conversion_required: !codec.is_empty() && !local_decode_supported,
        ..AudioOutputPlan::default()
    };
    let transport = match transport {
        _ if !output.endpoint_available => {
            Err("Selected endpoint unavailable; local decode with null/fallback output")
        }
        _ if preferences.mode == AudioPassthroughMode::Disabled => Err("Passthrough disabled"),
        None => Err("PCM output for locally decoded audio"),
        Some(transport) => Ok(transport),
    };
    let transport = match transport {
        Ok(transport) => transport,
        Err(reason) => {
            plan.reason = reason.into();
            return plan;
        }
    };
    let is_custom = preferences.mode == AudioPassthroughMode::Custom;
    let allowed = if is_custom {
        &preferences.custom_codecs
    } else {
        &output.passthrough_codecs
    };
    if allowed.iter().any(|codec| codec == transport) {
        plan.path = AudioOutputPath::Passthrough;
        plan.passthrough_codec = transport.into();
        plan.atmos_retained = source.atmos && matches!(transport, "eac3" | "truehd");
        plan.dts_x_retained = source.dts_x && transport == "dts-hd";
        plan.reason = if is_custom {
            "Explicit user passthrough override".into()
        } else {
            format!(
                "Endpoint reports encoded format support: {}",
                output.evidence
            )
        };
    } else {
        plan.reason = if output.evidence == "unknown" && !is_custom {
            "Encoded endpoint support unknown; decode original audio locally".into()
        } else {
            "Encoded format unavailable or excluded; decode original audio locally".into()
        };
    }
    plan
}

/// mpv's `audio-channels`. Shared mode follows the system mixer's layout.
fn mpv_channels(
    source: &AudioSourceMetadata,
    output: &AudioOutputCapabilities,
    exclusive: bool,
) -> String {
    let layout = match (source.channel_layout.as_str(), source.channels) {
        ("", 6) => "5.1",
        ("", 8) => "7.1",
        (layout, _) => layout,
    };
    match source.channels {
        1 => "mono".into(),
        2 => "stereo".into(),
        _ if !exclusive => "auto-safe".into(),
        // The endpoint took this layout when asked; stereo stays the fallback.
        _ if !layout.is_empty() && output.pcm_layouts.iter().any(|known| known == layout) => {
            format!("{layout},stereo")
        }
        // mpv then tries each layout on the driver. `auto-safe` would force stereo, since
        // exclusive mode has no system mixer.
        _ => "auto".into(),
    }
}

/// The plan as the names and values of mpv options, which are also its properties.
pub fn mpv_options(plan: &AudioOutputPlan) -> [(&'static str, String); 5] {
    let exclusive = if plan.exclusive_pcm { "yes" } else { "no" };
    [
        ("audio-spdif", plan.passthrough_codec.clone()),
        ("audio-device", plan.device.clone()),
        ("audio-channels", plan.mpv_channels.clone()),
        ("audio-exclusive", exclusive.into()),
        ("audio-fallback-to-null", "yes".into()),
    ]
}

/// The plan as mpv arguments.
pub fn mpv_arguments(plan: &AudioOutputPlan) -> Vec<String> {
    let options = mpv_options(plan).into_iter();
    options
        .map(|(name, value)| format!("--{name}={value}"))
        .collect()
}

/// What is known about the selected audio track, else about the file's default or first one.
pub fn selected_source(source: &MediaSource, track: Option<i32>) -> AudioSourceMetadata {
    let streams = || {
        let streams = source.media_streams.iter();
        streams.filter(|stream| stream.kind == MediaStreamKind::Audio)
    };
    streams()
        .find(|stream| Some(stream.index) == track)
        .or_else(|| streams().rfind(|stream| stream.is_default))
        .or_else(|| streams().next())
        .map(AudioSourceMetadata::from_stream)
        .unwrap_or_default()
}

/// What mpv opened, compared with the plan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioVerification {
    /// mpv reported an open output.
    pub is_observable: bool,
    /// mpv plays into nothing: the device could not be opened.
    pub is_null_output: bool,
    /// Such as `spdif-ac3`, when the audio leaves undecoded.
    pub encoded_format: Option<String>,
    /// Sent on in the carrier. Whether the receiver uses it is not visible here.
    pub atmos_retained: bool,
    /// Like `atmos_retained`.
    pub dts_x_retained: bool,
    pub channel_count_changed: bool,
    pub sample_rate_changed: bool,
    pub differs_from_plan: bool,
    pub needs_pcm_fallback: bool,
    pub exclusive_active: bool,
    pub exclusive_failed: bool,
}

/// Compares the plan with mpv's audio properties.
pub fn verify(plan: &AudioOutputPlan, properties: &Properties) -> AudioVerification {
    let nothing = Properties::new();
    let output = object(properties, "audio-out-params").unwrap_or(&nothing);
    let format = text(output, "format");
    let driver = text(properties, "current-ao");
    let is_observable = !format.is_empty() && !driver.is_empty();
    let is_null_output = driver == "null";
    let is_encoded = is_observable && !is_null_output && format.starts_with("spdif-");
    let carrier = match plan.passthrough_codec.as_str() {
        "dts-hd" => "spdif-dtshd".to_owned(),
        codec => format!("spdif-{codec}"),
    };
    let is_planned_carrier = is_encoded && format == carrier;
    let wants_passthrough = plan.path == AudioOutputPath::Passthrough;
    let changed = |planned: i32, name| {
        let actual = number(output, name);
        let is_pcm = is_observable && !is_encoded;
        is_pcm && planned > 0 && actual > 0.0 && actual != f64::from(planned)
    };
    let channel_count_changed = changed(plan.pcm_channels, "channel-count");
    let sample_rate_changed = changed(plan.source.sample_rate, "samplerate");
    let exclusive_option = match properties.get("audio-exclusive") {
        Some(serde_json::Value::String(value)) => value == "yes",
        _ => flag(properties, "audio-exclusive"),
    };
    AudioVerification {
        is_observable,
        is_null_output,
        atmos_retained: is_planned_carrier && plan.atmos_retained,
        dts_x_retained: is_planned_carrier && plan.dts_x_retained,
        channel_count_changed,
        sample_rate_changed,
        differs_from_plan: is_null_output
            || channel_count_changed
            || sample_rate_changed
            || (is_observable
                && (wants_passthrough != is_planned_carrier || (!wants_passthrough && is_encoded))),
        needs_pcm_fallback: wants_passthrough
            && (is_null_output || (is_observable && !is_planned_carrier)),
        // mpv's WASAPI output never falls back to shared mode by itself, and always opens an
        // encoded carrier exclusively.
        exclusive_active: is_observable
            && driver == "wasapi"
            && (is_encoded || (plan.exclusive_pcm && exclusive_option)),
        exclusive_failed: plan.exclusive_pcm && is_null_output,
        encoded_format: is_encoded.then_some(format),
    }
}

/// What to change after a failed open, one step per verification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioFallback {
    /// Decode here.
    Pcm,
    /// Give up exclusive access for this playback.
    SharedMode,
    /// Treat the chosen device as failed and use the system default.
    SystemDefault,
    /// Look at the devices again and reopen.
    Reopen,
}

/// What this playback already gave up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioFallbacks {
    pub pcm: bool,
    pub shared_mode: bool,
}

/// `may_reopen`: the wait since the last reopen is over.
pub fn next_fallback(
    plan: &AudioOutputPlan,
    actual: &AudioVerification,
    used: AudioFallbacks,
    endpoint_available: bool,
    may_reopen: bool,
) -> Option<AudioFallback> {
    if !used.pcm && actual.needs_pcm_fallback {
        return Some(AudioFallback::Pcm);
    }
    if !actual.is_null_output {
        return None;
    }
    if plan.exclusive_pcm && !used.shared_mode && endpoint_available {
        // Another program holds the device, or it takes no exclusive format.
        Some(AudioFallback::SharedMode)
    } else if plan.device != AUTO {
        Some(AudioFallback::SystemDefault)
    } else {
        may_reopen.then_some(AudioFallback::Reopen)
    }
}

/// [`plan`] without what this playback gave up.
pub fn plan_with_fallbacks(
    source: &AudioSourceMetadata,
    output: &AudioOutputCapabilities,
    preferences: &AudioPreferences,
    used: AudioFallbacks,
) -> AudioOutputPlan {
    let preferences = AudioPreferences {
        exclusive: preferences.exclusive && !used.shared_mode,
        ..preferences.clone()
    };
    let mut plan = plan(source, output, &preferences);
    if used.pcm {
        // Layout and exclusive access do not depend on the encoded path.
        plan.path = AudioOutputPath::Pcm;
        plan.passthrough_codec.clear();
        plan.atmos_retained = false;
        plan.dts_x_retained = false;
        plan.reason = "Runtime rejected planned output; local PCM fallback".into();
    }
    if used.shared_mode {
        plan.reason += "; exclusive open failed, shared mode";
    }
    plan
}

/// An output as mpv lists it: `auto`, a driver's default (`pipewire`), or `driver/endpoint`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioDevice {
    pub name: String,
    pub description: String,
}

/// The driver part of a device name; `auto` has none.
pub fn device_driver(device: &str) -> Option<&str> {
    let device = device.trim();
    let driver = device.split('/').next().unwrap_or(device);
    (device != AUTO && !driver.is_empty()).then_some(driver)
}

/// The driver whose devices are offered: the one mpv runs, else the first it would try, which is
/// the order of its list.
pub fn active_driver<'a>(devices: &'a [AudioDevice], running: &'a str) -> Option<&'a str> {
    if !running.is_empty() && running != "null" {
        return Some(running);
    }
    devices
        .iter()
        .find_map(|device| device_driver(&device.name))
}

/// Only WASAPI has exclusive access.
pub fn supports_exclusive(driver: &str) -> bool {
    driver == "wasapi"
}

/// The outputs as far as mpv has reported them.
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioDevices<'a> {
    pub list: &'a [AudioDevice],
    /// Whether mpv has reported a list at all.
    pub is_known: bool,
    /// The driver mpv runs, or empty.
    pub running_driver: &'a str,
    /// Devices that failed to open.
    pub failed: &'a [String],
}

/// Finds the saved device in the current list. A missing one stays the preference while `auto`
/// plays. One whose ID changed is found again by its label, if that is unique in its driver.
pub fn resolve_device(
    preferred: &str,
    preferred_description: &str,
    devices: AudioDevices<'_>,
) -> AudioDeviceResolution {
    let preferred = preferred.trim();
    if preferred.is_empty() || preferred == AUTO {
        return AudioDeviceResolution::default();
    }
    let kept = AudioDeviceResolution {
        preferred: preferred.into(),
        description: preferred_description.into(),
        ..AudioDeviceResolution::default()
    };
    let unavailable = |reason: &str| AudioDeviceResolution {
        preferred_available: false,
        reason: reason.into(),
        ..kept.clone()
    };
    let has_failed = |name: &str| devices.failed.iter().any(|failed| failed == name);

    if has_failed(preferred) {
        return unavailable("Preferred output failed to open; using system default");
    }
    let driver = device_driver(preferred);
    let active = active_driver(devices.list, devices.running_driver);
    if active.is_some() && driver != active {
        return unavailable("Preferred output driver inactive; using system default");
    }
    if !devices.is_known {
        return AudioDeviceResolution {
            device: preferred.into(),
            reason: "Device list unknown; using preferred output".into(),
            ..kept
        };
    }
    if let Some(device) = devices.list.iter().find(|device| device.name == preferred) {
        return AudioDeviceResolution {
            device: preferred.into(),
            description: device.description.clone(),
            ..kept
        };
    }
    let mut namesakes = devices.list.iter().filter(|device| {
        !preferred_description.is_empty()
            && device.description == preferred_description
            && device.name.contains('/')
            && device_driver(&device.name) == driver
            && !has_failed(&device.name)
    });
    match (namesakes.next(), namesakes.next()) {
        (Some(device), None) => AudioDeviceResolution {
            device: device.name.clone(),
            rematched: true,
            reason: "Preferred output id changed; matched by unique description".into(),
            ..kept
        },
        _ => unavailable("Preferred output unavailable; using system default"),
    }
}

/// An entry of the output selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDeviceOption {
    /// mpv's name; `auto` is "System Default".
    pub id: String,
    pub description: String,
    pub is_available: bool,
    pub is_selected: bool,
    /// Audio plays here now.
    pub is_active: bool,
}

/// The selector: System Default, the active driver's endpoints, and a saved device that is
/// missing now, so that it is not silently replaced.
pub fn device_options(
    devices: &[AudioDevice],
    driver: Option<&str>,
    resolution: &AudioDeviceResolution,
    preferred_description: &str,
) -> Vec<AudioDeviceOption> {
    let mut options = vec![AudioDeviceOption {
        id: AUTO.into(),
        description: String::new(),
        is_available: true,
        is_selected: resolution.preferred == AUTO,
        is_active: resolution.device == AUTO,
    }];
    // A driver's bare default repeats System Default, and other drivers would bypass the system's
    // routing, such as raw ALSA below PipeWire.
    let endpoints = devices.iter().filter(|device| {
        device.name.contains('/') && (driver.is_none() || device_driver(&device.name) == driver)
    });
    options.extend(endpoints.map(|device| {
        let is_active = device.name == resolution.device;
        AudioDeviceOption {
            id: device.name.clone(),
            description: device.description.clone(),
            is_available: true,
            is_selected: device.name == resolution.preferred || (resolution.rematched && is_active),
            is_active,
        }
    }));
    if !options.iter().any(|option| option.is_selected) {
        options.push(AudioDeviceOption {
            id: resolution.preferred.clone(),
            description: preferred_description.into(),
            is_available: false,
            is_selected: true,
            is_active: false,
        });
    }
    options
}
