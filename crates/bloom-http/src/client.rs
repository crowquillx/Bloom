use std::io::{self, Read};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ureq::tls::{RootCerts, TlsConfig};
use ureq::unversioned::transport::{ConnectProxyConnector, Connector, RustlsConnector};
use ureq::{Agent, Proxy, http};
use url::Url;

use crate::net::{Limits, Names, SocketConnector};
use crate::{CancelToken, Headers, Method, NetworkFailure, Redirects, Request, StreamResponse};

const USER_AGENT: &str = concat!("Bloom/", env!("CARGO_PKG_VERSION"));
const MAX_REDIRECTS: usize = 50;
const IDLE_CONNECTIONS_PER_HOST: usize = 6;

/// How long an exchange may take. `None` means no bound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timeouts {
    /// From connecting to the last byte of the body.
    pub total: Option<Duration>,
    /// Without hearing from the server.
    pub idle: Option<Duration>,
}

/// Makes one HTTP exchange: no retries, no sign-in renewal. Any status is a success here.
pub trait HttpClient: Send + Sync {
    /// Returns once the headers are in. `timeouts` and `cancel` also govern reading the body.
    fn open(&self, request: &Request, timeouts: Timeouts, cancel: &CancelToken) -> Result<StreamResponse, NetworkFailure>;
}

/// The real client. It verifies TLS against the system's trust store and keeps connections open
/// for reuse, so share one instance.
pub struct UreqClient { http: Agent, https: Agent }

impl UreqClient {
    /// Takes proxies from `http_proxy`, `https_proxy` and `no_proxy` only, never from the desktop.
    pub fn new() -> Self {
        let read = |lower: &str, upper: &str| {
            std::env::var(lower).or_else(|_| std::env::var(upper)).ok().filter(|value| !value.is_empty())
        };
        let bypass = read("no_proxy", "NO_PROXY").unwrap_or_default();
        // `HTTP_PROXY` is not read: under CGI it is the request's own `Proxy` header.
        let (plain, secure) = (std::env::var("http_proxy").ok(), read("https_proxy", "HTTPS_PROXY"));
        Self::with_proxies(plain.as_deref(), secure.as_deref(), &bypass)
    }

    /// Uses these proxies for `http` and `https` URLs, except hosts in the comma-separated `bypass`.
    pub fn with_proxies(http: Option<&str>, https: Option<&str>, bypass: &str) -> Self {
        // rustls marks ring's defaults deprecated for lacking post-quantum key exchange. Its
        // alternative, aws-lc-rs, needs a heavier C toolchain on every platform.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(provider)
            .build();
        let agent = |proxy: Option<&str>| {
            let config = Agent::config_builder()
                .tls_config(tls.clone())
                .proxy(proxy.filter(|value| !value.is_empty()).and_then(|value| parse_proxy(value, bypass)))
                .http_status_as_error(false)
                .max_redirects(0)
                .max_redirects_will_error(false)
                .user_agent(USER_AGENT)
                .max_idle_connections_per_host(IDLE_CONNECTIONS_PER_HOST)
                .build();
            let names = Names::default();
            let connector = ()
                .chain(ConnectProxyConnector::default())
                .chain(SocketConnector(names.clone()))
                .chain(RustlsConnector::default());
            Agent::with_parts(config, connector, names)
        };
        Self { http: agent(http), https: agent(https) }
    }

    fn exchange(&self, request: &Request, url: &Url, limits: &Limits) -> Result<http::Response<ureq::Body>, NetworkFailure> {
        let agent = if url.scheme() == "https" { &self.https } else { &self.http };
        let mut builder = http::Request::builder().method(request.method.as_str()).uri(url.as_str());
        for (name, value) in request.headers.iter() { builder = builder.header(name, value); }
        let _entered = limits.enter();
        let sent = match &request.body {
            Some(body) => builder.body(body.as_slice()).map_err(ureq::Error::from).and_then(|request| agent.run(request)),
            None => builder.body(()).map_err(ureq::Error::from).and_then(|request| agent.run(request)),
        };
        sent.map_err(|error| classify(&error, &limits.cancel))
    }
}

impl Default for UreqClient {
    fn default() -> Self { Self::new() }
}

fn parse_proxy(value: &str, bypass: &str) -> Option<Proxy> {
    let parsed = Proxy::new(value).ok().filter(|proxy| {
        matches!(proxy.protocol(), ureq::ProxyProtocol::Http | ureq::ProxyProtocol::Https)
    });
    let Some(parsed) = parsed else {
        log::warn!(target: "bloom.network.transport", "Ignoring a proxy setting that is not an HTTP proxy URL");
        return None;
    };
    // Bloom's own loopback services never sit behind a proxy.
    let bypass = ["localhost", "127.*", "[::1]"].into_iter()
        .chain(bypass.split(',').map(str::trim).filter(|entry| !entry.is_empty()));
    let mut builder = Proxy::builder(parsed.protocol()).host(parsed.host()).port(parsed.port());
    if let Some(user) = parsed.username() { builder = builder.username(user); }
    if let Some(password) = parsed.password() { builder = builder.password(password); }
    bypass.fold(builder, |builder, entry| builder.no_proxy(entry)).build().ok()
}

impl HttpClient for UreqClient {
    fn open(&self, request: &Request, timeouts: Timeouts, cancel: &CancelToken) -> Result<StreamResponse, NetworkFailure> {
        let limits = Limits {
            cancel: cancel.clone(), idle: timeouts.idle,
            deadline: timeouts.total.and_then(|total| Instant::now().checked_add(total)),
        };
        let mut url = Url::parse(&request.url).map_err(|_| NetworkFailure::InvalidRequest)?;
        if !matches!(url.scheme(), "http" | "https") { return Err(NetworkFailure::InvalidRequest); }
        let mut request = request.clone();
        for _ in 0..=MAX_REDIRECTS {
            url.set_fragment(None);
            let response = self.exchange(&request, &url, &limits)?;
            let status = response.status().as_u16();
            let next = (request.redirects == Redirects::Follow && matches!(status, 301 | 302 | 303 | 307 | 308))
                .then(|| response.headers().get("location")?.to_str().ok().and_then(|to| url.join(to).ok()))
                .flatten();
            let Some(next) = next else { return Ok(stream(response, &url, limits)) };
            follow(&mut request, &url, &next, status)?;
            url = next;
        }
        Err(NetworkFailure::TooManyRedirects)
    }
}

/// Turns `request` into the one to send to `to`, or refuses.
fn follow(request: &mut Request, from: &Url, to: &Url, status: u16) -> Result<(), NetworkFailure> {
    match (from.scheme(), to.scheme()) {
        ("https", "http") => return Err(NetworkFailure::InsecureRedirect),
        (_, "http" | "https") => {}
        _ => return Err(NetworkFailure::Protocol),
    }
    if !matches!(status, 307 | 308) && !matches!(request.method, Method::Get | Method::Head) {
        request.method = Method::Get;
        request.body = None;
        for name in ["Content-Type", "Content-Length", "Content-Encoding"] { request.headers.remove(name); }
    }
    // A server that only moves a request to its own HTTPS port still gets the credentials; every
    // other origin gets none, whatever header they were in.
    let upgraded = from.scheme() == "http" && to.scheme() == "https" && from.host() == to.host();
    if from.origin() != to.origin() && !upgraded {
        // A body can hold a password or a token, and nothing here can tell.
        if request.body.as_ref().is_some_and(|body| !body.is_empty()) { return Err(NetworkFailure::ForeignRedirect); }
        request.headers.retain(|name| {
            const PLAIN: [&str; 7] = ["accept", "accept-encoding", "accept-language", "content-type", "if-none-match",
                "if-modified-since", "user-agent"];
            name.eq_ignore_ascii_case("range") || PLAIN.iter().any(|plain| name.eq_ignore_ascii_case(plain))
        });
    }
    Ok(())
}

fn stream(response: http::Response<ureq::Body>, url: &Url, limits: Limits) -> StreamResponse {
    let (parts, body) = response.into_parts();
    let mut headers = Headers::new();
    for (name, value) in &parts.headers { headers.append(name.as_str(), String::from_utf8_lossy(value.as_bytes())); }
    // ureq's own body limit does not apply to `into_reader`; callers bound what they read.
    let body = Box::new(Body { reader: body.into_reader(), limits });
    StreamResponse { status: parts.status.as_u16(), headers, url: url.to_string(), body }
}

struct Body { reader: ureq::BodyReader<'static>, limits: Limits }

impl Read for Body {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let _entered = self.limits.enter();
        let read = self.reader.read(buffer).map_err(|error| {
            io::Error::other(classify(&ureq::Error::from(error), &self.limits.cancel))
        });
        // A connection shut down by cancellation can look like the end of the body.
        if matches!(read, Ok(0)) && self.limits.cancel.is_canceled() { return Err(io::Error::other(NetworkFailure::Canceled)); }
        read
    }
}

fn classify(error: &ureq::Error, cancel: &CancelToken) -> NetworkFailure {
    use ureq::Error as E;
    if cancel.is_canceled() { return NetworkFailure::Canceled; }
    match error {
        E::Io(error) if error.get_ref().is_some_and(|inner| inner.is::<rustls::Error>()) => NetworkFailure::Tls,
        E::Io(error) => NetworkFailure::from_io(error),
        E::Timeout(_) => NetworkFailure::Timeout,
        E::HostNotFound => NetworkFailure::HostNotFound,
        E::ConnectionFailed => NetworkFailure::Unreachable,
        E::ConnectProxyFailed(_) | E::InvalidProxyUrl => NetworkFailure::Proxy,
        E::Tls(_) | E::TlsRequired | E::Rustls(_) | E::Pem(_) => NetworkFailure::Tls,
        E::Http(_) | E::BadUri(_) => NetworkFailure::InvalidRequest,
        _ => NetworkFailure::Protocol,
    }
}

