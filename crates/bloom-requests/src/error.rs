use std::fmt;

use bloom_models::NetworkError;

use crate::AddressError;

/// Why a request came to nothing. `Display` is text for the viewer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestError {
    /// No backend: no Seerr, and the server takes no requests from this profile.
    Unavailable,
    /// The account or the backend changed on the way. A change may still have reached the server.
    Abandoned,
    /// Not a title that can be asked for: no TMDB id, or a request id the backend cannot have made.
    InvalidTarget,
    /// Silo needs the title from [`crate::MediaRequests::prepare`], and again after each request.
    NotPrepared,
    NoSeasonsChosen,
    /// Seerr has no studios or networks.
    GenresOnly,
    FollowUnsupported,
    WatchlistUnsupported,
    /// Seerr has no Radarr or Sonarr for this kind of request.
    NoServers,
    /// Every Discover row was empty or failed.
    NoDiscoverRows,
    InvalidAddress(AddressError),
    /// Empty, or with characters no header can carry.
    InvalidApiKey,
    /// Seerr does not accept the API key.
    ApiKeyRejected,
    /// Seerr's own words, as they name what is missing.
    PermissionDenied(String),
    QuotaExceeded(String),
    Blocklisted,
    AlreadyRequested,
    /// Every chosen season is there or requested already.
    NoSeasonsAvailable,
    /// The server cannot do this; nothing was sent.
    Unsupported(String),
    Failed(Box<NetworkError>),
    /// The answer was not what the operation returns. For the log.
    InvalidResponse(String),
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "Media requests are not available",
            Self::Abandoned => "The active account changed",
            Self::InvalidTarget => "This title can't be requested",
            Self::NotPrepared => "Open the title again to request it",
            Self::NoSeasonsChosen => "Select at least one season",
            Self::GenresOnly => "Seerr browses genres only",
            Self::FollowUnsupported => "This server can't notify you about requests",
            Self::WatchlistUnsupported => "This server can't keep this title on a watchlist",
            Self::NoServers => "No Seerr service instances are available",
            Self::NoDiscoverRows => "Seerr returned no discovery rows",
            Self::InvalidAddress(reason) => return write!(f, "{reason}"),
            Self::InvalidApiKey => "The Seerr API key is not valid",
            Self::ApiKeyRejected => "Seerr did not accept the API key",
            Self::PermissionDenied(reason) | Self::QuotaExceeded(reason) => reason,
            Self::Blocklisted => "This title is blocklisted",
            Self::AlreadyRequested => "This title has already been requested.",
            Self::NoSeasonsAvailable => "There are no more seasons to request",
            Self::Unsupported(_) => "This server can't do that",
            Self::Failed(error) => &error.user_message,
            Self::InvalidResponse(_) => "The server sent an answer Bloom can't read",
        })
    }
}

impl std::error::Error for RequestError {}

impl From<Box<NetworkError>> for RequestError { fn from(error: Box<NetworkError>) -> Self { Self::Failed(error) } }
