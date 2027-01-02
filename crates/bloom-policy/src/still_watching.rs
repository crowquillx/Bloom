//! "Still watching?": asked after several episodes in a row that started by themselves.

/// The nearest offered threshold: 2 to 5 episodes, and 0 never asks.
pub fn normalize_threshold(threshold: i32) -> u32 {
    if threshold <= 0 {
        0
    } else {
        threshold.clamp(2, 5).unsigned_abs()
    }
}

/// Episodes in a row that the Up Next countdown started without any input since.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutoplayChain(u32);

impl AutoplayChain {
    pub fn len(self) -> u32 {
        self.0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// After a playback started; a manual start begins a new chain.
    pub fn after_start(self, by_autoplay: bool) -> Self {
        if by_autoplay {
            Self(self.0.saturating_add(1))
        } else {
            Self::default()
        }
    }

    /// After any input during or between episodes.
    pub fn after_input(self) -> Self {
        Self::default()
    }

    /// Whether to ask instead of starting the next episode.
    pub fn should_ask(self, threshold: i32) -> bool {
        let threshold = normalize_threshold(threshold);
        threshold > 0 && self.0 >= threshold
    }
}
