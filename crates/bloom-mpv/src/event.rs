//! What a playing mpv reports, in one vocabulary for every backend.

use std::time::Duration;

use serde_json::Value;

use crate::runtime::AudioDevice;

/// Property values keyed by mpv property name.
pub use bloom_policy::Properties;

/// Why mpv finished a playlist entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndFileReason { Eof, Stop, Quit, Error, Redirect, Unknown }

impl EndFileReason {
    /// From the `reason` field of an IPC `end-file` event.
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_lowercase().as_str() {
            "eof" => Self::Eof,
            "stop" => Self::Stop,
            "quit" => Self::Quit,
            "error" => Self::Error,
            "redirect" => Self::Redirect,
            _ => Self::Unknown,
        }
    }

    /// From libmpv's stable `mpv_end_file_reason` values.
    pub fn from_libmpv(reason: i32) -> Self {
        match reason {
            0 => Self::Eof,
            2 => Self::Stop,
            3 => Self::Quit,
            4 => Self::Error,
            5 => Self::Redirect,
            _ => Self::Unknown,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Eof => "eof",
            Self::Stop => "stop",
            Self::Quit => "quit",
            Self::Error => "error",
            Self::Redirect => "redirect",
            Self::Unknown => "unknown",
        }
    }

    /// Whether the session is over, as opposed to mpv moving on to another entry.
    pub fn is_terminal(self, entries_remain: bool) -> bool { self != Self::Redirect && !entries_remain }
}

/// What kind of failure an error event is, so callers need not match on its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// mpv or libmpv could not be started.
    Startup,
    /// A running player crashed or lost its control connection.
    Playback,
    /// The stream broke off early; playing from the last position again should work.
    RecoverableStreamEnd,
    /// The embedded renderer cannot work here; another backend may.
    RenderUnavailable,
}

/// Prefix of [`ErrorKind::RecoverableStreamEnd`] messages.
pub const RECOVERABLE_STREAM_END: &str = "recoverable-stream-ended-prematurely";
/// Prefix of [`ErrorKind::RenderUnavailable`] messages.
pub const RENDER_UNAVAILABLE: &str = "linux-libmpv-render-unavailable";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticStage {
    /// First frames are on screen.
    Startup,
    /// Playback has settled, so drop counters mean something.
    Steady,
    /// Answer to a `request_audio_diagnostics` call with this tag.
    Audio(u64),
}

/// When a file is sampled after it loaded: `vo-passes` fills once frames are on screen, and drop
/// counters mean something a while later.
pub(crate) const SNAPSHOTS: [(Duration, DiagnosticStage); 2] =
    [(Duration::from_millis(1500), DiagnosticStage::Startup), (Duration::from_secs(8), DiagnosticStage::Steady)];

/// Where mpv is in its playlist, as far as it said.
#[derive(Default)]
pub(crate) struct Playlist { position: Option<i64>, pub count: i64 }

impl Playlist {
    /// mpv reports -1 while no entry is current.
    pub fn moved_to(&mut self, position: i64) { self.position = Some(position).filter(|position| *position >= 0); }
    pub fn entries_remain(&self) -> bool { self.position.is_some_and(|position| position + 1 < self.count) }
}

/// Sent in order from one backend thread, never from the thread that called the backend and never
/// with a lock held. A handler may call the backend, but should hand real work elsewhere.
#[derive(Clone, Debug, PartialEq)]
pub enum BackendEvent {
    Running(bool),
    /// `message` never holds URLs or credentials.
    Error { kind: ErrorKind, message: String },
    /// Seconds from the start.
    Position(f64),
    /// Seconds.
    Duration(f64),
    Paused(bool),
    PausedForCache(bool),
    /// The last playlist entry finished. `detail` is mpv's error text when the reason is `Error`.
    PlaybackEnded { reason: EndFileReason, detail: String },
    /// mpv opened a file: the first, a playlist entry, or a replacement.
    FileLoaded,
    /// How far the demuxer has buffered, in seconds from the start.
    CacheEnd(f64),
    Volume(i32),
    Muted(bool),
    /// mpv's own 1-based audio track id.
    AudioTrack(Option<i64>),
    SubtitleTrack(Option<i64>),
    AudioDevices(Vec<AudioDevice>),
    PlaylistPosition(i64),
    ScriptMessage { name: String, args: Vec<String> },
    /// `runtime_info()` has something new.
    RuntimeInfo,
    Diagnostics { stage: DiagnosticStage, properties: Properties },
}

impl BackendEvent {
    pub(crate) fn error(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self::Error { kind, message: message.into() }
    }
}

pub(crate) fn number(value: &Value) -> Option<f64> { value.as_f64().filter(|n| n.is_finite()) }

/// Integral numbers only; mpv may report them as `3` or `3.0`.
pub(crate) fn integer(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| number(value).filter(|n| n.fract() == 0.0).map(|n| n as i64))
}

/// Turns a changed observed property into its event. `None` for values that say nothing, such as
/// the null mpv reports before a file is open.
pub(crate) fn property_event(name: &str, data: &Value) -> Option<BackendEvent> {
    let track = |data: &Value| number(data).map(|_| integer(data).filter(|id| *id > 0));
    Some(match name {
        "time-pos" => BackendEvent::Position(number(data)?),
        "duration" => BackendEvent::Duration(number(data)?),
        "pause" => BackendEvent::Paused(data.as_bool()?),
        "paused-for-cache" => BackendEvent::PausedForCache(data.as_bool()?),
        "volume" => BackendEvent::Volume(number(data)?.round() as i32),
        "mute" => BackendEvent::Muted(data.as_bool()?),
        "demuxer-cache-time" => BackendEvent::CacheEnd(number(data)?),
        "playlist-pos" => BackendEvent::PlaylistPosition(number(data).map(|_| integer(data).unwrap_or(-1))?),
        "aid" => BackendEvent::AudioTrack(track(data)?),
        "sid" if *data == Value::Bool(false) || data.as_str() == Some("no") => BackendEvent::SubtitleTrack(None),
        "sid" => BackendEvent::SubtitleTrack(track(data)?),
        "audio-device-list" => BackendEvent::AudioDevices(audio_devices(data)?),
        _ => return None,
    })
}

pub(crate) fn audio_devices(data: &Value) -> Option<Vec<AudioDevice>> {
    let text = |entry: &Value, key: &str| entry.get(key)?.as_str().map(str::to_owned);
    Some(data.as_array()?.iter().filter_map(|entry| {
        Some(AudioDevice { name: text(entry, "name")?, description: text(entry, "description")? })
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn end_file_reasons_decide_whether_the_session_is_over() {
        for (name, code) in [("eof", 0), ("stop", 2), ("quit", 3), ("error", 4), ("redirect", 5), ("unknown", 9)] {
            assert_eq!(EndFileReason::from_name(name), EndFileReason::from_libmpv(code));
            assert_eq!(EndFileReason::from_name(name).name(), name);
        }
        assert!(EndFileReason::Error.is_terminal(false));
        assert!(!EndFileReason::Eof.is_terminal(true));
        assert!(!EndFileReason::Redirect.is_terminal(false));
    }

    #[test]
    fn entries_remain_only_behind_a_known_position() {
        let mut playlist = Playlist { count: 2, ..Default::default() };
        assert!(!playlist.entries_remain(), "mpv has not said where it is");
        for (position, remain) in [(0, true), (1, false), (-1, false)] {
            playlist.moved_to(position);
            assert_eq!(playlist.entries_remain(), remain, "{position}");
        }
    }

    #[test]
    fn property_values_are_type_checked() {
        let event = |name, data| property_event(name, &data);
        assert_eq!(event("time-pos", json!(null)), None);
        assert_eq!(event("pause", json!("yes")), None);
        assert_eq!(event("volume", json!(54.6)), Some(BackendEvent::Volume(55)));
        assert_eq!(event("sid", json!(false)), Some(BackendEvent::SubtitleTrack(None)));
        assert_eq!(event("sid", json!("no")), Some(BackendEvent::SubtitleTrack(None)));
        assert_eq!(event("aid", json!(2)), Some(BackendEvent::AudioTrack(Some(2))));
        assert_eq!(event("aid", json!(0)), Some(BackendEvent::AudioTrack(None)));
        assert_eq!(event("aid", json!("auto")), None);
        let devices = json!([{"name": "auto", "description": "Default"}, {"name": 3}, 7]);
        assert_eq!(event("audio-device-list", devices), Some(BackendEvent::AudioDevices(vec![AudioDevice { name: "auto".into(), description: "Default".into() }])));
    }
}
