//! Audio source metadata, endpoint capabilities and the output plan. Decisions are in
//! `bloom-policy`, probing is in `bloom-mpv`.

use serde::{Deserialize, Serialize};

use crate::streams::MediaStream;

named_enum! {
    pub enum AudioFidelity { Unknown => "unknown", Lossless => "lossless", Lossy => "lossy" } default Unknown
}

/// What a provider says about an audio stream, before Bloom classifies it.
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioSourceInput<'a> {
    pub codec: &'a str,
    pub profile: &'a str,
    pub channel_layout: &'a str,
    pub channels: i32,
    pub sample_rate: i32,
    pub bit_depth: i32,
    pub bit_rate: i64,
    pub title: &'a str,
    pub embedded_title: &'a str,
    /// Jellyfin's `AudioSpatialFormat`.
    pub spatial_format: &'a str,
    pub atmos: bool,
    pub dts_x: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioSourceMetadata {
    pub codec: String,
    pub profile: String,
    pub channel_layout: String,
    pub channels: i32,
    pub sample_rate: i32,
    pub bit_depth: i32,
    pub bit_rate: i64,
    pub fidelity: AudioFidelity,
    pub atmos: bool,
    pub dts_x: bool,
}

impl AudioSourceMetadata {
    /// Classifies a stream. Only its profile, titles and Jellyfin's spatial format identify Atmos
    /// or DTS:X; file names never do.
    pub fn classify(input: &AudioSourceInput<'_>) -> Self {
        let codec = input.codec.trim();
        let profile = input.profile.trim();
        let evidence = [
            profile,
            input.title,
            input.embedded_title,
            input.spatial_format,
        ]
        .join(" ")
        .to_lowercase();
        let codec_name = codec.to_lowercase();
        let has = |name: &str| codec_name.contains(name);
        let atmos =
            input.atmos || evidence.contains("atmos") || (has("eac3") && evidence.contains("joc"));
        let dts_x = input.dts_x
            || ["dtsx", "dts-x", "dts:x"]
                .iter()
                .any(|name| evidence.contains(name));
        Self {
            codec: codec.to_owned(),
            profile: profile.to_owned(),
            channel_layout: input.channel_layout.trim().to_owned(),
            channels: input.channels,
            sample_rate: input.sample_rate,
            bit_depth: input.bit_depth,
            bit_rate: input.bit_rate,
            fidelity: fidelity(&codec_name, &profile.to_lowercase(), dts_x),
            atmos,
            dts_x,
        }
    }

    pub fn from_stream(stream: &MediaStream) -> Self {
        Self::classify(&AudioSourceInput {
            codec: &stream.codec,
            profile: &stream.profile,
            channel_layout: &stream.channel_layout,
            channels: stream.channels,
            sample_rate: stream.sample_rate,
            bit_depth: stream.bit_depth,
            bit_rate: stream.bit_rate,
            title: &stream.title,
            embedded_title: &stream.embedded_title,
            spatial_format: "",
            atmos: stream.atmos,
            dts_x: stream.dts_x,
        })
    }
}

fn fidelity(codec: &str, profile: &str, dts_x: bool) -> AudioFidelity {
    let has = |names: &[&str]| names.iter().any(|name| codec.contains(name));
    let companded_pcm = codec == "pcm_alaw" || codec == "pcm_mulaw";
    let dts_master = has(&["dts"]) && (profile.contains("ma") || profile.contains("master audio"));
    let dts_high_resolution =
        has(&["dts"]) && (profile.contains("hra") || profile.contains("high resolution audio"));
    if has(&["truehd", "mlp", "flac", "alac"])
        || codec == "wmalossless"
        || (has(&["pcm"]) && !companded_pcm)
        || dts_master
    {
        AudioFidelity::Lossless
    } else if has(&["aac", "ac3", "mp3", "opus", "vorbis", "wma"])
        || (codec == "dts" && !dts_x && !profile.contains("hd"))
        || dts_high_resolution
        || companded_pcm
    {
        AudioFidelity::Lossy
    } else {
        AudioFidelity::Unknown
    }
}

/// What an endpoint can take.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioOutputCapabilities {
    /// The mpv device name.
    pub device: String,
    pub endpoint_id: String,
    pub passthrough_codecs: Vec<String>,
    pub pcm_layouts: Vec<String>,
    /// Where the claims come from, such as `wasapi-exclusive-format-query`.
    pub evidence: String,
    pub endpoint_available: bool,
    /// The endpoint's mpv driver implements exclusive access (WASAPI only).
    pub exclusive_mode_supported: bool,
}

impl Default for AudioOutputCapabilities {
    fn default() -> Self {
        Self {
            device: "auto".into(),
            endpoint_id: String::new(),
            passthrough_codecs: Vec::new(),
            pcm_layouts: Vec::new(),
            evidence: "unknown".into(),
            endpoint_available: true,
            exclusive_mode_supported: false,
        }
    }
}

/// The saved output matched against mpv's current device list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioDeviceResolution {
    pub preferred: String,
    pub device: String,
    pub description: String,
    pub preferred_available: bool,
    pub rematched: bool,
    pub reason: String,
}

impl Default for AudioDeviceResolution {
    fn default() -> Self {
        Self {
            preferred: "auto".into(),
            device: "auto".into(),
            description: String::new(),
            preferred_available: true,
            rematched: false,
            reason: String::new(),
        }
    }
}

named_enum! {
    pub enum AudioPassthroughMode { Auto => "auto", Disabled => "disabled", Custom => "custom" } default Auto
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioPreferences {
    pub mode: AudioPassthroughMode,
    pub custom_codecs: Vec<String>,
    /// Ask for exclusive PCM access where the driver supports it.
    pub exclusive: bool,
}

named_enum! {
    pub enum AudioOutputPath { Pcm => "pcm", Passthrough => "passthrough" } default Pcm
}

/// How Bloom sends one source to the endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioOutputPlan {
    pub source: AudioSourceMetadata,
    pub device: String,
    pub path: AudioOutputPath,
    pub passthrough_codec: String,
    pub pcm_layout: String,
    /// mpv's `audio-channels`.
    pub mpv_channels: String,
    pub exclusive_pcm: bool,
    pub pcm_channels: i32,
    pub local_decode_supported: bool,
    pub provider_conversion_required: bool,
    pub atmos_retained: bool,
    pub dts_x_retained: bool,
    pub runtime_revalidation_required: bool,
    pub reason: String,
}

impl Default for AudioOutputPlan {
    fn default() -> Self {
        Self {
            source: AudioSourceMetadata::default(),
            device: "auto".into(),
            path: AudioOutputPath::Pcm,
            passthrough_codec: String::new(),
            pcm_layout: String::new(),
            mpv_channels: "auto-safe".into(),
            exclusive_pcm: false,
            pcm_channels: 0,
            local_decode_supported: false,
            provider_conversion_required: false,
            atmos_retained: false,
            dts_x_retained: false,
            runtime_revalidation_required: true,
            reason: String::new(),
        }
    }
}
