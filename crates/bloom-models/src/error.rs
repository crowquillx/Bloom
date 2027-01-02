//! Request failures and when to try again.

use std::fmt;
use std::time::Duration;

use jiff::Timestamp;
use serde_json::Value;
use url::Url;

/// How a request failed below HTTP, or [`NetworkErrorKind::Http`] when the server answered with an
/// error status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NetworkErrorKind {
    Http,
    ConnectionRefused,
    RemoteHostClosed,
    HostNotFound,
    Timeout,
    Canceled,
    Tls,
    TemporaryNetworkFailure,
    /// The proxy refused, closed, was not found or timed out.
    Proxy,
    ProxyAuthenticationRequired,
    ProtocolUnknown,
    /// The answer broke HTTP, or was larger than the caller allows.
    ProtocolFailure,
    /// The answer arrived but could not be read as what the operation returns.
    InvalidResponse,
    /// The provider cannot serve this operation; nothing was sent.
    Unsupported,
    #[default]
    Unknown,
}

impl NetworkErrorKind {
    /// Whether the failure is likely temporary.
    pub fn is_transient(self) -> bool {
        matches!(
            self,
            Self::ConnectionRefused
                | Self::RemoteHostClosed
                | Self::HostNotFound
                | Self::Timeout
                | Self::TemporaryNetworkFailure
                | Self::Proxy
                | Self::ProtocolUnknown
                | Self::Unknown
        )
    }
}

/// Whether an HTTP status is worth another attempt.
pub fn is_retryable_http_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

/// A failed request. Network, HTTP and provider facts stay in separate fields.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct NetworkError {
    pub kind: NetworkErrorKind,
    /// The status, when the server answered.
    pub http_status: Option<u16>,
    /// Text for the user.
    pub user_message: String,
    pub technical_details: String,
    /// The provider's own error code.
    pub provider_error_code: String,
    /// The operation's endpoint, without credentials.
    pub endpoint: String,
    /// The start of the raw answer, so a provider can read its own error envelope. Not in `Debug`:
    /// it may hold anything.
    pub response_body: Vec<u8>,
}

/// Most of an error answer that [`NetworkError::response_body`] keeps.
pub const MAX_ERROR_RESPONSE_BYTES: usize = 64 * 1024;

impl NetworkError {
    /// A failure without an HTTP answer.
    pub fn transport(kind: NetworkErrorKind, endpoint: impl Into<String>) -> Self {
        Self {
            kind,
            user_message: user_message(kind, None).into(),
            endpoint: endpoint.into(),
            ..Self::default()
        }
    }

    /// An HTTP error answer. Reads Jellyfin's `Message`/`ErrorCode` and `application/problem+json`.
    pub fn http(
        status: u16,
        endpoint: impl Into<String>,
        content_type: Option<&str>,
        body: &[u8],
    ) -> Self {
        let body = &body[..body.len().min(MAX_ERROR_RESPONSE_BYTES)];
        let mut error = Self {
            response_body: body.to_vec(),
            http_status: Some(status),
            ..Self::transport(NetworkErrorKind::Http, endpoint)
        };
        error.user_message.clear();
        if let Ok(Value::Object(envelope)) = serde_json::from_slice(body) {
            let text = |key: &str| envelope.get(key).and_then(Value::as_str);
            error.user_message = text("Message").unwrap_or_default().to_owned();
            error.provider_error_code = text("ErrorCode").unwrap_or_default().to_owned();
            let is_problem =
                content_type.is_some_and(|kind| kind.starts_with("application/problem+json"));
            if let Some(problem) = text("type")
                .filter(|_| is_problem)
                .and_then(|kind| Url::parse(kind).ok())
            {
                error.provider_error_code = problem
                    .path()
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                error.user_message = text("detail")
                    .or_else(|| text("title"))
                    .unwrap_or_default()
                    .to_owned();
            }
            error
                .technical_details
                .clone_from(&error.provider_error_code);
        }
        if error.user_message.is_empty() {
            error.user_message = user_message(error.kind, Some(status)).into();
        }
        error
    }

    /// An answer the operation cannot use.
    pub fn invalid_response(endpoint: impl Into<String>, details: impl Into<String>) -> Self {
        Self {
            technical_details: details.into(),
            ..Self::transport(NetworkErrorKind::InvalidResponse, endpoint)
        }
    }

    pub fn is_retryable(&self) -> bool {
        self.http_status
            .map_or_else(|| self.kind.is_transient(), is_retryable_http_status)
    }
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.user_message)
    }
}

impl std::error::Error for NetworkError {}

impl fmt::Debug for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetworkError")
            .field("kind", &self.kind)
            .field("http_status", &self.http_status)
            .field("user_message", &self.user_message)
            .field("technical_details", &self.technical_details)
            .field("provider_error_code", &self.provider_error_code)
            .field("endpoint", &self.endpoint)
            .field("response_body_len", &self.response_body.len())
            .finish()
    }
}

/// What to tell the user when the server said nothing readable.
pub fn user_message(kind: NetworkErrorKind, http_status: Option<u16>) -> &'static str {
    match (http_status, kind) {
        (Some(408 | 504), _) => "Request timed out. Please try again.",
        (Some(429), _) => "The server is busy. Please try again shortly.",
        (Some(500..), _) => "The server is temporarily unavailable. Please try again.",
        (Some(401), _) => "Authentication failed. Please check your credentials.",
        (Some(404), _) => "Requested content not found.",
        (_, NetworkErrorKind::Timeout) => "Request timed out. Please try again.",
        (_, NetworkErrorKind::HostNotFound) => "Server not found. Check your network connection.",
        _ => "Network error occurred. Please try again.",
    }
}

/// Whether an operation may be sent again after a failure whose outcome is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RetrySafety {
    #[default]
    Never,
    /// Repeating it has the same visible effect.
    Idempotent,
    /// Every attempt carries the same provider-supported idempotency key.
    ReplayableWithIdempotencyMechanism,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RetryPolicy {
    /// Total attempts, including the first.
    pub max_attempts: u32,
    pub base_delay: Duration,
    pub retry_on_retryable_failure: bool,
    pub max_delay: Duration,
    /// How far a delay may move either way, 0 to 1.
    pub jitter_ratio: f64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_secs(1),
            retry_on_retryable_failure: true,
            max_delay: Duration::from_secs(30),
            jitter_ratio: 0.2,
        }
    }
}

impl RetryPolicy {
    /// The wait before the next attempt: the base delay doubled per failed attempt (0 for the
    /// first), moved by jitter. `random` is a uniform sample from 0 to 1.
    pub fn backoff_delay(&self, attempt: u32, random: f64) -> Duration {
        let factor = 2u32.checked_pow(attempt).unwrap_or(u32::MAX);
        let delay = self.base_delay.saturating_mul(factor).min(self.max_delay);
        let jitter = (random.clamp(0.0, 1.0) * 2.0 - 1.0) * self.jitter_ratio.clamp(0.0, 1.0);
        delay.mul_f64(1.0 + jitter).min(self.max_delay)
    }
}

/// The wait a `Retry-After` header asks for, in seconds or as an HTTP date, at most `max`.
pub fn retry_after_delay(header: &str, now: Timestamp, max: Duration) -> Option<Duration> {
    let header = header.trim();
    let delay = if !header.is_empty() && header.bytes().all(|b| b.is_ascii_digit()) {
        header.parse().map_or(max, Duration::from_secs)
    } else {
        let at = jiff::fmt::rfc2822::parse(header).ok()?.timestamp();
        Duration::try_from(at.duration_since(now)).unwrap_or(Duration::ZERO)
    };
    Some(delay.min(max))
}
