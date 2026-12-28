//! The profile's remembered track picks, kept per series or movie.

use bloom_models::http::HttpMethod;
use bloom_models::provider::{
    PlaybackRequest, StoredTrackPreference, TrackPreferenceKind, TrackPreferenceWrite,
};
use bloom_models::streams::{MediaStream, PlaybackInfo};
use serde_json::{Map, Value, json};

use super::decision::SubtitleOrdinals;
use crate::encoding::percent_encoded;
use crate::json::{Wire, parse_object};

type Object = Map<String, Value>;

/// The primary subtag of a language Silo stores: a BCP 47 tag or ISO 639 code. Codes that name no
/// spoken language would invent a preference nobody expressed.
fn spoken_language(tag: &str) -> Option<String> {
    let mut parts = tag.trim().split(['-', '_']);
    let primary = parts.next()?.to_lowercase();
    let is_language = matches!(primary.len(), 2 | 3)
        && primary.bytes().all(|byte| byte.is_ascii_lowercase())
        && parts.all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
    let is_spoken = !matches!(primary.as_str(), "und" | "mul" | "zxx" | "mis");
    (is_language && is_spoken).then_some(primary)
}

fn same_language(left: &str, right: &str) -> bool {
    let left = spoken_language(left);
    left.is_some() && left == spoken_language(right)
}

fn same_text(left: &str, right: &str) -> bool {
    left.trim().to_lowercase() == right.trim().to_lowercase()
}

/// The title Silo reported, which is empty where Bloom shows the container's title instead.
fn silo_title(track: &MediaStream) -> &str {
    if track.title_from_embedded_title {
        ""
    } else {
        &track.title
    }
}

fn insert_text(object: &mut Object, key: &str, value: &str) {
    if !value.trim().is_empty() {
        object.insert(key.to_owned(), value.trim().into());
    }
}

/// The read of the stored audio pick. It matters only where the watch answer's track was set aside
/// as possibly no preference at all.
pub(super) fn read_request(info: &PlaybackInfo) -> Option<PlaybackRequest> {
    let undecided = info.media_sources.iter().any(|source| {
        let server = &source.server_track_preferences;
        server.resolved_audio_stream_index.is_some()
            && server.resolved_audio_stream_index != server.audio_stream_index
    });
    let content_id = &info.track_preference_content_id;
    (undecided && !content_id.trim().is_empty()).then(|| {
        PlaybackRequest::get(format!(
            "/api/v2/audio-prefs/{}",
            percent_encoded(content_id)
        ))
    })
}

/// A stored row makes the resolved track the profile's own choice, even when it is the file's
/// default, but only when the row names it. A file without the picked track resolves past the row,
/// which says nothing about this pick.
pub(super) fn apply(info: &mut PlaybackInfo, stored: StoredTrackPreference<'_>) {
    let StoredTrackPreference::Stored(body) = stored else {
        return;
    };
    let row = parse_object(body).unwrap_or_default();
    for source in &mut info.media_sources {
        let resolved = source.server_track_preferences.resolved_audio_stream_index;
        let named = resolved.is_some()
            && source
                .audio_streams()
                .any(|stream| Some(stream.index) == resolved && names_track(&row, stream));
        if named {
            source.server_track_preferences.audio_stream_index = resolved;
        }
    }
}

/// Whether the row's signature matches the track exactly (Silo's first rule), or its language is
/// the track's. The saved index counts only with a matching language.
fn names_track(row: &Object, track: &MediaStream) -> bool {
    let signature = row.object("track_signature");
    let by_signature = !signature.is_empty()
        && same_language(signature.text("language"), &track.language)
        && same_text(signature.text("title"), silo_title(track))
        && same_text(signature.text("embedded_title"), &track.embedded_title)
        && same_text(signature.text("codec"), &track.codec)
        && same_text(signature.text("layout"), &track.channel_layout)
        && signature.int("channels").unwrap_or_default() == track.channels;
    by_signature || same_language(row.text("audio_language"), &track.language)
}

pub(super) fn write_request(write: &TrackPreferenceWrite) -> Option<PlaybackRequest> {
    if write.content_id.trim().is_empty() {
        return None;
    }
    let (route, body) = match write.kind {
        TrackPreferenceKind::Audio => ("audio-prefs", audio_body(write)?),
        TrackPreferenceKind::Subtitle => ("subtitle-prefs", subtitle_body(write)?),
    };
    Some(PlaybackRequest {
        method: HttpMethod::Put,
        endpoint: format!("/api/v2/{route}/{}", percent_encoded(&write.content_id)),
        body: Some(body.into()),
        // Writing the same preference twice changes nothing.
        replay_safe: true,
        ..PlaybackRequest::default()
    })
}

fn audio_body(write: &TrackPreferenceWrite) -> Option<Object> {
    let index = write.stream_index.filter(|index| *index >= 0)?;
    // The track's position in the file's audio tracks.
    let (ordinal, track) = write
        .media_source
        .audio_streams()
        .enumerate()
        .filter(|(_, stream)| stream.index == index)
        .last()?;
    // Silo recognizes the track in other episodes by matching these fields exactly, so they go
    // back as it reported them. The default flag says nothing about intent.
    let mut signature = Object::new();
    insert_text(&mut signature, "language", &track.language);
    insert_text(&mut signature, "title", silo_title(track));
    insert_text(&mut signature, "embedded_title", &track.embedded_title);
    insert_text(&mut signature, "codec", &track.codec);
    insert_text(&mut signature, "layout", &track.channel_layout);
    if track.channels > 0 {
        signature.insert("channels".to_owned(), track.channels.into());
    }

    let mut body = Object::new();
    body.insert("audio_track_index".to_owned(), ordinal.into());
    if spoken_language(&track.language).is_some() {
        insert_text(&mut body, "audio_language", &track.language);
    }
    if !signature.is_empty() {
        body.insert("track_signature".to_owned(), signature.into());
    }
    Some(body)
}

fn subtitle_body(write: &TrackPreferenceWrite) -> Option<Object> {
    let mut body = Object::new();
    let Some(index) = write.stream_index else {
        // The contract's "subtitles off"; no language is stored.
        body.insert("subtitle_track_index".to_owned(), (-1).into());
        body.insert("subtitle_mode".to_owned(), "off".into());
        return Some(body);
    };
    let ordinal = SubtitleOrdinals::of(&write.media_source).of_stream(index)?;
    let track = write
        .media_source
        .subtitle_streams()
        .filter(|stream| stream.index == index)
        .last()?;
    let mut signature = Object::new();
    let source = if track.is_external {
        "external"
    } else {
        "embedded"
    };
    signature.insert("source".to_owned(), source.into());
    signature.insert("forced".to_owned(), track.is_forced.into());
    signature.insert(
        "hearing_impaired".to_owned(),
        track.is_hearing_impaired.into(),
    );
    insert_text(&mut signature, "language", &track.language);
    insert_text(&mut signature, "codec", &track.codec);
    let label = match track.title.trim() {
        "" => &track.language,
        title => title,
    };
    insert_text(&mut signature, "label", label);

    // `show_forced_subtitles` is left out, so Silo keeps the series' own forced setting instead of
    // pinning the profile's.
    body.insert("subtitle_track_index".to_owned(), json!(ordinal));
    body.insert("subtitle_mode".to_owned(), "always".into());
    body.insert("track_signature".to_owned(), signature.into());
    if spoken_language(&track.language).is_some() {
        insert_text(&mut body, "subtitle_language", &track.language);
    }
    Some(body)
}
