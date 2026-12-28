//! What Bloom tells Silo it can play: mpv decodes everything itself, so the original file comes
//! first and server streams are the fallback.

use bloom_models::provider::PlaybackProviderContext;
use serde_json::{Value, json};

/// Every audio codec mpv's FFmpeg decodes. What the output can take undecoded is no concern of the
/// server.
const AUDIO_CODECS: &[&str] = &[
    "aac",
    "aac_latm",
    "ac3",
    "eac3",
    "dts",
    "dts-hd",
    "truehd",
    "mlp",
    "flac",
    "alac",
    "ape",
    "wavpack",
    "tta",
    "tak",
    "shorten",
    "opus",
    "vorbis",
    "speex",
    "mp1",
    "mp2",
    "mp3",
    "wmav1",
    "wmav2",
    "wmapro",
    "wmalossless",
    "wmavoice",
    "atrac3",
    "atrac3plus",
    "pcm_alaw",
    "pcm_mulaw",
    "pcm_bluray",
    "pcm_dvd",
    "pcm_s8",
    "pcm_u8",
    "pcm_s16le",
    "pcm_s16be",
    "pcm_s24le",
    "pcm_s24be",
    "pcm_s32le",
    "pcm_s32be",
    "pcm_s64le",
    "pcm_s64be",
    "pcm_f32le",
    "pcm_f32be",
    "pcm_f64le",
    "pcm_f64be",
];
const VIDEO_CODECS: &[&str] = &[
    "h264",
    "hevc",
    "vp8",
    "vp9",
    "av1",
    "mpeg2video",
    "mpeg4",
    "vc1",
    "theora",
];
const CONTAINERS: &[&str] = &[
    "mp4", "mkv", "webm", "mov", "ts", "m2ts", "avi", "mpegts", "mpeg", "ogg", "flac", "wmv", "flv",
];
/// mpv selects any of these embedded streams from the original file by its FFmpeg index, so Silo
/// never needs to extract or burn in an embedded track.
const EMBEDDED_SUBTITLE_CODECS: &[&str] = &[
    "subrip",
    "ass",
    "ssa",
    "webvtt",
    "mov_text",
    "text",
    "hdmv_pgs_subtitle",
    "dvd_subtitle",
    "dvb_subtitle",
];
const EMBEDDED_SUBTITLE_CONTAINERS: &[&str] = &["mkv", "mp4", "ts", "m2ts", "avi", "ogg"];

pub(super) fn client() -> Value {
    json!({
        "video_evidence": "declared",
        "audio_evidence": "declared",
        "codecs_video": VIDEO_CODECS,
        "codecs_video_hardware": [],
        "codecs_audio": AUDIO_CODECS,
        "containers": CONTAINERS,
        "max_resolution": "8k",
        "hdr": true,
    })
}

pub(super) fn playback_context(context: &PlaybackProviderContext) -> Value {
    let native_embedded: Vec<Value> = EMBEDDED_SUBTITLE_CONTAINERS
        .iter()
        .map(|container| {
            json!({
                "container": container,
                "codecs": EMBEDDED_SUBTITLE_CODECS,
                "track_identity": "ffmpeg_stream_index",
                "ass_styling": true,
                "font_attachments": true,
            })
        })
        .collect();
    let original = json!({
        "enabled": true,
        "supported_on_device": true,
        "containers": CONTAINERS,
        "video_codecs": VIDEO_CODECS,
        "audio_decode_codecs": AUDIO_CODECS,
        "audio_passthrough_codecs": [],
        "subtitles": {
            "embedded_text": true,
            "sidecar_text": true,
            "ass_styling": true,
            "embedded_bitmap": true,
            "sidecar_bitmap": false,
            "font_attachments": true,
            "native_embedded": native_embedded,
        },
        "features": [],
        "auth_header_refresh": false,
        "validated_claims": ["client_selected_audio_track_v1", "client_managed_dynamic_range_v1"],
        "transformations": [],
    });
    // Server remux and transcode reach mpv as HLS, which holds only text renditions; other embedded
    // subtitles arrive as sidecar files (text, ASS and PGS), without the JSON font bundle. mpv
    // tone-maps HDR itself, so the server need not tone-map to change packaging.
    let hls = json!({
        "enabled": true,
        "supported_on_device": true,
        "containers": [],
        "video_codecs": VIDEO_CODECS,
        "audio_decode_codecs": AUDIO_CODECS,
        "audio_passthrough_codecs": [],
        "hdr_details": {
            "hdr10": true,
            "hdr10_plus": true,
            "hlg": true,
            "dolby_vision_profiles": [],
        },
        "subtitles": {
            "embedded_text": false,
            "sidecar_text": true,
            "ass_styling": true,
            "embedded_bitmap": false,
            "sidecar_bitmap": true,
            "font_attachments": false,
        },
        "features": [],
        "auth_header_refresh": false,
        "validated_claims": [],
        "transformations": [],
    });
    let app_version = match context.client_version.as_str() {
        "" => "unknown",
        version => version,
    };
    json!({
        "protocol_version": 3,
        "form_factor": "desktop",
        "app_version": app_version,
        "device": { "platform": context.device_platform },
        "output": {},
        "deliveries": { "original_http": original, "hls": hls },
    })
}
