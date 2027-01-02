//! Finds Jellyfin and Silo servers on the local network. See `docs/server-discovery.md`.
//!
//! Browsers listen for adverts, which are only claims. [`ServerDiscovery`] lists a server once its
//! own public identity, read at the advertised address, names the advertised server.

mod address;
mod advert;
mod browser;
pub mod dns;
pub mod jellyfin;
pub mod mdns;
mod resolver;
mod search;
mod service;
pub mod silo;
mod validator;

pub use address::{LocalNetwork, is_usable_address, is_usable_host};
pub use advert::{LanServerAdvert, ServerIdentity};
pub use browser::{Found, LanServerBrowser};
pub use resolver::{DnsSdResolver, ServiceInstance};
pub use search::{DiscoveredServer, SavedServer};
pub use service::{DiscoveryState, ServerDiscovery, Timing};
pub use validator::{CandidateValidator, PublicIdentityValidator};

/// The log target of everything here.
const LOG: &str = "bloom.discovery";
