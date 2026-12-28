//! Artwork cache.
//!
//! [`ImageCache`] takes a request for a picture at a size and hands back RGBA pixels: from memory,
//! else from disk, else from the network. Requests for the same picture and size share one job,
//! visible requests go before prefetches, and everything a server sends is bounded before it is
//! decoded. Corners are rounded on the GPU, so no rounded copies exist here.

mod cache;
mod decode;
mod fetch;
mod memory;
mod playback;
mod store;

use std::fmt;
use std::time::Duration;

use bloom_http::{NetworkFailure, redact_url};
use bloom_models::ArtworkRef;

pub use cache::{CacheOptions, CacheStats, ImageCache, ImageResult, ImageTicket};
pub use decode::DecodedImage;
pub use fetch::{FetchLimits, HttpImageFetcher, ImageFetcher};
pub use playback::PlaybackTrimmer;
pub use store::{DiskStats, DiskStore, StoredImage};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Size { pub width: u32, pub height: u32 }

/// How a picture meets the requested size. Neither stretches it, and neither enlarges it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Fit {
    /// The whole picture, just large enough to cover the size.
    #[default]
    Cover,
    /// Only the centre part shaped like the size, so nothing hidden is uploaded.
    Crop,
}

/// Which waiting request goes first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    /// May be on screen soon. Leaves room for visible downloads.
    Prefetch,
    #[default]
    Visible,
}

/// What to show.
#[derive(Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// A server's artwork, whose address and credentials come from its provider.
    Artwork(ArtworkRef),
    /// A public image, such as a poster of a title no server has.
    Url(String),
}

impl ImageSource {
    /// The identity it is cached under. Holds no credentials for artwork.
    pub fn key(&self) -> String {
        match self { Self::Artwork(artwork) => artwork.cache_key(), Self::Url(url) => url.clone() }
    }
}

impl From<ArtworkRef> for ImageSource { fn from(artwork: ArtworkRef) -> Self { Self::Artwork(artwork) } }

impl fmt::Debug for ImageSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Artwork(artwork) => f.debug_tuple("Artwork").field(artwork).finish(),
            Self::Url(url) => f.debug_tuple("Url").field(&redact_url(url)).finish(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageRequest {
    pub source: ImageSource,
    /// Physical pixels. `None` asks for the picture as stored.
    pub size: Option<Size>,
    pub fit: Fit,
    pub priority: Priority,
}

impl ImageRequest {
    /// The whole picture at its own size, visible.
    pub fn new(source: impl Into<ImageSource>) -> Self {
        Self { source: source.into(), size: None, fit: Fit::Cover, priority: Priority::Visible }
    }

    pub fn url(url: impl Into<String>) -> Self { Self::new(ImageSource::Url(url.into())) }

    /// A side of zero leaves the picture at its own size.
    pub fn size(self, width: u32, height: u32) -> Self {
        Self { size: (width > 0 && height > 0).then_some(Size { width, height }), ..self }
    }

    pub fn crop(self) -> Self { Self { fit: Fit::Crop, ..self } }
    pub fn prefetch(self) -> Self { Self { priority: Priority::Prefetch, ..self } }
}

/// Why there is no picture. Nothing is remembered about a failure: the next request tries again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageError {
    /// The caller withdrew its request.
    Canceled,
    /// The cache was cleared or closed while the request waited.
    Cleared,
    /// No provider knows an address for this artwork.
    Unresolved,
    TimedOut,
    Http(u16),
    Network(NetworkFailure),
    ResponseTooLarge,
    EmptyResponse,
    /// Not an image, or a damaged one.
    Decode(String),
    DecodedTooLarge,
    /// The requested size alone is past the memory limit.
    RequestTooLarge,
    /// A bug in loading; the log has the details.
    Internal,
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Canceled => write!(f, "Image request canceled"),
            Self::Cleared => write!(f, "The image cache was cleared or is shutting down"),
            Self::Unresolved => write!(f, "The artwork is not available"),
            Self::TimedOut => write!(f, "The image request timed out"),
            Self::Http(status) => write!(f, "The server answered an image request with status {status}"),
            Self::Network(failure) => write!(f, "The image could not be downloaded ({failure:?})"),
            Self::ResponseTooLarge => write!(f, "The image exceeds the download size limit"),
            Self::EmptyResponse => write!(f, "The server sent an empty image"),
            Self::Decode(reason) => write!(f, "The image could not be decoded: {reason}"),
            Self::DecodedTooLarge => write!(f, "The decoded image exceeds the memory limit"),
            Self::RequestTooLarge => write!(f, "The requested image size exceeds the memory limit"),
            Self::Internal => write!(f, "The image could not be loaded"),
        }
    }
}

impl std::error::Error for ImageError {}

/// Bounds on untrusted images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageLimits {
    pub max_network_bytes: u64,
    pub max_decoded_bytes: u64,
    /// Per request, and per renewal of an expired address.
    pub network_deadline: Duration,
}

impl Default for ImageLimits {
    fn default() -> Self {
        Self { max_network_bytes: 20 * 1024 * 1024, max_decoded_bytes: 192 * 1024 * 1024, network_deadline: Duration::from_secs(15) }
    }
}
