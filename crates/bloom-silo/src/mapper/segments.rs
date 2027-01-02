use std::collections::HashMap;

use bloom_models::segments::{MediaSegment, MediaSegmentType};
use bloom_models::versions::Marker;
use serde_json::Value;

use super::{is_position, milliseconds};
use crate::json::Wire;

const KINDS: [(&str, MediaSegmentType); 4] = [
    ("intro", MediaSegmentType::Intro),
    ("credits", MediaSegmentType::Outro),
    ("recap", MediaSegmentType::Recap),
    ("preview", MediaSegmentType::Preview),
];

/// The range in seconds. A present but unusable `start_seconds` is not replaced by `start`.
fn range(wire: &Value) -> Option<(f64, f64)> {
    let second = |long: &str, short: &str| {
        wire.number(if wire.has(long) { long } else { short })
            .filter(|value| is_position(*value))
    };
    let start = second("start_seconds", "start")?;
    let end = second("end_seconds", "end")?;
    (end > start).then_some((start, end))
}

/// The markers an item or a file carries itself, one per kind.
pub(crate) fn markers(wire: &impl Wire) -> Vec<Marker> {
    KINDS
        .iter()
        .filter_map(|(name, _)| {
            let marker = wire.at(name);
            let (start, end) = range(marker)?;
            Some(Marker {
                kind: (*name).to_owned(),
                start_ms: milliseconds(start),
                end_ms: milliseconds(end),
                source: marker.owned("source"),
                provider: marker.owned("provider"),
                confidence: marker.number("confidence").unwrap_or_default(),
                algorithm: marker.owned("algorithm"),
                detected_at: marker.owned("detected_at"),
            })
        })
        .collect()
}

/// The skippable ranges of a markers answer.
///
/// `marker_segments` lists every occurrence in source-time order, so a kind can repeat: an intro
/// after a cold open and another midway. The singular fields hold one range per kind and carry the
/// provenance, which an occurrence with the same range keeps.
pub(crate) fn segments(item_id: &str, wire: &Value) -> Vec<MediaSegment> {
    let file_id = wire.text("file_id");
    let segment =
        |name: &str, kind: &MediaSegmentType, range_of: &Value, provenance: &Value, nth| {
            let (start, end) = range(range_of)?;
            Some(MediaSegment {
                id: match (file_id, nth) {
                    ("", _) => String::new(),
                    (_, 0) => format!("{file_id}:{name}"),
                    _ => format!("{file_id}:{name}:{nth}"),
                },
                item_id: item_id.to_owned(),
                segment_type: kind.clone(),
                start_ms: milliseconds(start),
                end_ms: milliseconds(end),
                source: provenance.owned("source"),
                confidence: provenance.number("confidence").unwrap_or_default(),
                ..MediaSegment::default()
            })
        };

    let mut seen: HashMap<&str, i32> = HashMap::new();
    let occurrences: Vec<_> = wire
        .list("marker_segments")
        .iter()
        .filter_map(|occurrence| {
            let (name, kind) = KINDS
                .iter()
                .find(|(name, _)| *name == occurrence.text("kind"))?;
            let singular = wire.at(name);
            let same = ["start_seconds", "end_seconds"]
                .iter()
                .all(|key| singular.number(key) == occurrence.number(key));
            let nth = seen.entry(name).or_default();
            let provenance = if same { singular } else { occurrence };
            let mapped = segment(name, kind, occurrence, provenance, *nth)?;
            *nth += 1;
            Some(mapped)
        })
        .collect();
    if !occurrences.is_empty() {
        return occurrences;
    }
    KINDS
        .iter()
        .filter_map(|(name, kind)| segment(name, kind, wire.at(name), wire.at(name), 0))
        .collect()
}
