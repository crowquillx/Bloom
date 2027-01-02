//! Seeking in streams the server starts at a position of its own.

/// What mpv holds of the playing stream. Times are seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StreamWindow {
    /// The stream holds only what the server has produced since its start, as a transcode does.
    pub needs_reanchor: bool,
    /// Source time at the stream's zero.
    pub offset: f64,
    /// Player time where playback of this stream began.
    pub start: f64,
    /// Player time now.
    pub position: f64,
    /// Player time up to which mpv has buffered.
    pub cache_end: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seek {
    /// Seek mpv to this player time.
    Local(f64),
    /// Ask the server for a stream from this source time. If it cannot, seek mpv to `fallback`.
    Reanchor { source: f64, fallback: f64 },
}

impl StreamWindow {
    pub fn seek_to(&self, source_seconds: f64) -> Seek {
        let target = source_seconds - self.offset;
        if self.needs_reanchor && (target < 0.0 || !self.holds(target)) {
            Seek::Reanchor {
                source: source_seconds.max(0.0),
                fallback: target.max(0.0),
            }
        } else {
            Seek::Local(target)
        }
    }

    /// Whether mpv can reach a player time: anywhere in a whole file; in a server stream its own
    /// start, or forward within the cache.
    pub fn holds(&self, target: f64) -> bool {
        let is_start = (target - self.start).abs() < 0.5 && self.position <= target + 0.5;
        let is_buffered = target >= self.position - 0.5 && target <= self.cache_end - 0.5;
        !self.needs_reanchor || is_start || is_buffered
    }
}
