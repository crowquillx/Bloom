//! Reads of answers that only Silo gives and whose requests the services send.

use bloom_models::error::NetworkError;
use bloom_models::shuffle::Shuffle;
use jiff::Zoned;
use serde_json::{Map, Value};
use url::Url;

use crate::json::{Wire, parse_object};
use crate::mapper::item;
use crate::playback::url::absolute;

/// Whether a library row holds more cards than it answered: only when the sent `item_limit` cut
/// it. Without one (0) each section answers its own limit, and reading the section goes no
/// further.
pub fn library_row_has_more(row: &Value, item_limit: i32) -> bool {
    let count = row.int("item_count").unwrap_or_default();
    let total = row.int("total_count").unwrap_or_default();
    item_limit > 0 && count >= item_limit && (total > count || row.flag("has_more"))
}

/// The shuffle in `raw_item` of a shuffle answer.
pub fn map_shuffle(raw_item: &Map<String, Value>, connection_id: &str) -> Shuffle {
    let card = |key| item::detail(raw_item.at(key), connection_id, false).unwrap_or_default();
    Shuffle {
        shuffle_id: raw_item.owned("id"),
        scope_title: raw_item.object("scope").owned("title"),
        current: card("current"),
        next: card("next"),
    }
}

/// The playable form of a theme song grant's URL. Relative ones start at the server's origin.
pub fn theme_song_url(server_url: &Url, grant_url: &str) -> Option<Url> {
    absolute(server_url, grant_url)
}

/// Whether the calendar read failed because the server does not know the zone's name. It is then
/// worth one more try with [`offset_time_zone_id`].
pub fn rejects_time_zone(error: &NetworkError) -> bool {
    matches!(error.http_status, Some(400 | 422))
        && parse_object(&error.response_body).is_some_and(|problem| {
            problem
                .list("errors")
                .iter()
                .any(|error| error.text("location") == "query.timezone")
        })
}

/// The Etc zone of the viewer's whole-hour offset now. The names invert the sign: UTC-5 is
/// `Etc/GMT+5`. `None` for an offset off the hour, which no Etc zone names.
pub fn offset_time_zone_id(now: &Zoned) -> Option<String> {
    let offset = now.offset().seconds();
    let hours = offset / 3600;
    match hours {
        _ if offset % 3600 != 0 => None,
        0 => Some("Etc/UTC".to_owned()),
        -12..=14 => Some(format!("Etc/GMT{:+}", -hours)),
        _ => None,
    }
}
