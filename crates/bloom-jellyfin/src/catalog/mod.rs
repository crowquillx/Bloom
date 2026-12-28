//! Catalog reads and writes: one request builder and one parser per operation.

mod parse;
mod requests;

use bloom_models::http::Headers;
use bloom_models::provider::{
    CatalogParseError, CatalogProvider, ProviderCatalogOperation, ProviderCatalogQuery,
    ProviderCatalogRequest, ProviderCatalogResponse, UnsupportedOperation,
};

pub use requests::UPCOMING_AIRINGS_LIMIT;

/// The catalog. It serves every library sort and filter.
#[derive(Clone, Copy, Debug, Default)]
pub struct JellyfinCatalog;

impl CatalogProvider for JellyfinCatalog {
    fn create_request(
        &self,
        operation: ProviderCatalogOperation,
        query: &ProviderCatalogQuery,
    ) -> Result<ProviderCatalogRequest, UnsupportedOperation> {
        requests::create(operation, query)
    }

    fn parse_response(
        &self,
        operation: ProviderCatalogOperation,
        body: &[u8],
        headers: &Headers,
    ) -> Result<ProviderCatalogResponse, CatalogParseError> {
        parse::parse(operation, body, headers)
    }
}
