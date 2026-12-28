use std::fmt;

use bloom_http::HttpError;
use bloom_models::NetworkError;

/// Why a service call has no answer. Network, HTTP and provider failures stay apart inside
/// [`NetworkError`]; the other variants never reached a server or did not survive its answer.
#[derive(Clone, Debug, PartialEq)]
pub enum ServiceError {
    /// No account is signed in, or this connection has no saved sign-in.
    NotSignedIn,
    /// No saved connection has this ID.
    UnknownConnection,
    /// The provider has no such operation; nothing was sent. Holds its reason, if it gave one.
    Unsupported(String),
    /// The account, profile or server changed, or the caller canceled, before the answer.
    SessionChanged,
    /// The server answered something this operation cannot read.
    InvalidResponse(String),
    Request(Box<NetworkError>),
    /// Refused without a failed request, with text for the user.
    Refused(String),
}

pub type Result<T, E = ServiceError> = std::result::Result<T, E>;

impl ServiceError {
    pub(crate) fn unsupported() -> Self {
        Self::Unsupported(String::new())
    }

    pub(crate) fn refused(message: impl Into<String>) -> Self {
        Self::Refused(message.into())
    }

    /// The status, when the server answered with an error.
    pub fn http_status(&self) -> Option<u16> {
        self.network()?.http_status
    }

    pub fn network(&self) -> Option<&NetworkError> {
        match self {
            Self::Request(error) => Some(error),
            _ => None,
        }
    }

    /// Text for the user.
    pub fn user_message(&self) -> &str {
        match self {
            Self::NotSignedIn => "Not authenticated",
            Self::UnknownConnection => "This server connection no longer exists.",
            Self::Unsupported(reason) if !reason.is_empty() => reason,
            Self::Unsupported(_) => "The active provider does not support this operation.",
            Self::SessionChanged => "The connection changed before the server answered.",
            Self::InvalidResponse(reason) if !reason.is_empty() => reason,
            Self::InvalidResponse(_) => "Invalid provider response.",
            Self::Request(error) => &error.user_message,
            Self::Refused(message) => message,
        }
    }

    /// The same failure with other text for the user.
    pub(crate) fn with_message(self, message: impl FnOnce(&str) -> String) -> Self {
        match self {
            Self::SessionChanged => Self::SessionChanged,
            Self::Request(mut error) => {
                error.user_message = message(&error.user_message);
                Self::Request(error)
            }
            other => Self::Refused(message(other.user_message())),
        }
    }

    /// The answer says that this server has no such route or feature.
    pub(crate) fn means_missing(&self) -> bool {
        matches!(self.http_status(), Some(404 | 405 | 501))
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.user_message())
    }
}

impl std::error::Error for ServiceError {}

impl From<NetworkError> for ServiceError {
    fn from(error: NetworkError) -> Self {
        Self::Request(Box::new(error))
    }
}

impl From<HttpError> for ServiceError {
    fn from(error: HttpError) -> Self {
        if error.is_canceled() { Self::SessionChanged } else { NetworkError::from(error).into() }
    }
}
