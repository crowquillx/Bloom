//! The device profile sent with playback info requests.

use serde_json::{Value, json};

/// The server's default is 8 Mbps, which would transcode most local files. Remote viewers stay
/// under the server's own per-user limit.
pub(super) const MAX_STREAMING_BITRATE: i64 = 1_000_000_000;

/// Text formats mpv loads beside the stream. Jellyfin reports `.srt` and `.vtt` under either name.
pub(super) const SIDECAR_FORMATS: [&str; 6] = ["srt", "subrip", "ass", "ssa", "vtt", "webvtt"];

const EMBEDDED_FORMATS: [&str; 8] = [
    "ass", "ssa", "subrip", "srt", "webvtt", "pgssub", "dvdsub", "dvbsub",
];

/// Jellyfin copies this into the transcode URL's `AudioCodec`, which it refuses above 40
/// characters. FLAC leads as the lossless target; with the rest, common audio is copied instead of
/// encoded again.
const TRANSCODE_AUDIO_CODECS: &str = "flac,aac,ac3,eac3,dts,truehd,opus,mp3";
const _: () = assert!(TRANSCODE_AUDIO_CODECS.len() <= 40);

/// What mpv decodes itself, so the server need not convert it, whatever the audio output takes.
/// The same list as `Bloom::AudioPolicy::localDecodeCodecs`.
const LOCAL_AUDIO_CODECS: &str = "aac,aac_latm,ac3,eac3,dts,dts-hd,truehd,mlp,flac,alac,ape,wavpack,tta,tak,shorten,\
    opus,vorbis,speex,mp1,mp2,mp3,wmav1,wmav2,wmapro,wmalossless,wmavoice,atrac3,atrac3plus,\
    pcm_alaw,pcm_mulaw,pcm_bluray,pcm_dvd,pcm_s8,pcm_u8,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_s32be,\
    pcm_s64le,pcm_s64be,pcm_f32le,pcm_f32be,pcm_f64le,pcm_f64be";

pub(super) fn device_profile() -> Value {
    // Embedded streams match the `Embed` profiles first, so `External` applies only to files beside
    // the video. It gives each a `DeliveryUrl`; without it the server plans to burn an external
    // track in, and a default one then costs direct play.
    let mut subtitles: Vec<Value> = EMBEDDED_FORMATS
        .iter()
        .map(|format| json!({"Format": format, "Method": "Embed"}))
        .collect();
    subtitles.push(json!({"Format": "mov_text", "Method": "Embed", "Container": "mp4,mov"}));
    subtitles.extend(
        SIDECAR_FORMATS
            .iter()
            .map(|format| json!({"Format": format, "Method": "External"})),
    );
    json!({
        "Name": "Bloom",
        "MaxStreamingBitrate": MAX_STREAMING_BITRATE,
        "DirectPlayProfiles": [{"Type": "Video", "AudioCodec": LOCAL_AUDIO_CODECS}],
        "TranscodingProfiles": [{
            "Type": "Video",
            "Context": "Streaming",
            "Container": "mkv",
            "Protocol": "http",
            "AudioCodec": TRANSCODE_AUDIO_CODECS,
        }],
        "SubtitleProfiles": subtitles,
    })
}
