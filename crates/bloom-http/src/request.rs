use std::io::Read;
use std::fmt;

use crate::{Headers, redact_url};

/// Enough for any API answer. Large artwork and downloads set their own bound.
const DEFAULT_MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Method { Get, Head, Post, Put, Patch, Delete }

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET", Self::Head => "HEAD", Self::Post => "POST",
            Self::Put => "PUT", Self::Patch => "PATCH", Self::Delete => "DELETE",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Redirects {
    /// Follow, but never from HTTPS to HTTP. Credentials stay with their own host.
    #[default]
    Follow,
    /// Hand the 3xx response to the caller.
    Manual,
}

/// The cache validators of a response, to send with the next request for the same resource.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Validators { pub etag: Option<String>, pub last_modified: Option<String> }

/// One HTTP request. `Debug` leaves out credentials and the body.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: Headers,
    pub body: Option<Vec<u8>>,
    pub redirects: Redirects,
    /// A larger answer, measured after decompression, fails with `ResponseTooLarge`.
    pub max_response_bytes: u64,
}

impl Request {
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        Self {
            method, url: url.into(), headers: Headers::new(), body: None,
            redirects: Redirects::default(), max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }

    pub fn get(url: impl Into<String>) -> Self { Self::new(Method::Get, url) }
    pub fn delete(url: impl Into<String>) -> Self { Self::new(Method::Delete, url) }
    pub fn post(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Self { Self::new(Method::Post, url).body(body) }
    pub fn put(url: impl Into<String>, body: impl Into<Vec<u8>>) -> Self { Self::new(Method::Put, url).body(body) }

    /// Sets a header, replacing any value it had.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.set(name, value);
        self
    }

    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self { self.body = Some(body.into()); self }

    /// Serializes `value` as the body and labels it as JSON.
    pub fn json(self, value: &serde_json::Value) -> Self {
        self.header("Content-Type", "application/json").body(value.to_string())
    }

    pub fn redirects(mut self, redirects: Redirects) -> Self { self.redirects = redirects; self }

    pub fn max_response_bytes(mut self, bytes: u64) -> Self { self.max_response_bytes = bytes; self }

    /// Asks for an answer only if the resource changed; see [`Response::is_not_modified`].
    pub fn validators(mut self, validators: &Validators) -> Self {
        if let Some(etag) = &validators.etag { self.headers.set("If-None-Match", etag); }
        if let Some(date) = &validators.last_modified { self.headers.set("If-Modified-Since", date); }
        self
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &redact_url(&self.url))
            .field("headers", &self.headers)
            .field("body", &format_args!("{} bytes", self.body.as_ref().map_or(0, Vec::len)))
            .finish_non_exhaustive()
    }
}

/// A complete answer below 400. `Debug` leaves out credentials and the body.
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
    /// Where the answer came from, after redirects.
    pub url: String,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> { self.headers.get(name) }

    pub fn json(&self) -> serde_json::Result<serde_json::Value> { serde_json::from_slice(&self.body) }

    pub fn is_not_modified(&self) -> bool { self.status == 304 }

    pub fn validators(&self) -> Validators {
        let value = |name| self.header(name).filter(|value| !value.is_empty()).map(str::to_owned);
        Validators { etag: value("ETag"), last_modified: value("Last-Modified") }
    }
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("url", &redact_url(&self.url))
            .field("headers", &self.headers)
            .field("body", &format_args!("{} bytes", self.body.len()))
            .finish()
    }
}

/// An answer whose body is still arriving, of any status. The request's limits keep applying to
/// reads; [`crate::NetworkFailure::from_io`] tells what a failed read meant.
pub struct StreamResponse {
    pub status: u16,
    pub headers: Headers,
    pub url: String,
    pub body: Box<dyn Read + Send>,
}

impl StreamResponse {
    /// The declared length, unless the body is being decompressed.
    pub fn content_length(&self) -> Option<u64> { self.headers.get("Content-Length")?.trim().parse().ok() }
}

impl fmt::Debug for StreamResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamResponse")
            .field("status", &self.status)
            .field("url", &redact_url(&self.url))
            .field("headers", &self.headers)
            .finish_non_exhaustive()
    }
}
