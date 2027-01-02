//! Skipping intros and credits.

use std::collections::BTreeSet;

use bloom_models::{MediaSegment, MediaSegmentType};

/// A skip also takes a range that starts this soon, such as an intro at the very beginning.
pub const SKIP_AHEAD_GRACE_MS: i64 = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SkipRange {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// The ranges in order, with touching and overlapping ones joined: two intros back to back are
/// one skip. Empty ranges are dropped.
pub fn merge_ranges(ranges: impl IntoIterator<Item = SkipRange>) -> Vec<SkipRange> {
    let mut ranges: Vec<_> = ranges
        .into_iter()
        .filter(|range| range.end_ms > range.start_ms)
        .collect();
    ranges.sort_by_key(|range| range.start_ms);
    let mut merged: Vec<SkipRange> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start_ms <= last.end_ms => {
                last.end_ms = last.end_ms.max(range.end_ms);
            }
            _ => merged.push(range),
        }
    }
    merged
}

/// The merged ranges of one type.
pub fn ranges_of(segments: &[MediaSegment], kind: &MediaSegmentType) -> Vec<SkipRange> {
    merge_ranges(
        segments
            .iter()
            .filter(|segment| segment.segment_type == *kind && segment.start_ms >= 0)
            .map(|segment| SkipRange {
                start_ms: segment.start_ms,
                end_ms: segment.end_ms,
            }),
    )
}

/// The range a skip acts on: the one holding the position, else the nearest that starts within
/// the tolerance. A file can hold several, so a skip never goes back to an earlier range nor far
/// ahead to a later one.
pub fn range_at(ranges: &[SkipRange], position_ms: i64, ahead_ms: i64) -> Option<SkipRange> {
    let open = || {
        ranges
            .iter()
            .copied()
            .filter(|range| range.end_ms > range.start_ms && range.end_ms > position_ms)
    };
    open()
        .find(|range| range.start_ms <= position_ms)
        .or_else(|| {
            open()
                .filter(|range| {
                    range.start_ms > position_ms && range.start_ms - position_ms <= ahead_ms
                })
                .min_by_key(|range| range.start_ms)
        })
}

/// The auto-skip settings, both off while playback is paused, idle or failed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutoSkip {
    pub intro: bool,
    pub outro: bool,
}

/// The intros and credits of the playing item: which one playback is in, and which were skipped
/// by themselves. Each range is skipped that way once, so a viewer can go back and watch it.
#[derive(Clone, Debug, Default)]
pub struct SkipTracker {
    intros: Vec<SkipRange>,
    outros: Vec<SkipRange>,
    in_intro: Option<SkipRange>,
    in_outro: Option<SkipRange>,
    skipped_intros: BTreeSet<i64>,
    skipped_outros: BTreeSet<i64>,
}

impl SkipTracker {
    pub fn is_in_intro(&self) -> bool {
        self.in_intro.is_some()
    }

    pub fn is_in_outro(&self) -> bool {
        self.in_outro.is_some()
    }

    /// Where a skip of the intro goes.
    pub fn intro_end(&self, position_ms: i64) -> Option<i64> {
        range_at(&self.intros, position_ms, SKIP_AHEAD_GRACE_MS).map(|range| range.end_ms)
    }

    /// Where a skip of the credits goes.
    pub fn outro_end(&self, position_ms: i64) -> Option<i64> {
        range_at(&self.outros, position_ms, SKIP_AHEAD_GRACE_MS).map(|range| range.end_ms)
    }

    /// Where the skip button goes: past the range playback is in, an intro first.
    pub fn active_end(&self, position_ms: i64) -> Option<i64> {
        if self.is_in_intro() {
            self.intro_end(position_ms)
        } else if self.is_in_outro() {
            self.outro_end(position_ms)
        } else {
            None
        }
    }

    /// Takes the item's segments, which can arrive after playback began. Returns where to seek
    /// when a range is skipped by itself, also one that starts within the grace of the start.
    pub fn set_segments(
        &mut self,
        segments: &[MediaSegment],
        position_ms: i64,
        auto: AutoSkip,
    ) -> Option<i64> {
        self.intros = ranges_of(segments, &MediaSegmentType::Intro);
        self.outros = ranges_of(segments, &MediaSegmentType::Outro);
        let entered = self.set_position(position_ms, auto);
        if entered.is_some() {
            return entered;
        }
        let early = |ranges: &[SkipRange], skipped: &mut BTreeSet<i64>| {
            let range = ranges.iter().find(|range| {
                range.start_ms <= SKIP_AHEAD_GRACE_MS
                    && position_ms < range.end_ms
                    && !skipped.contains(&range.start_ms)
            })?;
            skipped.insert(range.start_ms);
            range_at(ranges, position_ms, SKIP_AHEAD_GRACE_MS).map(|range| range.end_ms)
        };
        let intro = auto
            .intro
            .then(|| early(&self.intros, &mut self.skipped_intros))
            .flatten();
        intro.or_else(|| {
            auto.outro
                .then(|| early(&self.outros, &mut self.skipped_outros))
                .flatten()
        })
    }

    /// Follows playback. Returns where to seek when it just entered a range to skip by itself.
    pub fn set_position(&mut self, position_ms: i64, auto: AutoSkip) -> Option<i64> {
        let intro = range_at(&self.intros, position_ms, 0);
        let outro = range_at(&self.outros, position_ms, 0);
        let start = |range: Option<SkipRange>| range.map(|range| range.start_ms);
        let entered_intro = intro.filter(|_| start(intro) != start(self.in_intro));
        let entered_outro = outro.filter(|_| start(outro) != start(self.in_outro));
        self.in_intro = intro;
        self.in_outro = outro;
        if let Some(range) = entered_intro.filter(|_| auto.intro)
            && self.skipped_intros.insert(range.start_ms)
        {
            return Some(range.end_ms);
        }
        if let Some(range) = entered_outro.filter(|_| auto.outro)
            && self.skipped_outros.insert(range.start_ms)
        {
            return Some(range.end_ms);
        }
        None
    }
}
