//! Between the transport's types and the ones providers speak.

use bloom_models::{HttpMethod, NetworkError, NetworkErrorKind, ProviderHttpRequest};

use crate::{Headers, HttpError, Method, Request};

impl From<HttpMethod> for Method {
    fn from(method: HttpMethod) -> Self {
        match method {
            HttpMethod::Get => Self::Get, HttpMethod::Post => Self::Post, HttpMethod::Put => Self::Put, HttpMethod::Delete => Self::Delete,
        }
    }
}

impl From<&bloom_models::Headers> for Headers {
    fn from(headers: &bloom_models::Headers) -> Self { headers.iter().collect() }
}

/// A `GET`. Set `method` and `body` for anything else.
impl From<ProviderHttpRequest> for Request {
    fn from(request: ProviderHttpRequest) -> Self {
        Self { headers: (&request.headers).into(), ..Self::get(request.url) }
    }
}

impl From<HttpError> for NetworkError {
    fn from(error: HttpError) -> Self {
        Self {
            kind: error.network.map_or(NetworkErrorKind::Http, |failure| failure.kind()),
            // A body that stalled after a 200 is a network failure, not an HTTP one.
            http_status: error.status.filter(|status| *status >= 400),
            user_message: error.user_message,
            technical_details: error.technical_details,
            provider_error_code: error.provider_code,
            endpoint: error.endpoint,
            response_body: error.body,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NetworkFailure;

    #[test]
    fn a_provider_request_keeps_its_url_and_headers() {
        let mut from = ProviderHttpRequest::new("https://server.example/Items?a=1".parse().unwrap());
        from.headers.insert("Authorization", "MediaBrowser Token=\"t\"");
        let request = Request::from(from);
        assert_eq!((request.method, request.url.as_str()), (Method::Get, "https://server.example/Items?a=1"));
        assert_eq!(request.headers.get("authorization"), Some("MediaBrowser Token=\"t\""));
    }

    #[test]
    fn errors_stay_as_retryable_as_they_were() {
        let of = |network, status| HttpError { network, status, ..HttpError::default() };
        for error in [
            of(None, Some(503)), of(None, Some(404)), of(Some(NetworkFailure::Timeout), Some(200)),
            of(Some(NetworkFailure::Canceled), None), of(Some(NetworkFailure::Tls), None), of(Some(NetworkFailure::Unreachable), None),
        ] {
            let retryable = error.is_retryable();
            assert_eq!(NetworkError::from(error.clone()).is_retryable(), retryable, "{error:?}");
        }
        let http = NetworkError::from(of(None, Some(404)));
        assert_eq!((http.kind, http.http_status), (NetworkErrorKind::Http, Some(404)));
    }
}
