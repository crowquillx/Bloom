//! A scripted [`HttpClient`] for tests. It never touches the network.
//!
//! ```
//! use bloom_http::{Request, RequestOptions, testing::{FakeHttp, Reply}};
//!
//! let fake = FakeHttp::new();
//! fake.on("GET", "/Items", Reply::json(200, r#"{"Items":[]}"#));
//! let answer = fake.transport().send(&RequestOptions::idempotent(), Request::get("http://server/Items"));
//! assert_eq!(answer.unwrap().status, 200);
//! assert_eq!(fake.requests()[0].url, "http://server/Items");
//! ```

use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::{CancelToken, Headers, HttpClient, HttpTransport, NetworkFailure, Request, StreamResponse, Timeouts};

/// One scripted answer.
#[derive(Clone, Debug)]
pub struct Reply(Kind);

#[derive(Clone, Debug)]
enum Kind {
    Answer { status: u16, headers: Headers, body: Vec<u8>, stalls: bool },
    Fail(NetworkFailure),
    Hang,
}

impl Reply {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self(Kind::Answer { status, headers: Headers::new(), body: body.into(), stalls: false })
    }

    pub fn json(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self::new(status, body).header("Content-Type", "application/json")
    }

    pub fn fail(failure: NetworkFailure) -> Self { Self(Kind::Fail(failure)) }

    /// Never answers; ends at the attempt's deadline or on cancellation.
    pub fn hang() -> Self { Self(Kind::Hang) }

    /// Sends status and headers, then goes silent before the end of the body.
    pub fn stalled(status: u16) -> Self {
        Self(Kind::Answer { status, headers: Headers::new(), body: Vec::new(), stalls: true })
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        if let Kind::Answer { headers, .. } = &mut self.0 { headers.append(name, value); }
        self
    }
}

type Handler = Arc<dyn Fn(&Request) -> Option<Reply> + Send + Sync>;

struct Route { method: String, path: String, replies: VecDeque<Reply> }

#[derive(Default)]
struct State { routes: Vec<Route>, handler: Option<Handler>, requests: Vec<Request>, pauses: Vec<Duration> }

/// Answers requests from a script and records them. Clones share the script.
#[derive(Clone, Default)]
pub struct FakeHttp(Arc<(Mutex<State>, Condvar)>);

impl FakeHttp {
    pub fn new() -> Self { Self::default() }

    /// Queues `reply` for a method and path. `path` is the URL's path, or its path and query if it
    /// contains `?`. Replies queued for the same route are used in turn and the last one repeats.
    pub fn on(&self, method: &str, path: &str, reply: Reply) -> &Self {
        let mut state = self.0.0.lock().unwrap();
        match state.routes.iter_mut().find(|route| route.method == method && route.path == path) {
            Some(route) => route.replies.push_back(reply),
            None => state.routes.push(Route { method: method.into(), path: path.into(), replies: [reply].into() }),
        }
        drop(state);
        self
    }

    /// Asks `handler` first; where it returns `None`, the queued replies apply.
    pub fn handle(&self, handler: impl Fn(&Request) -> Option<Reply> + Send + Sync + 'static) -> &Self {
        self.0.0.lock().unwrap().handler = Some(Arc::new(handler));
        self
    }

    /// Everything sent so far, in order.
    pub fn requests(&self) -> Vec<Request> { self.0.0.lock().unwrap().requests.clone() }

    /// Forgets the recorded requests and keeps the script.
    pub fn clear_requests(&self) { self.0.0.lock().unwrap().requests.clear(); }

    /// Blocks until `count` requests were sent, or panics after five seconds.
    pub fn wait_for_requests(&self, count: usize) {
        let (state, changed) = &*self.0;
        let (state, wait) = changed.wait_timeout_while(state.lock().unwrap(), Duration::from_secs(5),
            |state| state.requests.len() < count).unwrap();
        assert!(!wait.timed_out(), "expected {count} requests, saw {:?}", state.requests);
    }

    /// How long the transport from [`FakeHttp::transport`] would have waited before each retry.
    pub fn pauses(&self) -> Vec<Duration> { self.0.0.lock().unwrap().pauses.clone() }

    /// A transport over this fake that records its retry delays instead of sleeping.
    pub fn transport(&self) -> HttpTransport {
        let fake = self.clone();
        HttpTransport::with_pause(self.client(), Arc::new(move |delay, _| fake.0.0.lock().unwrap().pauses.push(delay)))
    }

    pub fn client(&self) -> Arc<dyn HttpClient> { Arc::new(self.clone()) }

    fn reply(&self, request: &Request) -> Reply {
        let handler = {
            let mut state = self.0.0.lock().unwrap();
            state.requests.push(request.clone());
            self.0.1.notify_all();
            state.handler.clone()
        };
        if let Some(reply) = handler.and_then(|handler| handler(request)) { return reply; }
        let url = url::Url::parse(&request.url).expect("a valid URL");
        let full = match url.query() { Some(query) => format!("{}?{query}", url.path()), None => url.path().to_owned() };
        let mut state = self.0.0.lock().unwrap();
        let route = state.routes.iter_mut().find(|route| {
            route.method == request.method.as_str()
                && route.path == if route.path.contains('?') { full.as_str() } else { url.path() }
        });
        let Some(route) = route else { return Reply::new(404, format!("no reply scripted for {} {full}", request.method.as_str())) };
        if route.replies.len() > 1 { route.replies.pop_front().unwrap() } else { route.replies[0].clone() }
    }
}

impl HttpClient for FakeHttp {
    fn open(&self, request: &Request, timeouts: Timeouts, cancel: &CancelToken) -> Result<StreamResponse, NetworkFailure> {
        let silence = Silence {
            cancel: cancel.clone(),
            end: timeouts.total.into_iter().chain(timeouts.idle).min().map(|limit| Instant::now() + limit),
        };
        match self.reply(request).0 {
            _ if cancel.is_canceled() => Err(NetworkFailure::Canceled),
            Kind::Fail(failure) => Err(failure),
            Kind::Hang => Err(silence.wait()),
            Kind::Answer { status, headers, body, stalls } => {
                let body = io::Cursor::new(body);
                let body: Box<dyn Read + Send> = if stalls { Box::new(body.chain(silence)) } else { Box::new(body) };
                Ok(StreamResponse { status, headers, url: request.url.clone(), body })
            }
        }
    }
}

/// A server that says nothing more.
struct Silence { cancel: CancelToken, end: Option<Instant> }

impl Silence {
    fn wait(&self) -> NetworkFailure {
        let left = self.end.map_or(Duration::MAX, |end| end.saturating_duration_since(Instant::now()));
        if self.cancel.wait(left) { NetworkFailure::Canceled } else { NetworkFailure::Timeout }
    }
}

impl Read for Silence {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> { Err(io::Error::other(self.wait())) }
}
