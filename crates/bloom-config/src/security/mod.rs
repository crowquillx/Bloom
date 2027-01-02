//! Tokens in the platform's secure storage. Nothing here writes a secret anywhere else, and no
//! error or log line carries one.

mod credentials;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

pub use credentials::{AccessToken, CredentialKind, CredentialStore, LegacyLogin};

use bloom_models::Secret;
use std::sync::Arc;

/// Named secrets, kept by the platform. Calls may block on a prompt to unlock the keyring, so
/// they belong off the UI thread. Errors are ready to show and never quote a secret.
pub trait SecretStore: Send + Sync {
    fn set(&self, service: &str, account: &str, secret: &Secret) -> Result<(), String>;
    /// `None` when nothing is stored under that name.
    fn get(&self, service: &str, account: &str) -> Result<Option<Secret>, String>;
    /// Removing what is not there succeeds.
    fn delete(&self, service: &str, account: &str) -> Result<(), String>;
    fn accounts(&self, service: &str) -> Result<Vec<String>, String>;
}

/// The Secret Service on Linux, Credential Manager on Windows, nothing elsewhere.
pub fn system_store() -> Option<Arc<dyn SecretStore>> {
    #[cfg(target_os = "linux")]
    { Some(Arc::new(linux::SecretService::default())) }
    #[cfg(windows)]
    { Some(Arc::new(windows::CredentialManager)) }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        log::warn!(target: crate::logging::category::AUTH, "No secure storage on this platform");
        None
    }
}

#[cfg(test)]
mod tests;
