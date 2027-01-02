use std::collections::HashSet;

use bloom_models::continue_watching::{combine, order};
use bloom_models::home_recommendations::*;
use bloom_models::library::MediaRow;
use bloom_models::{MediaItem, MediaRef, MediaType};

use super::{ids, item, movie};

fn progress(id: &str, position_ms: i64, last_played_at: &str) -> MediaItem {
    let mut item = movie(id);
    item.user_state.position_ms = position_ms;
    item.user_state.last_played_at = last_played_at.into();
    item
}

#[test]
fn resume_items_lead_by_last_played() {
    let resume = vec![
        progress("movie-old", 1000, "2026-10-20T08:00:00Z"),
        progress("episode-new", 2000, "2026-10-31T21:30:00.1234567Z"),
    ];
    let next_up = vec![
        progress("episode-next-b", 0, ""),
        progress("episode-mid", 500, "2026-10-25T12:00:00Z"),
        progress("episode-next-a", 0, "2026-10-31T22:00:00Z"),
    ];
    // Episodes to start keep Next Up's order, whatever their play date.
    let expected = [
        "episode-new",
        "episode-mid",
        "movie-old",
        "episode-next-b",
        "episode-next-a",
    ];
    assert_eq!(ids(&combine(resume, next_up)), expected);
}

#[test]
fn duplicates_keep_their_first_occurrence() {
    let resume = MediaItem {
        name: "resume copy".into(),
        ..progress("episode-1", 3000, "2026-10-31T10:00:00Z")
    };
    let next = MediaItem {
        name: "next up copy".into(),
        ..progress("episode-1", 0, "")
    };
    let combined = combine(vec![resume], vec![next, progress("episode-2", 0, "")]);
    assert_eq!(ids(&combined), ["episode-1", "episode-2"]);
    assert_eq!(combined[0].name, "resume copy");
    assert!(order([progress("", 100, "")]).is_empty());
}

#[test]
fn same_item_id_on_two_connections_stays_two_items() {
    let on = |connection: &str, date| MediaItem {
        media: MediaRef::new(connection, "movie-1"),
        ..progress("movie-1", 100, date)
    };
    let ordered = order([
        on("alice", "2026-10-01T00:00:00Z"),
        on("bob", "2026-10-02T00:00:00Z"),
    ]);
    let connections: Vec<_> = ordered.iter().map(MediaItem::connection_id).collect();
    assert_eq!(connections, ["bob", "alice"]);
}

#[test]
fn undated_in_progress_items_follow_dated_ones() {
    let ordered = order([
        progress("undated-a", 100, ""),
        progress("dated", 100, "2026-10-01T00:00:00Z"),
        progress("unparsable", 100, "yesterday"),
        progress("up-next", 0, ""),
    ]);
    assert_eq!(
        ids(&ordered),
        ["dated", "undated-a", "unparsable", "up-next"]
    );
}

fn category(kind: &str, baseline: &str, items: Vec<MediaItem>) -> Category {
    Category {
        recommendation_type: kind.into(),
        baseline_item_name: baseline.into(),
        items,
    }
}

fn movies<const N: usize>(ids: [&str; N]) -> Vec<MediaItem> {
    ids.map(movie).into()
}

fn titles(rows: &[MediaRow]) -> Vec<&str> {
    rows.iter().map(|row| row.title.as_str()).collect()
}

fn all_rows(categories: &[Vec<Category>]) -> Vec<MediaRow> {
    rows(categories, &Filter::default())
}

#[test]
fn titles_follow_the_reason_and_baseline() {
    for (kind, baseline, expected) in [
        (
            "SimilarToRecentlyPlayed",
            "Heat",
            Some("Because you watched Heat"),
        ),
        ("SimilarToLikedItem", "Heat", Some("More like Heat")),
        (
            "HasDirectorFromRecentlyPlayed",
            "Michael Mann",
            Some("Directed by Michael Mann"),
        ),
        (
            "HasLikedDirector",
            "Michael Mann",
            Some("Directed by Michael Mann"),
        ),
        (
            "HasActorFromRecentlyPlayed",
            "Al Pacino",
            Some("Starring Al Pacino"),
        ),
        ("HasLikedActor", " Al Pacino ", Some("Starring Al Pacino")),
        ("SimilarToRecentlyPlayed", "  ", None),
        ("SomethingNew", "Heat", None),
    ] {
        assert_eq!(title(&kind.into(), baseline).as_deref(), expected, "{kind}");
    }
}

#[test]
fn rows_keep_server_order_and_shape() {
    let rows = all_rows(&[
        vec![
            category("SimilarToRecentlyPlayed", "Heat", movies(["m1", "m2"])),
            category("HasLikedActor", "Al Pacino", movies(["m3"])),
        ],
        vec![category("SimilarToLikedItem", "Alien", movies(["m4"]))],
    ]);
    assert_eq!(
        titles(&rows),
        [
            "Because you watched Heat",
            "Starring Al Pacino",
            "More like Alien"
        ]
    );
    assert_eq!(
        rows[0].section_id,
        "bloom:recommendations:SimilarToRecentlyPlayed:heat"
    );
    assert_eq!(ids(&rows[0].items), ["m1", "m2"]);
    // Section IDs stay the same across reads, so a refresh updates in place.
    let again = all_rows(&[vec![category(
        "SimilarToRecentlyPlayed",
        "Heat",
        movies(["m9"]),
    )]]);
    assert_eq!(again[0].section_id, rows[0].section_id);
}

#[test]
fn only_movie_cards_are_kept() {
    let mut items = movies(["m1"]);
    items.extend([
        item("s1", MediaType::Series),
        item("e1", MediaType::Episode),
        item("b1", MediaType::BoxSet),
        movie(""),
        movie("m1"),
        movie("m2"),
    ]);
    let rows = all_rows(&[vec![category("SimilarToRecentlyPlayed", "Heat", items)]]);
    assert_eq!(rows.len(), 1);
    assert_eq!(ids(&rows[0].items), ["m1", "m2"]);
}

#[test]
fn empty_and_untitled_rows_are_dropped() {
    let rows = all_rows(&[
        vec![
            category("SimilarToRecentlyPlayed", "Heat", vec![]),
            category(
                "HasLikedActor",
                "Al Pacino",
                vec![item("s1", MediaType::Series)],
            ),
            category("SimilarToLikedItem", "", movies(["m1"])),
            category("Unknown", "Heat", movies(["m2"])),
            category("HasLikedDirector", "Ridley Scott", movies(["m3"])),
        ],
        vec![],
    ]);
    assert_eq!(titles(&rows), ["Directed by Ridley Scott"]);
    assert!(all_rows(&[]).is_empty());
}

#[test]
fn same_row_from_two_libraries_is_merged() {
    let rows = all_rows(&[
        vec![category(
            "SimilarToRecentlyPlayed",
            "Heat",
            movies(["m1", "m2"]),
        )],
        vec![
            category("SimilarToRecentlyPlayed", "HEAT ", movies(["m2", "m3"])),
            category("SimilarToLikedItem", "Heat", movies(["m4"])),
        ],
    ]);
    assert_eq!(
        titles(&rows),
        ["Because you watched Heat", "More like Heat"]
    );
    assert_eq!(ids(&rows[0].items), ["m1", "m2", "m3"]);
}

#[test]
fn rows_and_cards_are_capped() {
    let many: Vec<_> = (0..MAX_ITEMS + 5)
        .map(|i| movie(&format!("m{i}")))
        .collect();
    let mut categories: Vec<_> = (0..MAX_ROWS + 3)
        .map(|i| category("HasLikedActor", &format!("Movie {i}"), many.clone()))
        .collect();
    // A merged row stays within the card cap too.
    categories.push(category("HasLikedActor", "Movie 0", movies(["extra"])));
    let rows = all_rows(&[categories]);
    assert_eq!(rows.len(), MAX_ROWS);
    assert_eq!(rows[0].items.len(), MAX_ITEMS);
    assert!(!ids(&rows[0].items).contains(&"extra"));
    assert_eq!(
        rows.last().unwrap().title,
        format!("Starring Movie {}", MAX_ROWS - 1)
    );
}

#[test]
fn similar_rows_follow_the_server_version() {
    for version in ["10.11.0", "10.11.10", "10.11.11", "", "unknown"] {
        assert!(!similar_rows_work(version), "{version}");
    }
    for version in ["10.10.7", "10.9.11", "12.0.0", "12.4", "13.1.2"] {
        assert!(similar_rows_work(version), "{version}");
    }
    let categories = [vec![
        category("SimilarToRecentlyPlayed", "Heat", movies(["m1"])),
        category("HasLikedActor", "Al Pacino", movies(["m2"])),
        category("SimilarToLikedItem", "Alien", movies(["m3"])),
        category(
            "HasDirectorFromRecentlyPlayed",
            "Michael Mann",
            movies(["m4"]),
        ),
    ]];
    let people_only = Filter {
        similar_rows_work: false,
        ..Filter::default()
    };
    assert_eq!(
        titles(&rows(&categories, &people_only)),
        ["Starring Al Pacino", "Directed by Michael Mann"]
    );
    assert_eq!(all_rows(&categories).len(), 4);
}

#[test]
fn identical_similar_rows_are_dropped() {
    let rows = all_rows(&[
        vec![
            category("SimilarToRecentlyPlayed", "Heat", movies(["m1", "m2"])),
            category("SimilarToLikedItem", "Alien", movies(["m2", "m1"])),
            category("SimilarToRecentlyPlayed", "Ronin", movies(["m5"])),
        ],
        vec![
            category("HasLikedActor", "Al Pacino", movies(["m5"])),
            category("HasLikedDirector", "Ridley Scott", movies(["m5"])),
        ],
    ]);
    // Ronin matches a person row, so it goes too. People rows stay even when they match.
    assert_eq!(
        titles(&rows),
        ["Starring Al Pacino", "Directed by Ridley Scott"]
    );

    // The same title read from two libraries is one row, not a duplicate.
    let heat = || {
        vec![category(
            "SimilarToRecentlyPlayed",
            "Heat",
            movies(["m1", "m2"]),
        )]
    };
    let merged = all_rows(&[heat(), heat()]);
    assert_eq!(titles(&merged), ["Because you watched Heat"]);
    assert_eq!(ids(&merged[0].items), ["m1", "m2"]);
}

#[test]
fn only_allowed_items_are_kept() {
    let categories = [vec![
        category(
            "HasLikedActor",
            "Al Pacino",
            movies(["m1", "hidden-1", "m2"]),
        ),
        category("HasLikedDirector", "Michael Mann", movies(["hidden-2"])),
    ]];
    let allowing = |ids: &[&str]| Filter {
        allowed_item_ids: Some(ids.iter().map(|id| id.to_string()).collect::<HashSet<_>>()),
        ..Filter::default()
    };
    let kept = rows(&categories, &allowing(&["m1", "m2"]));
    assert_eq!(titles(&kept), ["Starring Al Pacino"]);
    assert_eq!(ids(&kept[0].items), ["m1", "m2"]);
    // An empty list keeps nothing; no list keeps everything.
    assert!(rows(&categories, &allowing(&[])).is_empty());
    assert_eq!(all_rows(&categories).len(), 2);
}

#[test]
fn reads_are_reused_for_their_lifetime() {
    let fetched = 1_000_000;
    assert!(cache_fresh(fetched, fetched));
    assert!(cache_fresh(fetched, fetched + CACHE_LIFETIME_MS - 1));
    assert!(!cache_fresh(fetched, fetched + CACHE_LIFETIME_MS));
    // Never read, or read "in the future" because the clock moved back.
    assert!(!cache_fresh(0, fetched));
    assert!(!cache_fresh(fetched, fetched - 1));
    assert_eq!(CACHE_LIFETIME_MS, 45 * 60 * 1000);
}

#[test]
fn item_ids_are_listed_once() {
    let categories = [
        vec![category("HasLikedActor", "A", movies(["m1", "m2"]))],
        vec![category(
            "HasLikedActor",
            "B",
            vec![movie("m2"), item("s1", MediaType::Series), movie("")],
        )],
    ];
    assert_eq!(item_ids(&categories), ["m1", "m2", "s1"]);
}
