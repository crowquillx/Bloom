//! Helpers the catalog, mapping and request tests share.

#![allow(dead_code, reason = "each test binary uses some of them")]

use bloom_models::http::Headers;
use bloom_models::media::MediaItem;
use bloom_models::provider::{
    CatalogMetadata, CatalogProvider, LibraryQuery, ProviderAdapter, ProviderCatalogContext,
    ProviderCatalogOperation, ProviderCatalogRequest, ProviderCatalogResponse,
};
use bloom_silo::{SiloCatalogProvider, SiloProviderAdapter};
use serde_json::Value;

pub type Op = ProviderCatalogOperation;
pub type Query = LibraryQuery;

pub fn items(query: &Query) -> Op {
    Op::Items(Box::new(query.clone()))
}

/// The request of a supported operation.
#[track_caller]
pub fn request(operation: &Op) -> ProviderCatalogRequest {
    SiloCatalogProvider::new()
        .create_request(operation.clone(), &ProviderCatalogContext::default())
        .unwrap_or_else(|reason| panic!("{operation:?}: {reason}"))
}

/// Asserts that an operation is refused, with a reason.
#[track_caller]
pub fn refused(operation: &Op) {
    let context = ProviderCatalogContext::default();
    match SiloCatalogProvider::new().create_request(operation.clone(), &context) {
        Ok(request) => panic!("{operation:?} is supported: {}", request.relative_endpoint),
        Err(reason) => assert!(!reason.0.trim().is_empty()),
    }
}

/// `endpoint` with the artwork widths Bloom asks for.
pub fn with_widths(endpoint: &str) -> String {
    let separator = if endpoint.contains('?') { '&' } else { '?' };
    format!(
        "{endpoint}{separator}poster_width=1000&backdrop_width=3840&logo_width=1280&still_width=1280"
    )
}

pub fn body(request: &ProviderCatalogRequest) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

/// The path of a request's endpoint, still encoded.
pub fn path(request: &ProviderCatalogRequest) -> &str {
    let endpoint = &request.relative_endpoint;
    endpoint.split_once('?').map_or(endpoint, |(path, _)| path)
}

/// The decoded value of a query parameter.
pub fn parameter(request: &ProviderCatalogRequest, name: &str) -> Option<String> {
    let url = url::Url::parse("https://silo.test")
        .unwrap()
        .join(&request.relative_endpoint)
        .unwrap();
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

pub fn parse(operation: &Op, wire: &str) -> Option<ProviderCatalogResponse> {
    SiloCatalogProvider::new()
        .parse_response(operation.clone(), wire.as_bytes(), &Headers::default())
        .ok()
}

/// The response of a body the operation accepts.
#[track_caller]
pub fn parsed(operation: &Op, wire: &str) -> ProviderCatalogResponse {
    parse(operation, wire).unwrap_or_else(|| panic!("{operation:?} refuses the body"))
}

#[track_caller]
pub fn metadata(operation: &Op, wire: &str) -> CatalogMetadata {
    parsed(operation, wire).metadata
}

/// The `content_id` of each raw item.
pub fn content_ids(items: &[Value]) -> Vec<&str> {
    items
        .iter()
        .map(|item| item["content_id"].as_str().unwrap())
        .collect()
}

#[track_caller]
pub fn item(wire: &Value) -> MediaItem {
    SiloProviderAdapter::new()
        .map_media_item(wire, "silo")
        .expect("the item maps")
}
