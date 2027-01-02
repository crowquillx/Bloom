//! Reads and writes that no provider trait has an operation for. `bloom-services` sends them; the
//! answers are read with [`crate::JellyfinAdapter`]'s mappings.

use bloom_models::http::HttpMethod;
use bloom_models::provider::PlaybackRequest;
use serde_json::{Value, json};

use crate::query::{Query, pct};

/// The further files of a movie split into parts. Answers an item list.
pub fn additional_parts(item_id: &str, user_id: &str) -> PlaybackRequest {
    read(
        Query::default()
            .with("UserId", pct(user_id))
            .on(&format!("/Videos/{}/AdditionalParts", pct(item_id))),
    )
}

/// The server's intro, recap and credits markers, for `map_media_segments`. Sent once: without them
/// (404 before 10.10) or after an error, external segment services take over.
pub fn media_segments(item_id: &str) -> PlaybackRequest {
    PlaybackRequest::get(format!("/MediaSegments/{}", pct(item_id)))
}

/// What external segment services look an item up by: its provider IDs, numbers and series.
pub fn segment_lookup(item_id: &str, user_id: &str) -> PlaybackRequest {
    PlaybackRequest::get(item_with(
        item_id,
        user_id,
        "ProviderIds,SpecialEpisodeNumbers",
    ))
}

/// The provider IDs of an episode's series, for the same lookup.
pub fn segment_series_lookup(series_id: &str, user_id: &str) -> PlaybackRequest {
    PlaybackRequest::get(item_with(series_id, user_id, "ProviderIds"))
}

/// An item with its seek preview sheets, for `map_trickplay_info`.
pub fn trickplay(item_id: &str, user_id: &str) -> PlaybackRequest {
    read(item_with(item_id, user_id, "Trickplay"))
}

/// Marks a finished item as played.
pub fn mark_played(item_id: &str, user_id: &str) -> PlaybackRequest {
    let endpoint = Query::default()
        .with("UserId", pct(user_id))
        .on(&format!("/UserPlayedItems/{}", pct(item_id)));
    PlaybackRequest::post(endpoint, Some(json!({})))
}

/// The devices signed in to the server, for `map_remote_sessions`.
pub fn sessions() -> PlaybackRequest {
    read("/Sessions".into())
}

/// Signs a device out by removing it. The server lets only administrators do so (403).
pub fn remove_device(device_id: &str) -> PlaybackRequest {
    let endpoint = Query::default().with("id", pct(device_id)).on("/Devices");
    PlaybackRequest {
        method: HttpMethod::Delete,
        endpoint,
        ..Default::default()
    }
}

/// The item of a single-item read: the first of its `Items`, or the answer itself.
pub fn first_item(answer: &Value) -> &Value {
    answer
        .get("Items")
        .and_then(|items| items.get(0))
        .filter(|item| item.is_object())
        .unwrap_or(answer)
}

/// The major number of a `ServerInfo` version, `None` when unknown.
///
/// From 12 on the server scopes a library's box sets itself (`ProviderCollectionScope::Library`)
/// and answers `ItemCollections`. Before 12, or when unknown, read `LibraryScan` instead; known
/// older servers must not be sent `ItemCollections` at all.
pub fn server_major_version(version: &str) -> Option<u32> {
    let version = version.trim();
    let digits = version
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(version.len());
    version[..digits].parse().ok()
}

fn read(endpoint: String) -> PlaybackRequest {
    PlaybackRequest {
        replay_safe: true,
        ..PlaybackRequest::get(endpoint)
    }
}

fn item_with(item_id: &str, user_id: &str, fields: &str) -> String {
    Query::default()
        .with("UserId", pct(user_id))
        .with("Ids", pct(item_id))
        .with("Fields", fields)
        .on("/Items")
}
