use std::io::Read;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use bloom_rt::Signal;
use log::{debug, info};

use crate::cancel::CancelHook;
use crate::retry::backoff;
use crate::{
    CancelToken, HttpClient, HttpError, NetworkFailure, Request, Response, RetryPolicy, RetrySafety, StreamResponse,
    Timeouts, UreqClient, redact_url, retry_after,
};

const LOG: &str = "bloom.network.transport";
const MAX_ERROR_BYTES: u64 = 64 * 1024;

/// Outcome of renewing a connection's access token. Only `Rejected` means the user must sign in
/// again; `Unavailable` (network failure, server error, deadline) keeps the stored credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenRenewal { Renewed, Rejected, Unavailable }

/// What a 401 means for the session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnauthorizedPolicy {
    /// An ordinary failure.
    #[default]
    Ignore,
    /// Renew the sign-in and send once more; if that is refused, the session ends.
    ExpireSession,
    /// The same, but the session should end only once playback allows.
    DeferSessionExpiry,
}

/// The server refused the sign-in for good. Sent before the failed request returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionRejected { pub defer: bool }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RequestOptions {
    pub retry: RetryPolicy,
    pub safety: RetrySafety,
    pub unauthorized: UnauthorizedPolicy,
    /// Bounds each attempt, from connecting to the last byte. `None` means no bound.
    pub attempt_timeout: Option<Duration>,
    /// Fails an attempt when the server is silent for this long.
    pub idle_timeout: Option<Duration>,
    /// Bounds the wait for a sign-in renewal.
    pub recovery_timeout: Option<Duration>,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            retry: RetryPolicy::default(), safety: RetrySafety::Never, unauthorized: UnauthorizedPolicy::Ignore,
            attempt_timeout: Some(Duration::from_secs(30)), idle_timeout: None,
            recovery_timeout: Some(Duration::from_secs(15)),
        }
    }
}

impl RequestOptions {
    /// For safe reads: retried with the default policy.
    pub fn idempotent() -> Self { Self { safety: RetrySafety::Idempotent, ..Self::default() } }

    /// Up to `attempts` in all, without a pause between them.
    pub fn immediate(self, attempts: u32) -> Self {
        self.retry(RetryPolicy { max_attempts: attempts, base_delay: Duration::ZERO, max_delay: Duration::ZERO, ..RetryPolicy::default() })
    }

    pub fn retry(self, retry: RetryPolicy) -> Self { Self { retry, ..self } }
    pub fn unauthorized(self, unauthorized: UnauthorizedPolicy) -> Self { Self { unauthorized, ..self } }
    pub fn attempt_timeout(self, timeout: Duration) -> Self { Self { attempt_timeout: Some(timeout), ..self } }
    pub fn recovery_timeout(self, timeout: Duration) -> Self { Self { recovery_timeout: Some(timeout), ..self } }
}

type Renew = Arc<dyn Fn() -> TokenRenewal + Send + Sync>;
type Pause = Arc<dyn Fn(Duration, &CancelToken) + Send + Sync>;

/// Sends requests with retry, deadlines, cancellation and one shared sign-in renewal. Methods block
/// the calling thread. Clones share the session state; give each connection its own transport.
#[derive(Clone)]
pub struct HttpTransport(Arc<Shared>);

struct Shared {
    client: Arc<dyn HttpClient>,
    rejected: Signal<SessionRejected>,
    session: Mutex<Session>,
    /// Replaced by `cancel_all`, so that later requests are not affected.
    everything: Mutex<CancelToken>,
    pause: Pause,
}

#[derive(Default)]
struct Session { epoch: u64, renew: Option<Renew>, running: Option<Arc<Renewal>> }

/// One renewal, waited on by every request that met a 401 in the meantime.
#[derive(Default)]
struct Renewal { outcome: Mutex<Option<Settled>>, settled: Condvar }

#[derive(Clone, Copy)]
struct Settled { outcome: TokenRenewal, timed_out: bool }

/// Ends when the caller's token or the transport is canceled.
struct Scope { token: CancelToken, _links: [CancelHook; 2] }

impl HttpTransport {
    pub fn new(client: Arc<dyn HttpClient>) -> Self {
        Self::with_pause(client, Arc::new(|delay, cancel| { cancel.wait(delay); }))
    }

    /// A transport over the real network.
    pub fn system() -> Self { Self::new(Arc::new(UreqClient::new())) }

    pub(crate) fn with_pause(client: Arc<dyn HttpClient>, pause: Pause) -> Self {
        Self(Arc::new(Shared {
            client, rejected: Signal::new(), session: Mutex::default(), everything: Mutex::default(), pause,
        }))
    }

    /// The client underneath, for a second transport that shares its connections.
    pub fn client(&self) -> &Arc<dyn HttpClient> { &self.0.client }

    /// Fires when a sign-in was refused and could not be renewed.
    pub fn session_rejected(&self) -> &Signal<SessionRejected> { &self.0.rejected }

    /// Sets how a 401 renews the sign-in. It runs on its own thread, once for all requests that
    /// need it, and must store the new token before returning `Renewed`. Changing it fails the
    /// requests waiting on the old one, so none is replayed with another server's credentials.
    pub fn set_unauthorized_recovery(&self, renew: Option<Arc<dyn Fn() -> TokenRenewal + Send + Sync>>) {
        let mut session = self.0.session.lock().unwrap();
        session.renew = renew;
        abandon(&mut session);
    }

    /// Cancels every request in flight. The transport stays usable.
    pub fn cancel_all(&self) {
        let old = std::mem::take(&mut *self.0.everything.lock().unwrap());
        old.cancel();
        abandon(&mut self.0.session.lock().unwrap());
    }

    /// Sends one fixed request; see [`HttpTransport::send_with`].
    pub fn send(&self, options: &RequestOptions, request: Request) -> Result<Response, HttpError> {
        self.send_with(options, &CancelToken::new(), || Some(request.clone()))
    }

    /// Sends a request and reads the answer. `build` runs again for every attempt and must describe
    /// the same operation, but reads the current token, so that a retry after a renewal carries the
    /// new one. `None` from it fails the request. Answers from 400 up are errors; 3xx left alone by
    /// `Redirects::Manual` and 304 are not.
    pub fn send_with(
        &self, options: &RequestOptions, cancel: &CancelToken, build: impl Fn() -> Option<Request>,
    ) -> Result<Response, HttpError> {
        let scope = self.scope(cancel);
        let max_attempts = options.retry.max_attempts.max(1);
        let (mut attempt, mut renewed, mut epoch) = (0, false, self.epoch());
        loop {
            let Some(request) = build() else { return Err(no_request()) };
            debug!(target: LOG, "Sending {} {} attempt {} of {max_attempts}",
                request.method.as_str(), redact_url(&request.url), attempt + 1);
            let mut error = match self.attempt(options, &scope.token, &request) {
                Ok(response) => return Ok(response),
                Err(failed) => failed,
            };
            if error.error.is_canceled() { return Err(error.error); }

            // A 401 whose body never arrived is a timeout, not an answer about the sign-in.
            if error.error.status == Some(401) && error.error.network.is_none() {
                if options.unauthorized == UnauthorizedPolicy::Ignore { return Err(error.error); }
                if !renewed {
                    match self.renew(options, &scope.token, epoch) {
                        Some(Settled { outcome: TokenRenewal::Renewed, .. }) => {
                            (renewed, epoch) = (true, self.epoch());
                            continue;
                        }
                        _ if scope.token.is_canceled() => return Err(canceled(error.error.endpoint)),
                        Some(Settled { outcome: TokenRenewal::Unavailable, timed_out }) => {
                            return Err(renewal_unavailable(error.error, timed_out));
                        }
                        Some(Settled { outcome: TokenRenewal::Rejected, .. }) | None => {}
                    }
                }
                self.0.rejected.emit(SessionRejected { defer: options.unauthorized == UnauthorizedPolicy::DeferSessionExpiry });
                error.error.user_message = "Session expired. Please log in again.".into();
                return Err(error.error);
            }

            let again = options.safety != RetrySafety::Never && options.retry.retry_on_retryable_failure
                && error.error.is_retryable() && attempt + 1 < max_attempts;
            if !again { return Err(error.error); }
            let delay = backoff(&options.retry, attempt).max(error.retry_after.unwrap_or_default());
            info!(target: LOG, "Retrying {} in {} ms", redact_url(&request.url), delay.as_millis());
            if !delay.is_zero() { (self.0.pause)(delay, &scope.token); }
            if scope.token.is_canceled() { return Err(canceled(error.error.endpoint)); }
            attempt += 1;
        }
    }

    /// Makes a single attempt and hands over the body while it arrives, for downloads. Every status
    /// is returned as an answer. The attempt timeout also covers reading the body.
    pub fn open(&self, options: &RequestOptions, cancel: &CancelToken, request: &Request) -> Result<StreamResponse, HttpError> {
        let scope = self.scope(cancel);
        let response = self.0.client.open(request, timeouts(options), &scope.token)
            .map_err(|failure| HttpError::from_network(failure, None, endpoint(&request.url)))?;
        // The body must keep the links to both cancel tokens alive.
        struct Scoped { body: Box<dyn Read + Send>, _scope: Scope }
        impl Read for Scoped {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> { self.body.read(buffer) }
        }
        Ok(StreamResponse { body: Box::new(Scoped { body: response.body, _scope: scope }), ..response })
    }

    fn scope(&self, caller: &CancelToken) -> Scope {
        let token = CancelToken::new();
        let link = |parent: &CancelToken| { let token = token.clone(); parent.on_cancel(move || token.cancel()) };
        let links = [link(caller), link(&self.0.everything.lock().unwrap())];
        Scope { token, _links: links }
    }

    fn epoch(&self) -> u64 { self.0.session.lock().unwrap().epoch }

    fn attempt(&self, options: &RequestOptions, cancel: &CancelToken, request: &Request) -> Result<Response, Failed> {
        let failed = |failure, status| {
            // Cancellation wins over whatever it broke on the way.
            let failure = if cancel.is_canceled() { NetworkFailure::Canceled } else { failure };
            let mut error = HttpError::from_network(failure, status, endpoint(&request.url));
            if let (NetworkFailure::Timeout, Some(limit)) = (failure, options.attempt_timeout) {
                error.technical_details = format!("Per-attempt deadline exceeded ({} ms)", limit.as_millis());
            }
            Failed { error, retry_after: None }
        };
        if cancel.is_canceled() { return Err(failed(NetworkFailure::Canceled, None)); }
        let mut answer = self.0.client.open(request, timeouts(options), cancel).map_err(|failure| failed(failure, None))?;
        let status = answer.status;
        let limit = if status >= 400 { MAX_ERROR_BYTES } else { request.max_response_bytes.saturating_add(1) };
        let mut body = Vec::new();
        let read = answer.body.by_ref().take(limit).read_to_end(&mut body).map_err(|error| NetworkFailure::from_io(&error));
        if cancel.is_canceled() { return Err(failed(NetworkFailure::Canceled, None)); }
        if status >= 400 {
            // The status already says what happened, so only a stalled body changes the outcome.
            if read == Err(NetworkFailure::Timeout) { return Err(failed(NetworkFailure::Timeout, Some(status))); }
            let retry_after = retry_after(&answer.headers, options.retry.max_delay);
            return Err(Failed { error: HttpError::from_response(status, &answer.headers, body, endpoint(&request.url)), retry_after });
        }
        read.map_err(|failure| failed(failure, Some(status)))?;
        if body.len() as u64 > request.max_response_bytes { return Err(failed(NetworkFailure::ResponseTooLarge, Some(status))); }
        Ok(Response { status, headers: answer.headers, body, url: answer.url })
    }

    /// Waits for a sign-in newer than `epoch`, starting a renewal if none is running. `None` means
    /// there is no way to renew.
    fn renew(&self, options: &RequestOptions, cancel: &CancelToken, epoch: u64) -> Option<Settled> {
        let renewal = {
            let mut session = self.0.session.lock().unwrap();
            // Another request renewed it while this one was on its way.
            if epoch < session.epoch { return Some(Settled { outcome: TokenRenewal::Renewed, timed_out: false }); }
            let renew = session.renew.clone()?;
            match &session.running {
                Some(running) => running.clone(),
                None => {
                    let renewal = Arc::new(Renewal::default());
                    session.running = Some(renewal.clone());
                    drop(session);
                    self.start(renew, renewal.clone());
                    renewal
                }
            }
        };
        let waker = renewal.clone();
        let _hook = cancel.on_cancel(move || {
            let _outcome = waker.outcome.lock().unwrap();
            waker.settled.notify_all();
        });
        let deadline = options.recovery_timeout.and_then(|limit| Instant::now().checked_add(limit));
        let mut outcome = renewal.outcome.lock().unwrap();
        loop {
            if let Some(settled) = *outcome { return Some(settled); }
            if cancel.is_canceled() { return Some(Settled { outcome: TokenRenewal::Unavailable, timed_out: false }); }
            let left = deadline.map_or(Duration::MAX, |end| end.saturating_duration_since(Instant::now()));
            if left.is_zero() {
                drop(outcome);
                // Whoever runs out first settles it for all: the renewal may be stuck.
                self.0.finish(&renewal, Settled { outcome: TokenRenewal::Unavailable, timed_out: true });
                outcome = renewal.outcome.lock().unwrap();
                continue;
            }
            outcome = renewal.settled.wait_timeout(outcome, left).unwrap().0;
        }
    }

    /// Runs on its own thread, because waiters give up at their deadline and a renewal must not be
    /// cut short: the server may already have replaced the refresh token.
    fn start(&self, renew: Renew, renewal: Arc<Renewal>) {
        let finish = Finish { shared: self.0.clone(), renewal, outcome: TokenRenewal::Unavailable };
        // If the thread cannot start, dropping the closure settles the renewal as unavailable.
        let _ = std::thread::Builder::new().name("bloom-renew".into()).spawn(move || finish.with(renew));
    }
}

/// Settles the renewal even if it panics.
struct Finish { shared: Arc<Shared>, renewal: Arc<Renewal>, outcome: TokenRenewal }

impl Finish {
    // Takes `self` whole: a closure assigning the field would capture only that field.
    fn with(mut self, renew: Renew) { self.outcome = renew(); }
}

impl Drop for Finish {
    fn drop(&mut self) { self.shared.finish(&self.renewal, Settled { outcome: self.outcome, timed_out: false }); }
}

impl Shared {
    /// Settles `renewal` unless it already was; a late outcome changes nothing.
    fn finish(&self, renewal: &Arc<Renewal>, settled: Settled) {
        let mut session = self.session.lock().unwrap();
        if !session.running.as_ref().is_some_and(|running| Arc::ptr_eq(running, renewal)) { return; }
        session.running = None;
        if settled.outcome == TokenRenewal::Renewed { session.epoch += 1; }
        renewal.settle(settled);
    }
}

impl Renewal {
    fn settle(&self, settled: Settled) {
        *self.outcome.lock().unwrap() = Some(settled);
        self.settled.notify_all();
    }
}

fn abandon(session: &mut Session) {
    if let Some(running) = session.running.take() {
        running.settle(Settled { outcome: TokenRenewal::Unavailable, timed_out: false });
    }
}

struct Failed { error: HttpError, retry_after: Option<Duration> }

fn timeouts(options: &RequestOptions) -> Timeouts {
    let set = |limit: Option<Duration>| limit.filter(|limit| !limit.is_zero());
    Timeouts { total: set(options.attempt_timeout), idle: set(options.idle_timeout) }
}

/// The path and query of `url`, redacted.
fn endpoint(url: &str) -> String {
    let url = redact_url(url);
    match url.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or_else(|| "/".to_owned(), |at| rest[at..].to_owned()),
        None => url,
    }
}

fn canceled(endpoint: String) -> HttpError { HttpError::from_network(NetworkFailure::Canceled, None, endpoint) }

fn no_request() -> HttpError {
    HttpError {
        network: Some(NetworkFailure::InvalidRequest),
        user_message: "Unable to create network request.".into(),
        technical_details: "Request factory returned no request".into(),
        ..HttpError::default()
    }
}

/// The sign-in may still be good, so this is reported as a temporary failure without a status.
fn renewal_unavailable(error: HttpError, timed_out: bool) -> HttpError {
    let (network, message, details) = if timed_out {
        (NetworkFailure::Timeout, "Renewing your sign-in timed out. Please try again.",
            "HTTP 401; token renewal deadline exceeded")
    } else {
        (NetworkFailure::Temporary, "Could not reach the server to renew your sign-in. Please try again.",
            "HTTP 401; token renewal unavailable")
    };
    HttpError { network: Some(network), status: None, user_message: message.into(), technical_details: details.into(), ..error }
}
