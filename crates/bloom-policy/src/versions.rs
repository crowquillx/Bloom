//! Which file plays when a title has several versions.

use std::cmp::Reverse;

use bloom_models::{MediaSource, MediaStream};

use crate::hdr::HdrKind;

/// How a fresh playback picks a version.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VersionPreference {
    #[default]
    HighestQuality,
    Smallest,
    /// Ask first; the highest quality where no prompt is allowed.
    Ask,
}

/// What the last played version was, so that the next episode uses its counterpart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionAffinity {
    pub folder: String,
    pub name: String,
    pub signature: String,
}

impl VersionAffinity {
    pub fn of(source: &MediaSource) -> Self {
        Self {
            folder: parent_folder(source),
            name: source.name.clone(),
            signature: signature(source),
        }
    }
}

/// The version to play: the forced one, else the counterpart of the previous version, else what
/// `preference` ranks first.
pub fn select_version<'a>(
    sources: &[&'a MediaSource],
    forced_id: Option<&str>,
    previous: Option<&VersionAffinity>,
    preference: VersionPreference,
) -> Option<&'a MediaSource> {
    let find = |matches: &dyn Fn(&MediaSource) -> bool| {
        sources.iter().copied().find(|source| matches(source))
    };
    let forced = forced_id
        .filter(|id| !id.is_empty())
        .and_then(|id| find(&|source| source.id == id));
    let counterpart = || {
        let previous = previous?;
        let folder = key(&previous.folder);
        let name = key(&previous.name);
        let neighbours: Vec<_> = sources
            .iter()
            .copied()
            .filter(|source| !folder.is_empty() && parent_folder(source) == folder)
            .collect();
        // All versions may lie in one folder, which then tells nothing about them.
        let among = if neighbours.is_empty() { sources } else { &neighbours[..] };
        let find = |matches: &dyn Fn(&MediaSource) -> bool| {
            among.iter().copied().find(|source| matches(source))
        };
        let by_name = || find(&|source| !name.is_empty() && key(&source.name) == name);
        let by_signature = || {
            find(&|source| {
                !previous.signature.is_empty() && signature(source) == previous.signature
            })
        };
        match neighbours[..] {
            [only] => Some(only),
            _ => by_name()
                .or_else(by_signature)
                .or_else(|| preferred_version(&neighbours, preference)),
        }
    };
    forced
        .or_else(counterpart)
        .or_else(|| preferred_version(sources, preference))
}

/// Highest quality: most pixels, then HDR, bitrate and size. Smallest: size, then bitrate and
/// pixels. An unknown value ranks last and ties keep the server's order.
pub fn preferred_version<'a>(
    sources: &[&'a MediaSource],
    preference: VersionPreference,
) -> Option<&'a MediaSource> {
    let sources = sources.iter().copied();
    let positive = |value: i64| value.max(0);
    if preference == VersionPreference::Smallest {
        let known = |value: i64| if value > 0 { value } else { i64::MAX };
        return sources.min_by_key(|source| {
            (
                known(source.size),
                known(source.bit_rate),
                known(pixels(source)),
            )
        });
    }
    sources.min_by_key(|source| {
        Reverse((
            pixels(source),
            HdrKind::of(source).is_hdr(),
            positive(source.bit_rate),
            positive(source.size),
        ))
    })
}

/// The versions of the first part of a multi-part release, or every source of any other.
pub fn first_part_versions(sources: &[MediaSource]) -> Vec<&MediaSource> {
    let first = sources
        .iter()
        .map(|source| source.presentation_part_index)
        .filter(|part| *part > 0)
        .min();
    sources
        .iter()
        .filter(|source| first.is_none_or(|part| source.presentation_part_index == part))
        .collect()
}

/// An entry of the version picker during playback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionOption {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub selected: bool,
}

/// The picker's entries. A source without an ID cannot be chosen.
pub fn version_options(sources: &[&MediaSource], active_id: &str) -> Vec<VersionOption> {
    sources
        .iter()
        .filter(|source| !source.id.is_empty())
        .map(|source| VersionOption {
            id: source.id.clone(),
            title: source.name.trim().to_owned(),
            subtitle: version_subtitle(source),
            selected: source.id == active_id,
        })
        .collect()
}

/// `3840x2160 • HDR10 • HEVC • Main 10 • MKV • 25.0 Mbps`, without what is unknown.
pub fn version_subtitle(source: &MediaSource) -> String {
    let mut parts = Vec::new();
    if let Some(video) = first_video(source) {
        if video.width > 0 && video.height > 0 {
            parts.push(format!("{}x{}", video.width, video.height));
        }
        let range = video.video_range.trim();
        if !range.eq_ignore_ascii_case("SDR") {
            parts.push(range.to_uppercase());
        }
        parts.push(video.codec.trim().to_uppercase());
        parts.push(video.profile.trim().to_owned());
    }
    parts.push(source.container.trim().to_uppercase());
    if source.bit_rate > 0 {
        parts.push(format!("{:.1} Mbps", source.bit_rate as f64 / 1e6));
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" • ")
}

fn first_video(source: &MediaSource) -> Option<&MediaStream> {
    source.video_streams().next()
}

fn pixels(source: &MediaSource) -> i64 {
    first_video(source).map_or(0, |video| {
        i64::from(video.width.max(0)) * i64::from(video.height.max(0))
    })
}

/// The folder of the file, cleaned and in lowercase. Empty without one, as when the server hides
/// its paths.
fn parent_folder(source: &MediaSource) -> String {
    // Only Windows takes a backslash for a separator.
    let path = if cfg!(windows) {
        source.path.replace('\\', "/")
    } else {
        source.path.clone()
    };
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let mut parts: Vec<&str> = Vec::new();
    for part in folder.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            ".." if path.starts_with('/') => {}
            part => parts.push(part),
        }
    }
    let folder = parts.join("/");
    let folder = if path.starts_with('/') {
        format!("/{folder}")
    } else {
        folder
    };
    key(&folder.replace('\\', "/"))
}

/// What two encodes of the same release share.
fn signature(source: &MediaSource) -> String {
    let nothing = MediaStream::default();
    let video = first_video(source).unwrap_or(&nothing);
    format!(
        "{}|{}|{}|{}x{}|{}|{}",
        key(&video.codec),
        key(&video.profile),
        key(&video.video_range),
        video.width,
        video.height,
        key(&source.container),
        source.bit_rate
    )
}

fn key(text: &str) -> String {
    text.trim().to_lowercase()
}
