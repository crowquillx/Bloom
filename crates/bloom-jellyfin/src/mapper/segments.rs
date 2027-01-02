use bloom_models::segments::{MediaSegment, MediaSegmentType};
use bloom_models::streams::{TrickplayInfo, TrickplayTileInfo};
use serde_json::Value;

use crate::wire::Wire;

const SOURCE: &str = "jellyfin";

/// `/MediaSegments` markers.
pub(crate) fn media_segments(item_id: &str, wire: &Value) -> Vec<MediaSegment> {
    let segment = |wire: &Value| {
        let (start_ms, end_ms) = (wire.ticks_ms("StartTicks"), wire.ticks_ms("EndTicks"));
        let segment_type = match wire.str("Type") {
            "" => MediaSegmentType::Unknown,
            name => name.into(),
        };
        (end_ms > start_ms).then(|| MediaSegment {
            id: wire.text("Id"),
            item_id: wire
                .get("ItemId")
                .and_then(Value::as_str)
                .unwrap_or(item_id)
                .to_owned(),
            segment_type,
            start_ms,
            end_ms,
            source: SOURCE.into(),
            ..Default::default()
        })
    };
    wire.list("Items").iter().filter_map(segment).collect()
}

/// The Intro Skipper plugin's answer: segments in seconds, by type.
pub(crate) fn intro_skipper(item_id: &str, wire: &Value) -> Vec<MediaSegment> {
    let segment = |(name, wire): (&String, &Value)| {
        let (start, end) = (wire.number("Start"), wire.number("End"));
        let segment_type = match name.as_str() {
            "Introduction" => MediaSegmentType::Intro,
            "Credits" => MediaSegmentType::Outro,
            "Recap" => MediaSegmentType::Recap,
            "Preview" => MediaSegmentType::Preview,
            "Commercial" => MediaSegmentType::Commercial,
            _ => MediaSegmentType::Other(name.clone()),
        };
        (wire.flag("Valid") && start >= 0.0 && end > start).then(|| MediaSegment {
            item_id: wire
                .get("EpisodeId")
                .and_then(Value::as_str)
                .unwrap_or(item_id)
                .to_owned(),
            segment_type,
            start_ms: (start * 1000.0).round() as i64,
            end_ms: (end * 1000.0).round() as i64,
            source: SOURCE.into(),
            ..Default::default()
        })
    };
    wire.as_object()
        .into_iter()
        .flatten()
        .filter_map(segment)
        .collect()
}

/// The preview sheets of the first media source that has any, by width.
pub(crate) fn trickplay(wire_item: &Value) -> TrickplayInfo {
    let duration_ms = wire_item.ticks_ms("RunTimeTicks");
    let sheets = |wire: &Value| TrickplayTileInfo {
        width: wire.int("Width"),
        height: wire.int("Height"),
        tile_width: wire.int("TileWidth"),
        tile_height: wire.int("TileHeight"),
        // Some servers count too few, so the duration sets the least there must be.
        thumbnail_count: wire
            .int("ThumbnailCount")
            .max(thumbnails(duration_ms, wire.int("Interval"))),
        interval: wire.int("Interval"),
        bandwidth: wire.int("Bandwidth"),
    };
    let sources = wire_item
        .get("Trickplay")
        .and_then(Value::as_object)
        .into_iter()
        .flatten();
    sources
        .map(|(_, widths)| {
            let widths = widths
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, wire)| wire.is_object());
            widths
                .filter_map(|(width, wire)| Some((width.trim().parse().ok()?, sheets(wire))))
                .collect()
        })
        .find(|info: &TrickplayInfo| !info.is_empty())
        .unwrap_or_default()
}

fn thumbnails(duration_ms: i64, interval: i32) -> i32 {
    if interval <= 0 {
        return 0;
    }
    let interval = i64::from(interval);
    ((duration_ms + interval - 1) / interval)
        .try_into()
        .unwrap_or(i32::MAX)
}
