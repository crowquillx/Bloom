//! Movies, series, seasons and episodes, as cards and details.

use bloom_models::artwork::{ArtworkKind, ArtworkOwnerKind};
use bloom_models::extras::{Extra, ExtraKind};
use bloom_models::media::{MediaItem, MediaRef, MediaSummary, MediaType, Ratings, ServerRating};
use serde_json::{Map, Value};

use super::state::State;
use super::{airing, artwork, milliseconds, people, segments, versions};
use crate::json::{Wire, int64};

type Object = Map<String, Value>;

fn media_type(wire: &Object) -> MediaType {
    let sent = wire.text("type");
    // A series' seasons and a season's episodes omit the type; their required fields tell them
    // apart.
    let name = if !sent.is_empty() {
        sent
    } else if wire.has("episode_number") {
        "episode"
    } else if wire.has("season_number") && wire.has("episode_count") {
        "season"
    } else {
        ""
    };
    match name.trim().to_lowercase().as_str() {
        "movie" => MediaType::Movie,
        "series" | "show" => MediaType::Series,
        "season" => MediaType::Season,
        "episode" => MediaType::Episode,
        "person" => MediaType::Person,
        "audiobook" => MediaType::AudioBook,
        "ebook" => MediaType::Book,
        "music" | "audio" => MediaType::Audio,
        _ => MediaType::Other(name.to_owned()),
    }
}

/// The first of these members that is a string, even an empty one.
fn first_string<'a>(wire: &'a Object, keys: &[&str]) -> &'a str {
    keys.iter()
        .find_map(|key| wire.at(key).as_str())
        .unwrap_or_default()
}

/// A card or detail. `None` without an ID.
pub(crate) fn item(wire: &Value, connection_id: &str) -> Option<MediaItem> {
    let wire = wire.as_object()?;
    let item_id = wire.first_text(&["content_id", "media_item_id"]);
    if item_id.is_empty() {
        return None;
    }
    let text = |keys: &[&str]| first_string(wire, keys).to_owned();
    let int = |key| wire.int(key).unwrap_or_default();
    let index = |key| wire.int(key).filter(|number| *number >= 0);
    let count = |key| wire.has(key).then(|| wire.int(key).unwrap_or_default());

    let state = State::of(wire);
    let media_type = media_type(wire);
    let files = versions::item_versions(wire, connection_id, &item_id);
    let variants = versions::item_variants(wire, connection_id, &item_id);
    let series_id = wire.owned("series_id");
    let season_id = wire.owned("season_id");

    let seconds = |value: &Value| value.as_f64().map(milliseconds);
    let duration_ms = seconds(wire.at("duration_seconds"))
        .or_else(|| seconds(state.own?.at("duration_seconds")))
        .or_else(|| Some(variants.first()?.total_duration_ms).filter(|length| *length > 0))
        .or_else(|| Some(files.first()?.duration_ms).filter(|length| *length > 0))
        .or_else(|| Some(milliseconds(wire.number("runtime")? * 60.0)))
        .unwrap_or_default();
    let default_file_id = [
        wire.text("default_file_id"),
        wire.text("file_id"),
        variants
            .first()
            .map_or("", |variant| variant.default_file_id.as_str()),
        files.first().map_or("", |file| file.file_id.as_str()),
    ]
    .into_iter()
    .find(|id| !id.is_empty())
    .unwrap_or_default()
    .to_owned();
    let restrictions = match (wire.at("restrictions"), wire.at("access_restrictions")) {
        (own @ Value::Object(_), _) => Some(own),
        (_, access @ Value::Object(_)) => Some(access),
        (list @ Value::Array(_), _) => Some(list),
        _ => None,
    };
    let parent_id = [wire.text("parent_id"), &season_id, &series_id]
        .into_iter()
        .find(|id| !id.is_empty())
        .unwrap_or_default()
        .to_owned();

    Some(MediaItem {
        media: MediaRef::new(connection_id, &item_id),
        name: text(&["title", "name"]),
        sort_name: text(&["sort_title", "title", "name"]),
        original_title: wire.owned("original_title"),
        index_number: index(if media_type == MediaType::Season {
            "season_number"
        } else {
            "episode_number"
        }),
        media_type,
        parent_id,
        season_id,
        series_name: wire.owned("series_title"),
        parent_index_number: index("season_number"),
        overview: wire.owned("overview"),
        tagline: wire.owned("tagline"),
        production_year: int("year"),
        premiere_date: text(&["release_date", "air_date"]),
        end_date: wire.owned("last_air_date"),
        date_added: wire.owned("added_at"),
        official_rating: wire.owned("content_rating"),
        community_rating: wire
            .number("rating_imdb")
            .or_else(|| wire.number("rating_tmdb"))
            .unwrap_or_default(),
        duration_ms,
        runtime_minutes: int("runtime"),
        status: text(&["show_status", "status"]),
        show_status: wire.owned("show_status"),
        season_count: count("season_count"),
        episode_count: count("episode_count"),
        child_count: count("episode_count").or_else(|| count("season_count")),
        genres: wire.texts("genres"),
        studios: wire.texts("studios"),
        networks: wire.texts("networks"),
        tags: wire.texts("keywords"),
        provider_ids: people::provider_ids(wire),
        is_in_progress: state.is_in_progress(),
        user_state: state.user_state(),
        progress_updated_at: wire.owned("progress_updated_at"),
        people: people::credits(wire, connection_id),
        default_file_id,
        versions: files,
        playback_variants: variants,
        subtitles: versions::subtitle_tracks(wire.list("subtitles")),
        markers: segments::markers(wire),
        ratings: Ratings {
            imdb: wire.number("rating_imdb").unwrap_or_default(),
            tmdb: wire.number("rating_tmdb").unwrap_or_default(),
            rotten_tomatoes_critic: int("rating_rt_critic").into(),
            rotten_tomatoes_audience: int("rating_rt_audience").into(),
        },
        server_ratings: server_ratings(wire),
        next_airing: airing::upcoming(wire),
        media_summary: media_summary(wire.at("overlay_summary")),
        advisory_age: wire
            .at("advisory_age")
            .is_number()
            .then(|| int("advisory_age")),
        original_language: wire.owned("original_language"),
        recommendation_reason: wire.owned("reason"),
        recommendation_reason_detail: wire.owned("reason_detail"),
        restrictions: restrictions.cloned(),
        restricted: wire.at("restricted").as_bool(),
        extras: wire
            .at("extras")
            .as_array()
            .map(|list| extras(list, connection_id, &item_id)),
        artwork: artwork::of_item(wire, connection_id, &item_id, &series_id),
        series_id,
        ..MediaItem::default()
    })
}

/// A detail read. Only it can say that a title has no extras, so it always carries the list.
pub(crate) fn detail(
    wire: &Value,
    connection_id: &str,
    extended_artwork: bool,
) -> Option<MediaItem> {
    let mut item = item(wire, connection_id)?;
    item.extras.get_or_insert_default();
    if extended_artwork && (item.is_movie() || item.is_series()) {
        artwork::add_extended(&mut item.artwork, wire, connection_id, &item.media.item_id);
    }
    Some(item)
}

/// What poster badges show of the best file.
fn media_summary(overlay: &Value) -> MediaSummary {
    MediaSummary {
        resolution: overlay.trimmed("resolution"),
        hdr: overlay.trimmed("hdr"),
        audio: overlay.trimmed("audio"),
        audio_channels: overlay.trimmed("audio_channels"),
        video_codec: overlay.trimmed("video_codec"),
        container: overlay.trimmed("container"),
        aspect_ratio: overlay.trimmed("aspect_ratio"),
        release_type: overlay.trimmed("release_type"),
        edition: overlay.trimmed("edition"),
        multi_audio: overlay.flag("multi_audio"),
        multi_sub: overlay.flag("multi_sub"),
    }
}

/// The ratings a title page shows. Details carry them in the server's order, limited to the sources
/// an administrator shows; an empty list means none. Without the list (cards, older servers) the
/// fixed rating fields stand in.
fn server_ratings(wire: &Object) -> Vec<ServerRating> {
    let rating = |source: &str, name: &str, score: f64, display: String| ServerRating {
        source: source.to_owned(),
        name: name.to_owned(),
        score: score.clamp(0.0, 100.0),
        display,
    };
    if let Some(listed) = wire.at("ratings").as_array() {
        return listed
            .iter()
            .filter_map(|entry| {
                let (source, name) = (entry.trimmed("source"), entry.trimmed("name"));
                let display = entry.trimmed("display");
                let score = entry.number("score")?;
                if source.is_empty() || display.is_empty() {
                    return None;
                }
                let name = if name.is_empty() { &source } else { &name };
                // A plugin's source keeps its own name.
                let source = match source.as_str() {
                    "rt_critic" => "rottenTomatoesCritic",
                    "rt_audience" => "rottenTomatoesAudience",
                    own => own,
                };
                Some(rating(source, name, score, display))
            })
            .collect();
    }
    let out_of_ten = |key, source, name| {
        let value = wire.number(key).filter(|value| *value > 0.0)?;
        Some(rating(source, name, value * 10.0, format!("{value:.1}")))
    };
    let percent = |key, source, name| {
        let value = int64(wire.at(key)).filter(|value| (1..=100).contains(value))?;
        Some(rating(source, name, value as f64, format!("{value}%")))
    };
    [
        out_of_ten("rating_imdb", "imdb", "IMDb"),
        out_of_ten("rating_tmdb", "tmdb", "TMDB"),
        percent(
            "rating_rt_critic",
            "rottenTomatoesCritic",
            "Rotten Tomatoes",
        ),
        percent(
            "rating_rt_audience",
            "rottenTomatoesAudience",
            "Popcornmeter",
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// A title's local extras. Kinds Bloom does not know count as other, as they do on the server.
pub(crate) fn extras(wire: &[Value], connection_id: &str, parent_id: &str) -> Vec<Extra> {
    wire.iter()
        .enumerate()
        .filter(|(_, extra)| !extra.text("content_id").is_empty())
        .map(|(position, extra)| {
            let file_id = extra.at("file_id");
            let mut mapped = Extra {
                media: MediaRef::new(connection_id, extra.text("content_id")),
                parent_id: parent_id.to_owned(),
                name: extra.trimmed("title"),
                extra_kind: match extra.text("kind") {
                    "trailer" => ExtraKind::Trailer,
                    "teaser" => ExtraKind::Teaser,
                    "featurette" => ExtraKind::Featurette,
                    "clip" => ExtraKind::Clip,
                    "behind_the_scenes" => ExtraKind::BehindTheScenes,
                    "bloopers" => ExtraKind::Bloopers,
                    "deleted_scene" => ExtraKind::DeletedScene,
                    _ => ExtraKind::Other,
                },
                duration_ms: milliseconds(extra.number("duration_seconds").unwrap_or_default()),
                // A number here, unlike every other file ID.
                file_id: match int64(file_id) {
                    Some(number) => number.to_string(),
                    None => extra.owned("file_id"),
                },
                ..Extra::default()
            };
            let still = artwork::image(
                connection_id,
                parent_id,
                ArtworkKind::Primary,
                extra.text("still_url"),
            );
            artwork::add(
                &mut mapped.artwork,
                |set| &mut set.primary,
                still.map(|image| image.owned_by(ArtworkOwnerKind::Extra).at(position)),
            );
            if mapped.artwork.primary.is_some() {
                mapped.artwork.thumbhashes.poster = extra.owned("still_thumbhash");
            }
            mapped
        })
        .collect()
}
