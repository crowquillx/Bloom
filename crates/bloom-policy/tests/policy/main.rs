//! Ports of the C++ policy tests, plus cases for behaviour the C++ had no test for.

mod audio;
mod diagnostics;
mod dolby_vision;
mod episodes;
mod hdr;
mod merge;
mod playback;
mod segments;
mod session;
mod shuffle;
mod subtitle_style;
mod tracks;
mod versions;

use bloom_models::{MediaItem, MediaRef, MediaSource, MediaStream, MediaStreamKind, MediaType};

fn item(id: &str, media_type: MediaType) -> MediaItem {
    MediaItem {
        media: MediaRef::new("connection-1", id),
        name: id.into(),
        media_type,
        ..MediaItem::default()
    }
}

fn source(id: &str, name: &str, path: &str, media_streams: Vec<MediaStream>) -> MediaSource {
    MediaSource {
        id: id.into(),
        name: name.into(),
        path: path.into(),
        media_streams,
        ..MediaSource::default()
    }
}

fn stream(kind: MediaStreamKind, index: i32, language: &str) -> MediaStream {
    MediaStream {
        index,
        kind,
        language: language.into(),
        ..MediaStream::default()
    }
}

fn audio(index: i32, language: &str) -> MediaStream {
    stream(MediaStreamKind::Audio, index, language)
}

fn subtitle(index: i32, language: &str) -> MediaStream {
    stream(MediaStreamKind::Subtitle, index, language)
}

fn video(range: &str) -> MediaStream {
    MediaStream {
        video_range: range.into(),
        ..stream(MediaStreamKind::Video, 0, "")
    }
}

fn dolby_vision(profile: i32, compatibility_id: i32, range_type: &str, title: &str) -> MediaSource {
    let stream = MediaStream {
        dolby_vision_profile: profile,
        dolby_vision_bl_signal_compatibility_id: compatibility_id,
        video_range_type: range_type.into(),
        title: title.into(),
        ..video("HDR")
    };
    source("dv", title, "/media/dv.mkv", vec![stream])
}
