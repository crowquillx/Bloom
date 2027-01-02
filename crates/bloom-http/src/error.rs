use std::{fmt, io};

use bloom_models::NetworkErrorKind;
use bloom_models::error::{is_retryable_http_status, user_message};
use serde_json::Value;
use url::Url;

use crate::Headers;

/// Why an exchange broke down below HTTP.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NetworkFailure {
    ConnectionRefused,
    /// The server closed the connection before the response was complete.
    ConnectionClosed,
    HostNotFound,
    /// No route to the server, or another failure of the local network.
    Unreachable,
    Timeout,
    /// The sign-in could not be renewed for now.
    Temporary,
    Proxy,
    Tls,
    /// The answer was not valid HTTP.
    Protocol,
    /// An HTTPS server redirected to plain HTTP.
    InsecureRedirect,
    /// A redirect would have sent the request's body to another server.
    ForeignRedirect,
    TooManyRedirects,
    ResponseTooLarge,
    InvalidRequest,
    Canceled,
}

impl NetworkFailure {
    /// Whether trying again could help.
    pub fn is_transient(self) -> bool {
        matches!(self, Self::ConnectionRefused | Self::ConnectionClosed | Self::HostNotFound
            | Self::Unreachable | Self::Timeout | Self::Temporary | Self::Proxy)
    }

    pub fn kind(self) -> NetworkErrorKind {
        match self {
            Self::ConnectionRefused => NetworkErrorKind::ConnectionRefused,
            Self::ConnectionClosed => NetworkErrorKind::RemoteHostClosed,
            Self::HostNotFound => NetworkErrorKind::HostNotFound,
            Self::Unreachable | Self::Temporary => NetworkErrorKind::TemporaryNetworkFailure,
            Self::Timeout => NetworkErrorKind::Timeout,
            Self::Proxy => NetworkErrorKind::Proxy,
            Self::Tls | Self::InsecureRedirect => NetworkErrorKind::Tls,
            Self::Protocol | Self::ForeignRedirect | Self::TooManyRedirects | Self::ResponseTooLarge => NetworkErrorKind::ProtocolFailure,
            // Permanent, as the caller has to change the request.
            Self::InvalidRequest => NetworkErrorKind::Unsupported,
            Self::Canceled => NetworkErrorKind::Canceled,
        }
    }

    /// Recovers the failure a [`crate::StreamResponse`] body reported through `Read`.
    pub fn from_io(error: &io::Error) -> Self {
        if let Some(failure) = error.get_ref().and_then(|inner| inner.downcast_ref::<Self>()) { return *failure; }
        match error.kind() {
            io::ErrorKind::ConnectionRefused => Self::ConnectionRefused,
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Self::Timeout,
            io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe
            | io::ErrorKind::NotConnected | io::ErrorKind::UnexpectedEof => Self::ConnectionClosed,
            io::ErrorKind::InvalidData => Self::Protocol,
            _ => Self::Unreachable,
        }
    }
}

impl fmt::Display for NetworkFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ConnectionRefused => "Connection refused",
            Self::ConnectionClosed => "Connection closed by the server",
            Self::HostNotFound => "Host not found",
            Self::Unreachable => "Network unreachable",
            Self::Timeout => "Request timed out",
            Self::Temporary => "Temporary network failure",
            Self::Proxy => "Proxy connection failed",
            Self::Tls => "Secure connection failed",
            Self::Protocol => "Invalid HTTP response",
            Self::InsecureRedirect => "Redirect from HTTPS to HTTP refused",
            Self::ForeignRedirect => "Redirect to another server refused",
            Self::TooManyRedirects => "Too many redirects",
            Self::ResponseTooLarge => "Response too large",
            Self::InvalidRequest => "Invalid request",
            Self::Canceled => "Request canceled",
        })
    }
}

impl std::error::Error for NetworkFailure {}

/// A failed request. `network`, `status` and `provider_code` stay separate: an HTTP error has no
/// `network` failure, and a stalled response can have both that and a status.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HttpError {
    pub network: Option<NetworkFailure>,
    /// The HTTP status, when one was received.
    pub status: Option<u16>,
    /// The provider's own error code, or empty.
    pub provider_code: String,
    /// Text for the user, the provider's own where it sent some.
    pub user_message: String,
    pub technical_details: String,
    /// The path and query that failed, with secrets redacted.
    pub endpoint: String,
    /// At most 64 KiB of the error response, for providers to parse.
    pub body: Vec<u8>,
}

impl HttpError {
    pub fn is_canceled(&self) -> bool { self.network == Some(NetworkFailure::Canceled) }

    /// Whether another attempt could succeed, if the operation may be repeated at all.
    pub fn is_retryable(&self) -> bool {
        self.status.is_some_and(is_retryable_http_status) || self.network.is_some_and(NetworkFailure::is_transient)
    }

    pub(crate) fn from_network(failure: NetworkFailure, status: Option<u16>, endpoint: String) -> Self {
        Self {
            network: Some(failure), status, user_message: user_message(failure.kind(), None).to_owned(),
            technical_details: failure.to_string(), endpoint, ..Self::default()
        }
    }

    pub(crate) fn from_response(status: u16, headers: &Headers, body: Vec<u8>, endpoint: String) -> Self {
        let mut error = Self { status: Some(status), endpoint, ..Self::default() };
        if let Ok(Value::Object(wire)) = serde_json::from_slice(&body) {
            let text = |key: &str| wire.get(key).and_then(Value::as_str).unwrap_or_default();
            error.user_message = text("Message").to_owned();
            error.provider_code = text("ErrorCode").to_owned();
            let problem = headers.get("Content-Type").is_some_and(|kind| kind.starts_with("application/problem+json"));
            if let Some(kind) = problem.then(|| Url::parse(text("type")).ok()).flatten() {
                error.provider_code = kind.path().rsplit('/').next().unwrap_or_default().to_owned();
                error.user_message = wire.get("detail").and_then(Value::as_str).unwrap_or(text("title")).to_owned();
            }
            error.technical_details = error.provider_code.clone();
        }
        if error.user_message.is_empty() { error.user_message = user_message(NetworkErrorKind::Http, Some(status)).to_owned(); }
        error.body = body;
        error
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.user_message)?;
        if let Some(status) = self.status { write!(f, " (HTTP {status})")?; }
        if let Some(failure) = self.network { write!(f, " ({failure})")?; }
        Ok(())
    }
}

impl fmt::Debug for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpError")
            .field("network", &self.network)
            .field("status", &self.status)
            .field("provider_code", &self.provider_code)
            .field("user_message", &self.user_message)
            .field("technical_details", &self.technical_details)
            .field("endpoint", &self.endpoint)
            .field("body", &format_args!("{} bytes", self.body.len()))
            .finish()
    }
}

impl std::error::Error for HttpError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problem_json_names_the_provider_error() {
        let headers = Headers::from_iter([("Content-Type", "application/problem+json; charset=utf-8")]);
        let body = br#"{"type":"https://silo.example/problems/profile_locked","title":"Locked","detail":"Enter the PIN"}"#;
        let error = HttpError::from_response(403, &headers, body.to_vec(), "/x".into());
        assert_eq!((error.provider_code.as_str(), error.user_message.as_str()), ("profile_locked", "Enter the PIN"));
        assert_eq!(error.technical_details, "profile_locked");
        // The same body under plain JSON is not a problem document.
        let plain = HttpError::from_response(403, &Headers::new(), body.to_vec(), "/x".into());
        assert_eq!((plain.provider_code.as_str(), plain.user_message.as_str()), ("", "Network error occurred. Please try again."));
    }

    #[test]
    fn statuses_and_failures_have_their_own_messages() {
        let text = |status| HttpError::from_response(status, &Headers::new(), Vec::new(), String::new()).user_message;
        assert_eq!(text(504), "Request timed out. Please try again.");
        assert_eq!(text(429), "The server is busy. Please try again shortly.");
        assert_eq!(text(502), "The server is temporarily unavailable. Please try again.");
        assert_eq!(text(404), "Requested content not found.");
        assert!(!NetworkFailure::Canceled.is_transient());
        assert!(!NetworkFailure::Tls.is_transient());
    }
}
