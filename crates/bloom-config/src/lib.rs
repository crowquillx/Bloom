//! Everything Bloom keeps between runs, and the small policies around it.
//!
//! [`Config`] owns `app.json`: typed getters and setters over a JSON document, so keys this
//! version does not know survive a rewrite.

mod json;
#[macro_use]
mod text_enum;

pub mod audio_device;
pub mod cache_migration;
pub mod config;
pub mod detail_cache;
pub mod input;
pub mod language;
pub mod library_cache;
pub mod logging;
pub mod mpv_args;
pub mod paths;
pub mod power;
pub mod ratings;
pub mod security;
pub mod sidebar;
pub mod storage;
pub mod track_preferences;

pub use config::{Config, PersistenceEvent, Setting};
pub use paths::Paths;
