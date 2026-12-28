//! The badges a poster shows: what the viewer's server-side layout asks for, filled from an item.

use serde::{Deserialize, Serialize};

use crate::language::english_name;
use crate::media::MediaItem;

named_enum! {
    pub enum PosterBadgeCorner {
        TopLeft => "topLeft",
        TopRight => "topRight",
        BottomLeft => "bottomLeft",
        BottomRight => "bottomRight",
    } default TopLeft
}

named_enum! {
    /// The badges Bloom can fill. Providers translate their own IDs to these.
    pub enum PosterBadgeKind {
        Resolution => "resolution",
        Hdr => "hdr",
        ResolutionHdr => "resolutionHdr",
        Audio => "audio",
        AudioChannels => "audioChannels",
        VideoCodec => "videoCodec",
        Container => "container",
        AspectRatio => "aspectRatio",
        ReleaseType => "releaseType",
        Edition => "edition",
        MultiAudio => "multiAudio",
        MultiSub => "multiSub",
        RatingImdb => "ratingImdb",
        RatingTmdb => "ratingTmdb",
        RatingRtCritic => "ratingRtCritic",
        RatingRtAudience => "ratingRtAudience",
        ContentRating => "contentRating",
        AdvisoryAge => "advisoryAge",
        Year => "year",
        Runtime => "runtime",
        OriginalLanguage => "originalLanguage",
        Studio => "studio",
        Network => "network",
        ShowStatus => "showStatus",
    }
}

/// One badge a poster shows, where, and whether with its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PosterBadgeSlot {
    pub kind: PosterBadgeKind,
    pub corner: PosterBadgeCorner,
    pub show_icon: bool,
}

/// The badges one connection's posters show, in render order. A disabled layout shows nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PosterBadgeLayout {
    pub enabled: bool,
    pub badges: Vec<PosterBadgeSlot>,
}

/// Badges shown per corner; later ones are dropped.
pub const MAX_BADGES_PER_CORNER: usize = 3;

/// A badge to draw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PosterBadge {
    pub corner: PosterBadgeCorner,
    pub kind: PosterBadgeKind,
    pub text: String,
    /// The icon ID, when the layout asks for one and the badge has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<&'static str>,
    /// Rating badges draw this source's logo beside `score`: `imdb`, `tmdb`, `tomatoes` or
    /// `audience`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating_source: Option<&'static str>,
    /// The formatted score without the source name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<String>,
}

#[derive(Default)]
struct Value {
    text: String,
    icon: Option<&'static str>,
    rating: Option<(&'static str, String)>,
}

impl PosterBadgeLayout {
    /// The badges an item shows. Badges whose value the item lacks are skipped before the
    /// per-corner limit applies.
    pub fn resolve(&self, item: &MediaItem) -> Vec<PosterBadge> {
        if !self.enabled {
            return Vec::new();
        }
        let mut per_corner = [0; 4];
        let mut badges = Vec::new();
        for slot in &self.badges {
            let shown = &mut per_corner[slot.corner as usize];
            if *shown >= MAX_BADGES_PER_CORNER {
                continue;
            }
            let value = value_of(slot.kind, item);
            if value.text.is_empty() {
                continue;
            }
            *shown += 1;
            let (rating_source, score) = value.rating.unzip();
            badges.push(PosterBadge {
                corner: slot.corner,
                kind: slot.kind,
                text: value.text,
                icon: value.icon.filter(|_| slot.show_icon),
                rating_source,
                score,
            });
        }
        badges
    }
}

fn value_of(kind: PosterBadgeKind, item: &MediaItem) -> Value {
    use PosterBadgeKind as Kind;
    let summary = &item.media_summary;
    let ratings = &item.ratings;
    match kind {
        Kind::Resolution => with_icon(pretty_resolution(&summary.resolution), "monitor"),
        Kind::Hdr => with_icon(&summary.hdr, "hdr"),
        Kind::ResolutionHdr => {
            with_icon(resolution_hdr(&summary.resolution, &summary.hdr), "monitor")
        }
        Kind::Audio => with_icon(&summary.audio, "audio"),
        Kind::AudioChannels => with_icon(&summary.audio_channels, "surround"),
        Kind::VideoCodec => with_icon(&summary.video_codec, "film"),
        Kind::Container => plain(&summary.container),
        Kind::AspectRatio => with_icon(&summary.aspect_ratio, "aspectRatio"),
        Kind::ReleaseType => plain(&summary.release_type),
        Kind::Edition => plain(&summary.edition),
        Kind::MultiAudio => with_icon(
            if summary.multi_audio {
                "Multi-Audio"
            } else {
                ""
            },
            "languages",
        ),
        Kind::MultiSub => with_icon(if summary.multi_sub { "CC" } else { "" }, "subtitles"),
        Kind::RatingImdb => rating("IMDb", "imdb", ratings.imdb, out_of_ten),
        Kind::RatingTmdb => rating("TMDB", "tmdb", ratings.tmdb, out_of_ten),
        Kind::RatingRtCritic => rating("RT", "tomatoes", ratings.rotten_tomatoes_critic, percent),
        Kind::RatingRtAudience => rating(
            "RT Audience",
            "audience",
            ratings.rotten_tomatoes_audience,
            percent,
        ),
        Kind::ContentRating => with_icon(&item.official_rating, "shield"),
        Kind::AdvisoryAge => {
            let age = item.advisory_age.filter(|age| *age > 0);
            with_icon(
                age.map(|age| format!("{age}+")).unwrap_or_default(),
                "group",
            )
        }
        Kind::Year if item.production_year > 0 => plain(item.production_year.to_string()),
        Kind::Year => Value::default(),
        Kind::Runtime => with_icon(runtime_text(item.runtime_minutes), "clock"),
        Kind::OriginalLanguage => with_icon(language_name(&item.original_language), "globe"),
        Kind::Studio => with_icon(first_non_empty(&item.studios), "business"),
        Kind::Network => with_icon(first_non_empty(&item.networks), "tv"),
        Kind::ShowStatus => with_icon(show_status_text(&item.show_status), "tv"),
    }
}

fn plain(text: impl AsRef<str>) -> Value {
    Value {
        text: text.as_ref().trim().to_owned(),
        ..Value::default()
    }
}

fn with_icon(text: impl AsRef<str>, icon: &'static str) -> Value {
    Value {
        icon: Some(icon),
        ..plain(text)
    }
}

fn rating(mark: &str, source: &'static str, value: f64, format: fn(f64) -> String) -> Value {
    if !value.is_finite() || value <= 0.0 {
        return Value::default();
    }
    let score = format(value);
    Value {
        text: format!("{mark} {score}"),
        icon: None,
        rating: Some((source, score)),
    }
}

fn out_of_ten(value: f64) -> String {
    format!("{:.1}", (value * 10.0).round() / 10.0)
}

fn percent(value: f64) -> String {
    format!("{}%", value.round())
}

fn pretty_resolution(value: &str) -> String {
    let value = value.trim();
    let normalized = value.to_lowercase();
    match normalized.as_str() {
        "2160p" | "4k" | "uhd" => "4K".into(),
        "4320p" | "8k" => "8K".into(),
        _ => match normalized.strip_suffix('p') {
            Some(lines) if !lines.is_empty() && lines.bytes().all(|b| b.is_ascii_digit()) => {
                normalized
            }
            _ => value.to_uppercase(),
        },
    }
}

fn resolution_hdr(resolution: &str, hdr: &str) -> String {
    let resolution = pretty_resolution(resolution);
    if resolution.is_empty() || hdr.trim().is_empty() {
        return resolution;
    }
    format!(
        "{resolution} {}",
        if hdr.contains("DV") { "DV" } else { "HDR" }
    )
}

fn runtime_text(minutes: i32) -> String {
    match (minutes / 60, minutes % 60) {
        _ if minutes <= 0 => String::new(),
        (0, rest) => format!("{rest}m"),
        (hours, rest) => format!("{hours}h {rest}m"),
    }
}

fn language_name(code: &str) -> String {
    let code = code.trim();
    english_name(code).map_or_else(|| code.to_uppercase(), str::to_owned)
}

fn show_status_text(value: &str) -> String {
    let value = value.trim();
    match value.to_lowercase().as_str() {
        "returning" | "returning series" | "continuing" | "in_production" | "in production" => {
            "Returning".into()
        }
        "ended" => "Ended".into(),
        "cancelled" | "canceled" => "Cancelled".into(),
        "upcoming" | "planned" => "Upcoming".into(),
        _ => value.to_owned(),
    }
}

fn first_non_empty(values: &[String]) -> &str {
    values
        .iter()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}
