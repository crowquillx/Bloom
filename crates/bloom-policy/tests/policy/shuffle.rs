use bloom_models::{MediaItem, MediaType};
use bloom_policy::shuffle::{
    MAX_STALE_READS, Refill, is_playable, plan_refill, report_position_ms,
};

use crate::item;

fn episode(id: &str) -> MediaItem {
    item(id, MediaType::Episode)
}

fn used(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

#[test]
fn reports_keep_the_resume_point() {
    assert_eq!(report_position_ms(60_000, 900_000), 900_000);
    assert_eq!(report_position_ms(900_000, 900_000), 900_000);
    assert_eq!(report_position_ms(1_000_000, 900_000), 1_000_000);
    assert_eq!(report_position_ms(60_000, 0), 60_000);
}

#[test]
fn picks_only_movies_and_episodes() {
    assert!(is_playable(&item("m1", MediaType::Movie)));
    assert!(is_playable(&episode("e1")));
    assert!(!is_playable(&item("s1", MediaType::Series)));
    assert!(!is_playable(&item("t1", MediaType::from("Trailer"))));
    assert!(!is_playable(&item("", MediaType::Movie)));
}

#[test]
fn refill_avoids_repeats_until_the_round_ends() {
    let movie = item("m1", MediaType::Movie);
    let series = item("s1", MediaType::Series);
    let page = vec![
        episode("e1"),
        series.clone(),
        episode("e2"),
        episode("e1"),
        movie.clone(),
    ];
    let plan = plan_refill(page, &used(&["e2"]), "e2", 10, 0);
    assert_eq!(plan, Refill::Queue(vec![episode("e1"), movie]));

    // Everything has played but the scope has more: a few more reads.
    let played = || vec![episode("e1"), episode("e2")];
    let both = used(&["e1", "e2"]);
    assert_eq!(plan_refill(played(), &both, "e2", 30, 0), Refill::ReadAgain);
    let new_round = Refill::NewRound(vec![episode("e1")]);
    let stale = MAX_STALE_READS - 1;
    assert_eq!(plan_refill(played(), &both, "e2", 30, stale), new_round);

    // The whole scope has played: the new round does not open with the playing item.
    assert_eq!(plan_refill(played(), &both, "e2", 2, 0), new_round);
    // A scope of one repeats it.
    assert_eq!(
        plan_refill(vec![episode("e1")], &used(&["e1"]), "e1", 1, 0),
        new_round
    );

    assert_eq!(plan_refill(vec![series], &[], "", 1, 0), Refill::Empty);
}
