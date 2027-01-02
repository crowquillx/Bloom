//! Finds, verifies and installs new versions of Bloom. See `docs/updates.md`.
//!
//! [`Updates`] is the state the UI shows. It reads a [`ManifestSource`] and hands installers to an
//! [`Installer`]; both block, on its executor.

mod build;
mod download;
mod installer;
mod manifest;
mod policy;
#[cfg(test)]
mod server;
mod service;
mod source;
mod version;
#[cfg(windows)]
mod windows;

use std::borrow::Cow;
use std::fmt;

pub use bloom_config::config::UpdateChannel;
pub use build::Build;
pub use installer::{InstallEligibility, Installer, NsisInstaller, scoop_app_name};
pub use manifest::{Asset, Manifest, TRUSTED_KEYS, TrustedKey, verify};
pub use policy::{is_allowed_asset_url, is_allowed_manifest_url};
pub use service::{Known, Phase, UpdateHost, UpdateState, Updates};
pub use source::{GitHubManifests, ManifestSource};

/// The log target of everything here.
const LOG: &str = "bloom.updates";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateError {
    Canceled,
    NothingToInstall,
    /// Text for the user.
    Failed(Cow<'static, str>),
}

impl From<&'static str> for UpdateError { fn from(text: &'static str) -> Self { Self::Failed(text.into()) } }
impl From<String> for UpdateError { fn from(text: String) -> Self { Self::Failed(text.into()) } }

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self { Self::Canceled => "Update canceled.", Self::NothingToInstall => "No update is currently available.", Self::Failed(text) => text })
    }
}

impl std::error::Error for UpdateError {}
