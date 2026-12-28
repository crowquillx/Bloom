//! Getting the bytes of an image that is not on disk.

use std::io::Read;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use bloom_http::{CancelToken, HttpTransport, NetworkFailure, Request, RequestOptions};
use bloom_models::provider::ArtworkProvider;
use bloom_models::ArtworkRef;
use bloom_rt::Executor;

use crate::{ImageError, ImageSource};

/// How often a wait that cannot be interrupted looks whether it is still wanted.
const CANCEL_CHECK: Duration = Duration::from_millis(50);

/// What one fetch may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FetchLimits {
    /// A larger answer fails with [`ImageError::ResponseTooLarge`].
    pub max_bytes: u64,
    /// Bounds each request, and each wait for a renewed address.
    pub deadline: Duration,
}

/// Downloads an image. Blocks, and returns soon after `cancel` fires.
pub trait ImageFetcher: Send + Sync {
    fn fetch(&self, source: &ImageSource, limits: FetchLimits, cancel: &CancelToken) -> Result<Vec<u8>, ImageError>;
}

/// Fetches over HTTP. Artwork is resolved by its provider; where the server refuses the address
/// (a signed URL expired), the provider gets one chance to renew it.
pub struct HttpImageFetcher { transport: HttpTransport, artwork: Arc<dyn ArtworkProvider>, renewals: Executor }

impl HttpImageFetcher {
    /// `transport` needs no session: resolved requests carry their own credentials.
    pub fn new(transport: HttpTransport, artwork: Arc<dyn ArtworkProvider>) -> Self {
        Self { transport, artwork, renewals: Executor::new("bloom-artwork-renewal", 4) }
    }

    fn get(&self, request: Request, limits: FetchLimits, cancel: &CancelToken) -> Result<Vec<u8>, ImageError> {
        let options = RequestOptions::default().attempt_timeout(limits.deadline);
        let failed = |failure| if cancel.is_canceled() { ImageError::Canceled } else {
            match failure {
                NetworkFailure::Canceled => ImageError::Canceled,
                NetworkFailure::Timeout => ImageError::TimedOut,
                NetworkFailure::ResponseTooLarge => ImageError::ResponseTooLarge,
                failure => ImageError::Network(failure),
            }
        };
        let answer = self.transport.open(&options, cancel, &request.max_response_bytes(limits.max_bytes))
            .map_err(|error| failed(error.network.unwrap_or(NetworkFailure::Protocol)))?;
        if answer.status >= 400 { return Err(ImageError::Http(answer.status)); }
        if answer.content_length().is_some_and(|length| length > limits.max_bytes) { return Err(ImageError::ResponseTooLarge); }
        let mut bytes = Vec::new();
        answer.body.take(limits.max_bytes.saturating_add(1)).read_to_end(&mut bytes)
            .map_err(|error| failed(NetworkFailure::from_io(&error)))?;
        if bytes.len() as u64 > limits.max_bytes { return Err(ImageError::ResponseTooLarge); }
        if bytes.is_empty() { return Err(ImageError::EmptyResponse); }
        Ok(bytes)
    }

    /// Runs the renewal aside, because it may block for as long as its server likes.
    fn renew(&self, artwork: &ArtworkRef, limits: FetchLimits, cancel: &CancelToken) -> Result<Option<Request>, ImageError> {
        let (send, renewed) = mpsc::channel();
        let (provider, artwork) = (self.artwork.clone(), artwork.clone());
        self.renewals.spawn(move || { let _ = send.send(provider.refresh_artwork(&artwork)); });
        let end = Instant::now() + limits.deadline;
        loop {
            if cancel.is_canceled() { return Err(ImageError::Canceled); }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() { return Err(ImageError::TimedOut); }
            match renewed.recv_timeout(left.min(CANCEL_CHECK)) {
                Ok(request) => return Ok(request.map(Request::from)),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }
}

impl ImageFetcher for HttpImageFetcher {
    fn fetch(&self, source: &ImageSource, limits: FetchLimits, cancel: &CancelToken) -> Result<Vec<u8>, ImageError> {
        let artwork = match source {
            ImageSource::Url(url) => return self.get(Request::get(url), limits, cancel),
            ImageSource::Artwork(artwork) => artwork,
        };
        let request = self.artwork.resolve_artwork(artwork).ok_or(ImageError::Unresolved)?;
        let refused = match self.get(request.into(), limits, cancel) {
            Err(error @ ImageError::Http(401 | 403)) => error,
            result => return result,
        };
        match self.renew(artwork, limits, cancel)? {
            Some(request) => self.get(request, limits, cancel),
            None => Err(refused),
        }
    }
}
