//! Bloom's playback engine room: mpv as a separate process or an embedded library, plus the display,
//! audio-endpoint and seek-preview machinery around it. Policy lives in `bloom-policy`; nothing here
//! knows about servers, settings files or the UI toolkit.

pub mod args;
pub mod audio;
mod backend;
mod child;
mod display;
mod embed;
mod event;
#[cfg(not(windows))]
mod external;
mod factory;
mod geometry;
#[cfg(any(windows, target_os = "linux"))]
mod libmpv;
#[cfg(target_os = "linux")]
mod linux;
pub mod paths;
mod probe;
mod process;
mod redact;
mod runtime;
pub mod seek_preview;
pub mod trickplay;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::use_parent_console;

pub use backend::{BackendOptions, Frames, PlayerBackend, VideoFrame, VideoOutput};
#[cfg(target_os = "linux")]
pub use display::SystemDesktop;
pub use display::{
    Desktop, DisplayClaim, DisplayDiagnostics, DisplayError, DisplayManager, DisplayOperation, DisplayOptions, DisplaySettings, Hdr, Mode,
    RefreshSwitch, Screen,
};
pub use event::{
    BackendEvent, DiagnosticStage, EndFileReason, ErrorKind, Properties, RECOVERABLE_STREAM_END, RENDER_UNAVAILABLE,
};
#[cfg(not(windows))]
pub use external::ExternalMpvBackend;
pub use factory::{BackendKind, EXTERNAL, LINUX_LIBMPV, Overrides, Platform, WINDOWS_LIBMPV, create, create_kind, select};
pub use geometry::{PixelRect, Viewport};
#[cfg(target_os = "linux")]
pub use linux::LinuxMpvBackend;
pub use probe::{ProbeOptions, RuntimeProbe};
pub use process::{Launch, PlayerProcess, ProcessDiagnostics, ProcessEvent, ProcessOptions, StopStage};
pub use redact::redact_network_text;
pub use runtime::{
    AUDIO_DIAGNOSTIC_PROPERTIES, AudioDevice, FormatFilterSupport, MpvRuntimeInfo, PLAYBACK_DIAGNOSTIC_PROPERTIES,
    PROVENANCE_PROPERTIES, RendererKind, parse_device_help, parse_version_output, renderer_for_args, renderer_for_vo,
};
