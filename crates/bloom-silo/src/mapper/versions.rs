//! Files, editions, their streams, chapters and seek preview sheets.

use std::collections::HashSet;

use bloom_models::artwork::{ArtworkKind, ArtworkOwnerKind, ArtworkRef};
use bloom_models::audio::AudioSourceMetadata;
use bloom_models::playback::Chapter;
use bloom_models::server_tracks::{
    ServerSubtitleMode, ServerSubtitleSignature, ServerTrackPreferences,
};
use bloom_models::streams::{
    MediaSource, MediaStream, MediaStreamKind, PlaybackInfo, TrickplayInfo, TrickplayTileInfo,
};
use bloom_models::versions::{MediaVersion, PlaybackPart, PlaybackVariant};
use serde_json::{Map, Value};

use super::{is_position, milliseconds, segments};
use crate::json::{Wire, int64};

type Object = Map<String, Value>;

/// `24000/1001`, or a plain number.
fn frame_rate(text: &str) -> f64 {
    let mut parts = text.split('/').map(|part| part.trim().parse::<f64>().ok());
    let rate = match (parts.next().flatten(), parts.next()) {
        (Some(rate), None) => rate,
        (Some(numerator), Some(Some(denominator))) if denominator != 0.0 => numerator / denominator,
        _ => 0.0,
    };
    if rate.is_finite() { rate } else { 0.0 }
}

/// A track's own index, else its position in the list.
fn stream_index(track: &impl Wire, position: usize) -> i32 {
    track
        .int("index")
        .unwrap_or_else(|| i32::try_from(position).unwrap_or(i32::MAX))
}

fn stream(track: &Object, kind: MediaStreamKind, index: i32) -> MediaStream {
    let int = |key| track.int(key).unwrap_or_default();
    let (own_title, embedded_title) = (track.owned("title"), track.owned("embedded_title"));
    let from_embedded = own_title.is_empty() && !embedded_title.is_empty();
    let title = if from_embedded {
        embedded_title.clone()
    } else {
        own_title
    };
    let rate = frame_rate(track.text("frame_rate"));
    let mut stream = MediaStream {
        index,
        codec: track.owned("codec"),
        language: track.owned("language"),
        display_title: title.clone(),
        title,
        embedded_title,
        title_from_embedded_title: from_embedded,
        is_default: track.flag("default"),
        is_forced: track.flag("forced"),
        is_external: track.flag("external")
            || track.flag("downloaded")
            || ["url", "downloaded_url", "external_url", "path"]
                .iter()
                .any(|key| !track.text(key).is_empty()),
        is_hearing_impaired: track.flag("hearing_impaired"),
        channels: int("channels"),
        channel_layout: track.owned("layout"),
        bit_rate: int("bitrate").into(),
        sample_rate: int("sample_rate"),
        bit_depth: int("bit_depth"),
        width: int("width"),
        height: int("height"),
        average_frame_rate: rate,
        real_frame_rate: rate,
        profile: track.owned("profile"),
        video_range: track.owned("video_range"),
        video_range_type: track.owned("video_range_type"),
        dolby_vision_profile: int("dv_profile"),
        dolby_vision_bl_signal_compatibility_id: int("dv_bl_compat_id"),
        ..MediaStream::default()
    };
    if kind == MediaStreamKind::Audio {
        let audio = AudioSourceMetadata::from_stream(&stream);
        stream.atmos = audio.atmos;
        stream.dts_x = audio.dts_x;
    }
    stream.kind = kind;
    stream
}

/// The streams of one track list. Entries that are not objects keep their position.
fn streams(
    tracks: &[Value],
    kind: MediaStreamKind,
) -> impl Iterator<Item = (&Object, MediaStream)> {
    tracks
        .iter()
        .enumerate()
        .filter_map(move |(position, track)| {
            let track = track.as_object()?;
            let index = stream_index(track, position);
            Some((track, stream(track, kind.clone(), index)))
        })
}

/// A version's track list: the streams with the members only a version shows.
fn tracks(wire: &[Value], kind: MediaStreamKind) -> Vec<MediaStream> {
    streams(wire, kind.clone())
        .map(|(track, mut stream)| {
            match kind {
                MediaStreamKind::Video => {
                    stream.dolby_vision = track.owned("dolby_vision");
                    stream.hdr10_plus = track.flag("hdr10_plus");
                    stream.pixel_format = track.owned("pixel_format");
                    stream.aspect_ratio = track.owned("aspect_ratio");
                }
                MediaStreamKind::Audio => stream.resolution = track.owned("resolution"),
                _ => {
                    stream.file_name = track.owned("file_name");
                    stream.external_url =
                        track.first_text(&["url", "downloaded_url", "external_url"]);
                    stream.downloaded = track.flag("downloaded");
                    stream.source = track.owned("source");
                    stream.path = track.owned("path");
                }
            }
            stream
        })
        .collect()
}

pub(crate) fn subtitle_tracks(wire: &[Value]) -> Vec<MediaStream> {
    tracks(wire, MediaStreamKind::Subtitle)
}

/// The first of two list members that is not empty.
fn either<'a>(wire: &'a impl Wire, first: &str, second: &str) -> &'a [Value] {
    match wire.list(first) {
        [] => wire.list(second),
        list => list,
    }
}

fn duration_ms(wire: &impl Wire) -> i64 {
    let seconds = wire
        .number("duration_seconds")
        .or_else(|| wire.number("duration"));
    milliseconds(seconds.unwrap_or_default())
}

// Audio choices

/// The track Silo picks for a file when the profile has no preference: among those FFmpeg can
/// decode the first default one, else the first. A track whose probe named no codec counts as
/// undecodable while another names one.
fn unpreferred_audio_ordinal(audio: &[Value]) -> Option<usize> {
    let codec = |track: &Value| track.text("codec").trim().to_lowercase();
    let any_codec = audio.iter().any(|track| !codec(track).is_empty());
    let decodable = |track: &Value| {
        let codec = codec(track);
        !any_codec || (!codec.is_empty() && codec != "unknown")
    };
    let mut candidates: Vec<usize> = (0..audio.len())
        .filter(|ordinal| decodable(&audio[*ordinal]))
        .collect();
    if candidates.is_empty() {
        candidates = (0..audio.len()).collect();
    }
    candidates
        .iter()
        .find(|ordinal| audio[**ordinal].flag("default"))
        .or(candidates.first())
        .copied()
}

/// The stream index of the track Silo resolves for the file. `effective_audio_track_index` is a
/// position in `audio_tracks`.
fn effective_audio_index(version: &impl Wire, audio: &[Value]) -> Option<i32> {
    let ordinal = usize::try_from(version.int("effective_audio_track_index")?).ok()?;
    let track = audio.get(ordinal)?.as_object()?;
    Some(stream_index(track, ordinal)).filter(|index| *index >= 0)
}

/// Silo resolves every file to a track, falling back to the file's default when the profile has no
/// preference, and the watch answer does not say which. Until the title's own preference is read,
/// only a choice that differs from that fallback counts as the server's; otherwise Bloom's defaults
/// decide.
fn preferred_audio_index(version: &impl Wire, audio: &[Value]) -> Option<i32> {
    let ordinal = version.int("effective_audio_track_index")?;
    let fallback = unpreferred_audio_ordinal(audio).and_then(|ordinal| i32::try_from(ordinal).ok());
    if fallback == Some(ordinal) {
        return None;
    }
    effective_audio_index(version, audio)
}

/// The profile's subtitle preferences. Silo sends each member only when the profile stored it. A
/// language without a mode follows Silo's default mode, `auto`.
fn subtitle_preferences(wire: &impl Wire) -> Option<ServerTrackPreferences> {
    let signature = wire.object("effective_subtitle_track_signature");
    let language = wire.trimmed("effective_subtitle_language");
    let mode = match wire
        .trimmed("effective_subtitle_mode")
        .to_lowercase()
        .as_str()
    {
        "off" => ServerSubtitleMode::Off,
        "always" => ServerSubtitleMode::Always,
        "auto" => ServerSubtitleMode::Auto,
        _ if !language.is_empty() || !signature.is_empty() => ServerSubtitleMode::Auto,
        _ => return None,
    };
    Some(ServerTrackPreferences {
        subtitle_mode: Some(mode),
        subtitle_language: language,
        show_forced_subtitles: wire.at("effective_show_forced_subtitles").as_bool(),
        subtitle_signature: ServerSubtitleSignature {
            source: signature.owned("source"),
            language: signature.owned("language"),
            codec: signature.owned("codec"),
            label: signature.owned("label"),
            forced: signature.flag("forced"),
            hearing_impaired: signature.flag("hearing_impaired"),
        },
        ..ServerTrackPreferences::default()
    })
}

// Playback info

fn source(version: &Object) -> Option<MediaSource> {
    let id = version.owned("file_id");
    if id.is_empty() {
        return None;
    }
    let int = |key| version.int(key).unwrap_or_default();
    let audio = version.list("audio_tracks");
    let subtitles = either(version, "subtitle_tracks", "subtitles");
    let list = |tracks, kind| {
        streams(tracks, kind)
            .map(|(_, stream)| stream)
            .collect::<Vec<_>>()
    };
    let audio_streams = list(audio, MediaStreamKind::Audio);
    let subtitle_streams = list(subtitles, MediaStreamKind::Subtitle);
    let index = |stream: &MediaStream| Some(stream.index).filter(|index| *index >= 0);
    let flagged = |streams: &[MediaStream]| {
        streams.iter().filter(|stream| stream.is_default).find_map(index)
    };

    Some(MediaSource {
        id,
        name: version.owned("file_name"),
        path: version.owned("file_path"),
        container: version.owned("container"),
        size: int64(version.at("file_size")).unwrap_or_default(),
        bit_rate: int("bitrate").into(),
        video_type: version.owned("codec_video"),
        duration_ms: duration_ms(version),
        playback_variant_id: version.owned("playback_variant_id"),
        presentation_part_index: int("presentation_part_index"),
        presentation_part_total: int("presentation_part_total"),
        default_audio_stream_index: flagged(&audio_streams)
            .or_else(|| audio_streams.first().and_then(index)),
        // Subtitles nobody flagged stay off.
        default_subtitle_stream_index: flagged(&subtitle_streams),
        server_track_preferences: ServerTrackPreferences {
            audio_stream_index: preferred_audio_index(version, audio),
            resolved_audio_stream_index: effective_audio_index(version, audio),
            ..ServerTrackPreferences::default()
        },
        media_streams: [
            list(version.list("video_tracks"), MediaStreamKind::Video),
            audio_streams,
            subtitle_streams,
        ]
        .concat(),
        direct_stream_url: version.first_text(&["stream_url", "download_url"]),
        transcoding_url: version.owned("hls_url"),
        ..MediaSource::default()
    })
}

/// The files of a watch answer, wherever it carries them, with the profile's track preferences.
pub(crate) fn playback_info(wire: &Value) -> PlaybackInfo {
    let holders = [wire, wire.at("playback_info")];
    let first = |read: fn(&Value) -> Vec<Value>| {
        holders
            .iter()
            .map(|holder| read(holder))
            .find(|versions| !versions.is_empty())
    };
    let versions = first(|holder| holder.list("media_sources").to_vec())
        .or_else(|| first(|holder| part_versions(holder.list("playback_variants"))))
        .or_else(|| first(|holder| either(holder, "versions", "files").to_vec()))
        .unwrap_or_default();
    let subtitles = holders
        .iter()
        .find_map(|holder| subtitle_preferences(*holder))
        .unwrap_or_default();

    // Only this list says which files have seek previews.
    let has_previews = |id: &str| {
        wire.list("versions")
            .iter()
            .any(|version| version.flag("trickplay_available") && version.owned("file_id") == id)
    };

    let series_id = wire.owned("series_id");
    PlaybackInfo {
        // Silo keys track preferences by the series of an episode and by the movie itself; extras
        // and other types keep none.
        track_preference_content_id: if !series_id.is_empty() {
            series_id
        } else if wire.text("type") == "movie" {
            wire.owned("content_id")
        } else {
            String::new()
        },
        media_sources: versions
            .iter()
            .filter_map(|version| source(version.as_object()?))
            .map(|mut source| {
                let audio = source.server_track_preferences;
                source.server_track_preferences = ServerTrackPreferences {
                    audio_stream_index: audio.audio_stream_index,
                    resolved_audio_stream_index: audio.resolved_audio_stream_index,
                    ..subtitles.clone()
                };
                source.trickplay_available = has_previews(&source.id);
                source
            })
            .collect(),
        ..PlaybackInfo::default()
    }
}

// Editions

struct Part<'a> {
    index: i32,
    wire: &'a Object,
}

/// An edition's parts in playing order, and how many it has in all. Numbering starts at 1.
fn parts(variant: &impl Wire) -> (Vec<Part<'_>>, i32) {
    let mut parts: Vec<Part<'_>> = variant
        .list("parts")
        .iter()
        .filter_map(Value::as_object)
        .enumerate()
        .map(|(position, wire)| {
            let fallback = i32::try_from(position + 1).unwrap_or(i32::MAX);
            let index = ["part_index", "presentation_part_index"]
                .iter()
                .find(|key| wire.has(key))
                .and_then(|key| wire.int(key))
                .filter(|index| *index >= 0);
            Part {
                index: index.unwrap_or(fallback),
                wire,
            }
        })
        .collect();
    parts.sort_by_key(|part| part.index);
    let total = variant
        .int("part_count")
        .filter(|count| *count > 0)
        .unwrap_or_else(|| i32::try_from(parts.len()).unwrap_or(i32::MAX));
    (parts, total)
}

/// Every version of every part, each told which edition and part it belongs to.
fn part_versions(variants: &[Value]) -> Vec<Value> {
    let mut versions = Vec::new();
    for variant in variants.iter().filter(|variant| variant.is_object()) {
        let (parts, total) = parts(variant);
        for part in parts {
            for version in part
                .wire
                .list("versions")
                .iter()
                .filter_map(Value::as_object)
            {
                let mut version = version.clone();
                version.insert(
                    "playback_variant_id".to_owned(),
                    variant.text("variant_id").into(),
                );
                version
                    .entry("presentation_part_index")
                    .or_insert_with(|| part.index.into());
                if total > 0 {
                    version
                        .entry("presentation_part_total")
                        .or_insert_with(|| total.into());
                }
                versions.push(version.into());
            }
        }
    }
    versions
}

fn version(wire: &Object, connection_id: &str, item_id: &str) -> Option<MediaVersion> {
    let file_id = wire.owned("file_id");
    if file_id.is_empty() {
        return None;
    }
    let int = |key| wire.int(key).unwrap_or_default();
    let subtitles = either(wire, "subtitle_tracks", "subtitles");
    let lists = [
        (wire.list("video_tracks"), MediaStreamKind::Video),
        (wire.list("audio_tracks"), MediaStreamKind::Audio),
        (subtitles, MediaStreamKind::Subtitle),
    ];
    let media_streams = lists
        .iter()
        .flat_map(|(tracks, kind)| streams(tracks, kind.clone()).map(|(_, stream)| stream))
        .collect();
    let [video_tracks, audio_tracks, subtitle_tracks] =
        lists.map(|(wire, kind)| tracks(wire, kind));
    let part = |key| wire.has(key).then(|| wire.int(key).unwrap_or_default());
    Some(MediaVersion {
        id: file_id.clone(),
        media_version_id: file_id.clone(),
        file_name: wire.owned("file_name"),
        file_path: wire.at("file_path").as_str().map(str::to_owned),
        resolution: wire.owned("resolution"),
        video_codec: wire.owned("codec_video"),
        audio_codec: wire.owned("codec_audio"),
        hdr: wire.flag("hdr"),
        hdr_type: wire
            .at("hdr_type")
            .as_str()
            .unwrap_or(wire.text("video_range_type"))
            .to_owned(),
        hdr10_plus: wire.flag("hdr10_plus"),
        dolby_vision: wire.owned("dolby_vision"),
        dolby_vision_profile: int("dv_profile"),
        width: int("width"),
        height: int("height"),
        trickplay_available: wire.flag("trickplay_available"),
        duration_ms: duration_ms(wire),
        multi_episode_start: int("multi_episode_start"),
        multi_episode_end: int("multi_episode_end"),
        effective_audio_track_index: wire
            .int("effective_audio_track_index")
            .filter(|index| *index >= 0),
        effective_audio_language: wire.owned("effective_audio_language"),
        video_tracks,
        audio_tracks,
        subtitle_tracks,
        media_streams,
        chapters: chapters(wire.list("chapters"), connection_id, item_id, &file_id),
        markers: segments::markers(wire),
        presentation_part_index: part("presentation_part_index"),
        presentation_part_total: part("presentation_part_total"),
        file_id,
    })
}

fn versions(wire: &[Value], connection_id: &str, item_id: &str) -> Vec<MediaVersion> {
    wire.iter()
        .filter_map(|entry| version(entry.as_object()?, connection_id, item_id))
        .collect()
}

/// An item's files. A nested `playback_info` stands in for a detail that lists none itself.
pub(crate) fn item_versions(
    wire: &impl Wire,
    connection_id: &str,
    item_id: &str,
) -> Vec<MediaVersion> {
    fn listed(holder: &impl Wire) -> Vec<Value> {
        match either(holder, "versions", "files") {
            [] => part_versions(holder.list("playback_variants")),
            files => files.to_vec(),
        }
    }
    let mut files = listed(wire);
    if files.is_empty() {
        files = listed(wire.at("playback_info"));
    }
    versions(&files, connection_id, item_id)
}

pub(crate) fn item_variants(
    wire: &impl Wire,
    connection_id: &str,
    item_id: &str,
) -> Vec<PlaybackVariant> {
    let variants = match wire.list("playback_variants") {
        [] => wire.at("playback_info").list("playback_variants"),
        list => list,
    };
    let length = |wire: &Object| milliseconds(wire.number("total_duration").unwrap_or_default());
    variants
        .iter()
        .filter_map(Value::as_object)
        .map(|variant| {
            let (parts, part_count) = parts(variant);
            PlaybackVariant {
                variant_id: variant.owned("variant_id"),
                edition: variant.owned("edition_raw"),
                edition_key: variant.owned("edition_key"),
                presentation_kind: variant.owned("presentation_kind"),
                presentation_group_key: variant.owned("presentation_group_key"),
                part_count,
                total_duration_ms: length(variant),
                default_file_id: variant.owned("default_file_id"),
                parts: parts
                    .into_iter()
                    .map(|part| PlaybackPart {
                        part_index: part.index,
                        default_file_id: part.wire.owned("default_file_id"),
                        total_duration_ms: length(part.wire),
                        versions: versions(part.wire.list("versions"), connection_id, item_id)
                            .into_iter()
                            .map(|mut version| {
                                version.presentation_part_index.get_or_insert(part.index);
                                if part_count > 0 {
                                    version.presentation_part_total.get_or_insert(part_count);
                                }
                                version
                            })
                            .collect(),
                    })
                    .collect(),
            }
        })
        .collect()
}

// Chapters

fn chapter(
    wire: &Object,
    connection_id: &str,
    item_id: &str,
    file_id: &str,
    position: usize,
) -> Option<Chapter> {
    let start = wire
        .number("start_seconds")
        .filter(|start| is_position(*start))?;
    let end = wire.number("end_seconds").filter(|end| end.is_finite());
    if end.is_some_and(|end| !is_position(end) || end < start) {
        return None;
    }
    let index = stream_index(wire, position);
    let thumbnail = wire.text("thumbnail_url");
    let artwork =
        (!thumbnail.is_empty() && !connection_id.is_empty() && !item_id.is_empty()).then(|| {
            // The file names the thumbnail set, so its ID is the tag.
            ArtworkRef::new(connection_id, item_id, ArtworkKind::Chapter, file_id)
                .with_owner(ArtworkOwnerKind::Chapter)
                .with_index(index.max(0))
                .with_source_url(thumbnail)
        });
    Some(Chapter {
        name: wire.owned("title"),
        start_ms: milliseconds(start),
        end_ms: end.map(milliseconds),
        index: Some(index),
        file_id: file_id.to_owned(),
        source: wire.owned("source"),
        thumbnail_thumbhash: wire.owned("thumbnail_thumbhash"),
        artwork,
    })
}

pub(crate) fn chapters(
    wire: &[Value],
    connection_id: &str,
    item_id: &str,
    file_id: &str,
) -> Vec<Chapter> {
    wire.iter()
        .enumerate()
        .filter_map(|(position, entry)| {
            chapter(
                entry.as_object()?,
                connection_id,
                item_id,
                file_id,
                position,
            )
        })
        .collect()
}

/// The chapters of every file an item names, each once.
pub(crate) fn item_chapters(wire: &Value, connection_id: &str, item_id: &str) -> Vec<Chapter> {
    let in_parts = wire
        .list("playback_variants")
        .iter()
        .flat_map(|variant| variant.list("parts"))
        .flat_map(|part| part.list("versions"));
    let mut seen = HashSet::new();
    [wire]
        .into_iter()
        .chain(wire.list("versions"))
        .chain(wire.list("files"))
        .chain(in_parts)
        .flat_map(|file| {
            chapters(
                file.list("chapters"),
                connection_id,
                item_id,
                file.text("file_id"),
            )
        })
        .filter(|chapter| seen.insert((chapter.file_id.clone(), chapter.index, chapter.start_ms)))
        .collect()
}

// Seek previews

/// The preview sheets a manifest describes; nothing when its numbers make no sense, since they size
/// images and divide positions.
pub(crate) fn trickplay(wire: &Value) -> TrickplayInfo {
    let int = |key| wire.int(key).unwrap_or_default();
    let info = TrickplayTileInfo {
        width: int("thumbnail_width"),
        height: int("thumbnail_height"),
        tile_width: int("tile_columns"),
        tile_height: int("tile_rows"),
        thumbnail_count: int("thumbnail_count"),
        interval: int("interval_ms"),
        bandwidth: 0,
    };
    let side = |thumbnail: i32, tiles: i32| {
        (1..=2048).contains(&thumbnail)
            && (1..=256).contains(&tiles)
            && i64::from(thumbnail) * i64::from(tiles) <= 32_768
    };
    let usable = side(info.width, info.tile_width)
        && side(info.height, info.tile_height)
        && info.interval > 0
        && (1..=1_000_000).contains(&info.thumbnail_count);
    if !usable {
        return TrickplayInfo::new();
    }
    let per_sheet = info.tile_width * info.tile_height;
    let sheets = (info.thumbnail_count + per_sheet - 1) / per_sheet;
    if sheets > 10_000 || wire.list("sheets").len() != sheets as usize {
        return TrickplayInfo::new();
    }
    TrickplayInfo::from([(info.width, info)])
}
