//! The Jellyfin cases of the C++ provider tests, and answers recorded from the C++ provider.

mod catalog;
mod contract;
mod golden;
mod mapper;
mod playback;
mod sign_in;

use bloom_models::provider::{
    CatalogProvider, ProviderCatalogContext, ProviderCatalogOperation, ProviderCatalogRequest,
    ProviderCatalogResponse, ProviderCatalogRetrySafety,
};
use url::Url;

const CONNECTION: &str = "connection-1";

/// An endpoint as the server reads it.
struct Endpoint(Url);

impl Endpoint {
    fn new(endpoint: &str) -> Self {
        assert!(endpoint.starts_with('/'), "{endpoint}");
        Self(Url::parse("http://server").unwrap().join(endpoint).unwrap())
    }

    fn path(&self) -> &str {
        self.0.path()
    }

    fn get(&self, name: &str) -> Option<String> {
        self.0
            .query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    }

    #[track_caller]
    fn has(&self, name: &str, value: &str) -> &Self {
        assert_eq!(self.get(name).as_deref(), Some(value), "{name}");
        self
    }

    #[track_caller]
    fn lacks(&self, names: &[&str]) -> &Self {
        for name in names {
            assert_eq!(self.get(name), None, "{name}");
        }
        self
    }

    fn count(&self) -> usize {
        self.0.query_pairs().count()
    }
}

fn for_user() -> ProviderCatalogContext {
    ProviderCatalogContext {
        user_id: "user-1".into(),
        ..Default::default()
    }
}

#[track_caller]
fn request(operation: &ProviderCatalogOperation) -> ProviderCatalogRequest {
    let request = bloom_jellyfin::JellyfinCatalog.create_request(operation.clone(), &for_user());
    request.unwrap_or_else(|error| panic!("{operation:?}: {error}"))
}

/// A read, which is safe to retry.
#[track_caller]
fn read(operation: &ProviderCatalogOperation) -> Endpoint {
    let request = request(operation);
    assert_eq!(request.method, bloom_models::http::HttpMethod::Get);
    assert_eq!(request.retry_safety, ProviderCatalogRetrySafety::Idempotent);
    assert!(request.body.is_empty());
    Endpoint::new(&request.relative_endpoint)
}

#[track_caller]
fn unsupported(operation: &ProviderCatalogOperation) {
    unsupported_for(operation, &for_user());
}

#[track_caller]
fn unsupported_for(operation: &ProviderCatalogOperation, context: &ProviderCatalogContext) {
    let error = bloom_jellyfin::JellyfinCatalog
        .create_request(operation.clone(), context)
        .unwrap_err();
    assert!(!error.0.is_empty());
}

fn try_parse(
    operation: &ProviderCatalogOperation,
    body: &str,
) -> Result<ProviderCatalogResponse, bloom_models::provider::CatalogParseError> {
    bloom_jellyfin::JellyfinCatalog.parse_response(
        operation.clone(),
        body.as_bytes(),
        &Default::default(),
    )
}

#[track_caller]
fn parse(operation: &ProviderCatalogOperation, body: serde_json::Value) -> ProviderCatalogResponse {
    try_parse(operation, &body.to_string()).unwrap()
}
