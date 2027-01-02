//! Bloom's HTTP boundary: blocking requests with bounded attempts, retries chosen by what the
//! operation allows, one shared sign-in renewal per 401, cancellation, and errors that keep the
//! network, HTTP and provider parts apart.
//!
//! [`HttpTransport`] owns the policy and talks to an [`HttpClient`], which makes one exchange.
//! [`UreqClient`] is the real one; `testing::FakeHttp` scripts answers.

mod cancel;
mod client;
mod convert;
mod error;
mod headers;
mod net;
mod redact;
mod request;
mod retry;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod transport;

pub use bloom_models::{RetryPolicy, RetrySafety};
pub use cancel::CancelToken;
pub use client::{HttpClient, Timeouts, UreqClient};
pub use error::{HttpError, NetworkFailure};
pub use headers::Headers;
pub use redact::redact_url;
pub use request::{Method, Redirects, Request, Response, StreamResponse, Validators};
pub use retry::retry_after;
pub use transport::{HttpTransport, RequestOptions, SessionRejected, TokenRenewal, UnauthorizedPolicy};
