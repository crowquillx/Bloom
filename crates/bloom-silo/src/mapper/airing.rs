//! Episodes to air: a card's next one, and the calendar.

use bloom_models::airing::{Airing, AiringBadge, AiringType};
use bloom_models::artwork::ArtworkKind;
use bloom_models::dates::{parse_calendar_date, parse_instant};
use jiff::Timestamp;
use serde_json::Value;

use super::artwork;
use crate::json::Wire;

fn airing(wire: &impl Wire, air_date: &str, air_at: &str) -> Option<Airing> {
    Some(Airing {
        airing_type: wire.text("type").into(),
        air_date: parse_calendar_date(air_date)?.to_string(),
        air_at: parse_instant(air_at)
            .and_then(|instant| Timestamp::from_second(instant.as_second()).ok())
            .map(|instant| instant.to_string())
            .unwrap_or_default(),
        season_number: wire.int("season_number").filter(|number| *number >= 0),
        episode_number: wire.int("episode_number").filter(|number| *number >= 0),
        episode_title: wire.owned("episode_title"),
        badges: wire
            .texts("badges")
            .into_iter()
            .map(AiringBadge::from)
            .collect(),
        ..Airing::default()
    })
}

/// A card's `upcoming_event`. Its date is the source's and its time the network's wall clock
/// without a zone, so the airing carries no instant.
pub(crate) fn upcoming(wire_item: &impl Wire) -> Option<Airing> {
    let event = wire_item.at("upcoming_event").as_object()?;
    airing(event, event.text("air_date"), "")
}

/// The calendar's episodes and season premieres. An entry without a series is a movie release.
pub(crate) fn calendar(events: &[Value], connection_id: &str) -> Vec<Airing> {
    events
        .iter()
        .filter_map(|event| {
            let series_id = event.owned("series_id");
            if series_id.is_empty() {
                return None;
            }
            let mut mapped = airing(event, event.text("local_air_date"), event.text("air_at"))?;
            let item_id = event.owned("content_id");
            // Without an instant the network's zone is unknown: its wall clock is kept as such.
            if mapped.air_at.is_empty() && is_wall_clock(event.text("air_time")) {
                mapped.air_time = event.owned("air_time");
            }
            // An episode shows its series' poster; a season premiere its season's, which the
            // season owns.
            let owner = match mapped.airing_type {
                AiringType::SeasonPremiere if !item_id.is_empty() => &item_id,
                _ => &series_id,
            };
            let poster = artwork::image(
                connection_id,
                owner,
                ArtworkKind::Primary,
                event.text("poster_url"),
            );
            artwork::add(&mut mapped.artwork, |set| &mut set.series_primary, poster);
            Some(Airing {
                connection_id: connection_id.to_owned(),
                series_name: event.owned("title"),
                watched: event.flag("watched"),
                item_id,
                series_id,
                ..mapped
            })
        })
        .collect()
}

/// `HH:mm`.
fn is_wall_clock(text: &str) -> bool {
    let in_range = |part: &str, limit: u8| {
        part.len() == 2
            && part.bytes().all(|digit| digit.is_ascii_digit())
            && part.parse::<u8>().is_ok_and(|number| number < limit)
    };
    text.split_once(':')
        .is_some_and(|(hours, minutes)| in_range(hours, 24) && in_range(minutes, 60))
}
