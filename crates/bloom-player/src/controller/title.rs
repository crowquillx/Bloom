//! The title that plays: its files, its tracks and how far it got.

use std::collections::HashMap;
use std::sync::Arc;

use bloom_models::{MediaSegment, MediaSource, PlaybackDescriptor};
use bloom_policy::completion::ContentKind;
use bloom_policy::segments::SkipTracker;
use bloom_policy::tracks::TrackKind;
use bloom_policy::versions::VersionOption;

use super::Timer;
use super::position::{PartPosition, TitlePosition};
use crate::state::{PlaybackChapter, TrackOption};

/// One file of the playing title. Most titles have one.
#[derive(Clone, Default)]
pub(crate) struct Part {
    pub item_id: String,
    pub source: MediaSource,
    pub descriptor: PlaybackDescriptor,
    /// It has no session: that is opened only shortly before this part plays.
    pub is_deferred: bool,
    pub audio: Option<i32>,
    pub subtitle: Option<i32>,
    pub audio_tracks: Arc<Vec<TrackOption>>,
    pub subtitle_tracks: Arc<Vec<TrackOption>>,
    pub downloads: Vec<TrackOption>,
    pub duration_ms: i64,
    /// Where it starts within the title.
    pub offset_ms: i64,
}

impl Part {
    pub fn carries_source_tracks(&self) -> bool { self.descriptor.stream.carries_source_tracks }

    /// Seconds the stream's clock starts after the file's.
    pub fn timeline_offset(&self) -> f64 { self.descriptor.stream.timeline_offset_ms as f64 / 1000.0 }

    pub fn subtitle_track(&self, index: i32) -> Option<&TrackOption> { self.subtitle_tracks.iter().find(|track| track.index == index) }

    /// The number a source track has in mpv.
    pub fn mpv_track(&self, kind: TrackKind, index: Option<i32>) -> Option<i64> {
        let index = index.filter(|&index| index >= 0)?;
        self.tracks_in_stream(kind).iter().position(|&track| track == index).map(|position| position as i64 + 1)
    }

    pub fn source_track(&self, kind: TrackKind, mpv: i64) -> Option<i32> {
        self.tracks_in_stream(kind).get(usize::try_from(mpv).ok()?.checked_sub(1)?).copied()
    }

    fn tracks_in_stream(&self, kind: TrackKind) -> Vec<i32> {
        let audio = kind == TrackKind::Audio;
        let stream = &self.descriptor.stream;
        if !stream.carries_source_tracks {
            // A packaged stream numbers only the tracks it carries.
            return if audio { stream.delivered_audio_tracks.clone() } else { stream.delivered_subtitle_tracks.clone() };
        }
        // mpv numbers a file's own subtitles; external ones get theirs when they are added.
        if audio {
            self.source.audio_streams().map(|stream| stream.index).filter(|&index| index >= 0).collect()
        } else {
            self.source.subtitle_streams().filter(|stream| !stream.is_external).map(|stream| stream.index).filter(|&index| index >= 0).collect()
        }
    }
}

/// Puts the parts one after the other. Returns the length of all.
pub(crate) fn lay_out(parts: &mut [Part]) -> i64 {
    let mut offset_ms = 0;
    for part in parts {
        part.offset_ms = offset_ms;
        offset_ms += part.duration_ms;
    }
    offset_ms
}

/// The part that holds a position of the title. `None` when a part's length is unknown, as the
/// ones after it then have no place on the title's clock.
pub(crate) fn part_at(parts: &[Part], position: TitlePosition) -> Option<(usize, PartPosition)> {
    let (_, earlier) = parts.split_last()?;
    if earlier.iter().any(|part| part.duration_ms <= 0) { return None; }
    let index = parts.iter().rposition(|part| TitlePosition::from_ms(part.offset_ms) <= position).unwrap_or(0);
    Some((index, PartPosition::from_ms(0).moved(position.0 - TitlePosition::from_ms(parts[index].offset_ms).0)))
}

/// How far from its target a seek may land.
const ARRIVED_WITHIN: f64 = 1.0;
/// After this much playing the seek will not happen any more: the file cannot do it.
const NEVER_ARRIVES: f64 = 5.0;

/// The way to where playback starts. mpv opens a file at its beginning and jumps from there, and
/// until it arrived its clock says nothing about how far the viewer got.
pub(crate) struct Approach {
    pub target: TitlePosition,
    /// Where the clock was before.
    began: Option<TitlePosition>,
}

impl Approach {
    /// `from` is `None` when a new file opens, whose clock was not heard of yet.
    pub fn new(target: TitlePosition, from: Option<TitlePosition>) -> Self { Self { target, began: from } }

    fn has_arrived(&mut self, position: TitlePosition) -> bool {
        let began = *self.began.get_or_insert(position);
        position.0 + ARRIVED_WITHIN >= self.target.0 || (position.0 - began.0).abs() >= NEVER_ARRIVES
    }
}

/// Where the last seek within a part goes. mpv may stop at the targets of earlier ones first.
pub(crate) struct Heading {
    pub target: TitlePosition,
    /// The server has to give another stream first, and may refuse.
    pub needs_stream: bool,
    last: TitlePosition,
    played: f64,
}

impl Heading {
    pub fn new(target: TitlePosition, from: TitlePosition, needs_stream: bool) -> Self { Self { target, needs_stream, last: from, played: 0.0 } }

    /// mpv is there, or plays on elsewhere and will not go.
    fn has_settled(&mut self, position: TitlePosition) -> bool {
        let step = position.0 - std::mem::replace(&mut self.last, position).0;
        // Anything longer is a seek.
        if (0.0..NEVER_ARRIVES).contains(&step) { self.played += step; }
        (position.0 - self.target.0).abs() <= ARRIVED_WITHIN || self.played >= NEVER_ARRIVES
    }
}

/// The title that plays, or is about to. There is none once playback ended.
#[derive(Default)]
pub(crate) struct Play {
    pub item_id: String,
    pub series_id: String,
    pub season_id: String,
    pub library_id: String,
    pub is_movie: bool,
    pub content: ContentKind,
    pub is_shuffle: bool,
    pub versions: Arc<Vec<VersionOption>>,
    /// Track choices of this season apply until the new season has its own.
    pub carry_season_id: String,

    pub parts: Vec<Part>,
    pub active: usize,
    /// Counts the parts that became active, so what was asked for an earlier one is recognised.
    pub activation: u64,
    /// mpv's playlist starts at this part.
    pub playlist_offset: usize,
    pub url: String,
    /// The session of the next part was asked for already.
    pub asked_next_part: bool,
    pub part_retry: Option<Timer>,
    /// Another part is being asked for, to go on there.
    pub jump: Option<Jump>,
    pub jumps: u64,

    /// How far the active part's file got.
    pub at: PartPosition,
    pub approach: Option<Approach>,
    /// The last seek within the part, until mpv is there: a further step counts from its target.
    /// What is reported does not follow it.
    pub heading: Option<Heading>,
    pub duration: f64,
    /// Up to where mpv has read, on mpv's clock.
    pub cache_end: f64,

    /// The first picture was shown. Until then mpv's own track choice is not the viewer's.
    pub has_begun: bool,
    /// mpv starts paused and reads ahead first.
    pub waits_for_initial_cache: bool,
    /// mpv's two reasons to stand still, which may hold at the same time.
    pub is_paused: bool,
    pub is_starved: bool,

    pub chapters: Arc<Vec<PlaybackChapter>>,
    /// On the title's clock.
    pub segments: Arc<Vec<MediaSegment>>,
    /// On the active part's clock.
    pub skip: SkipTracker,

    pub report_on_next_position: bool,
    /// The server knows that this title stopped.
    pub stop_reported: bool,
    /// A shuffle pick plays from 0; until it passes its old resume point, that is what is reported.
    pub resume_floor_ms: i64,

    pub subtitle_delay_ms: i32,
    pub delay_overrides: HashMap<String, i32>,
}

#[derive(Clone, Copy)]
pub(crate) struct Jump { pub id: u64, pub target: TitlePosition }

impl Play {
    pub fn part(&self) -> Option<&Part> { self.parts.get(self.active) }
    pub fn part_mut(&mut self) -> Option<&mut Part> { self.parts.get_mut(self.active) }
    pub fn audio(&self) -> Option<i32> { self.part().and_then(|part| part.audio) }
    pub fn subtitle(&self) -> Option<i32> { self.part().and_then(|part| part.subtitle) }
    pub fn play_session_id(&self) -> &str { self.part().map_or("", |part| &part.descriptor.playback_session_id) }

    pub fn part_offset(&self) -> f64 { self.part().map_or(0.0, |part| TitlePosition::from_ms(part.offset_ms).0) }
    pub fn position(&self) -> TitlePosition { self.in_title(self.at) }
    pub fn in_title(&self, position: PartPosition) -> TitlePosition { TitlePosition(self.part_offset() + position.0) }

    /// The part a position of the title is in, which is the active one when nobody can tell.
    pub fn find(&self, position: TitlePosition) -> (usize, PartPosition) {
        part_at(&self.parts, position).unwrap_or_else(|| (self.active, PartPosition(position.0).moved(-self.part_offset())))
    }

    /// The clock moved.
    pub fn moved_to(&mut self, position: PartPosition) {
        self.at = position;
        let position = self.position();
        if self.approach.as_mut().is_some_and(|approach| approach.has_arrived(position)) { self.approach = None; }
        if self.heading.as_mut().is_some_and(|heading| heading.has_settled(position)) { self.heading = None; }
    }

    /// The parts after the active one, up to the first that has no session yet: mpv's playlist
    /// must have the same order.
    pub fn later_urls(&self) -> Vec<String> {
        self.parts.iter().skip(self.active + 1).map_while(|part| (!part.is_deferred).then_some(part.descriptor.stream.url.as_ref()?).map(ToString::to_string)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(lengths: &[i64]) -> Vec<Part> {
        let mut parts: Vec<_> = lengths.iter().map(|&duration_ms| Part { duration_ms, ..Part::default() }).collect();
        lay_out(&mut parts);
        parts
    }

    #[test]
    fn a_position_of_the_title_belongs_to_one_part() {
        let three = parts(&[100_000, 50_000, 0]);
        for (title, index, within) in [(0.0, 0, 0.0), (99.9, 0, 99.9), (100.0, 1, 0.0), (149.0, 1, 49.0), (400.0, 2, 250.0), (-5.0, 0, 0.0)] {
            let (found, position) = part_at(&three, TitlePosition(title)).unwrap();
            assert!(found == index && (position.0 - within).abs() < 1e-9, "{title}: {found} {position:?}");
        }
        assert_eq!(part_at(&parts(&[0, 50_000]), TitlePosition(60.0)), None);
        assert_eq!(part_at(&[], TitlePosition(0.0)), None);
        // Without lengths a seek stays in the part that plays.
        let play = Play { parts: parts(&[0, 50_000]), active: 1, ..Play::default() };
        assert_eq!(play.find(TitlePosition(60.0)), (1, PartPosition(60.0)));
    }

    #[test]
    fn the_start_is_reached_by_arriving_or_by_playing_on_elsewhere() {
        let arrives = |positions: &[f64]| {
            let mut approach = Approach::new(TitlePosition(100.0), None);
            positions.iter().map(|&position| approach.has_arrived(TitlePosition(position))).collect::<Vec<_>>()
        };
        assert_eq!(arrives(&[0.0, 0.1, 99.5]), [false, false, true]);
        assert_eq!(arrives(&[0.0, 4.9, 5.0]), [false, false, true]);
        assert_eq!(arrives(&[101.0]), [true]);
        assert!(Approach::new(TitlePosition(100.0), Some(TitlePosition(0.0))).has_arrived(TitlePosition(5.0)));
    }
}
