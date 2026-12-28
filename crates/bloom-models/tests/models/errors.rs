use std::time::Duration;

use bloom_models::error::{
    MAX_ERROR_RESPONSE_BYTES, is_retryable_http_status, retry_after_delay, user_message,
};
use bloom_models::jiff::Timestamp;
use bloom_models::{NetworkError, NetworkErrorKind, RetryPolicy};

#[test]
fn retry_after_is_bounded() {
    let now: Timestamp = "2026-10-21T07:27:00Z".parse().unwrap();
    let ms = Duration::from_millis;
    let after = |header, max| retry_after_delay(header, now, max);
    assert_eq!(after("7", ms(250)), Some(ms(250)));
    assert_eq!(after(" 7 ", ms(30_000)), Some(ms(7_000)));
    assert_eq!(after("99999999999999999999999", ms(250)), Some(ms(250)));
    let date = "Wed, 21 Oct 2026 07:28:00 GMT";
    assert_eq!(after(date, ms(250)), Some(ms(250)));
    assert_eq!(after(date, ms(90_000)), Some(ms(60_000)));
    assert_eq!(
        after("Wed, 21 Oct 2026 07:26:00 GMT", ms(250)),
        Some(Duration::ZERO)
    );
    for header in ["invalid", "", "-5"] {
        assert_eq!(after(header, ms(250)), None, "{header}");
    }
}

#[test]
fn only_temporary_failures_are_transient() {
    assert!(!NetworkErrorKind::Canceled.is_transient());
    assert!(!NetworkErrorKind::Tls.is_transient());
    assert!(NetworkErrorKind::Timeout.is_transient());
    let retryable: Vec<u16> = (100..600)
        .filter(|status| is_retryable_http_status(*status))
        .collect();
    assert_eq!(retryable, [408, 429, 500, 502, 503, 504]);
}

#[test]
fn backoff_doubles_within_its_bounds() {
    let policy = RetryPolicy::default();
    let ms = |attempt, random| policy.backoff_delay(attempt, random).as_millis();
    assert_eq!(
        [ms(0, 0.5), ms(1, 0.5), ms(2, 0.5), ms(5, 0.5), ms(500, 0.5)],
        [1000, 2000, 4000, 30_000, 30_000]
    );
    assert_eq!([ms(0, 0.0), ms(0, 1.0)], [800, 1200]);
    assert_eq!(ms(500, 1.0), 30_000);
}

#[test]
fn reads_provider_error_envelopes() {
    let jellyfin = NetworkError::http(
        400,
        "/Items",
        Some("application/json"),
        br#"{"Message":"Nope","ErrorCode":"E1"}"#,
    );
    assert_eq!(
        (
            jellyfin.user_message.as_str(),
            jellyfin.provider_error_code.as_str()
        ),
        ("Nope", "E1")
    );

    let body = br#"{"type":"https://silo.test/problems/session_expired","title":"T","detail":"Session ended"}"#;
    let problem = NetworkError::http(
        410,
        "/x",
        Some("application/problem+json; charset=utf-8"),
        body,
    );
    assert_eq!(problem.provider_error_code, "session_expired");
    assert_eq!(problem.technical_details, "session_expired");
    assert_eq!(problem.user_message, "Session ended");
    // The same body as plain JSON is no problem document.
    let plain = NetworkError::http(410, "/x", Some("application/json"), body);
    assert_eq!(plain.provider_error_code, "");
    assert_eq!(
        plain.user_message,
        "Network error occurred. Please try again."
    );

    let large = NetworkError::http(503, "/x", None, &vec![b'x'; MAX_ERROR_RESPONSE_BYTES + 1]);
    assert_eq!(large.response_body.len(), MAX_ERROR_RESPONSE_BYTES);
    assert!(large.is_retryable());
}

#[test]
fn error_debug_hides_the_response_body() {
    let error = NetworkError::http(500, "/x", None, b"token=secret-token");
    assert!(!format!("{error:?} {error}").contains("secret-token"));
}

#[test]
fn messages_name_the_cause() {
    let status = |code| user_message(NetworkErrorKind::Http, Some(code));
    assert_eq!(status(504), "Request timed out. Please try again.");
    assert_eq!(status(429), "The server is busy. Please try again shortly.");
    assert_eq!(
        status(502),
        "The server is temporarily unavailable. Please try again."
    );
    assert_eq!(
        status(401),
        "Authentication failed. Please check your credentials."
    );
    assert_eq!(status(404), "Requested content not found.");
    assert_eq!(
        user_message(NetworkErrorKind::HostNotFound, None),
        "Server not found. Check your network connection."
    );
}
