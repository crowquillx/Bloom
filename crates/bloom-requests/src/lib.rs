//! Media requests and Discover.
//!
//! [`MediaRequests`] answers from one of two backends: a Seerr the user configured, which wins, or
//! the active Silo server when it lets the profile request. Every method that asks a server blocks,
//! so call it from an executor. Work that a switch of account or backend overtook ends as
//! [`RequestError::Abandoned`]. Nothing that changes server state is ever sent twice.

mod connection;
mod error;
mod options;
mod seerr;
mod service;

pub use connection::{ActiveConnection, ProviderAnswer, Viewer};
pub use error::RequestError;
pub use options::{BrowseEntry, BrowseGroup, Created, NewRequest, Preparation, Seasons, SeerrChoice, SiloOptions, not_requestable_text, status_label};
pub use seerr::{
    AddressError, Permissions, QualityProfile, Quota, Quotas, RootFolder, Seerr, SeerrAccount, SeerrOptions, SeerrServer, ServerOptions, Tag,
    validate_address, validate_api_key,
};
pub use service::{Availability, MediaRequests};
