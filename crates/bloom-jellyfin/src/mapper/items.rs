use std::collections::HashSet;

use bloom_models::artwork::{ArtworkKind, ArtworkRef, ArtworkSet};
use bloom_models::collection::{CollectionKind, MediaCollection};
use bloom_models::dates::parse_instant;
use bloom_models::extras::{Extra, ExtraKind};
use bloom_models::jiff::SignedDuration;
use bloom_models::jiff::tz::TimeZone;
use bloom_models::media::{MediaItem, MediaRef, ProviderIds, UserMediaState};
use bloom_models::{Airing, AiringBadge, AiringType, Chapter, LibraryView};
use serde_json::Value;

use super::people;
use crate::wire::{Wire, names};

/// An item. `None` without an ID.
pub(crate) fn item(wire: &Value, connection_id: &str) -> Option<MediaItem> {
    let media = media_ref(wire, connection_id)?;
    let episode = wire.str("Type") == "Episode";
    let special = |key: &str| if episode { wire.index(key) } else { None };
    Some(MediaItem {
        name: wire.text("Name"),
        sort_name: wire.text("SortName"),
        media_type: wire.str("Type").into(),
        collection_type: wire.text("CollectionType"),
        parent_id: wire.text("ParentId"),
        series_id: wire.text("SeriesId"),
        season_id: wire.text("SeasonId"),
        series_name: wire.text("SeriesName"),
        index_number: wire.index("IndexNumber"),
        parent_index_number: wire.index("ParentIndexNumber"),
        episode_order: wire.text("DisplayOrder"),
        // The `SpecialEpisodeNumbers` field selects these, but they are members of the item itself.
        airs_before_season_number: special("AirsBeforeSeasonNumber"),
        airs_after_season_number: special("AirsAfterSeasonNumber"),
        airs_before_episode_number: special("AirsBeforeEpisodeNumber"),
        overview: wire.text("Overview"),
        production_year: wire.int("ProductionYear"),
        premiere_date: wire.text("PremiereDate"),
        end_date: wire.text("EndDate"),
        date_added: wire.text("DateCreated"),
        official_rating: wire.text("OfficialRating"),
        community_rating: wire.number("CommunityRating"),
        duration_ms: wire.ticks_ms("RunTimeTicks"),
        status: wire.text("Status"),
        child_count: wire
            .get("ChildCount")
            .filter(|count| count.is_number())
            .map(|_| wire.int("ChildCount")),
        recursive_item_count: wire.int("RecursiveItemCount"),
        location_type: wire.text("LocationType"),
        path: wire.text("Path"),
        genres: names(wire.list("Genres")),
        studios: names(wire.list("Studios")),
        tags: names(wire.list("Tags")),
        provider_ids: provider_ids(wire),
        user_state: wire.get("UserData").map(user_state).unwrap_or_default(),
        people: people::credits(wire.list("People"), connection_id),
        artwork: artwork(wire, &media),
        media,
        ..Default::default()
    })
}

fn media_ref(wire: &Value, connection_id: &str) -> Option<MediaRef> {
    Some(MediaRef::new(connection_id, wire.str("Id"))).filter(|media| !media.item_id.is_empty())
}

pub(super) fn provider_ids(wire: &Value) -> ProviderIds {
    let ids = wire
        .get("ProviderIds")
        .and_then(Value::as_object)
        .into_iter()
        .flatten();
    ids.filter_map(|(provider, id)| Some((provider.clone(), id.as_str()?.to_owned())))
        .collect()
}

fn user_state(data: &Value) -> UserMediaState {
    UserMediaState {
        watched: data.flag("Played"),
        favorite: data.flag("IsFavorite"),
        position_ms: data.ticks_ms("PlaybackPositionTicks"),
        unplayed_item_count: data.int("UnplayedItemCount"),
        last_played_at: data.text("LastPlayedDate"),
        // Null when neither.
        user_likes: match data.get("Likes") {
            Some(Value::Bool(true)) => 1,
            Some(Value::Bool(false)) => -1,
            _ => 0,
        },
        ..Default::default()
    }
}

/// Collects references in order. The first of each name also gets its slot.
struct Images<'a> {
    connection_id: &'a str,
    set: ArtworkSet,
}

type Slot = fn(&mut ArtworkSet) -> &mut Option<ArtworkRef>;

impl<'a> Images<'a> {
    fn new(connection_id: &'a str) -> Self {
        Self {
            connection_id,
            set: ArtworkSet::default(),
        }
    }

    fn add(&mut self, slot: Slot, owner: &str, kind: ArtworkKind, tag: &str, index: usize) {
        if self.connection_id.is_empty() || owner.is_empty() || tag.is_empty() {
            return;
        }
        let index = i32::try_from(index).unwrap_or_default();
        let image = ArtworkRef::new(self.connection_id, owner, kind, tag).with_index(index);
        slot(&mut self.set).get_or_insert_with(|| image.clone());
        self.set.all.push(image);
    }

    fn add_backdrops(&mut self, owner: &str, tags: &[Value]) {
        for (index, tag) in tags.iter().enumerate() {
            self.add(
                |set| &mut set.backdrop,
                owner,
                ArtworkKind::Backdrop,
                tag.as_str().unwrap_or_default(),
                index,
            );
        }
    }
}

fn artwork(wire: &Value, media: &MediaRef) -> ArtworkSet {
    let mut images = Images::new(&media.connection_id);
    let tag = |name: &str| wire.get("ImageTags").map_or("", |tags| tags.str(name));
    let first = |keys: &[&str]| {
        keys.iter()
            .map(|key| wire.str(key))
            .find(|id| !id.is_empty())
            .unwrap_or_default()
    };

    let own: [(Slot, ArtworkKind, &str); 6] = [
        (|set| &mut set.primary, ArtworkKind::Primary, "Primary"),
        (|set| &mut set.thumb, ArtworkKind::Thumb, "Thumb"),
        (|set| &mut set.logo, ArtworkKind::Logo, "Logo"),
        (|set| &mut set.banner, ArtworkKind::Banner, "Banner"),
        (|set| &mut set.clear_art, ArtworkKind::ClearArt, "Art"),
        (|set| &mut set.disc, ArtworkKind::Disc, "Disc"),
    ];
    for (slot, kind, name) in own {
        images.add(slot, &media.item_id, kind, tag(name), 0);
    }
    let inherited: [(Slot, ArtworkKind, &str, &str); 4] = [
        (
            |set| &mut set.parent_primary,
            ArtworkKind::Primary,
            first(&["ParentPrimaryImageItemId", "ParentId"]),
            "ParentPrimaryImageTag",
        ),
        (
            |set| &mut set.series_primary,
            ArtworkKind::Primary,
            wire.str("SeriesId"),
            "SeriesPrimaryImageTag",
        ),
        (
            |set| &mut set.series_thumb,
            ArtworkKind::Thumb,
            wire.str("SeriesId"),
            "SeriesThumbImageTag",
        ),
        (
            |set| &mut set.parent_thumb,
            ArtworkKind::Thumb,
            first(&["ParentThumbItemId", "ParentId"]),
            "ParentThumbImageTag",
        ),
    ];
    for (slot, kind, owner, key) in inherited {
        images.add(slot, owner, kind, wire.str(key), 0);
    }

    images.add_backdrops(&media.item_id, wire.list("BackdropImageTags"));
    if images.set.backdrop.is_none() {
        images.add(
            |set| &mut set.backdrop,
            &media.item_id,
            ArtworkKind::Backdrop,
            tag("Backdrop"),
            0,
        );
    }
    let parent = first(&[
        "ParentBackdropItemId",
        "ParentBackdropImageItemId",
        "SeriesId",
    ]);
    images.add_backdrops(parent, wire.list("ParentBackdropImageTags"));
    images.set
}

pub(crate) fn libraries(wire: &[Value], connection_id: &str) -> Vec<LibraryView> {
    let library = |view: &Value| {
        let media = media_ref(view, connection_id)?;
        Some(LibraryView {
            name: view.text("Name"),
            sort_name: view.text("SortName"),
            collection_type: view.text("CollectionType"),
            artwork: artwork(view, &media),
            media,
            ..Default::default()
        })
    };
    wire.iter().filter_map(library).collect()
}

/// Box sets, each ID once. A list may hold other types, which a library scan returns.
pub(crate) fn collections(wire: &[Value], connection_id: &str) -> Vec<MediaCollection> {
    let mut seen = HashSet::new();
    wire.iter()
        .filter_map(|box_set| collection(box_set, connection_id))
        .filter(|collection| seen.insert(collection.media.item_id.clone()))
        .collect()
}

fn collection(wire: &Value, connection_id: &str) -> Option<MediaCollection> {
    let media = media_ref(wire, connection_id)?;
    let name = wire.str("Name").trim();
    if name.is_empty() || connection_id.is_empty() || !matches!(wire.str("Type"), "" | "BoxSet") {
        return None;
    }
    let mut images = Images::new(connection_id);
    let primary = wire.get("ImageTags").map_or("", |tags| tags.str("Primary"));
    images.add(
        |set| &mut set.primary,
        &media.item_id,
        ArtworkKind::Primary,
        primary,
        0,
    );
    images.add_backdrops(&media.item_id, wire.list("BackdropImageTags"));
    Some(MediaCollection {
        collection_kind: CollectionKind::BoxSet,
        name: name.to_owned(),
        overview: wire.text("Overview"),
        item_count: wire
            .get("ChildCount")
            .filter(|count| count.is_number())
            .map(|_| wire.int("ChildCount")),
        artwork: images.set,
        media,
    })
}

/// Episodes to air. Whatever is no episode of a series, or has no date, is left out.
pub(crate) fn airings(wire: &[Value], connection_id: &str) -> Vec<Airing> {
    wire.iter()
        .filter_map(|episode| airing(episode, connection_id))
        .collect()
}

fn airing(wire: &Value, connection_id: &str) -> Option<Airing> {
    let media = media_ref(wire, connection_id)?;
    let series_id = wire.str("SeriesId");
    if wire.str("Type") != "Episode" || series_id.is_empty() {
        return None;
    }
    // Jellyfin keeps an air date, not a time: TMDb's date is stored as the server's local midnight
    // in UTC (05:00Z on a UTC-5 server, 14:00Z the day before on UTC+10), NFO and TVDB as the date
    // itself. The nearest UTC midnight recovers the date for servers from UTC-11 to UTC+12. The
    // instant is dropped, since its time is the server's zone and not when the episode airs.
    let instant = parse_instant(wire.str("PremiereDate"))?;
    let day = instant
        .checked_add(SignedDuration::from_hours(12))
        .ok()?
        .to_zoned(TimeZone::UTC)
        .date();
    let (season_number, episode_number) =
        (wire.index("ParentIndexNumber"), wire.index("IndexNumber"));
    let badge = if season_number == Some(1) {
        AiringBadge::SeriesPremiere
    } else {
        AiringBadge::SeasonPremiere
    };
    let mut images = Images::new(connection_id);
    images.add(
        |set| &mut set.series_primary,
        series_id,
        ArtworkKind::Primary,
        wire.str("SeriesPrimaryImageTag"),
        0,
    );
    Some(Airing {
        airing_type: AiringType::Episode,
        air_date: day.to_string(),
        season_number,
        episode_number,
        episode_title: wire.text("Name"),
        badges: if episode_number == Some(1) {
            vec![badge]
        } else {
            Vec::new()
        },
        connection_id: media.connection_id,
        item_id: media.item_id,
        series_id: series_id.to_owned(),
        series_name: wire.text("SeriesName"),
        artwork: images.set,
        ..Default::default()
    })
}

/// Playable extras. Samples, theme songs and virtual items are left out.
pub(crate) fn extras(wire: &[Value], connection_id: &str, parent_id: &str) -> Vec<Extra> {
    wire.iter()
        .filter_map(|item| extra(item, connection_id, parent_id))
        .collect()
}

fn extra(wire: &Value, connection_id: &str, parent_id: &str) -> Option<Extra> {
    let media = media_ref(wire, connection_id)?;
    let extra_kind = match wire
        .get("ExtraType")
        .and_then(Value::as_str)
        .unwrap_or("Unknown")
    {
        "Trailer" => ExtraKind::Trailer,
        "Featurette" => ExtraKind::Featurette,
        "Clip" => ExtraKind::Clip,
        "BehindTheScenes" => ExtraKind::BehindTheScenes,
        "DeletedScene" => ExtraKind::DeletedScene,
        "Interview" => ExtraKind::Interview,
        "Scene" => ExtraKind::Scene,
        "Short" => ExtraKind::Short,
        "Unknown" => ExtraKind::Other,
        _ => return None,
    };
    if wire.str("LocationType") == "Virtual" {
        return None;
    }
    // Extras have a 16:9 primary still of their own when the server made one.
    let own = artwork(wire, &media);
    let still = own.primary.or(own.thumb);
    Some(Extra {
        parent_id: parent_id.to_owned(),
        name: wire.text("Name"),
        extra_kind,
        duration_ms: wire.ticks_ms("RunTimeTicks"),
        artwork: ArtworkSet {
            all: still.iter().cloned().collect(),
            primary: still,
            ..Default::default()
        },
        media,
        ..Default::default()
    })
}

pub(crate) fn chapters(wire_item: &Value, connection_id: &str, item_id: &str) -> Vec<Chapter> {
    let chapter = |(index, wire): (usize, &Value)| {
        wire.is_object().then(|| {
            let name = wire.str("Name").trim();
            let has_image = !wire.str("ImageTag").is_empty() || !wire.str("ImagePath").is_empty();
            let image = ArtworkRef::new(
                connection_id,
                item_id,
                ArtworkKind::Chapter,
                wire.str("ImageTag"),
            )
            .with_index(index.try_into().unwrap_or_default());
            Chapter {
                name: if name.is_empty() {
                    format!("Chapter {}", index + 1)
                } else {
                    name.to_owned()
                },
                start_ms: wire.ticks_ms("StartPositionTicks"),
                artwork: Some(image).filter(|image| has_image && image.is_valid()),
                ..Default::default()
            }
        })
    };
    wire_item
        .list("Chapters")
        .iter()
        .enumerate()
        .filter_map(chapter)
        .collect()
}
