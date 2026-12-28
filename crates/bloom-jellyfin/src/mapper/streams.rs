use bloom_models::audio::{AudioSourceInput, AudioSourceMetadata};
use bloom_models::streams::{MediaSource, MediaStream, MediaStreamKind, PlaybackInfo};
use serde_json::Value;
use url::Url;

use crate::query::unpct;
use crate::wire::{Wire, loose_int, loose_text};

pub(crate) fn playback_info(wire: &Value) -> PlaybackInfo {
    let sources = wire
        .list("MediaSources")
        .iter()
        .filter(|source| source.is_object());
    PlaybackInfo {
        play_session_id: wire.text("PlaySessionId"),
        media_sources: sources.map(source).collect(),
        ..Default::default()
    }
}

fn source(wire: &Value) -> MediaSource {
    let streams = wire
        .list("MediaStreams")
        .iter()
        .filter(|stream| stream.is_object());
    MediaSource {
        id: wire.text("Id"),
        name: wire.text("Name"),
        path: wire.text("Path"),
        direct_stream_url: wire.text("DirectStreamUrl"),
        transcoding_url: wire.text("TranscodingUrl"),
        direct_play_available: wire
            .get("SupportsDirectPlay")
            .map(|_| wire.flag("SupportsDirectPlay")),
        container: wire.text("Container"),
        size: wire.long("Size"),
        bit_rate: wire.long("Bitrate"),
        video_type: wire.text("VideoType"),
        duration_ms: wire.ticks_ms("RunTimeTicks"),
        default_audio_stream_index: wire.index("DefaultAudioStreamIndex"),
        default_subtitle_stream_index: wire.index("DefaultSubtitleStreamIndex"),
        media_streams: streams.map(stream).collect(),
        ..Default::default()
    }
}

fn stream(wire: &Value) -> MediaStream {
    let (codec, profile, title) = (wire.text("Codec"), wire.text("Profile"), wire.text("Title"));
    let audio = AudioSourceMetadata::classify(&AudioSourceInput {
        codec: &codec,
        profile: &profile,
        title: &title,
        spatial_format: wire.str("AudioSpatialFormat"),
        ..Default::default()
    });
    let either = |new: &str, old: &str| loose_int(wire.get(new).or_else(|| wire.get(old)));
    MediaStream {
        index: wire.opt_int("Index").unwrap_or(-1),
        kind: stream_kind(wire.get("Type")),
        codec,
        language: wire.text("Language"),
        title,
        display_title: wire.text("DisplayTitle"),
        is_default: wire.flag("IsDefault"),
        is_forced: wire.flag("IsForced"),
        is_external: wire.flag("IsExternal"),
        is_hearing_impaired: wire.flag("IsHearingImpaired"),
        channels: wire.int("Channels"),
        channel_layout: wire.text("ChannelLayout"),
        bit_rate: wire.long("BitRate"),
        sample_rate: wire.int("SampleRate"),
        bit_depth: wire.int("BitDepth"),
        atmos: audio.atmos,
        dts_x: audio.dts_x,
        width: wire.int("Width"),
        height: wire.int("Height"),
        average_frame_rate: wire.number("AverageFrameRate"),
        real_frame_rate: wire.number("RealFrameRate"),
        profile,
        video_range: loose_text(wire.get("VideoRange")),
        video_range_type: loose_text(wire.get("VideoRangeType")),
        codec_tag: loose_text(wire.get("CodecTag")),
        codec_tag_string: loose_text(wire.get("CodecTagString")),
        codec_id: loose_text(wire.get("CodecId")),
        dolby_vision_profile: either("DvProfile", "DolbyVisionProfile"),
        dolby_vision_level: either("DvLevel", "DolbyVisionLevel"),
        dolby_vision_bl_signal_compatibility_id: loose_int(wire.get("DvBlSignalCompatibilityId")),
        video_do_vi_title: wire.text("VideoDoViTitle"),
        external_url: external_url(wire),
        ..Default::default()
    }
}

/// A name, or the number older servers send.
fn stream_kind(wire: Option<&Value>) -> MediaStreamKind {
    match wire {
        Some(Value::String(name)) => name.as_str().into(),
        Some(number) => match number.as_f64() {
            Some(0.0) => MediaStreamKind::Audio,
            Some(1.0) => MediaStreamKind::Video,
            Some(2.0) => MediaStreamKind::Subtitle,
            _ => MediaStreamKind::default(),
        },
        None => MediaStreamKind::default(),
    }
}

/// Where a subtitle file is. `DeliveryUrl` belongs to the delivery method the device profile
/// selected, and only an external delivery is a file mpv can load beside the stream.
fn external_url(wire: &Value) -> String {
    if !wire.flag("IsExternal") || !wire.str("DeliveryMethod").eq_ignore_ascii_case("External") {
        return String::new();
    }
    let url = wire.str("DeliveryUrl").trim();
    if !wire.flag("IsExternalUrl") {
        // It carries the token of the session that asked. The playback provider adds the current
        // one, so the canonical model never holds a credential.
        return without_query_credentials(url);
    }
    // For sources that are no files (such as .strm items) this is the stream's path, often on the
    // server's disk. Only a web URL is loadable; the `GetSubtitle` fallback serves the others.
    let web =
        Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
    if web { url.to_owned() } else { String::new() }
}

/// Removes token items from a URL's query and keeps the rest byte for byte.
pub(crate) fn without_query_credentials(url: &str) -> String {
    let (rest, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
    let Some((path, query)) = rest.split_once('?') else {
        return url.to_owned();
    };
    let is_credential = |item: &&str| {
        let name = unpct(item.split('=').next().unwrap_or_default());
        ["ApiKey", "api_key", "X-Emby-Token", "X-MediaBrowser-Token"]
            .iter()
            .any(|credential| name.eq_ignore_ascii_case(credential))
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|item| !is_credential(item))
        .collect();
    if kept.is_empty() {
        format!("{path}{fragment}")
    } else {
        format!("{path}?{}{fragment}", kept.join("&"))
    }
}
