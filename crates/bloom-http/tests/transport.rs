//! The transport cases of `tests/ProviderTransportTest.cpp`, over the scripted client.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use bloom_http::testing::{FakeHttp, Reply};
use bloom_http::{
    CancelToken, HttpError, HttpTransport, NetworkFailure, Request, RequestOptions, RetryPolicy, RetrySafety,
    TokenRenewal, UnauthorizedPolicy,
};

const SHORT: Duration = Duration::from_millis(20);

fn url(path: &str) -> String { format!("https://media.example.test{path}") }

fn retrying(attempts: u32) -> RequestOptions { RequestOptions::idempotent().immediate(attempts) }

fn expiring() -> RequestOptions { RequestOptions::default().unauthorized(UnauthorizedPolicy::ExpireSession) }

fn script(path: &str, replies: impl IntoIterator<Item = Reply>) -> FakeHttp {
    let fake = FakeHttp::new();
    for reply in replies { fake.on("GET", path, reply); }
    fake
}

/// Counts `session_rejected` events and remembers whether the last one was deferred.
fn rejections(transport: &HttpTransport) -> Arc<Mutex<Vec<bool>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    transport.session_rejected().subscribe(move |event| log.lock().unwrap().push(event.defer)).forever();
    seen
}

/// Installs a renewal that waits for the test to decide its outcome, and counts its runs.
fn manual_renewal(transport: &HttpTransport) -> (Arc<AtomicUsize>, mpsc::Receiver<()>, mpsc::Sender<TokenRenewal>) {
    let (count, (started, on_start), (finish, outcome)) = (Arc::new(AtomicUsize::new(0)), mpsc::channel(), mpsc::channel());
    let (runs, outcome) = (count.clone(), Mutex::new(outcome));
    transport.set_unauthorized_recovery(Some(Arc::new(move || {
        runs.fetch_add(1, SeqCst);
        let _ = started.send(());
        outcome.lock().unwrap().recv().unwrap_or(TokenRenewal::Unavailable)
    })));
    (count, on_start, finish)
}

fn renews(transport: &HttpTransport, outcome: TokenRenewal) -> Arc<AtomicUsize> {
    let count = Arc::new(AtomicUsize::new(0));
    let runs = count.clone();
    transport.set_unauthorized_recovery(Some(Arc::new(move || { runs.fetch_add(1, SeqCst); outcome })));
    count
}

#[test]
fn transient_failures_are_retried() {
    let fake = script("/Items", [Reply::fail(NetworkFailure::Timeout), Reply::fail(NetworkFailure::Timeout), Reply::new(200, "")]);
    fake.transport().send(&retrying(3), Request::get(url("/Items"))).unwrap();
    assert_eq!(fake.requests().len(), 3);
}

#[test]
fn retryable_statuses_are_retried() {
    for status in [408, 429, 500, 502, 503, 504] {
        let fake = script("/retryable-status", [Reply::new(status, ""), Reply::new(200, "")]);
        fake.transport().send(&retrying(2), Request::get(url("/retryable-status"))).unwrap();
        assert_eq!(fake.requests().len(), 2, "{status}");
    }
}

#[test]
fn client_errors_are_not_retried() {
    let fake = script("/missing", [Reply::new(404, "")]);
    let error = fake.transport().send(&retrying(3), Request::get(url("/missing"))).unwrap_err();
    assert_eq!((error.status, error.network), (Some(404), None));
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn an_unsafe_mutation_is_not_replayed() {
    let fake = FakeHttp::new();
    fake.on("POST", "/mutation", Reply::new(503, ""));
    let options = RequestOptions { safety: RetrySafety::Never, ..retrying(3) };
    let error = fake.transport().send(&options, Request::post(url("/mutation"), "{}")).unwrap_err();
    assert_eq!(error.status, Some(503));
    assert_eq!(fake.requests().len(), 1);
    let options = RequestOptions { safety: RetrySafety::ReplayableWithIdempotencyMechanism, ..options };
    fake.transport().send(&options, Request::post(url("/mutation"), "{}")).unwrap_err();
    assert_eq!(fake.requests().len(), 4);
}

#[test]
fn cancellation_ends_a_request_without_retrying() {
    let fake = script("/cancel", [Reply::hang()]);
    let (transport, cancel) = (fake.transport(), CancelToken::new());
    let error = std::thread::scope(|scope| {
        let call = scope.spawn(|| transport.send_with(&retrying(3), &cancel, || Some(Request::get(url("/cancel")))));
        fake.wait_for_requests(1);
        cancel.cancel();
        call.join().unwrap().unwrap_err()
    });
    assert!(error.is_canceled());
    assert!(!error.is_retryable());
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn canceling_everything_leaves_the_transport_usable() {
    let fake = script("/cancel", [Reply::hang(), Reply::new(200, "")]);
    let transport = fake.transport();
    std::thread::scope(|scope| {
        let call = scope.spawn(|| transport.send(&retrying(3), Request::get(url("/cancel"))));
        fake.wait_for_requests(1);
        transport.cancel_all();
        assert!(call.join().unwrap().unwrap_err().is_canceled());
    });
    transport.send(&retrying(1), Request::get(url("/cancel"))).unwrap();
}

#[test]
fn an_attempt_has_a_deadline() {
    let fake = script("/hang", [Reply::hang()]);
    let error = fake.transport().send(&retrying(1).attempt_timeout(SHORT), Request::get(url("/hang"))).unwrap_err();
    assert_eq!((error.network, error.status), (Some(NetworkFailure::Timeout), None));
    assert!(error.user_message.contains("timed out"));
    assert_eq!(error.technical_details, "Per-attempt deadline exceeded (20 ms)");
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn an_expired_idempotent_attempt_is_retried() {
    let fake = script("/retry-timeout", [Reply::hang(), Reply::new(200, "")]);
    fake.transport().send(&retrying(2).attempt_timeout(SHORT), Request::get(url("/retry-timeout"))).unwrap();
    assert_eq!(fake.requests().len(), 2);
}

#[test]
fn a_401_that_stalls_is_a_timeout() {
    let fake = script("/stalled-unauthorized", [Reply::stalled(401)]);
    let transport = fake.transport();
    let (runs, rejected) = (renews(&transport, TokenRenewal::Renewed), rejections(&transport));
    let options = retrying(1).unauthorized(UnauthorizedPolicy::ExpireSession).attempt_timeout(SHORT);
    let error = transport.send(&options, Request::get(url("/stalled-unauthorized"))).unwrap_err();
    assert_eq!((error.network, error.status), (Some(NetworkFailure::Timeout), Some(401)));
    assert_eq!(runs.load(SeqCst), 0);
    assert!(rejected.lock().unwrap().is_empty());
}

#[test]
fn a_401_reports_the_session_by_policy() {
    let fake = script("/Sessions", [Reply::new(401, "")]);
    let transport = fake.transport();
    let rejected = rejections(&transport);
    let send = |policy| {
        transport.send(&RequestOptions::default().unauthorized(policy), Request::get(url("/Sessions"))).unwrap_err()
    };
    let error = send(UnauthorizedPolicy::DeferSessionExpiry);
    assert_eq!((error.status, error.user_message.as_str()), (Some(401), "Session expired. Please log in again."));
    assert_eq!(*rejected.lock().unwrap(), [true]);
    send(UnauthorizedPolicy::ExpireSession);
    assert_eq!(*rejected.lock().unwrap(), [true, false]);
    let ignored = send(UnauthorizedPolicy::Ignore);
    assert_eq!(ignored.user_message, "Authentication failed. Please check your credentials.");
    assert_eq!(rejected.lock().unwrap().len(), 2);
}

#[test]
fn requests_share_one_renewal_and_replay_the_same_operation() {
    let fake = FakeHttp::new();
    for path in ["/api/v2/first", "/api/v2/second"] {
        fake.on("POST", path, Reply::new(401, "")).on("POST", path, Reply::new(200, ""));
    }
    let transport = fake.transport();
    let (runs, started, finish) = manual_renewal(&transport);
    let send = |path: &str| {
        transport.send(&expiring(), Request::post(url(path), r#"{"operation":"replay"}"#)
            .header("Authorization", "Bearer access-token")
            .header("X-Profile-Id", "profile-1")
            .header("X-Profile-Token", "profile-token"))
    };
    std::thread::scope(|scope| {
        let calls = ["/api/v2/first", "/api/v2/second"].map(|path| scope.spawn(move || send(path)));
        started.recv().unwrap();
        fake.wait_for_requests(2);
        finish.send(TokenRenewal::Renewed).unwrap();
        for call in calls { call.join().unwrap().unwrap(); }
    });
    assert_eq!(runs.load(SeqCst), 1);
    let requests = fake.requests();
    assert_eq!(requests.len(), 4);
    for path in ["/api/v2/first", "/api/v2/second"] {
        let sent: Vec<&Request> = requests.iter().filter(|request| request.url == url(path)).collect();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0], sent[1]);
    }
}

#[test]
fn a_401_from_before_a_renewal_is_replayed_without_another() {
    let fake = script("/late", [Reply::new(401, ""), Reply::new(200, "")]);
    fake.on("GET", "/first", Reply::new(401, "")).on("GET", "/first", Reply::new(200, ""));
    let transport = fake.transport();
    let runs = renews(&transport, TokenRenewal::Renewed);
    // While the late request is being built, another one renews the sign-in.
    let nested = AtomicUsize::new(0);
    transport.send_with(&expiring(), &CancelToken::new(), || {
        if nested.fetch_add(1, SeqCst) == 0 { transport.send(&expiring(), Request::get(url("/first"))).unwrap(); }
        Some(Request::get(url("/late")))
    }).unwrap();
    assert_eq!(runs.load(SeqCst), 1);
}

#[test]
fn a_401_is_retried_once() {
    let fake = script("/api/v2/protected", [Reply::new(401, "")]);
    let transport = fake.transport();
    let (runs, rejected) = (renews(&transport, TokenRenewal::Renewed), rejections(&transport));
    let options = retrying(5).unauthorized(UnauthorizedPolicy::ExpireSession);
    let error = transport.send(&options, Request::get(url("/api/v2/protected"))).unwrap_err();
    assert_eq!(error.status, Some(401));
    assert_eq!(fake.requests().len(), 2);
    assert_eq!(runs.load(SeqCst), 1);
    assert_eq!(rejected.lock().unwrap().len(), 1);
}

#[test]
fn a_renewal_has_a_deadline() {
    let fake = script("/api/v2/recovery-timeout", [Reply::new(401, "")]);
    let transport = fake.transport();
    let rejected = rejections(&transport);
    let (runs, _started, finish) = manual_renewal(&transport);
    let options = expiring().recovery_timeout(SHORT);
    let error = transport.send(&options, Request::get(url("/api/v2/recovery-timeout"))).unwrap_err();
    // A renewal that runs out of time is not a rejection: the session stays.
    assert_eq!((error.network, error.status), (Some(NetworkFailure::Timeout), None));
    assert!(error.user_message.contains("timed out"));
    assert!(rejected.lock().unwrap().is_empty());
    assert_eq!(runs.load(SeqCst), 1);
    // Its late outcome replays nothing, and does not count as a renewal.
    finish.send(TokenRenewal::Renewed).unwrap();
    std::thread::sleep(SHORT);
    assert_eq!(fake.requests().len(), 1);
    finish.send(TokenRenewal::Rejected).unwrap();
    let error = transport.send(&expiring(), Request::get(url("/api/v2/recovery-timeout"))).unwrap_err();
    assert_eq!((error.status, runs.load(SeqCst)), (Some(401), 2));
}

#[test]
fn a_rejected_renewal_ends_the_session() {
    let fake = script("/api/v2/protected", [Reply::new(401, "")]);
    let transport = fake.transport();
    let (runs, rejected) = (renews(&transport, TokenRenewal::Rejected), rejections(&transport));
    let error = transport.send(&expiring(), Request::get(url("/api/v2/protected"))).unwrap_err();
    assert_eq!(error.status, Some(401));
    assert_eq!((fake.requests().len(), runs.load(SeqCst), rejected.lock().unwrap().len()), (1, 1, 1));
}

#[test]
fn an_unavailable_renewal_keeps_the_session() {
    let fake = script("/api/v2/protected", [Reply::new(401, "")]);
    let transport = fake.transport();
    let rejected = rejections(&transport);
    let check = |error: HttpError| {
        assert_eq!((error.network, error.status), (Some(NetworkFailure::Temporary), None));
        assert!(rejected.lock().unwrap().is_empty());
    };
    renews(&transport, TokenRenewal::Unavailable);
    check(transport.send(&expiring(), Request::get(url("/api/v2/protected"))).unwrap_err());
    assert_eq!(fake.requests().len(), 1);
    // So does one that panics.
    transport.set_unauthorized_recovery(Some(Arc::new(|| panic!("expected by this test"))));
    check(transport.send(&expiring(), Request::get(url("/api/v2/protected"))).unwrap_err());
}

#[test]
fn replacing_the_renewal_abandons_the_running_one() {
    let fake = script("/api/v2/protected", [Reply::new(401, ""), Reply::new(200, "")]);
    let transport = fake.transport();
    let (_runs, started, finish) = manual_renewal(&transport);
    std::thread::scope(|scope| {
        let call = scope.spawn(|| transport.send(&expiring(), Request::get(url("/api/v2/protected"))));
        started.recv().unwrap();
        transport.set_unauthorized_recovery(None);
        assert_eq!(call.join().unwrap().unwrap_err().network, Some(NetworkFailure::Temporary));
    });
    finish.send(TokenRenewal::Renewed).unwrap();
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn a_request_can_be_canceled_while_it_waits_for_a_renewal() {
    let fake = script("/api/v2/protected", [Reply::new(401, "")]);
    let (transport, cancel) = (fake.transport(), CancelToken::new());
    let (_runs, started, _finish) = manual_renewal(&transport);
    std::thread::scope(|scope| {
        let call = scope.spawn(|| transport.send_with(&expiring(), &cancel, || Some(Request::get(url("/api/v2/protected")))));
        started.recv().unwrap();
        cancel.cancel();
        assert!(call.join().unwrap().unwrap_err().is_canceled());
    });
}

#[test]
fn network_http_and_provider_errors_stay_apart() {
    let fake = script("/provider-error", [Reply::new(503, r#"{"Message":"Provider failure","ErrorCode":"ProviderBusy"}"#)]);
    let error = fake.transport().send(&RequestOptions::default(), Request::get(url("/provider-error?api_key=abc"))).unwrap_err();
    assert_eq!((error.status, error.network), (Some(503), None));
    assert_eq!((error.provider_code.as_str(), error.user_message.as_str()), ("ProviderBusy", "Provider failure"));
    assert!(!error.body.is_empty());
    assert_eq!(error.endpoint, "/provider-error?api_key=%5BREDACTED%5D");
}

#[test]
fn a_retry_waits_for_the_backoff_or_the_server_whichever_is_longer() {
    let policy = RetryPolicy { max_attempts: 4, max_delay: Duration::from_secs(5), jitter_ratio: 0.0, ..RetryPolicy::default() };
    let fake = script("/busy", [
        Reply::new(503, ""),
        Reply::new(503, "").header("Retry-After", "3"),
        Reply::new(429, "").header("Retry-After", "3600"),
        Reply::new(200, ""),
    ]);
    fake.transport().send(&RequestOptions::idempotent().retry(policy), Request::get(url("/busy"))).unwrap();
    assert_eq!(fake.pauses(), [1, 3, 5].map(Duration::from_secs));
}

#[test]
fn a_failed_factory_sends_nothing() {
    let fake = FakeHttp::new();
    let error = fake.transport().send_with(&retrying(3), &CancelToken::new(), || None).unwrap_err();
    assert_eq!((error.network, fake.requests().len()), (Some(NetworkFailure::InvalidRequest), 0));
}

#[test]
fn responses_are_bounded_and_carry_validators() {
    let fake = script("/Items", [Reply::new(200, "12345").header("ETag", "\"v1\"").header("Last-Modified", "yesterday")]);
    let transport = fake.transport();
    let request = Request::get(url("/Items"));
    let error = transport.send(&retrying(3), request.clone().max_response_bytes(4)).unwrap_err();
    assert_eq!((error.network, fake.requests().len()), (Some(NetworkFailure::ResponseTooLarge), 1));
    let answer = transport.send(&retrying(1), request.clone().max_response_bytes(5)).unwrap();
    fake.handle(|request| (request.headers.get("if-none-match") == Some("\"v1\"")).then(|| Reply::new(304, "")));
    let again = transport.send(&retrying(1), request.validators(&answer.validators())).unwrap();
    assert!(again.is_not_modified());
    assert_eq!(fake.requests().last().unwrap().headers.get("If-Modified-Since"), Some("yesterday"));
}

#[test]
fn debug_output_hides_credentials() {
    let request = Request::post("https://tan:hunter2@media.example.test/x?token=s3cret&width=4", "hunter2 s3cret")
        .header("Authorization", "MediaBrowser Token=\"s3cret\"")
        .header("X-Emby-Token", "s3cret").header("X-Profile-Token", "s3cret").header("Accept", "text/plain");
    let shown = format!("{request:?}");
    assert!(!shown.contains("s3cret") && !shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("width=4") && shown.contains("text/plain"), "{shown}");
    let fake = script("/x", [Reply::new(302, "s3cret").header("Location", "https://a.test/?sig=s3cret").header("Set-Cookie", "s3cret")]);
    let answer = fake.transport().send(&retrying(1), Request::get(url("/x?st=s3cret"))).unwrap();
    assert!(!format!("{answer:?}").contains("s3cret"), "{answer:?}");
}
