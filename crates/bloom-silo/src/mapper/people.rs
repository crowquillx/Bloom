use bloom_models::artwork::{ArtworkKind, ArtworkOwnerKind, ArtworkRef};
use bloom_models::dates::parse_calendar_date;
use bloom_models::media::{MediaRef, ProviderIds};
use bloom_models::person::Person;
use serde_json::Value;

use super::artwork;
use crate::json::Wire;

/// Outside IDs, from the entry's own fields or its `provider_ids`.
pub(crate) fn provider_ids(wire: &impl Wire) -> ProviderIds {
    let nested = wire.at("provider_ids");
    [
        ("Imdb", "imdb_id", "imdb"),
        ("Tmdb", "tmdb_id", "tmdb"),
        ("Tvdb", "tvdb_id", "tvdb"),
        ("Plex", "plex_guid", "plex"),
    ]
    .into_iter()
    .filter_map(|(name, long, short)| {
        let mut id = wire.first_text(&[long, short]);
        if id.is_empty() {
            id = nested.first_text(&[long, name, short]);
        }
        (!id.is_empty()).then(|| (name.to_owned(), id))
    })
    .collect()
}

fn photo(wire: &Value, connection_id: &str, person_id: &str) -> Option<ArtworkRef> {
    let url = wire.text("photo_url");
    let image = artwork::image(connection_id, person_id, ArtworkKind::Person, url)?;
    Some(image.owned_by(ArtworkOwnerKind::Person).finish())
}

/// An item's cast, then its crew.
pub(crate) fn credits(wire_item: &impl Wire, connection_id: &str) -> Vec<Person> {
    [("cast", "Actor", "character"), ("crew", "Crew", "job")]
        .into_iter()
        .flat_map(|(list, kind, role)| {
            wire_item
                .list(list)
                .iter()
                .filter(|credit| !credit.text("name").is_empty())
                .map(move |credit| {
                    let person_id = credit.text("person_id");
                    Person {
                        media: MediaRef::new(connection_id, person_id),
                        name: credit.owned("name"),
                        role: credit.owned(role),
                        kind: kind.to_owned(),
                        artwork: photo(credit, connection_id, person_id),
                        artwork_thumbhash: credit.owned("photo_thumbhash"),
                        provider_ids: provider_ids(credit),
                        ..Person::default()
                    }
                })
        })
        .collect()
}

/// A person page or search result. One without an ID or a name cannot be shown.
pub(crate) fn person(wire: &Value, connection_id: &str) -> Option<Person> {
    let (id, name) = (wire.text("id"), wire.owned("name"));
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let date = |key| {
        parse_calendar_date(wire.text(key))
            .map(|date| date.to_string())
            .unwrap_or_default()
    };
    Some(Person {
        media: MediaRef::new(connection_id, id),
        name,
        overview: wire.owned("bio"),
        birth_date: date("birth_date"),
        death_date: date("death_date"),
        birthplace: wire.owned("birthplace"),
        provider_ids: provider_ids(wire),
        artwork: photo(wire, connection_id, id),
        artwork_thumbhash: wire.owned("photo_thumbhash"),
        ..Person::default()
    })
}
