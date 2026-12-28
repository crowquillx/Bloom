use url::Url;

use crate::http::ProviderHttpRequest;
use crate::secret::Secret;

/// The connection and session state a request needs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderRequestContext {
    pub base_url: String,
    pub access_token: Secret,
    pub profile_id: String,
    pub profile_token: Secret,
    pub client_name: String,
    pub client_version: String,
    pub device_id: String,
    pub device_name: String,
    pub device_platform: String,
}

/// Builds provider requests: URL assembly, authorization headers and redaction.
pub trait ProviderRequestFactory: Send + Sync {
    /// `None` when the base URL and endpoint make no URL the provider may be sent credentials at.
    fn create_request(
        &self,
        context: &ProviderRequestContext,
        endpoint: &str,
    ) -> Option<ProviderHttpRequest>;

    /// The URL with token-bearing query values replaced, for logs.
    fn redacted_url(&self, url: &Url) -> String;
}
