//! Silo's wire contract: request building and response mapping. Does no I/O.

mod adapter;
mod artwork;
mod authenticator;
mod catalog;
mod encoding;
mod json;
mod mapper;
mod media_requests;
mod playback;
mod request;
mod rows;
mod subtitle_appearance;

pub use adapter::SiloProviderAdapter;
pub use artwork::{SiloArtworkProvider, SiloArtworkSessions};
pub use authenticator::{SiloAuthenticationError, SiloAuthenticationFailure, SiloAuthenticator};
pub use catalog::{Clock, SiloCatalogProvider, added_since_range};
pub use playback::SiloPlaybackProvider;
pub use request::SiloRequestFactory;
pub use rows::{
    library_row_has_more, map_shuffle, offset_time_zone_id, rejects_time_zone, theme_song_url,
};
