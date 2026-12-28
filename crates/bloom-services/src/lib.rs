//! Everything Bloom asks its servers: signing in, the library, playback and devices.
//!
//! [`Auth`] owns the saved connections and hands out a [`ConnectionSession`] for the active one
//! or any other. The other services take such a session, so every operation works on any
//! connection. Methods that need a server block; run them on an `Executor`.

mod artwork;
pub mod auth;
mod device;
mod devices;
mod error;
mod lanes;
pub mod library;
mod memo;
mod parallel;
pub mod playback;
mod providers;
mod requests;
mod segments;
mod subtitle_appearance_sync;
mod sync;

pub use artwork::artwork_provider;
pub use auth::{ApiRequest, Auth, AuthEvent, AuthOptions, ConnectionSession};
pub use device::DeviceInfo;
pub use devices::{DeviceList, DeviceListKind, Devices, Revoked, RevokedOthers};
pub use error::{Result, ServiceError};
pub use library::{Library, LibraryEvent, LibraryService};
pub use playback::{Playback, PlaybackEvent, PlaybackService};
pub use providers::adapters;
pub use requests::{ConnectionRequests, Identity};
pub use subtitle_appearance_sync::{SubtitleAppearanceSync, WRITE_DEBOUNCE};
