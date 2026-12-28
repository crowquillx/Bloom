//! What a playback may change, when it counts as watched, and what follows it.

use bloom_models::MediaItem;

/// What a request plays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ContentKind {
    /// A movie, an episode, or anything else played for itself.
    #[default]
    Feature,
    /// A trailer, featurette or deleted scene. It reports only for itself and never touches the
    /// title it belongs to.
    Extra,
}

impl ContentKind {
    /// `extra`; every other name is a feature.
    pub fn from_name(name: &str) -> Self {
        if name.trim().eq_ignore_ascii_case("extra") {
            Self::Extra
        } else {
            Self::Feature
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Feature => "feature",
            Self::Extra => "extra",
        }
    }

    /// Start where the request says. An extra starts at the beginning, except when a retry,
    /// recovery or version switch continues the same session.
    pub fn resumes_from_requested_position(self) -> bool {
        self == Self::Feature
    }

    /// Keep the request's series and season, for track picks, episode controls and Up Next.
    pub fn keeps_series_context(self) -> bool {
        self == Self::Feature
    }

    /// Look up the next episode near and at the end.
    pub fn allows_next_episode(self) -> bool {
        self == Self::Feature
    }

    /// Completion may lead into Up Next or the after-movie screen.
    pub fn allows_up_next(self) -> bool {
        self == Self::Feature
    }

    /// Save track picks made during playback, locally and on the server.
    pub fn saves_track_picks(self) -> bool {
        self == Self::Feature
    }

    /// Apply the saved subtitle delay, and save changes to it.
    pub fn saves_subtitle_delay(self) -> bool {
        self == Self::Feature
    }
}

/// Whether playback got `percent` of the way. Never without a known duration.
pub fn has_reached(position_seconds: f64, duration_seconds: f64, percent: f64) -> bool {
    duration_seconds > 0.0 && position_seconds / duration_seconds * 100.0 >= percent
}

/// The screen after a playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PostPlaybackScreen {
    /// Back where playback started.
    None,
    /// The next episode, or that the viewer has caught up.
    UpNext,
    /// Rating and "Because you watched".
    AfterMovie,
    /// The next pick of a shuffle.
    ShuffleUpNext,
}

/// A playback that ended.
#[derive(Clone, Copy, Debug, Default)]
pub struct EndedPlayback<'a> {
    pub content: ContentKind,
    pub failed: bool,
    /// The sleep timer ended it.
    pub ended_by_sleep_timer: bool,
    /// Its completion was already handled.
    pub already_evaluated: bool,
    pub item_id: &'a str,
    /// Empty unless it is an episode.
    pub series_id: &'a str,
    /// The request said so. An item without a series may also be a home video.
    pub is_movie: bool,
    /// A pick of a shuffle.
    pub is_shuffle: bool,
    pub position_seconds: f64,
    pub duration_seconds: f64,
    /// The completion setting.
    pub threshold_percent: i32,
}

impl EndedPlayback<'_> {
    pub fn is_completed(&self) -> bool {
        !self.already_evaluated
            && !self.item_id.is_empty()
            && has_reached(
                self.position_seconds,
                self.duration_seconds,
                self.threshold_percent.into(),
            )
    }

    /// A completed episode, which is what autoplay needs.
    pub fn is_completed_episode(&self) -> bool {
        !self.series_id.is_empty() && self.is_completed()
    }

    /// Only a completed playback leads anywhere, and never after an error, an extra or the sleep
    /// timer. A shuffle pick that leads nowhere ends the shuffle.
    pub fn next_screen(&self) -> PostPlaybackScreen {
        if self.failed
            || self.ended_by_sleep_timer
            || !self.content.allows_up_next()
            || !self.is_completed()
        {
            PostPlaybackScreen::None
        } else if self.is_shuffle {
            PostPlaybackScreen::ShuffleUpNext
        } else if !self.series_id.is_empty() {
            PostPlaybackScreen::UpNext
        } else if self.is_movie {
            PostPlaybackScreen::AfterMovie
        } else {
            PostPlaybackScreen::None
        }
    }
}

/// Whether to look up the next episode now.
#[derive(Clone, Copy, Debug, Default)]
pub struct PrefetchInput<'a> {
    pub already_requested: bool,
    pub is_playing: bool,
    pub series_id: &'a str,
    pub item_id: &'a str,
    pub position_seconds: f64,
    pub duration_seconds: f64,
    pub trigger_percent: f64,
}

impl PrefetchInput<'_> {
    pub fn is_due(&self) -> bool {
        !self.already_requested
            && self.is_playing
            && !self.series_id.is_empty()
            && !self.item_id.is_empty()
            && has_reached(
                self.position_seconds,
                self.duration_seconds,
                self.trigger_percent,
            )
    }
}

/// The episode of a series that was playing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EpisodeContext<'a> {
    pub series_id: &'a str,
    pub item_id: &'a str,
}

/// Whether an episode looked up for `looked_up_for` may follow the one that `ended`.
pub fn is_usable_prefetch(
    next: &MediaItem,
    looked_up_for: EpisodeContext<'_>,
    ended: EpisodeContext<'_>,
) -> bool {
    !next.item_id().is_empty()
        && !ended.series_id.is_empty()
        && !ended.item_id.is_empty()
        && looked_up_for == ended
        && next.item_id() != ended.item_id
}
