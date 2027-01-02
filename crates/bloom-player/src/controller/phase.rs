//! What playback does now, with everything that is only of use while it does: leaving a phase
//! ends its timers, and drops the seek that waited for it.

use std::time::Duration;

use super::Timer;
use super::position::TitlePosition;
use crate::state::PlaybackState as S;

#[derive(Default)]
pub(crate) enum Phase {
    #[default]
    Idle,
    /// mpv opens the file, or will as soon as the display is ready. It takes no seeks yet.
    Loading { _timeout: Timer, queued_seek: Option<TitlePosition> },
    Buffering { timeout: Timer, since: Duration, percent: u8 },
    Playing { reports: Timer },
    Paused { reports: Timer, silent_ticks: u32 },
    Error(Failure),
}

/// Why playback failed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Failure {
    pub message: String,
    /// Trying again makes sense.
    pub is_recoverable: bool,
}

impl Phase {
    pub fn state(&self) -> S {
        match self {
            Self::Idle => S::Idle,
            Self::Loading { .. } => S::Loading,
            Self::Buffering { .. } => S::Buffering,
            Self::Playing { .. } => S::Playing,
            Self::Paused { .. } => S::Paused,
            Self::Error(_) => S::Error,
        }
    }

    pub fn buffering_percent(&self) -> u8 {
        match self {
            Self::Buffering { percent, .. } => *percent,
            Self::Playing { .. } | Self::Paused { .. } => 100,
            _ => 0,
        }
    }

    /// Empty unless playback failed.
    pub fn error(&self) -> &str { if let Self::Error(failure) = self { &failure.message } else { "" } }
    pub fn set_error(&mut self, text: &str) { if let Self::Error(failure) = self { text.clone_into(&mut failure.message); } }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Play,
    LoadComplete,
    BufferComplete,
    BufferStart,
    Pause,
    Resume,
    Stop,
    PlaybackEnd,
    ErrorOccurred,
    Recover,
    /// The title makes room for the next one.
    Replace,
}

pub(super) fn next_state(state: S, event: Event) -> Option<S> {
    use Event as E;
    Some(match (state, event) {
        (S::Idle | S::Error | S::Paused, E::Play) => S::Loading,
        (S::Loading, E::LoadComplete) | (S::Playing, E::BufferStart) => S::Buffering,
        (S::Buffering, E::BufferComplete) | (S::Paused, E::Resume) => S::Playing,
        (S::Buffering | S::Playing, E::Pause) => S::Paused,
        (S::Error, E::Recover | E::Stop | E::Replace) => S::Idle,
        (S::Loading | S::Buffering | S::Playing | S::Paused, E::Stop | E::PlaybackEnd | E::Replace) => S::Idle,
        (S::Idle | S::Loading | S::Buffering | S::Playing | S::Paused, E::ErrorOccurred) => S::Error,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions() {
        use Event as E;
        for (state, event, next) in [
            (S::Idle, E::Play, Some(S::Loading)),
            (S::Loading, E::LoadComplete, Some(S::Buffering)),
            (S::Loading, E::Pause, None),
            (S::Buffering, E::Pause, Some(S::Paused)),
            (S::Playing, E::BufferStart, Some(S::Buffering)),
            (S::Paused, E::Play, Some(S::Loading)),
            (S::Playing, E::Play, None),
            (S::Error, E::ErrorOccurred, None),
            (S::Error, E::Recover, Some(S::Idle)),
            (S::Error, E::PlaybackEnd, None),
            (S::Idle, E::Stop, None),
            (S::Loading, E::Replace, Some(S::Idle)),
            (S::Error, E::Replace, Some(S::Idle)),
            (S::Idle, E::Replace, None),
        ] {
            assert_eq!(next_state(state, event), next, "{state:?} {event:?}");
        }
    }
}
