use bloom_models::{MediaItem, MediaType, UserMediaState};
use bloom_policy::episodes::{
    Direction, Neighbour, adjacent_episodes, adjacent_season, entry_episode, next_episode,
    season_id,
};

use crate::item;

fn numbered(id: &str, media_type: MediaType, number: i32) -> MediaItem {
    MediaItem {
        index_number: Some(number),
        ..item(id, media_type)
    }
}

fn season(id: &str, number: i32, child_count: i32) -> MediaItem {
    MediaItem {
        child_count: Some(child_count),
        ..numbered(id, MediaType::Season, number)
    }
}

fn episode(id: &str, season: i32, number: i32) -> MediaItem {
    MediaItem {
        sort_name: id.into(),
        series_id: "series-1".into(),
        parent_index_number: Some(season),
        ..numbered(id, MediaType::Episode, number)
    }
}

fn watched(episode: MediaItem, last_played_at: &str) -> MediaItem {
    with_state(episode, true, 0, last_played_at)
}

fn with_state(episode: MediaItem, watched: bool, position_ms: i64, played: &str) -> MediaItem {
    MediaItem {
        user_state: UserMediaState {
            watched,
            position_ms,
            last_played_at: played.into(),
            ..UserMediaState::default()
        },
        ..episode
    }
}

fn after_season(episode: MediaItem, season: i32) -> MediaItem {
    MediaItem {
        airs_after_season_number: Some(season),
        ..episode
    }
}

fn next<'a>(episodes: &'a [MediaItem], after: Option<&str>) -> &'a str {
    next_episode(episodes, after).map_or("", |episode| episode.item_id())
}

#[test]
fn resolves_adjacent_episodes_within_season() {
    let listing = [
        numbered("e1", MediaType::Episode, 1),
        numbered("folder", MediaType::from("Folder"), 0),
        numbered("e2", MediaType::Episode, 2),
        numbered("e3", MediaType::Episode, 3),
    ];
    let around = |id| {
        let name = |neighbour| match neighbour {
            Neighbour::Episode(episode) => MediaItem::item_id(episode),
            Neighbour::InAdjacentSeason => "season",
        };
        adjacent_episodes(&listing, id).map(|(previous, next)| (name(previous), name(next)))
    };
    assert_eq!(around("e2"), Some(("e1", "e3")));
    assert_eq!(around("e1"), Some(("season", "e2")));
    assert_eq!(around("e3"), Some(("e2", "season")));
    assert_eq!(around("other"), None);

    let entry = |direction| entry_episode(&listing, direction).map(MediaItem::item_id);
    assert_eq!(entry(Direction::Next), Some("e1"));
    assert_eq!(entry(Direction::Previous), Some("e3"));
    assert_eq!(entry_episode(&[], Direction::Previous), None);
}

#[test]
fn resolves_adjacent_seasons_skipping_specials() {
    use Direction::{Next, Previous};
    let series = [
        season("specials", 0, 4),
        season("s1", 1, 10),
        season("empty", 2, 0),
        season("s3", 3, 8),
    ];
    for (current, direction, expected) in [
        ("s1", Previous, None),
        ("s1", Next, Some("s3")),
        ("s3", Previous, Some("s1")),
        ("s3", Next, None),
        ("specials", Next, Some("s1")),
        ("unknown", Next, None),
    ] {
        assert_eq!(
            adjacent_season(&series, current, direction),
            expected,
            "{current}"
        );
    }
}

#[test]
fn finds_the_season_of_an_episode() {
    let with = |season: &str, parent: &str| MediaItem {
        season_id: season.into(),
        parent_id: parent.into(),
        ..episode("e", 1, 1)
    };
    assert_eq!(season_id(&with("s1", "other")), Some("s1"));
    assert_eq!(season_id(&with("", "s1")), Some("s1"));
    // A Silo card names only the series.
    assert_eq!(season_id(&with("", "series-1")), None);
    assert_eq!(season_id(&with("", "")), None);
}

#[test]
fn continues_after_the_most_recently_played_episode() {
    let episodes = [
        episode("special-movie", 0, 1),
        watched(episode("s1e1", 1, 1), "2026-03-01T18:00:00Z"),
        episode("s1e2", 1, 2),
        watched(episode("s1e3", 1, 3), "2026-03-05T18:00:00Z"),
        episode("s1e4", 1, 4),
    ];
    assert_eq!(next(&episodes, None), "s1e4");
}

#[test]
fn prefers_the_most_recent_unfinished_episode() {
    let episodes = [
        watched(episode("s1e1", 1, 1), "2026-03-01T18:00:00Z"),
        with_state(episode("s1e2", 1, 2), false, 9_000, "2026-03-04T18:00:00Z"),
        with_state(episode("s1e3", 1, 3), false, 3_000, "2026-03-03T18:00:00Z"),
    ];
    assert_eq!(next(&episodes, None), "s1e2");
}

#[test]
fn goes_on_after_a_given_episode() {
    let episodes = [
        watched(episode("s1e1", 1, 1), ""),
        with_state(episode("s1e2", 1, 2), false, 4_000, ""),
        episode("s1e3", 1, 3),
    ];
    assert_eq!(next(&episodes, Some("s1e2")), "s1e3");
    // Nothing follows the last one, whatever is left before it.
    assert_eq!(next(&episodes, Some("s1e3")), "");
}

#[test]
fn places_specials_where_they_aired() {
    let before_e2 = MediaItem {
        airs_before_season_number: Some(1),
        airs_before_episode_number: Some(2),
        ..episode("special-before-e2", 0, 1)
    };
    let episodes = [
        watched(episode("s1e1", 1, 1), ""),
        before_e2,
        episode("s1e2", 1, 2),
        after_season(episode("special-after-s1", 0, 2), 1),
        episode("s2e1", 2, 1),
    ];
    assert_eq!(next(&episodes, None), "special-before-e2");
    assert_eq!(next(&episodes, Some("s1e2")), "special-after-s1");
}

#[test]
fn a_special_after_the_finale_comes_before_the_next_season() {
    let special = after_season(episode("special-after-s1", 0, 1), 1);
    let finale = watched(episode("s1e22", 1, 22), "2026-03-05T18:00:00Z");
    let episodes = [
        watched(episode("s1e21", 1, 21), "2026-03-01T18:00:00Z"),
        finale.clone(),
        special.clone(),
        episode("s2e1", 2, 1),
    ];
    assert_eq!(next(&episodes, None), "special-after-s1");
    assert_eq!(next(&episodes, Some("s1e22")), "special-after-s1");

    let special = watched(special, "2026-03-06T18:00:00Z");
    let episodes = [finale, special, episode("s2e1", 2, 1)];
    assert_eq!(next(&episodes, None), "s2e1");
}

#[test]
fn placement_makes_a_special_whatever_its_season() {
    let episodes = [
        watched(episode("s1e22", 1, 22), ""),
        after_season(episode("special-sparse", 3, 1), 1),
        episode("s2e1", 2, 1),
    ];
    assert_eq!(next(&episodes, Some("s1e22")), "special-sparse");
}

#[test]
fn ignores_missing_episodes() {
    let missing = MediaItem {
        location_type: "Virtual".into(),
        ..episode("virtual-s1e2", 1, 2)
    };
    let episodes = [
        watched(episode("s1e1", 1, 1), ""),
        missing,
        episode("s1e3", 1, 3),
    ];
    assert_eq!(next(&episodes, None), "s1e3");
}

#[test]
fn starts_with_the_first_regular_episode() {
    let episodes = [
        episode("late-special", 0, 1),
        episode("s1e2", 1, 2),
        episode("s1e1", 1, 1),
    ];
    assert_eq!(next(&episodes, None), "s1e1");
    let only_special_left = [
        watched(episode("s1e1", 1, 1), ""),
        watched(episode("s1e2", 1, 2), ""),
        episode("special-1", 0, 1),
    ];
    assert_eq!(next(&only_special_left, None), "special-1");
    assert_eq!(next(&[], None), "");
}
