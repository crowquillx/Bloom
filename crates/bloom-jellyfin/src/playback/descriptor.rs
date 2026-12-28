use bloom_models::audio::AudioSourceMetadata;
use bloom_models::media::MediaRef;
use bloom_models::playback::{
    PlaybackDescriptor, PlaybackMethod, PlaybackReportingCapabilities, PlaybackTrack,
    PlaybackTrackKind, StreamRequest,
};
use bloom_models::provider::{PlaybackProviderContext, PlaybackSelection};
use bloom_models::streams::{MediaSource, MediaStream, MediaStreamKind};
use url::Url;

use super::profile::SIDECAR_FORMATS;
use super::urls;
use crate::query::{Query, pct};

pub(super) fn create(
    context: &PlaybackProviderContext,
    media: &MediaRef,
    source: &MediaSource,
    selection: PlaybackSelection,
    playback_session_id: &str,
) -> Option<PlaybackDescriptor> {
    let tracks = |kind: PlaybackTrackKind, streams: &mut dyn Iterator<Item = &MediaStream>| {
        streams
            .map(|stream| track(context, media, &source.id, kind.clone(), stream))
            .collect::<Vec<_>>()
    };
    let audio_tracks = tracks(PlaybackTrackKind::Audio, &mut source.audio_streams());
    let subtitle_tracks = tracks(PlaybackTrackKind::Subtitle, &mut source.subtitle_streams());
    let track_id = |index: Option<i32>| {
        index
            .filter(|index| *index >= 0)
            .map(|index| index.to_string())
    };
    let (audio, subtitle) = (
        track_id(selection.audio_track),
        track_id(selection.subtitle_track),
    );
    // mpv shows a sidecar itself. Asking the stream for it too would have a transcode burn it in.
    let is_sidecar = subtitle_tracks
        .iter()
        .any(|track| Some(&track.track_id) == subtitle.as_ref() && track.external_url.is_some());

    let (target, method) = choose(media, source)?;
    let url = urls::resolve(&context.server_url, &target)?;
    let stream = authorize(
        context,
        url,
        &source.id,
        audio.as_deref(),
        subtitle.as_deref().filter(|_| !is_sidecar),
    );
    Some(PlaybackDescriptor {
        media: media.clone(),
        stream: StreamRequest { method, ..stream },
        media_version_id: source.id.clone(),
        playback_session_id: playback_session_id.to_owned(),
        duration_ms: source.duration_ms.max(0),
        start_position_ms: selection.start_position_ms.max(0),
        audio_tracks,
        subtitle_tracks,
        selected_audio_track_id: audio.unwrap_or_default(),
        selected_subtitle_track_id: subtitle.unwrap_or_default(),
        reporting: PlaybackReportingCapabilities {
            start: true,
            progress: true,
            pause: true,
            stop: true,
        },
        ..Default::default()
    })
    .filter(PlaybackDescriptor::is_valid)
}

/// The server's direct stream, else the original file when it may be played, else a transcode. A
/// server that says nothing about direct play gets the original file as the last resort.
fn choose(media: &MediaRef, source: &MediaSource) -> Option<(String, PlaybackMethod)> {
    let (direct, transcode) = (
        source.direct_stream_url.trim(),
        source.transcoding_url.trim(),
    );
    let original = || {
        format!(
            "/Videos/{}/stream?Container=mp4,mkv&Static=true",
            pct(&media.item_id)
        )
    };
    Some(if !direct.is_empty() {
        (direct.to_owned(), PlaybackMethod::DirectStream)
    } else if source.direct_play_available == Some(true) {
        (original(), PlaybackMethod::DirectPlay)
    } else if !transcode.is_empty() {
        (transcode.to_owned(), PlaybackMethod::Transcode)
    } else if source.direct_play_available.is_none() {
        (original(), PlaybackMethod::DirectPlay)
    } else {
        return None;
    })
}

/// Fills in what the URL does not already say. What it pins to a track is what the server chose.
/// Another origin never gets the token.
fn authorize(
    context: &PlaybackProviderContext,
    mut url: Url,
    source_id: &str,
    audio: Option<&str>,
    subtitle: Option<&str>,
) -> StreamRequest {
    let mut query = Query::parse(url.query());
    // Query aliases that servers without legacy authorization refuse, and an obsolete parameter.
    for obsolete in [
        "api_key",
        "X-Emby-Token",
        "X-MediaBrowser-Token",
        "deviceProfileId",
        "DeviceProfileId",
    ] {
        query.remove(obsolete);
    }
    let token = if url.origin() == context.server_url.origin() {
        pct(context.access_token.expose())
    } else {
        String::new()
    };
    let wanted = [
        ("ApiKey", token.as_str()),
        ("MediaSourceId", &pct(source_id)),
        ("AudioStreamIndex", audio.unwrap_or_default()),
        ("SubtitleStreamIndex", subtitle.unwrap_or_default()),
    ];
    for (key, value) in wanted {
        if !value.is_empty() && !query.contains(key) {
            query.add(key, value);
        }
    }
    url.set_query(query.encoded().as_deref());
    let (audio, subtitle) = (
        query.get("AudioStreamIndex"),
        query.get("SubtitleStreamIndex"),
    );
    StreamRequest {
        url: Some(url),
        pins_audio_track: audio.is_some(),
        pins_subtitle_track: subtitle.is_some(),
        pinned_audio_track_id: audio.unwrap_or_default().to_owned(),
        pinned_subtitle_track_id: subtitle.unwrap_or_default().to_owned(),
        ..Default::default()
    }
}

fn track(
    context: &PlaybackProviderContext,
    media: &MediaRef,
    source_id: &str,
    kind: PlaybackTrackKind,
    stream: &MediaStream,
) -> PlaybackTrack {
    PlaybackTrack {
        track_id: stream.index.to_string(),
        kind,
        language: stream.language.clone(),
        codec: stream.codec.clone(),
        display_title: stream.display_title.clone(),
        is_default: stream.is_default,
        is_forced: stream.is_forced,
        is_external: stream.is_external,
        is_hearing_impaired: stream.is_hearing_impaired,
        audio: match stream.kind {
            MediaStreamKind::Audio => AudioSourceMetadata::from_stream(stream),
            _ => AudioSourceMetadata::default(),
        },
        external_url: sidecar(context, media, source_id, stream),
        source_index: Some(stream.index).filter(|index| *index >= 0),
        ..Default::default()
    }
}

fn sidecar(
    context: &PlaybackProviderContext,
    media: &MediaRef,
    source_id: &str,
    stream: &MediaStream,
) -> Option<Url> {
    if stream.kind != MediaStreamKind::Subtitle || !stream.is_external {
        return None;
    }
    let delivery = stream.external_url.trim();
    let delivered = if delivery.is_empty() {
        None
    } else {
        urls::subtitle(context, delivery)
    };
    delivered.or_else(|| {
        // `GetSubtitle` serves the file unchanged when asked for the stream's own format.
        let format = stream.codec.trim().to_lowercase();
        if stream.index < 0
            || media.item_id.is_empty()
            || source_id.is_empty()
            || !SIDECAR_FORMATS.contains(&format.as_str())
        {
            return None;
        }
        let (item, source) = (pct(&media.item_id), pct(source_id));
        urls::subtitle(
            context,
            &format!(
                "/Videos/{item}/{source}/Subtitles/{}/Stream.{format}",
                stream.index
            ),
        )
    })
}
