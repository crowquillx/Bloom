//! Poster badges: the viewer's overlay settings, or the server's defaults, as a layout.

use std::collections::HashMap;

use bloom_models::poster_badges::{
    PosterBadgeCorner as Corner, PosterBadgeKind as Kind, PosterBadgeLayout, PosterBadgeSlot,
};
use serde_json::{Map, Value};

use crate::json::{Wire, parse_object};

struct Overlay {
    id: &'static str,
    kind: Kind,
    corner: Corner,
    on: bool,
}

const fn overlay(id: &'static str, kind: Kind, corner: Corner, on: bool) -> Overlay {
    Overlay {
        id,
        kind,
        corner,
        on,
    }
}

/// Silo's own overlay registry (`web/src/lib/overlays/registry`); its order is the default order
/// within a corner. `request_status`, `imdb_top_250` and `rt_certified_fresh` are left out: Bloom
/// never receives what they show.
const OVERLAYS: &[Overlay] = &[
    overlay("resolution", Kind::Resolution, Corner::TopLeft, true),
    overlay("hdr", Kind::Hdr, Corner::TopLeft, true),
    overlay(
        "resolution_hdr",
        Kind::ResolutionHdr,
        Corner::TopLeft,
        false,
    ),
    overlay("audio", Kind::Audio, Corner::TopLeft, true),
    overlay(
        "audio_channels",
        Kind::AudioChannels,
        Corner::TopLeft,
        false,
    ),
    overlay("video_codec", Kind::VideoCodec, Corner::TopLeft, false),
    overlay("container", Kind::Container, Corner::BottomLeft, false),
    overlay(
        "aspect_ratio",
        Kind::AspectRatio,
        Corner::BottomRight,
        false,
    ),
    overlay("release_type", Kind::ReleaseType, Corner::BottomLeft, true),
    overlay("edition", Kind::Edition, Corner::BottomLeft, false),
    overlay("multi_audio", Kind::MultiAudio, Corner::BottomRight, false),
    overlay("multi_sub", Kind::MultiSub, Corner::BottomRight, false),
    overlay("rating_imdb", Kind::RatingImdb, Corner::TopRight, false),
    overlay("rating_tmdb", Kind::RatingTmdb, Corner::TopRight, false),
    overlay("rating_rt", Kind::RatingRtCritic, Corner::TopRight, false),
    overlay(
        "rating_rt_audience",
        Kind::RatingRtAudience,
        Corner::TopRight,
        false,
    ),
    overlay(
        "content_rating",
        Kind::ContentRating,
        Corner::BottomRight,
        false,
    ),
    overlay(
        "advisory_age",
        Kind::AdvisoryAge,
        Corner::BottomRight,
        false,
    ),
    overlay("year", Kind::Year, Corner::BottomLeft, false),
    overlay("runtime", Kind::Runtime, Corner::BottomLeft, false),
    overlay(
        "original_language",
        Kind::OriginalLanguage,
        Corner::BottomLeft,
        false,
    ),
    overlay("studio", Kind::Studio, Corner::BottomRight, false),
    overlay("network", Kind::Network, Corner::BottomRight, false),
    overlay("show_status", Kind::ShowStatus, Corner::TopRight, false),
];

fn corner(position: &str) -> Option<Corner> {
    match position {
        "top-left" => Some(Corner::TopLeft),
        "top-right" => Some(Corner::TopRight),
        "bottom-left" => Some(Corner::BottomLeft),
        "bottom-right" => Some(Corner::BottomRight),
        _ => None,
    }
}

/// `settings` is the profile's effective settings, `defaults` the server-wide overlay
/// configuration.
pub(crate) fn layout(settings: &Value, defaults: &Value) -> PosterBadgeLayout {
    let setting = |key: &str| {
        settings
            .list("items")
            .iter()
            .find(|setting| setting.text("key") == key)
            .map_or(&Value::Null, |setting| setting.at("value"))
    };
    // The profile's choice wins; the server's default is on when it sends none.
    let enabled = setting("ui.card_overlays_enabled")
        .as_bool()
        .or_else(|| defaults.at("enabled").as_bool())
        .unwrap_or(true);
    // A null value means "no preference", so the administrator's document applies.
    let stored = match setting("ui.card_overlays") {
        Value::Null => defaults.at("defaults"),
        own => own,
    };
    PosterBadgeLayout {
        enabled,
        badges: badges(&document(stored)),
    }
}

/// The stored document: an object, or the older encoding of one as a JSON string.
fn document(stored: &Value) -> Map<String, Value> {
    match stored {
        Value::Object(document) => document.clone(),
        Value::String(text) => parse_object(text.as_bytes()).unwrap_or_default(),
        _ => Map::new(),
    }
}

fn badges(document: &Map<String, Value>) -> Vec<PosterBadgeSlot> {
    // Version 2 nests the overlays under `items` and adds a preset and an order; version 1 is a
    // flat map of overlay ID to its settings.
    let version_two = document.int("version") == Some(2)
        || (document.at("preset").is_string() && document.at("items").is_object());
    let (items, preset, order) = if version_two {
        (
            document.object("items"),
            document.text("preset"),
            document.list("order"),
        )
    } else {
        (document, "", &[] as &[Value])
    };
    let preset_prefers_icon = matches!(preset, "vibrant" | "pill");

    let mut shown: Vec<(&str, PosterBadgeSlot)> = OVERLAYS
        .iter()
        .filter_map(|overlay| {
            let own = items.at(overlay.id);
            own.at("enabled")
                .as_bool()
                .unwrap_or(overlay.on)
                .then(|| PosterBadgeSlot {
                    kind: overlay.kind,
                    corner: corner(own.text("position")).unwrap_or(overlay.corner),
                    show_icon: own.at("showIcon").as_bool().unwrap_or(preset_prefers_icon),
                })
                .map(|slot| (overlay.id, slot))
        })
        .collect();
    // The combined badge already shows resolution and dynamic range.
    if shown.iter().any(|(id, _)| *id == "resolution_hdr") {
        shown.retain(|(id, _)| !matches!(*id, "resolution" | "hdr"));
    }

    // An explicit order ranks the overlays it names; the rest follow in registry order.
    let mut rank = HashMap::new();
    for (position, id) in order.iter().filter_map(Value::as_str).enumerate() {
        rank.entry(id).or_insert(position);
    }
    shown.sort_by_key(|(id, _)| rank.get(id).copied().unwrap_or(usize::MAX));
    shown.into_iter().map(|(_, slot)| slot).collect()
}
