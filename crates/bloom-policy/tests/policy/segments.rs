use bloom_models::{MediaSegment, MediaSegmentType};
use bloom_policy::segments::{AutoSkip, SkipRange, SkipTracker, merge_ranges, range_at};

const BOTH: AutoSkip = AutoSkip {
    intro: true,
    outro: true,
};

fn ranges(ranges: &[(i64, i64)]) -> Vec<SkipRange> {
    let ranges = ranges.iter().copied();
    ranges
        .map(|(start_ms, end_ms)| SkipRange { start_ms, end_ms })
        .collect()
}

fn segment(segment_type: MediaSegmentType, start_ms: i64, end_ms: i64) -> MediaSegment {
    MediaSegment {
        segment_type,
        start_ms,
        end_ms,
        ..MediaSegment::default()
    }
}

fn intro(start_ms: i64, end_ms: i64) -> MediaSegment {
    segment(MediaSegmentType::Intro, start_ms, end_ms)
}

#[test]
fn picks_the_range_for_a_position() {
    // Two intros: after a cold open and midway.
    let all = ranges(&[(60_000, 90_000), (1_300_000, 1_330_000)]);
    let index = |list: &[SkipRange], position, ahead| {
        let found = range_at(list, position, ahead)?;
        list.iter().position(|range| *range == found)
    };
    for (position, expected) in [
        (70_000, Some(0)),
        (1_310_000, Some(1)),
        (1_300_000, Some(1)),
        (58_500, Some(0)),
        (0, None),
        (90_000, None),
        (1_298_000, Some(1)),
        (1_297_999, None),
        (1_330_000, None),
    ] {
        assert_eq!(index(&all, position, 2000), expected, "{position}");
    }
    assert_eq!(index(&[], 0, 2000), None);
    let unordered = ranges(&[(500, 400), (9000, 9500), (3000, 3500)]);
    assert_eq!(index(&unordered, 1500, 2000), Some(2));
    assert_eq!(index(&unordered, 1500, 0), None);
}

#[test]
fn merges_touching_and_overlapping_ranges() {
    for (input, expected) in [
        (&[(30_000, 60_000), (0, 30_000)][..], &[(0, 60_000)][..]),
        (
            &[(0, 40_000), (30_000, 60_000), (35_000, 45_000)],
            &[(0, 60_000)],
        ),
        (
            &[(1_300_000, 1_330_000), (70_000, 70_000), (60_000, 90_000)],
            &[(60_000, 90_000), (1_300_000, 1_330_000)],
        ),
        (&[], &[]),
    ] {
        assert_eq!(merge_ranges(ranges(input)), ranges(expected));
    }
    let merged = merge_ranges(ranges(&[(0, 30_000), (30_000, 60_000)]));
    let end = range_at(&merged, 10_000, 2000).map(|range| range.end_ms);
    assert_eq!(end, Some(60_000));
}

#[test]
fn skips_each_range_by_itself_once() {
    let mut tracker = SkipTracker::default();
    let segments = [
        intro(60_000, 90_000),
        segment(MediaSegmentType::Outro, 1_000_000, 1_100_000),
        segment(MediaSegmentType::Recap, 0, 50_000),
    ];
    assert_eq!(tracker.set_segments(&segments, 10_000, BOTH), None);
    assert_eq!(tracker.active_end(10_000), None);
    assert_eq!(tracker.set_position(60_500, BOTH), Some(90_000));
    assert!(tracker.is_in_intro());
    assert_eq!(tracker.active_end(60_500), Some(90_000));
    assert_eq!(tracker.set_position(90_000, BOTH), None);
    assert!(!tracker.is_in_intro());
    // Going back to watch it is respected.
    assert_eq!(tracker.set_position(61_000, BOTH), None);
    assert!(tracker.is_in_intro());
    assert_eq!(tracker.set_position(1_000_000, BOTH), Some(1_100_000));
    assert!(tracker.is_in_outro());
    assert_eq!(tracker.outro_end(1_000_000), Some(1_100_000));
}

#[test]
fn skips_nothing_while_off() {
    let mut tracker = SkipTracker::default();
    let off = AutoSkip::default();
    let segments = [intro(0, 30_000)];
    assert_eq!(tracker.set_segments(&segments, 5_000, off), None);
    assert!(tracker.is_in_intro());
    // Playback is already in the range, so resuming does not skip it either.
    assert_eq!(tracker.set_position(6_000, BOTH), None);
}

#[test]
fn an_intro_near_the_start_is_skipped_before_it_begins() {
    let mut tracker = SkipTracker::default();
    let segments = [intro(1_500, 30_000)];
    assert_eq!(tracker.set_segments(&segments, 0, BOTH), Some(30_000));
    // The same segments again, as from a second source.
    assert_eq!(tracker.set_segments(&segments, 0, BOTH), None);
}
