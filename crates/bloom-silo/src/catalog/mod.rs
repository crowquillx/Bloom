//! Catalog reads and writes: which request an operation becomes and what its answer holds.

mod request;
mod response;
mod rules;

use std::fmt;
use std::sync::Arc;

use bloom_models::http::Headers;
use bloom_models::library::{LibraryFilter, LibrarySort};
use bloom_models::provider::{
    CatalogParseError, CatalogProvider, ProviderCatalogContext, ProviderCatalogOperation,
    ProviderCatalogRequest, ProviderCatalogResponse, ProviderLibraryQueryCapabilities,
    UnsupportedOperation,
};
use jiff::Timestamp;

pub(crate) use request::{Params, get, idempotent, mutation, post, with_artwork_widths};
pub(crate) use response::{answers, filter_options, invalid, named_items};
pub use rules::added_since_range;

/// Tells the time signed grants are checked against.
pub type Clock = Arc<dyn Fn() -> Timestamp + Send + Sync>;

pub(crate) fn system_clock() -> Clock {
    Arc::new(Timestamp::now)
}

#[derive(Clone)]
pub struct SiloCatalogProvider {
    clock: Clock,
}

impl SiloCatalogProvider {
    pub fn new() -> Self {
        Self::with_clock(system_clock())
    }

    pub fn with_clock(clock: Clock) -> Self {
        Self { clock }
    }
}

impl Default for SiloCatalogProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for SiloCatalogProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SiloCatalogProvider")
    }
}

impl CatalogProvider for SiloCatalogProvider {
    /// Silo's rules have no tag field and no series lifecycle field (its status rule is the
    /// metadata match state), and no random order. Its `date_viewed` sort joins the watch history
    /// on the row's own ID, while history names episodes, so a show never has a last watch.
    fn library_query_capabilities(&self) -> ProviderLibraryQueryCapabilities {
        let mut capabilities = ProviderLibraryQueryCapabilities::default();
        capabilities
            .sorts
            .retain(|sort| *sort != LibrarySort::Random);
        capabilities
            .filters
            .retain(|filter| !matches!(filter, LibraryFilter::Tags | LibraryFilter::SeriesStatus));
        capabilities.series_excluded_sorts = vec![LibrarySort::DatePlayed];
        capabilities
    }

    fn create_request(
        &self,
        operation: ProviderCatalogOperation,
        _context: &ProviderCatalogContext,
    ) -> Result<ProviderCatalogRequest, UnsupportedOperation> {
        request::create(&operation)
    }

    fn parse_response(
        &self,
        operation: ProviderCatalogOperation,
        body: &[u8],
        headers: &Headers,
    ) -> Result<ProviderCatalogResponse, CatalogParseError> {
        response::parse(&operation, body, headers, (self.clock)())
    }
}
