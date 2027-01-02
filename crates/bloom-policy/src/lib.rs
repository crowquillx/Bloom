//! Bloom's decisions: which track, version and episode plays, how video and audio leave the
//! machine, and what follows a playback.
//!
//! Nothing here does I/O or keeps time, threads or global state. Clocks, settings and what a
//! device, server or mpv reported are arguments. Settings and mpv facts come in as this crate's
//! own small types, so that it depends on neither `bloom-config` nor `bloom-mpv`.

pub mod audio;
pub mod completion;
pub mod diagnostics;
pub mod dolby_vision;
pub mod episodes;
pub mod frame_rate;
pub mod hdr;
pub mod language;
pub mod merge;
mod properties;
pub mod search_scope;
pub mod seek;
pub mod segments;
pub mod shuffle;
pub mod sleep_timer;
pub mod still_watching;
pub mod subtitle_style;
pub mod tracks;
pub mod versions;

pub use properties::Properties;
