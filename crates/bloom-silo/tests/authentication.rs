//! Ports of the wire cases of `tests/SiloAuthenticationTest.cpp`.

use bloom_models::HttpMethod;
use bloom_models::provider::{
    ProviderAuthenticator, ProviderDeviceAuthorizationStatus as Status,
    ProviderProfileAuthenticationResult, ProviderRequestContext, ProviderRequestFactory,
};
use bloom_models::secret::Secret;
use bloom_silo::{SiloAuthenticationFailure, SiloAuthenticator, SiloRequestFactory};
use serde_json::{Value, json};
use url::Url;

fn body(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

fn bytes(value: Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

fn context() -> ProviderRequestContext {
    ProviderRequestContext {
        base_url: "https://silo.example.test".into(),
        access_token: "stale-access-token".into(),
        profile_id: "profile-1".into(),
        profile_token: "stale-profile-token".into(),
        ..ProviderRequestContext::default()
    }
}

#[test]
fn request_factory_builds_native_headers_and_redacts_secrets() {
    let context = ProviderRequestContext {
        base_url: "https://silo.example.test///".into(),
        access_token: "access-secret".into(),
        profile_id: "profile-1".into(),
        profile_token: "profile-secret".into(),
        client_name: "Bloom Test".into(),
        client_version: "1.2.3".into(),
        device_id: "device-1".into(),
        device_name: "Living Room".into(),
        device_platform: "linux".into(),
    };
    let request = SiloRequestFactory
        .create_request(&context, "api/v2/profiles")
        .unwrap();
    assert_eq!(
        request.url.as_str(),
        "https://silo.example.test/api/v2/profiles"
    );
    for (name, value) in [
        ("Authorization", "Bearer access-secret"),
        ("X-Profile-Id", "profile-1"),
        ("X-Profile-Token", "profile-secret"),
        ("X-Silo-Client", "Bloom Test"),
        ("X-Silo-Client-Version", "1.2.3"),
        ("X-Silo-Device-Id", "device-1"),
        ("X-Silo-Device-Name", "Living Room"),
        ("X-Silo-Device-Platform", "linux"),
        ("Content-Type", "application/json"),
        ("Accept", "application/json"),
    ] {
        assert_eq!(request.headers.get(name), Some(value), "{name}");
    }
    assert_eq!(request.headers.get("User-Agent"), None);

    let redacted = SiloRequestFactory.redacted_url(
        &Url::parse(
            "https://user:password@silo.example.test/api/v2/\
             items?access_token=access-secret&profile_token=profile-secret&q=title",
        )
        .unwrap(),
    );
    for secret in ["access-secret", "profile-secret", "user", "password"] {
        assert!(!redacted.contains(secret), "{redacted}");
    }
    assert!(redacted.contains("q=title"));
}

#[test]
fn redaction_reads_encoded_names_and_keeps_other_bytes() {
    let redact = |url: &str| SiloRequestFactory.redacted_url(&Url::parse(url).unwrap());
    assert_eq!(
        redact("https://h.test/a%2Fb?%53T=x&X-Amz-Signature=1=2&n=%2f&st&w=1#f"),
        "https://h.test/a%2Fb?%53T=%5BREDACTED%5D&X-Amz-Signature=%5BREDACTED%5D&n=%2f&st&w=1#f"
    );
    assert_eq!(redact("https://h.test/a"), "https://h.test/a");
}

#[test]
fn endpoints_resolve_below_the_base_path_and_credentials_stay_on_the_origin() {
    let mut context = context();
    context.base_url = " https://silo.example.test/media/ ".into();
    let url = |endpoint: &str| {
        SiloRequestFactory
            .create_request(&context, endpoint)
            .map(|request| request.url.to_string())
    };
    assert_eq!(
        url("/api/v2/catalog/items/a%2Fb").as_deref(),
        Some("https://silo.example.test/media/api/v2/catalog/items/a%2Fb")
    );
    assert_eq!(url("/api/v2/%zz"), None);

    // The default port is the same origin; another host or scheme is not.
    for (endpoint, authorized) in [
        ("https://SILO.example.test:443/api/v2/x", true),
        ("http://silo.example.test/api/v2/x", false),
        ("https://cdn.example.test/api/v2/x", false),
    ] {
        let request = SiloRequestFactory
            .create_request(&context, endpoint)
            .unwrap();
        assert_eq!(
            request.headers.get("Authorization").is_some(),
            authorized,
            "{endpoint}"
        );
        assert_eq!(request.headers.get("X-Profile-Token").is_some(), authorized);
    }
    context.base_url.clear();
    assert!(
        SiloRequestFactory
            .create_request(&context, "/health")
            .is_none()
    );
}

#[test]
fn authentication_endpoints_never_receive_bearer_authentication() {
    let context = context();
    for endpoint in ["/api/v2/auth/login", "/api/v2/auth/refresh", "/health"] {
        let request = SiloRequestFactory
            .create_request(&context, endpoint)
            .unwrap();
        for header in ["Authorization", "X-Profile-Id", "X-Profile-Token"] {
            assert_eq!(request.headers.get(header), None, "{endpoint} {header}");
        }
    }
}

#[test]
fn profile_verification_never_receives_stale_profile_headers() {
    let request = SiloRequestFactory
        .create_request(&context(), "/api/v2/profiles/new-profile/verify-pin")
        .unwrap();
    assert_eq!(
        request.headers.get("Authorization"),
        Some("Bearer stale-access-token")
    );
    assert_eq!(request.headers.get("X-Profile-Id"), None);
    assert_eq!(request.headers.get("X-Profile-Token"), None);
}

#[test]
fn authenticator_builds_and_parses_login_and_refresh_contracts() {
    let login = SiloAuthenticator.create_login_request("Alice", "password", "");
    assert_eq!(login.endpoint, "/api/v2/auth/login");
    assert_eq!(login.method, HttpMethod::Post);
    // The chosen media provider is not a sign-in provider, so none is named.
    assert_eq!(
        body(&login.body),
        json!({ "username": "Alice", "password": "password" })
    );
    let with_provider = SiloAuthenticator.create_login_request("Alice", "password", " ldap ");
    assert_eq!(body(&with_provider.body)["provider"], "ldap");

    let result = SiloAuthenticator
        .parse_login_response(
            br#"{"access_token":"access-1","refresh_token":"refresh-1","expires_in":900,"user":{"id":"42","username":"Alice"}}"#,
        )
        .unwrap();
    assert!(result.is_valid());
    assert_eq!(result.access_token.expose(), "access-1");
    assert_eq!(result.refresh_token.expose(), "refresh-1");
    assert_eq!(result.account_id, "42");
    assert_eq!(result.username, "Alice");
    assert_eq!(result.expires_in_seconds, Some(900));

    let refresh = SiloAuthenticator
        .create_refresh_request(&"refresh-1".into())
        .unwrap();
    assert_eq!(refresh.endpoint, "/api/v2/auth/refresh");
    assert_eq!(body(&refresh.body), json!({ "refresh_token": "refresh-1" }));

    let result = SiloAuthenticator
        .parse_refresh_response(
            br#"{"access_token":"access-2","refresh_token":"refresh-2","expires_in":1800}"#,
        )
        .unwrap();
    assert_eq!(result.access_token.expose(), "access-2");
    assert_eq!(result.refresh_token.expose(), "refresh-2");
    assert_eq!(result.expires_in_seconds, Some(1800));
}

#[test]
fn authenticator_rejects_malformed_and_incomplete_responses() {
    for response in [
        "not-json",
        r#"{"access_token":"access-1","refresh_token":"refresh-1","expires_in":0,"user":{"id":"42","username":"Alice"}}"#,
        r#"{"access_token":"access-1","expires_in":900,"user":{"id":"42","username":"Alice"}}"#,
        r#"{"access_token":"access-1","refresh_token":"refresh-1","expires_in":900,"user":{"id":42,"username":"Alice"}}"#,
    ] {
        assert!(
            SiloAuthenticator
                .parse_login_response(response.as_bytes())
                .is_none(),
            "{response}"
        );
    }
    assert!(
        SiloAuthenticator
            .parse_profile_login_response(br#"{"valid":true}"#)
            .is_none()
    );

    let retained = SiloAuthenticator
        .parse_refresh_response(br#"{"access_token":"access-2","expires_in":1800}"#)
        .unwrap();
    assert_eq!(retained.access_token.expose(), "access-2");
    assert!(retained.refresh_token.is_empty());
    assert!(retained.is_valid_refresh());
    assert!(
        SiloAuthenticator
            .parse_refresh_response(
                br#"{"access_token":"access-2","refresh_token":"","expires_in":1800}"#
            )
            .is_none()
    );
    assert!(
        SiloAuthenticator
            .create_refresh_request(&Secret::default())
            .is_none()
    );

    let failure = |code: &str| {
        SiloAuthenticator
            .parse_error_response(&bytes(json!({
                "type": format!("https://siloserver.org/docs/api/v2/problems/{code}"),
                "title": code, "status": 401, "detail": "Details",
                "instance": "urn:silo:request:test"
            })))
            .unwrap()
            .failure
    };
    assert_eq!(
        failure("invalid_credentials"),
        SiloAuthenticationFailure::InvalidCredentials
    );
    assert_eq!(
        failure("session_revoked"),
        SiloAuthenticationFailure::SessionRevoked
    );
}

#[test]
fn problem_envelopes_ignore_extensions_and_unknown_types() {
    let mut problem = json!({
        "type": "https://siloserver.org/docs/api/v2/problems/future_problem",
        "title": "Future problem", "status": 429, "detail": "Wait before trying again",
        "instance": "urn:silo:request:test", "future_extension": [1, 2]
    });
    let parsed = SiloAuthenticator
        .parse_error_response(&bytes(problem.clone()))
        .unwrap();
    assert_eq!(parsed.failure, SiloAuthenticationFailure::Other);
    assert_eq!(parsed.code, "future_problem");
    assert_eq!(parsed.message, "Wait before trying again");
    assert_eq!(
        SiloAuthenticator
            .parse_error_response(br#"{"error":"invalid_token","message":"old envelope"}"#),
        None
    );
    problem["type"] = json!(42);
    assert_eq!(
        SiloAuthenticator.parse_error_response(&bytes(problem)),
        None
    );
}

#[test]
fn authenticator_distinguishes_incorrect_and_valid_profile_pins() {
    let request = SiloAuthenticator
        .create_profile_login_request("profile/one", &"1234".into())
        .unwrap();
    assert_eq!(
        request.endpoint,
        "/api/v2/profiles/profile%2Fone/verify-pin"
    );
    assert_eq!(request.profile_id, "profile/one");
    assert_eq!(body(&request.body), json!({ "pin": "1234" }));
    assert!(
        SiloAuthenticator
            .create_profile_login_request("p", &Secret::default())
            .is_none()
    );

    assert_eq!(
        SiloAuthenticator.parse_profile_login_response(br#"{"valid":false}"#),
        Some(ProviderProfileAuthenticationResult::IncorrectPin)
    );
    assert_eq!(
        SiloAuthenticator
            .parse_profile_login_response(br#"{"valid":true,"profile_token":"profile-token-1"}"#),
        Some(ProviderProfileAuthenticationResult::Accepted {
            profile_token: "profile-token-1".into()
        })
    );
}

#[test]
fn session_validation_needs_the_authorization_fields() {
    assert_eq!(
        SiloAuthenticator.session_validation_endpoint("42"),
        "/api/v2/account/me"
    );
    let account = json!({ "id": "42", "username": "Alice", "role": "user",
        "permissions": ["a"], "download_allowed": false });
    let result = SiloAuthenticator
        .parse_session_validation_response(&bytes(account.clone()))
        .unwrap();
    assert_eq!(
        (result.account_id.as_str(), result.username.as_str()),
        ("42", "Alice")
    );
    for (key, value) in [
        ("role", json!(null)),
        ("permissions", json!([1])),
        ("download_allowed", json!("no")),
    ] {
        let mut broken = account.clone();
        broken[key] = value;
        assert!(
            SiloAuthenticator
                .parse_session_validation_response(&bytes(broken))
                .is_none(),
            "{key}"
        );
    }
}

fn device_capability(state: &str) -> Vec<u8> {
    bytes(
        json!({ "state": state, "protocol_versions": [2], "cancel": true, "opened_signal": true,
        "remote_playback_handoff": true, "jellyfin_quick_connect": true, "revision": "r1" }),
    )
}

fn device_poll(status: &str, opened: bool) -> Vec<u8> {
    bytes(
        json!({ "status": status, "poll_after": 1, "opened": opened, "profile_id": "",
        "profile_token": "", "temporary": false }),
    )
}

fn device_approved(temporary: bool) -> Vec<u8> {
    bytes(
        json!({ "status": "approved", "poll_after": 1, "opened": true, "profile_id": "p1",
        "profile_token": "pt", "temporary": temporary,
        "tokens": { "access_token": "access-1", "refresh_token": "refresh-1", "expires_in": 900,
            "user": { "id": "42", "username": "Alice" } } }),
    )
}

#[test]
fn authenticator_builds_and_parses_device_authorization_contracts() {
    let auth = SiloAuthenticator;
    assert_eq!(
        auth.device_authorization_capability_endpoint().as_deref(),
        Some("/api/v2/auth/device/capability")
    );
    let capability = auth
        .parse_device_authorization_capability(&device_capability("available"))
        .unwrap();
    assert!(capability.available && capability.cancel);
    assert!(
        !auth
            .parse_device_authorization_capability(&device_capability("disabled"))
            .unwrap()
            .available
    );
    assert!(auth.parse_device_authorization_capability(b"{}").is_none());

    assert_eq!(
        auth.sign_in_methods_endpoint().as_deref(),
        Some("/api/v2/auth/providers")
    );
    let methods = auth
        .parse_sign_in_methods(&bytes(json!({ "password_login": false, "items": [
            { "id": "sso", "display_name": "Company SSO", "mode": "oauth", "default": true }] })))
        .unwrap();
    assert_eq!(methods.password_sign_in, Some(false));
    assert!(
        auth.parse_sign_in_methods(br#"{"password_login":true}"#)
            .is_none()
    );

    let start = auth
        .create_device_authorization_request("Living room", "linux")
        .unwrap();
    assert_eq!(start.endpoint, "/api/v2/auth/device/start");
    assert_eq!(
        body(&start.body),
        json!({ "device_name": "Living room", "device_platform": "linux" })
    );
    let long = auth
        .create_device_authorization_request(&"a".repeat(200), "")
        .unwrap();
    assert_eq!(body(&long.body), json!({ "device_name": "a".repeat(128) }));

    let started = auth
        .parse_device_authorization_response(&bytes(json!({
            "device_code": "device-secret", "user_code": "4821-7730", "match_code": "warm pony",
            "verification_uri": "https://silo.example.test/activate",
            "verification_uri_complete": "https://silo.example.test/activate?code=48217730",
            "expires_at": "2026-01-02T03:14:05.678Z", "expires_in": 900, "interval": 1,
            "device_name": "tv", "device_platform": "linux", "client_purpose": "device_login",
            "temporary": false })))
        .unwrap();
    assert_eq!(started.device_code.expose(), "device-secret");
    assert_eq!(started.user_code, "4821-7730");
    assert_eq!(
        started.verification_uri_complete,
        "https://silo.example.test/activate?code=48217730"
    );
    assert_eq!(started.expires_in_seconds, 900);
    assert_eq!(started.interval_seconds, 1);
    assert!(started.expires_at.is_some());
    assert!(
        auth.parse_device_authorization_response(
            br#"{"device_code":"d","user_code":"1","verification_uri":"javascript:void","expires_in":900,"interval":5}"#
        )
        .is_none()
    );

    let poll = auth
        .create_device_authorization_poll_request(&"device-secret".into())
        .unwrap();
    assert_eq!(poll.endpoint, "/api/v2/auth/device/poll");
    assert_eq!(body(&poll.body), json!({ "device_code": "device-secret" }));
    assert!(
        auth.create_device_authorization_poll_request(&Secret::default())
            .is_none()
    );
    assert_eq!(
        auth.create_device_authorization_cancel_request(&"device-secret".into())
            .unwrap()
            .endpoint,
        "/api/v2/auth/device/cancel"
    );

    let parse = |response: &[u8]| auth.parse_device_authorization_poll_response(response);
    let pending = parse(&device_poll("pending", true));
    assert_eq!(pending.status, Status::Pending);
    assert!(pending.opened);
    assert_eq!(pending.poll_after_seconds, Some(1));
    for (status, expected) in [
        ("denied", Status::Denied),
        ("expired", Status::Expired),
        ("consumed", Status::Consumed),
        ("canceled", Status::Canceled),
        ("unknown", Status::Invalid),
        // Approval without a valid token pair is malformed, never a success.
        ("approved", Status::Invalid),
    ] {
        assert_eq!(parse(&device_poll(status, false)).status, expected);
    }
    let approved = |temporary| match parse(&device_approved(temporary)).status {
        Status::Approved(tokens) => tokens,
        other => panic!("{other:?}"),
    };
    let full = approved(false);
    assert!(full.is_valid());
    assert_eq!(full.refresh_token.expose(), "refresh-1");
    assert_eq!(full.expires_in_seconds, Some(900));
    assert!(full.profile_id.is_empty() && full.profile_token.is_empty());
    let temporary = approved(true);
    assert_eq!(temporary.profile_id, "p1");
    assert_eq!(temporary.profile_token.expose(), "pt");

    // The device's own pairing operations never carry stale bearer or profile headers.
    let mut context = context();
    context.device_name = "Living room".into();
    for path in [
        "/api/v2/auth/device/start",
        "/api/v2/auth/device/poll",
        "/api/v2/auth/device/cancel",
        "/api/v2/auth/device/capability",
    ] {
        let request = SiloRequestFactory.create_request(&context, path).unwrap();
        for header in ["Authorization", "X-Profile-Id", "X-Profile-Token"] {
            assert_eq!(request.headers.get(header), None, "{path} {header}");
        }
        assert_eq!(
            request.headers.get("X-Silo-Device-Name"),
            Some("Living room")
        );
        assert_eq!(
            request.headers.get("User-Agent").is_some(),
            path.ends_with("poll")
        );
    }
    // Approving stays an authenticated operation.
    let approve = SiloRequestFactory
        .create_request(&context, "/api/v2/auth/device/approve")
        .unwrap();
    assert_eq!(
        approve.headers.get("Authorization"),
        Some("Bearer stale-access-token")
    );
}

#[test]
fn debug_output_hides_credentials() {
    let login = SiloAuthenticator.create_login_request("Alice", "hunter2", "");
    let tokens = SiloAuthenticator.parse_device_authorization_poll_response(&device_approved(true));
    let request = SiloRequestFactory
        .create_request(&context(), "/api/v2/profiles")
        .unwrap();
    let shown = format!("{login:?} {tokens:?} {request:?} {:?}", context());
    for secret in ["hunter2", "access-1", "refresh-1", "stale-", "\"pt\""] {
        assert!(!shown.contains(secret), "{secret} in {shown}");
    }
}
