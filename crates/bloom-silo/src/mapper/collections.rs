//! Libraries, sections and collections.

use std::collections::HashSet;

use bloom_models::artwork::{ArtworkKind, ArtworkOwnerKind, ArtworkSet};
use bloom_models::collection::{CollectionKind, MediaCollection};
use bloom_models::library::{LibraryView, SectionInfo};
use bloom_models::media::MediaRef;
use serde_json::Value;

use super::artwork;
use crate::json::Wire;

/// A library, or one section of a Home or library page.
pub(crate) fn library(wire: &Value, connection_id: &str) -> Option<LibraryView> {
    let id = wire.text("id");
    if wire.at("section_type").is_string() {
        let name = wire.at("title").as_str().unwrap_or(wire.text("name"));
        return (!id.is_empty() && !name.is_empty()).then(|| LibraryView {
            media: MediaRef::new(connection_id, id),
            name: name.to_owned(),
            sort_name: name.to_owned(),
            collection_type: wire.owned("section_type"),
            section: Some(SectionInfo {
                featured: wire.flag("featured"),
                item_limit: wire.int("item_limit").unwrap_or_default(),
                is_custom: wire.flag("is_custom"),
                customized: wire.flag("customized"),
            }),
            ..LibraryView::default()
        });
    }

    let name = wire.text("name");
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let mut images = ArtworkSet::default();
    let poster = artwork::image(
        connection_id,
        id,
        ArtworkKind::Primary,
        wire.text("poster_url"),
    );
    artwork::add(
        &mut images,
        |set| &mut set.primary,
        poster.map(|image| image.owned_by(ArtworkOwnerKind::Library)),
    );
    Some(LibraryView {
        media: MediaRef::new(connection_id, id),
        name: name.to_owned(),
        sort_name: name.to_owned(),
        collection_type: wire.owned("type"),
        sort_order: wire.int("sort_order").unwrap_or_default(),
        artwork: images,
        ..LibraryView::default()
    })
}

/// The entries [`crate::catalog`] made of a collection answer, each ID once.
pub(crate) fn collections(wire: &[Value], connection_id: &str) -> Vec<MediaCollection> {
    let mut seen = HashSet::new();
    wire.iter()
        .filter_map(|entry| {
            let (id, name) = (entry.text("id"), entry.trimmed("title"));
            let kind = match entry.text("kind") {
                "library" => CollectionKind::Library,
                "user" => CollectionKind::User,
                _ => return None,
            };
            if connection_id.is_empty() || id.is_empty() || name.is_empty() || !seen.insert(id) {
                return None;
            }
            let mut images = ArtworkSet::default();
            let picture = |kind, key| {
                artwork::image(connection_id, id, kind, entry.text(key))
                    .map(|image| image.owned_by(ArtworkOwnerKind::Collection))
            };
            artwork::add(
                &mut images,
                |set| &mut set.primary,
                picture(ArtworkKind::Primary, "poster_url"),
            );
            artwork::add(
                &mut images,
                |set| &mut set.backdrop,
                picture(ArtworkKind::Backdrop, "backdrop_url"),
            );
            Some(MediaCollection {
                media: MediaRef::new(connection_id, id),
                collection_kind: kind,
                name,
                overview: entry.owned("description"),
                item_count: entry.int("item_count").filter(|count| *count >= 0),
                artwork: images,
            })
        })
        .collect()
}
