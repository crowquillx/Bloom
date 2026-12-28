//! Ports of the C++ model tests, plus the formats other code and older caches depend on.

mod artwork;
mod errors;
mod home;
mod json;
mod libraries;
mod misc;
mod provider;
mod subtitles;

use bloom_models::{MediaItem, MediaRef, MediaType};

fn movie(id: &str) -> MediaItem {
    item(id, MediaType::Movie)
}

fn item(id: &str, media_type: MediaType) -> MediaItem {
    MediaItem {
        media: MediaRef::new("connection-1", id),
        name: id.into(),
        media_type,
        ..MediaItem::default()
    }
}

fn ids(items: &[MediaItem]) -> Vec<&str> {
    items.iter().map(MediaItem::item_id).collect()
}
