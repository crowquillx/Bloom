//! A core that writes single frames to files: no window, no audio, no scripts, no user settings.

use std::ffi::c_int;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::api::{Api, c_string, event_id, format};
use super::engine::Core;
use super::node::OwnedNode;

const OPTION_NOT_FOUND: c_int = -5;

const OPTIONS: [(&str, &str); 22] = [
    ("config", "no"), ("load-scripts", "no"), ("terminal", "no"), ("msg-level", "all=no"), ("audio", "no"), ("sub", "no"),
    ("secondary-sid", "no"), ("autoload-files", "no"), ("cover-art-auto", "no"), ("hwdec", "no"), ("vd-lavc-threads", "2"),
    ("vo", "image"), ("vo-image-format", "jpg"), ("vo-image-jpeg-quality", "75"), ("pause", "yes"), ("idle", "yes"),
    ("keep-open", "yes"), ("cache", "no"), ("demuxer-readahead-secs", "0"), ("demuxer-max-bytes", "131072"),
    ("network-timeout", "5"), ("audio-display", "no"),
];

/// The outcome of waiting for a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shown { Yes, Failed, TimedOut }

pub(crate) struct StillPlayer { core: Core, media: String, loaded: bool }

impl StillPlayer {
    /// Writes numbered JPEG files into `output`. The first frame comes from `start` seconds.
    pub fn new(media: &str, headers: &[(String, String)], filter: &str, output: &Path, start: i64) -> Result<Self, String> {
        let core = Core::create(Api::load()?).ok_or("libmpv refused to start")?;
        let player = Self { core, media: media.to_owned(), loaded: false };
        // mpv only knows this option when it was built with Lua.
        player.set_optional("ytdl", "no")?;
        for (name, value) in OPTIONS { core.set_option(name, value)?; }
        core.set_option("tls-verify", "yes")?;
        core.set_option("hr-seek", "no")?;
        core.set_option("vo-image-outdir", output.to_str().ok_or("the output directory is not Unicode")?)?;
        core.set_option("vf", filter)?;
        core.set_option("start", &start.to_string())?;
        if !headers.is_empty() { player.set_headers(headers)?; }
        core.initialize()?;
        Ok(player)
    }

    fn set_optional(&self, name: &str, value: &str) -> Result<(), String> {
        let (name, value) = (c_string(name)?, c_string(value)?);
        // SAFETY: the handle is live until drop.
        let status = unsafe { (self.core.api.set_option_string)(self.core.handle, name.as_ptr(), value.as_ptr()) };
        if status == OPTION_NOT_FOUND { Ok(()) } else { self.core.api.check(status) }
    }

    /// As a list, because a string would be split at commas inside a value.
    fn set_headers(&self, headers: &[(String, String)]) -> Result<(), String> {
        let fields: Vec<Value> = headers.iter().map(|(name, value)| Value::String(format!("{name}: {value}"))).collect();
        let mut node = OwnedNode::new(&Value::Array(fields))?;
        // SAFETY: mpv copies the value before it returns.
        self.core.api.check(unsafe {
            (self.core.api.set_option)(self.core.handle, c"http-header-fields".as_ptr(), format::NODE, node.as_ptr().cast())
        })
    }

    /// Goes to the keyframe before `seconds` and waits until its picture was written.
    pub fn show(&mut self, seconds: i64, deadline: Duration) -> Result<Shown, String> {
        if self.loaded {
            self.core.send(0, &[json!("seek"), json!(seconds.to_string()), json!("absolute+keyframes")])?;
        } else {
            self.core.send(0, &[json!("loadfile"), json!(self.media)])?;
            self.loaded = true;
        }
        let deadline = Instant::now() + deadline;
        while Instant::now() < deadline {
            // SAFETY: only this thread waits; the event stays valid until the next wait.
            let (id, error) = unsafe {
                let event = &*(self.core.api.wait_event)(self.core.handle, 0.05);
                (event.id, event.error)
            };
            match id {
                event_id::PLAYBACK_RESTART => return Ok(Shown::Yes),
                event_id::END_FILE | event_id::SHUTDOWN => return Ok(Shown::Failed),
                event_id::COMMAND_REPLY if error < 0 => return Ok(Shown::Failed),
                _ => {}
            }
        }
        Ok(Shown::TimedOut)
    }

    pub fn is_seekable(&self) -> bool { self.core.property("seekable") == Some(Value::Bool(true)) }

    /// The size of the picture shown, if there is one at this position.
    pub fn size(&self) -> Option<(i64, i64)> {
        let side = |name| self.core.property(name)?.as_i64().filter(|side| *side > 0);
        Some((side("video-out-params/w")?, side("video-out-params/h")?))
    }
}

impl Drop for StillPlayer {
    fn drop(&mut self) { self.core.destroy(); }
}
