//! The sleep timer. The caller owns the clock.

/// How long the "still there?" countdown runs before playback stops.
pub const GRACE_SECONDS: u32 = 30;

/// Values come from [`SleepTimer::CHOICES`] or [`SleepTimer::from_minutes`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SleepTimer {
    #[default]
    Off,
    Minutes(u32),
    /// At the end of the episode or movie.
    EndOfItem,
}

/// How a playback ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlaybackEnd {
    Finished,
    /// By the user, or by the timer.
    Stopped,
    /// Recovery may continue the same item.
    Failed,
}

/// How a new playback relates to the one before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlaybackStart {
    New,
    /// From Up Next, after the last episode ended.
    UpNext,
    /// The previous and next episode controls.
    EpisodeSkip,
}

impl SleepTimer {
    /// In menu order.
    pub const CHOICES: [Self; 7] = [
        Self::Off,
        Self::Minutes(15),
        Self::Minutes(30),
        Self::Minutes(45),
        Self::Minutes(60),
        Self::Minutes(90),
        Self::EndOfItem,
    ];

    /// The stored number: 0 is off, -1 the end of the item. Anything not on the menu is off.
    pub fn from_minutes(minutes: i32) -> Self {
        let choice = match minutes {
            -1 => Self::EndOfItem,
            minutes => Self::Minutes(minutes.unsigned_abs()),
        };
        if minutes >= -1 && Self::CHOICES.contains(&choice) {
            choice
        } else {
            Self::Off
        }
    }

    pub fn duration_seconds(self) -> Option<u32> {
        match self {
            Self::Minutes(minutes) => Some(minutes * 60),
            Self::Off | Self::EndOfItem => None,
        }
    }

    /// Whether the timer stays armed. A duration runs on through Up Next.
    pub fn survives(self, end: PlaybackEnd) -> bool {
        match self {
            Self::Off => false,
            Self::EndOfItem => end == PlaybackEnd::Failed,
            Self::Minutes(_) => end != PlaybackEnd::Stopped,
        }
    }

    pub fn fires_at(self, end: PlaybackEnd) -> bool {
        self == Self::EndOfItem && end == PlaybackEnd::Finished
    }

    /// The timer for the next playback, given the one running and the default setting.
    pub fn for_next(self, default: Self, start: PlaybackStart) -> Self {
        match (start, self) {
            (PlaybackStart::New, _) => default,
            // It already fired at the end of the last episode.
            (PlaybackStart::UpNext, Self::EndOfItem) => Self::Off,
            (PlaybackStart::UpNext | PlaybackStart::EpisodeSkip, running) => running,
        }
    }
}
