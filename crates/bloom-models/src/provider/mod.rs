//! What a media server provider implements. Adapters are pure: they build requests and read
//! answers, and `bloom-services` does the I/O. Only here does wire JSON cross a crate boundary.

mod adapter;
mod artwork;
mod authenticator;
mod catalog;
mod connection;
mod lan;
mod playback;
mod request;

pub use adapter::*;
pub use artwork::*;
pub use authenticator::*;
pub use catalog::*;
pub use connection::*;
pub use lan::*;
pub use playback::*;
pub use request::*;
