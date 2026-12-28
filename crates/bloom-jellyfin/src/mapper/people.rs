use bloom_models::Person;
use bloom_models::artwork::{ArtworkKind, ArtworkRef};
use bloom_models::dates::parse_calendar_date;
use bloom_models::media::MediaRef;
use serde_json::Value;

use super::items::provider_ids;
use crate::wire::Wire;

fn portrait(media: &MediaRef, tag: &str) -> Option<ArtworkRef> {
    let image = ArtworkRef::new(
        &media.connection_id,
        &media.item_id,
        ArtworkKind::Person,
        tag,
    );
    Some(image).filter(|image| !tag.is_empty() && image.is_valid())
}

/// An item's cast and crew. A credit needs no ID: the page then shows it without a link.
pub(super) fn credits(wire: &[Value], connection_id: &str) -> Vec<Person> {
    let credit = |person: &Value| {
        let media = MediaRef::new(connection_id, person.str("Id"));
        Person {
            name: person.text("Name"),
            role: person.text("Role"),
            kind: person.text("Type"),
            artwork: portrait(&media, person.str("PrimaryImageTag")),
            media,
            ..Default::default()
        }
    };
    wire.iter()
        .filter(|person| person.is_object())
        .map(credit)
        .collect()
}

/// A person as an item of their own, from their page or a search.
pub(crate) fn person(wire: &Value, connection_id: &str) -> Option<Person> {
    let media = MediaRef::new(connection_id, wire.str("Id"));
    if media.item_id.is_empty() || wire.str("Name").is_empty() {
        return None;
    }
    // Birth is kept in `PremiereDate` and death in `EndDate`, as midnight UTC.
    let day = |key: &str| {
        parse_calendar_date(wire.str(key))
            .map(|day| day.to_string())
            .unwrap_or_default()
    };
    Some(Person {
        name: wire.text("Name"),
        kind: wire.text("Type"),
        overview: wire.text("Overview"),
        birth_date: day("PremiereDate"),
        death_date: day("EndDate"),
        birthplace: wire
            .list("ProductionLocations")
            .first()
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        provider_ids: provider_ids(wire),
        artwork: portrait(
            &media,
            wire.get("ImageTags").map_or("", |tags| tags.str("Primary")),
        ),
        media,
        ..Default::default()
    })
}
