//! The interface every way of running mpv offers.

use std::path::PathBuf;
use std::sync::Arc;

use bloom_rt::{Notifier, Observable, Signal, Timers};
use serde_json::Value;

use crate::event::BackendEvent;
use crate::geometry::Viewport;
use crate::process::{Launch, ProcessOptions};
use crate::runtime::{MpvRuntimeInfo, RendererKind, renderer_for_args};

/// Where the picture goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoOutput {
    /// mpv opens a window of its own.
    OwnWindow,
    /// mpv draws into a child of the window given to [`PlayerBackend::attach_window`].
    ChildWindow,
    /// The UI draws what [`PlayerBackend::frames`] holds.
    Frames,
}

/// One rendered picture: `width * height` opaque RGBA pixels, rows without padding.
#[derive(Clone, PartialEq, Eq)]
pub struct VideoFrame { pub width: u32, pub height: u32, pub rgba: Vec<u8> }

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "VideoFrame({}x{})", self.width, self.height) }
}

/// The latest picture, `None` while there is none.
pub type Frames = Observable<Option<Arc<VideoFrame>>>;

/// Runs mpv. No method blocks on it; results arrive as [`BackendEvent`]s from a backend thread.
pub trait PlayerBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn events(&self) -> &Signal<BackendEvent>;

    /// Plays, replacing whatever runs now. Embedded backends ignore `launch.executable`.
    fn start(&self, launch: Launch);
    /// Adds entries behind the current one.
    fn append(&self, urls: &[String]) {
        for url in urls.iter().filter(|url| !url.is_empty()) {
            self.send(vec!["loadfile".into(), url.as_str().into(), "append-play".into()]);
        }
    }
    fn stop(&self);
    fn is_running(&self) -> bool;
    /// Sends one mpv command, for example `["set_property", "pause", true]`.
    fn send(&self, command: Vec<Value>);

    fn video_output(&self) -> VideoOutput { VideoOutput::OwnWindow }
    /// Gives an embedding backend the native handle of the window to draw in. False when unused.
    fn attach_window(&self, _parent: isize) -> bool { false }
    fn detach_window(&self) {}
    /// Keeps another top-level window, the player's controls, exactly over the attached window's
    /// inside. The picture covers whatever the attached window itself draws.
    fn follow_with(&self, _controls: Option<isize>) {}
    /// Where the video belongs inside the window.
    fn set_viewport(&self, _viewport: Viewport) {}
    fn frames(&self) -> Option<&Frames> { None }

    /// Samples the audio output. The answer carries `DiagnosticStage::Audio(tag)`.
    fn request_audio_diagnostics(&self, tag: u64);
    /// Lists output devices while nothing plays. A running player reports them by itself, so this
    /// does nothing then.
    fn refresh_audio_devices(&self);
    /// Starts finding out what the mpv this backend will use can do. Safe to call repeatedly.
    fn prepare_runtime(&self, executable: &str);
    /// What is known so far. The filter support stays unknown until discovery completed.
    fn runtime_info(&self) -> MpvRuntimeInfo;
    fn renderer_kind(&self, args: &[String]) -> RendererKind { renderer_for_args(args) }
}

#[derive(Clone, Default)]
pub struct BackendOptions {
    /// Bloom's mpv configuration directory, which `~~/` paths refer to.
    pub config_dir: PathBuf,
    /// Woken when a new video frame is ready.
    pub notifier: Notifier,
    pub timers: Timers,
    pub process: ProcessOptions,
}
