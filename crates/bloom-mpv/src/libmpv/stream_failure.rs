//! Tells a dying network stream from a file that simply ended.

use std::time::{Duration, Instant};

const GRACE: Duration = Duration::from_secs(30);
/// The end lands where the cached data ran out, up to a packet or so past the last observed end.
const CACHE_END_SLACK: f64 = 5.0;
const GENUINE_END_SLACK: f64 = 2.0;

/// After a stream fails the demuxer keeps playing its cache, so the end of file can come minutes
/// later. An end counts as premature shortly after the failure, or no later than where the cache
/// ended when it failed. An end at the known duration is always genuine.
#[derive(Default)]
pub(super) struct StreamFailures {
    pub position: Option<f64>,
    pub duration: Option<f64>,
    pub cache_end: Option<f64>,
    failure: Option<Failure>,
}

struct Failure { text: String, at: Instant, cache_end: Option<f64> }

impl StreamFailures {
    /// Notes a log line if it reports a stream failure.
    pub fn record(&mut self, level: &str, prefix: &str, text: &str, now: Instant) {
        if !is_stream_failure(level, prefix, text) { return; }
        self.failure = Some(Failure { text: format!("[{level}][{prefix}] {text}"), at: now, cache_end: self.cache_end });
    }

    /// The failure that explains an end of file now, if one does.
    pub fn explains_end(&self, now: Instant) -> Option<&str> {
        let failure = self.failure.as_ref()?;
        let position = self.position.unwrap_or(-1.0);
        if self.duration.is_some_and(|duration| duration > 0.0 && position >= duration - GENUINE_END_SLACK) { return None; }
        let recent = now.saturating_duration_since(failure.at) <= GRACE;
        let drained = position >= 0.0 && failure.cache_end.is_some_and(|end| position <= end + CACHE_END_SLACK);
        (recent || drained).then_some(&failure.text)
    }
}

fn is_stream_failure(level: &str, prefix: &str, text: &str) -> bool {
    // mpv's curl backend logs nothing but transfer problems at these levels: retries and, once
    // those run out, the final failure.
    if prefix == "curl" && matches!(level, "warn" | "error") { return true; }
    let line = format!("{level} {prefix} {text}").to_lowercase();
    ["stream ends prematurely", "will reconnect", "http error 5", "i/o error", "io error"].iter().any(|sign| line.contains(sign))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_include_curl_transfer_errors() {
        assert!(is_stream_failure("warn", "curl", "Transferred a partial file, retrying (#1) from 2013074767"));
        assert!(is_stream_failure("error", "curl", "transfer failed: Server returned nothing (no headers, no data)"));
        assert!(is_stream_failure("warn", "ffmpeg", "http: Will reconnect at 941435779 in 0 second(s), error=End of file."));
        assert!(!is_stream_failure("v", "curl", "Opening https://example.invalid/video.mkv"));
        assert!(!is_stream_failure("warn", "ao/wasapi", "This appears to require a weird Windows 7 hack. Retrying."));
    }

    #[test]
    fn failure_explains_end_after_cache_drains() {
        // Field log: curl gave up at 530 s with the cache filled to 713 s, and the demuxer played
        // that cache for three minutes before reaching the end.
        let start = Instant::now();
        let mut stream = StreamFailures { duration: Some(3719.55), position: Some(530.0), cache_end: Some(713.0), ..Default::default() };
        assert!(stream.explains_end(start).is_none());
        stream.record("error", "curl", "transfer failed: Server returned nothing (no headers, no data)", start);
        stream.position = Some(713.046);
        assert!(stream.explains_end(start + Duration::from_secs(184)).unwrap().contains("transfer failed"));
        assert!(StreamFailures::default().explains_end(start).is_none());
    }

    #[test]
    fn genuine_end_after_recovery_is_not_a_failure() {
        let start = Instant::now();
        let mut stream = StreamFailures { position: Some(100.0), cache_end: Some(160.0), ..Default::default() };
        stream.record("warn", "curl", "Transferred a partial file, retrying (#1) from 49283072", start);
        // The retry succeeded and the cache kept growing well past the failure.
        stream.cache_end = Some(2400.0);
        stream.position = Some(2000.0);
        assert!(stream.explains_end(start + Duration::from_secs(1900)).is_none());
        // An end at the known duration is the file ending, even right after a failure.
        (stream.duration, stream.position) = (Some(3719.55), Some(3719.0));
        let later = start + Duration::from_secs(3600);
        stream.record("warn", "curl", "Server returned nothing (no headers, no data), retrying (#1) from 1", later);
        assert!(stream.explains_end(later + Duration::from_millis(500)).is_none());
    }
}
