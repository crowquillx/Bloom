//! Silo's playback decision as something mpv can play.

use bloom_models::audio::AudioSourceMetadata;
use bloom_models::media::MediaRef;
use bloom_models::playback::{
    PlaybackDescriptor, PlaybackMethod, PlaybackReportingCapabilities, PlaybackTrack,
    PlaybackTrackKind, StreamRequest,
};
use bloom_models::provider::PlaybackProviderContext;
use bloom_models::streams::MediaSource;
use serde_json::{Map, Value};

use super::subtitles::sync_key;
use super::url::{authorized, is_on_server, query_item};
use crate::json::{Wire, identity};
use crate::mapper::milliseconds;

/// Why a decision cannot be played; empty when there is nothing to add to "unsupported".
type Rejection = String;

/// Silo numbers subtitles by one combined ordinal: external files first, then embedded streams,
/// then downloads. A source lists embedded streams (by FFmpeg index) before external files, each
/// group in Silo's order.
pub(super) struct SubtitleOrdinals(Vec<i32>);

impl SubtitleOrdinals {
    pub(super) fn of(source: &MediaSource) -> Self {
        let indexes = |external: bool| {
            source
                .subtitle_streams()
                .filter(move |stream| stream.index >= 0 && stream.is_external == external)
                .map(|stream| stream.index)
        };
        Self(indexes(true).chain(indexes(false)).collect())
    }

    pub(super) fn of_stream(&self, index: i32) -> Option<i32> {
        let position = self.0.iter().position(|own| *own == index)?;
        i32::try_from(position).ok()
    }

    fn stream(&self, ordinal: i32) -> Option<i32> {
        self.0.get(usize::try_from(ordinal).ok()?).copied()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Delivery {
    Original,
    Remux,
    Transcode,
}

fn selected_track(tracks: &Map<String, Value>, kind: &str) -> Option<i32> {
    tracks.at(kind).int("index").filter(|index| *index >= 0)
}

fn check(playable: bool) -> Result<(), Rejection> {
    if playable { Ok(()) } else { Err(String::new()) }
}

/// The descriptor of a playable decision. `can_reanchor` says the server can move a stream it
/// anchored, which a stream that only plays forward needs for every seek.
pub(super) fn descriptor(
    context: &PlaybackProviderContext,
    media: &MediaRef,
    wire: &Value,
    source: &MediaSource,
    can_reanchor: bool,
) -> Result<PlaybackDescriptor, Rejection> {
    check(wire.int("protocol_version") == Some(3) && wire.text("outcome") == "playable")?;
    let plan = wire.object("playback_plan");
    let wire_stream = plan.object("stream");
    let name = plan.text("delivery");
    let delivery = match name {
        "original_http" => Delivery::Original,
        "server_remux_hls" => Delivery::Remux,
        "server_transcode_hls" => Delivery::Transcode,
        "" => return Err(String::new()),
        _ => {
            return Err(format!(
                "Silo chose a {name} stream, which Bloom does not request"
            ));
        }
    };
    let original = delivery == Delivery::Original;
    let protocol = if original { "http_progressive" } else { "hls" };
    check(
        plan.int("protocol_version") == Some(3)
            && !plan.text("plan_id").is_empty()
            && !plan.text("plan_attempt_key").is_empty()
            && wire_stream.text("protocol") == protocol,
    )?;
    let needs_headers = wire_stream.text("header_refresh") != "none"
        || wire_stream
            .at("headers")
            .as_object()
            .is_none_or(|headers| !headers.is_empty());
    if needs_headers {
        return Err(format!(
            "Silo's {name} stream needs request headers that Bloom cannot refresh"
        ));
    }

    let timeline = plan.object("timeline");
    let position = |key| timeline.number(key).filter(|seconds| *seconds >= 0.0);
    let (Some(offset), Some(start)) = (
        position("timeline_offset_seconds"),
        position("player_start_seconds"),
    ) else {
        return Err(String::new());
    };
    let seek_anywhere = timeline.flag("can_seek_anywhere");
    // The original file always carries its whole timeline.
    check(!original || (seek_anywhere && offset == 0.0))?;
    if !seek_anywhere && !can_reanchor {
        return Err(format!(
            "Silo's {name} stream can only seek through the server, which this server does not \
             offer"
        ));
    }

    let plan_session = plan.text("session_id");
    let session_id = wire.first_text(&["session_id"]);
    let session_id = if session_id.is_empty() {
        plan_session.to_owned()
    } else {
        session_id
    };
    check(plan_session.is_empty() || plan_session == session_id)?;

    let url = authorized(context, wire_stream.text("url")).ok_or_else(String::new)?;
    let selected = plan.object("selected_tracks");
    let audio = selected_track(selected, "audio");
    let mut stream = StreamRequest {
        method: match delivery {
            Delivery::Original => PlaybackMethod::DirectPlay,
            Delivery::Remux => PlaybackMethod::DirectStream,
            Delivery::Transcode => PlaybackMethod::Transcode,
        },
        timeline_offset_ms: milliseconds(offset),
        seek_requires_reanchor: !seek_anywhere,
        carries_source_tracks: original,
        ..StreamRequest::default()
    };
    // A long playlist carries the stream's query once through EXT-X-DEFINE, which FFmpeg's HLS
    // demuxer does not expand, so mpv authenticates playlist and segment requests by header too.
    if !original && is_on_server(context, &url) {
        stream.headers.insert(
            "Authorization",
            format!("Bearer {}", context.access_token.expose()),
        );
    }
    stream.url = Some(url);
    // A packaged stream carries only the selected audio; another track needs a new stream.
    if let Some(audio) = audio.filter(|_| !original) {
        stream.delivered_audio_tracks = vec![audio];
        stream.pins_audio_track = true;
        stream.pinned_audio_track_id = audio.to_string();
    }

    let subtitle = plan.object("subtitle");
    let subtitle_tracks = subtitle_tracks(context, subtitle, source, original, &mut stream)?;
    let number = |index: Option<i32>| index.map(|index| index.to_string()).unwrap_or_default();
    Ok(PlaybackDescriptor {
        media: media.clone(),
        stream,
        media_version_id: identity(plan.at("effective_media_file_id")),
        playback_session_id: session_id,
        duration_ms: plan
            .object("source")
            .number("duration_seconds")
            .map_or(source.duration_ms, milliseconds),
        // Bloom's positions are source positions; the player starts at `start`.
        start_position_ms: milliseconds(start + offset),
        audio_tracks: source
            .audio_streams()
            .map(|stream| PlaybackTrack {
                track_id: stream.index.to_string(),
                kind: PlaybackTrackKind::Audio,
                language: stream.language.clone(),
                codec: stream.codec.clone(),
                display_title: stream.display_title.clone(),
                is_default: stream.is_default,
                is_forced: stream.is_forced,
                audio: AudioSourceMetadata::from_stream(stream),
                ..PlaybackTrack::default()
            })
            .collect(),
        subtitle_tracks,
        selected_audio_track_id: number(audio),
        selected_subtitle_track_id: number(
            selected_track(selected, "subtitle").filter(|_| subtitle.text("mode") != "off"),
        ),
        reporting: PlaybackReportingCapabilities {
            start: false,
            progress: true,
            pause: true,
            stop: true,
        },
        ..PlaybackDescriptor::default()
    })
}

/// The subtitles beside what the stream itself carries, and how the selected one reaches mpv.
fn subtitle_tracks(
    context: &PlaybackProviderContext,
    subtitle: &Map<String, Value>,
    source: &MediaSource,
    original: bool,
    stream: &mut StreamRequest,
) -> Result<Vec<PlaybackTrack>, Rejection> {
    let mode = subtitle.text("mode");
    let artifact = subtitle.object("artifact");
    let has_rendition = !subtitle.object("hls_rendition").is_empty();
    check(matches!(mode, "off" | "render" | "convert" | "burn_in"))?;
    // Native embedded selection belongs to the original file, burn-in and HLS renditions to
    // packaged streams.
    let inconsistent = if original {
        mode == "burn_in" || has_rendition
    } else {
        subtitle.has("embedded")
    };
    check(!inconsistent)?;

    let ordinals = SubtitleOrdinals::of(source);
    let selected_id = if mode == "off" {
        ""
    } else {
        subtitle.text("track_id")
    };
    let mut tracks = Vec::new();
    for item in subtitle.list("inventory") {
        let Some(ordinal) = item.int("combined_index").filter(|ordinal| *ordinal >= 0) else {
            continue;
        };
        let embedded = item.text("source") == "embedded";
        // An embedded track is already in the original stream. Its sidecar would duplicate it and
        // cost the server an extraction.
        if original && embedded {
            continue;
        }
        let downloaded = item.text("source") == "downloaded";
        let selected = !selected_id.is_empty() && item.text("track_id") == selected_id;
        let url = item.text("url");
        let mut track = PlaybackTrack {
            track_id: ordinal.to_string(),
            kind: PlaybackTrackKind::Subtitle,
            language: item.owned("language"),
            codec: item.owned("codec"),
            display_title: item.owned("label"),
            is_default: item.flag("default"),
            is_forced: item.flag("forced"),
            is_hearing_impaired: item.flag("hearing_impaired"),
            source_index: ordinals.stream(ordinal).filter(|_| !downloaded),
            ..PlaybackTrack::default()
        };
        if original {
            track.external_url = authorized(context, url);
        } else if selected && has_rendition {
            stream.delivered_subtitle_tracks.extend(track.source_index);
        } else if selected && mode == "burn_in" {
            stream.subtitle_burned_in = true;
            stream.pins_subtitle_track = true;
            if let Some(index) = track.source_index {
                stream.pinned_subtitle_track_id = index.to_string();
            }
        } else if !selected && (embedded || url.is_empty()) {
            // Extracting a whole embedded track is slow on network storage. Asking for the track
            // lets Silo put it in the HLS stream, extract it, or burn it in, in that order.
            track.requires_replan = true;
        } else {
            track.external_url = authorized(context, url);
        }
        if selected && !artifact.is_empty() {
            track.external_url = authorized(context, artifact.text("url"));
        }
        track.is_external = track.external_url.is_some();
        if downloaded {
            // The stored copy's ID is published only in the pin of its URL.
            track.stored_subtitle_id = super::url::absolute(&context.server_url, url)
                .and_then(|url| query_item(&url, "downloaded_subtitle_id"))
                .unwrap_or_default();
        }
        // The server never retimes an embedded stream.
        if track.is_external && !embedded {
            track.sync_key = sync_key(item.text("sync_key"))
                .unwrap_or_default()
                .to_owned();
        }
        tracks.push(track);
    }
    Ok(tracks)
}
