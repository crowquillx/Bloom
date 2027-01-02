//! Jellyfin's wire contract behind `bloom_models::provider`: endpoints, headers, bodies and the
//! mapping of answers to canonical models. Does no I/O.
//!
//! [`JellyfinAdapter`] is the entry point. [`JellyfinArtwork`] needs the caller's connections, and
//! [`requests`] holds the few reads and writes that the provider traits have no operation for.
//!
//! Only operations and parameters that the pinned OpenAPI document lists as current are used; see
//! `docs/provider-compatibility.md`.

mod adapter;
mod artwork;
mod auth;
mod catalog;
mod mapper;
mod playback;
mod query;
mod request;
pub mod requests;
mod wire;

pub use adapter::JellyfinAdapter;
pub use artwork::JellyfinArtwork;
pub use auth::JellyfinAuthenticator;
pub use catalog::{JellyfinCatalog, UPCOMING_AIRINGS_LIMIT};
pub use playback::JellyfinPlayback;
pub use request::JellyfinRequestFactory;
