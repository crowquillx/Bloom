//! Running catalog operations.

use std::time::Duration;

use bloom_config::logging::category::LIBRARY;
use bloom_http::{RequestOptions, UnauthorizedPolicy, Validators};
use bloom_models::provider::{
    ProviderCatalogOperation as Operation, ProviderCatalogQuery, ProviderCatalogRequest, ProviderCatalogResponse,
    ProviderCatalogRetrySafety,
};
use bloom_models::{HttpMethod, RetryPolicy, RetrySafety};

use super::Library;
use crate::auth::ApiRequest;
use crate::error::{Result, ServiceError};
use crate::sync::lock;

/// The answer to a read that sent the validators of the last one.
#[derive(Clone, Debug, PartialEq)]
pub enum Fetched<T> {
    Changed(T),
    /// What the caller has is still right.
    NotModified,
}

impl<T> Fetched<T> {
    pub fn changed(self) -> Option<T> {
        match self {
            Self::Changed(value) => Some(value),
            Self::NotModified => None,
        }
    }

    pub(super) fn map<U>(self, map: impl FnOnce(T) -> U) -> Fetched<U> {
        match self {
            Self::Changed(value) => Fetched::Changed(map(value)),
            Self::NotModified => Fetched::NotModified,
        }
    }
}

/// How often and how long to try, where the defaults do not fit.
#[derive(Clone, Copy, Default)]
pub(super) struct Patience {
    /// Try once: a repeat would cost more than the answer is worth.
    pub once: bool,
    pub attempt: Option<Duration>,
}

impl Library {
    pub(super) fn read(&self, operation: Operation, query: &ProviderCatalogQuery) -> Result<ProviderCatalogResponse> {
        self.read_with(operation, query, Patience::default())
    }

    pub(super) fn read_with(
        &self,
        operation: Operation,
        query: &ProviderCatalogQuery,
        patience: Patience,
    ) -> Result<ProviderCatalogResponse> {
        match self.fetch(operation, query, patience)? {
            Fetched::Changed(response) => Ok(response),
            Fetched::NotModified => {
                Err(ServiceError::InvalidResponse("The server returned a validator without a cached response.".into()))
            }
        }
    }

    /// Runs an operation. With `use_cache_validation` it sends the validators of the last answer
    /// from the same endpoint.
    pub(super) fn fetch(
        &self,
        operation: Operation,
        query: &ProviderCatalogQuery,
        patience: Patience,
    ) -> Result<Fetched<ProviderCatalogResponse>> {
        let result = self.try_fetch(operation, query, patience);
        if let Err(error) = &result
            && !matches!(error, ServiceError::SessionChanged | ServiceError::Unsupported(_))
        {
            log::warn!(target: LIBRARY, "{operation:?} failed: {error}");
        }
        result
    }

    fn try_fetch(
        &self,
        operation: Operation,
        query: &ProviderCatalogQuery,
        patience: Patience,
    ) -> Result<Fetched<ProviderCatalogResponse>> {
        let described = self
            .catalog()
            .create_request(operation, query)
            .map_err(|unsupported| ServiceError::Unsupported(unsupported.0))?;
        let endpoint = described.relative_endpoint.clone();
        let mut options = RequestOptions { safety: retry_safety(&described), ..RequestOptions::default() }
            .unauthorized(UnauthorizedPolicy::ExpireSession);
        if patience.once {
            options = options.retry(RetryPolicy { max_attempts: 1, ..options.retry });
        }
        if let Some(limit) = patience.attempt {
            options = options.attempt_timeout(limit);
        }
        let mut request = api_request(described);
        if query.use_cache_validation
            && let Some(known) = lock(&self.cache.validators).get(&endpoint)
        {
            for (name, value) in [("If-None-Match", &known.etag), ("If-Modified-Since", &known.last_modified)] {
                if let Some(value) = value {
                    request = request.header(name, value);
                }
            }
        }
        let answer = self.session.send(&options, &request)?;
        if answer.is_not_modified() {
            return Ok(Fetched::NotModified);
        }
        let headers = answer.headers.iter().collect();
        let response = self
            .catalog()
            .parse_response(operation, &answer.body, &headers)
            .map_err(|error| ServiceError::InvalidResponse(error.0))?;
        self.remember_validators(endpoint, &response);
        Ok(Fetched::Changed(response))
    }

    fn remember_validators(&self, endpoint: String, response: &ProviderCatalogResponse) {
        let text = |value: &String| Some(value.clone()).filter(|value| !value.is_empty());
        let validators =
            Validators { etag: text(&response.snapshot.etag), last_modified: text(&response.snapshot.last_modified) };
        if validators != Validators::default() {
            lock(&self.cache.validators).insert(endpoint, validators);
        }
    }

    /// Makes the next read of this endpoint answer in full.
    pub(super) fn forget_validators(&self, operation: Operation, query: &ProviderCatalogQuery) {
        if let Ok(request) = self.catalog().create_request(operation, query) {
            lock(&self.cache.validators).remove(&request.relative_endpoint);
        }
    }
}

fn retry_safety(request: &ProviderCatalogRequest) -> RetrySafety {
    match request.retry_safety {
        ProviderCatalogRetrySafety::Idempotent => RetrySafety::Idempotent,
        ProviderCatalogRetrySafety::Never => RetrySafety::Never,
    }
}

impl From<ProviderCatalogRequest> for ApiRequest { fn from(request: ProviderCatalogRequest) -> Self { api_request(request) } }

pub(crate) fn api_request(request: ProviderCatalogRequest) -> ApiRequest {
    // A write without a body still says so: some servers refuse one without a length.
    let has_body = matches!(request.method, HttpMethod::Post | HttpMethod::Put);
    ApiRequest {
        method: request.method,
        endpoint: request.relative_endpoint,
        body: has_body.then_some(request.body),
        headers: request.extra_headers.iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect(),
    }
}
