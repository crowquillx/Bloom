use bloom_models::combined_library::CombinedLibraryCursor;
use bloom_models::letter_index::{LetterIndex, letter_for};
use bloom_models::library::{supported_libraries, unsupported_library_ids};
use bloom_models::{LibraryKind, LibrarySort, LibraryView, MediaItem, MediaRef, SortOrder};

use super::{ids, movie};

fn titled(id: &str, name: &str) -> MediaItem {
    MediaItem {
        name: name.into(),
        ..movie(id)
    }
}

fn cursor(sort: LibrarySort, order: SortOrder) -> CombinedLibraryCursor {
    let mut cursor = CombinedLibraryCursor::new(&["a", "b"], sort, order);
    assert_eq!(cursor.libraries_needing_pages(), ["a", "b"]);
    cursor
}

#[test]
fn supports_only_movie_and_series_libraries() {
    let kind = LibraryKind::for_collection_type;
    assert_eq!(kind("movies"), Some(LibraryKind::Movies));
    for name in ["tvshows", "series", "TVShows"] {
        assert_eq!(kind(name), Some(LibraryKind::Series));
    }
    for name in ["music", "homevideos", "boxsets", "mixed", "audiobooks", ""] {
        assert_eq!(kind(name), None, "{name}");
    }
    let views: Vec<LibraryView> = [
        ("m", "movies"),
        ("music", "music"),
        ("s", "series"),
        ("box", "boxsets"),
    ]
    .map(|(id, collection_type)| LibraryView {
        media: MediaRef::new("connection-1", id),
        collection_type: collection_type.into(),
        ..LibraryView::default()
    })
    .into();
    assert_eq!(unsupported_library_ids(&views), ["music", "box"]);
    let supported = supported_libraries(views);
    let kinds: Vec<_> = supported
        .iter()
        .map(|view| (view.library_id(), view.library_kind.unwrap()))
        .collect();
    assert_eq!(
        kinds,
        [("m", LibraryKind::Movies), ("s", LibraryKind::Series)]
    );
}

#[test]
fn merges_by_title_across_libraries() {
    let mut cursor = cursor(LibrarySort::LibraryOrder, SortOrder::Unspecified);
    // Asked once until the page arrives.
    assert!(cursor.libraries_needing_pages().is_empty());
    cursor.add_page("a", vec![titled("a1", "Alien"), titled("a2", "Heat")], 2);
    cursor.add_page("b", vec![titled("b1", "alpha"), titled("b2", "Brazil")], 2);
    assert_eq!(cursor.total_count(), 4);
    assert_eq!(ids(&cursor.take(10)), ["a1", "b1", "b2", "a2"]);
    assert!(cursor.finished());
}

#[test]
fn waits_for_every_library_before_releasing() {
    let mut cursor = cursor(LibrarySort::Title, SortOrder::Unspecified);
    cursor.add_page("a", vec![titled("a1", "Alien")], 1);
    assert!(cursor.take(5).is_empty());
    cursor.add_page("b", vec![titled("b1", "Aardvark")], 1);
    assert_eq!(ids(&cursor.take(5)), ["b1", "a1"]);
}

#[test]
fn pages_until_every_library_is_drained() {
    let mut cursor = cursor(LibrarySort::Title, SortOrder::Unspecified);
    cursor.add_page("a", vec![titled("a1", "A"), titled("a2", "C")], 4);
    cursor.add_page("b", vec![titled("b1", "B")], 1);
    assert_eq!(ids(&cursor.take(10)), ["a1", "b1", "a2"]);
    assert_eq!(cursor.libraries_needing_pages(), ["a"]);
    assert_eq!(cursor.next_offset("a"), 2);
    cursor.add_page("a", vec![titled("a3", "D"), titled("a4", "E")], 4);
    assert_eq!(ids(&cursor.take(10)), ["a3", "a4"]);
    assert!(cursor.finished());
    assert_eq!(cursor.total_count(), 5);
}

#[test]
fn sorts_by_year_descending() {
    let of = |id: &str, production_year| MediaItem {
        production_year,
        ..movie(id)
    };
    let mut cursor = cursor(LibrarySort::Year, SortOrder::Descending);
    cursor.add_page("a", vec![of("a1", 2024), of("a2", 1990)], 2);
    cursor.add_page("b", vec![of("b1", 2001)], 1);
    assert_eq!(ids(&cursor.take(10)), ["a1", "b1", "a2"]);
}

#[test]
fn sorts_by_date_added() {
    let of = |id: &str, date: &str| MediaItem {
        date_added: date.into(),
        ..movie(id)
    };
    let mut cursor = cursor(LibrarySort::DateAdded, SortOrder::Descending);
    // Jellyfin sends seven fractional digits.
    cursor.add_page(
        "a",
        vec![
            of("a1", "2026-09-01T16:32:40.9691452Z"),
            of("a2", "2026-09-01T16:32:40.5943954Z"),
        ],
        2,
    );
    cursor.add_page("b", vec![of("b1", "2026-09-01T16:32:40.7Z")], 1);
    assert_eq!(ids(&cursor.take(10)), ["a1", "b1", "a2"]);
}

#[test]
fn sorts_by_last_play_newest_first() {
    let played = |id: &str, date: &str| {
        let mut item = movie(id);
        item.user_state.last_played_at = date.into();
        item
    };
    let mut cursor = cursor(LibrarySort::DatePlayed, SortOrder::Descending);
    // A title played without a date sorts last.
    cursor.add_page(
        "a",
        vec![
            played("m-new", "2026-10-31T20:00:00.0000000Z"),
            played("m-old", "2026-10-01T20:00:00.0000000Z"),
            played("m-undated", ""),
        ],
        3,
    );
    cursor.add_page(
        "b",
        vec![played("e-mid", "2026-10-15T08:30:00.5000000Z")],
        1,
    );
    assert_eq!(
        ids(&cursor.take(10)),
        ["m-new", "e-mid", "m-old", "m-undated"]
    );
    assert!(cursor.finished());
}

#[test]
fn sorts_by_runtime_and_knows_what_it_can_merge() {
    let timed = |id: &str, duration_ms| MediaItem {
        duration_ms,
        ..movie(id)
    };
    let mut known = cursor(LibrarySort::Runtime, SortOrder::Descending);
    known.add_page(
        "a",
        vec![timed("a-long", 9_000_000), timed("a-short", 5_400_000)],
        2,
    );
    known.add_page("b", vec![timed("b-mid", 7_200_000)], 1);
    assert_eq!(ids(&known.take(10)), ["a-long", "b-mid", "a-short"]);

    // An unknown runtime sorts last in either order.
    for (order, expected) in [
        (SortOrder::Ascending, ["a-short", "b-long", "a-unknown"]),
        (SortOrder::Descending, ["b-long", "a-short", "a-unknown"]),
    ] {
        let mut cursor = cursor(LibrarySort::Runtime, order);
        cursor.add_page(
            "a",
            vec![timed("a-short", 5_400_000), movie("a-unknown")],
            2,
        );
        cursor.add_page("b", vec![timed("b-long", 9_000_000)], 1);
        assert_eq!(ids(&cursor.take(10)), expected);
    }
    for sort in LibrarySort::ALL {
        assert_eq!(
            CombinedLibraryCursor::can_merge(*sort),
            *sort != LibrarySort::RecentlyUpdated,
            "{sort}"
        );
    }
}

#[test]
fn undated_titles_do_not_break_the_order_of_the_dated_ones() {
    let of = |id: &str, date: &str| MediaItem { premiere_date: date.into(), ..movie(id) };
    // Servers put undated titles first or last, whichever way they sort.
    for (order, a, b, expected) in [
        (SortOrder::Ascending, ["", "1940-01-01", "1960-01-01"], ["1950-01-01", "1980-01-01"], ["a0", "a1", "b0", "a2", "b1"]),
        (SortOrder::Ascending, ["1940-01-01", "1960-01-01", ""], ["1950-01-01", "1980-01-01"], ["a0", "b0", "a1", "b1", "a2"]),
        (SortOrder::Descending, ["1960-01-01", "1940-01-01", ""], ["1980-01-01", "1950-01-01"], ["b0", "a0", "b1", "a1", "a2"]),
        (SortOrder::Descending, ["", "1960-01-01", "1940-01-01"], ["1980-01-01", "1950-01-01"], ["a0", "b0", "a1", "b1", "a2"]),
    ] {
        let mut cursor = cursor(LibrarySort::ReleaseDate, order);
        let page = |library: &str, dates: &[&str]| dates.iter().enumerate().map(|(at, date)| of(&format!("{library}{at}"), date)).collect::<Vec<_>>();
        cursor.add_page("a", page("a", &a), 3);
        cursor.add_page("b", page("b", &b), 2);
        assert_eq!(ids(&cursor.take(10)), expected, "{order:?} {a:?}");
    }
}

#[test]
fn failed_library_does_not_block_others() {
    let mut cursor = cursor(LibrarySort::Title, SortOrder::Unspecified);
    cursor.add_page("a", vec![titled("a1", "A")], 1);
    assert!(cursor.take(5).is_empty());
    cursor.page_failed("b");
    assert_eq!(ids(&cursor.take(5)), ["a1"]);
    assert!(cursor.finished());
}

#[test]
fn failed_later_page_shrinks_total() {
    let mut cursor = cursor(LibrarySort::Title, SortOrder::Unspecified);
    cursor.add_page("a", vec![titled("a1", "A"), titled("a2", "C")], 10);
    cursor.add_page("b", vec![titled("b1", "B")], 1);
    assert_eq!(cursor.total_count(), 11);
    assert_eq!(ids(&cursor.take(10)), ["a1", "b1", "a2"]);
    assert_eq!(cursor.libraries_needing_pages(), ["a"]);
    cursor.page_failed("a");
    assert!(cursor.finished());
    assert_eq!(cursor.total_count(), 3);
}

#[test]
fn random_interleaves_without_waiting() {
    let mut cursor = cursor(LibrarySort::Random, SortOrder::Unspecified);
    cursor.add_page("a", vec![movie("a1"), movie("a2")], 2);
    assert_eq!(cursor.take(1).len(), 1);
    cursor.add_page("b", vec![movie("b1")], 1);
    assert_eq!(cursor.take(10).len(), 2);
    assert!(cursor.finished());
}

#[test]
fn letter_index_folds_initials_and_finds_runs() {
    for (key, letter) in [
        ("avatar", 'A'),
        ("  Hobbit, The", 'H'),
        ("Élite", 'E'),
        ("1917", '#'),
        ("[REC]", '#'),
        ("東京", '#'),
        ("", '#'),
    ] {
        assert_eq!(letter_for(key), letter, "{key}");
    }
    // A collation that sorts an accented initial after Z leaves E with two runs.
    let index = LetterIndex::from_sort_keys(["1917", "alien", "amelie", "eden", "zodiac", "élite"]);
    assert_eq!(index.total, 6);
    let letters: Vec<_> = index
        .letters
        .iter()
        .map(|e| (e.letter.as_str(), e.count, e.position))
        .collect();
    assert_eq!(
        letters,
        [("#", 1, 0), ("A", 2, 1), ("E", 2, 3), ("Z", 1, 4)]
    );
    assert_eq!(index.runs.len(), 5);
    for (position, letter) in [
        (0, Some("#")),
        (2, Some("A")),
        (4, Some("Z")),
        (5, Some("E")),
        (99, Some("E")),
        (-1, None),
    ] {
        assert_eq!(index.letter_at(position), letter, "{position}");
    }
    assert_eq!(index.position_of("Z"), Some(4));
    assert_eq!(index.position_of("Q"), None);
    let empty = LetterIndex::from_sort_keys::<&str>([]);
    assert!(empty.letters.is_empty());
    assert_eq!(empty.letter_at(0), None);
}
