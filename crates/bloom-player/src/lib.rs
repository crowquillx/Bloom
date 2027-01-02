//! The playback session.
//!
//! [`Player`] is the handle the UI holds. Its own thread runs a state machine over an mpv backend
//! from `bloom-mpv`, a server behind [`PlaybackApi`], and the display and sound of the machine.

pub mod api;
mod controller;
mod player;
pub mod pointer;
pub mod screensaver;
pub mod shuffle;
pub mod state;
pub mod theme_song;
pub mod ui_sound;
pub mod up_next;

pub use api::{ApiResult, DescriptorRequest, PlaybackApi, Reachability, ThemeSongApi, ThemeSongs};
pub use player::{Lane, PlaybackRequest, Player, PlayerOptions, PreviewFrame, Spawn, SubtitleReload, TrackOverrides, worker_threads};
pub use state::{AfterMovie, PlaybackState, PlayerEvent, PlayerState};
