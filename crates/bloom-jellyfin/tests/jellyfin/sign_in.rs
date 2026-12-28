use bloom_jellyfin::{JellyfinAdapter, JellyfinAuthenticator, JellyfinRequestFactory};
use bloom_models::http::HttpMethod;
use bloom_models::provider::*;
use bloom_models::secret::Secret;
use bloom_models::server_tracks::{ServerSubtitleMode, ServerTrackPreferences};
use serde_json::{Value, json};
use url::Url;

fn context() -> ProviderRequestContext {
    ProviderRequestContext {
        base_url: "https://media.example.test/".into(),
        device_id: "device-1".into(),
        ..Default::default()
    }
}

fn authorization(context: &ProviderRequestContext, endpoint: &str) -> String {
    let request = JellyfinRequestFactory
        .create_request(context, endpoint)
        .unwrap();
    request.headers.get("Authorization").unwrap().to_owned()
}

#[test]
fn the_adapter_is_native_jellyfin() {
    assert_eq!(JellyfinAdapter.provider_kind(), ProviderKind::Jellyfin);
    assert_eq!(JellyfinAdapter.protocol_mode(), ProtocolMode::Native);
}

#[test]
fn the_header_names_the_device_and_the_token() {
    let anonymous = authorization(&context(), "/System/Info");
    assert!(anonymous.starts_with("MediaBrowser ") && anonymous.contains("DeviceId=\"device-1\""));
    assert!(!anonymous.contains("Token="));

    let signed_in = ProviderRequestContext {
        access_token: Secret::new("secret-token"),
        profile_id: "silo-profile".into(),
        profile_token: Secret::new("silo-profile-token"),
        ..context()
    };
    let request = JellyfinRequestFactory
        .create_request(&signed_in, "/Users/user-1")
        .unwrap();
    assert_eq!(
        request.url.as_str(),
        "https://media.example.test/Users/user-1"
    );
    assert!(
        request
            .headers
            .get("Authorization")
            .unwrap()
            .contains("Token=\"secret-token\"")
    );
    assert!(
        request
            .headers
            .iter()
            .all(|(_, value)| !value.contains("silo-profile"))
    );
    let shown = format!("{request:?} {signed_in:?}");
    assert!(
        !shown.contains("secret-token") && !shown.contains("silo-profile-token"),
        "{shown}"
    );
}

#[test]
fn the_device_name_cannot_break_the_header() {
    let long = "a".repeat(64);
    for (name, expected) in [
        ("living-room-htpc", "living-room-htpc"),
        ("Den \"TV\", 2%", "Den%20%22TV%22%2C%202%25"),
        ("Wohnzimmer-Fernseher-ä", "Wohnzimmer-Fernseher-%C3%A4"),
        ("htpc\r\nX-Injected: 1", "htpcX-Injected%3A%201"),
        ("", "Bloom%20Device"),
        // Jellyfin decodes values, where a raw '+' would become a space.
        ("a+b=c", "a%2Bb%3Dc"),
        // The limit counts UTF-16 units and never splits a character.
        (&format!("{}📺", &long[..63]), &long[..63]),
        ("  \t ", "Bloom%20Device"),
        (&"a".repeat(80), &long),
    ] {
        let header = authorization(
            &ProviderRequestContext {
                device_name: name.into(),
                ..context()
            },
            "/System/Info",
        );
        assert!(
            header.contains(&format!("Device=\"{expected}\"")),
            "{header}"
        );
        assert!(header.contains("DeviceId=\"device-1\"") && !header.contains(['\r', '\n']));
    }
}

#[test]
fn addresses_are_normalized_and_redacted() {
    let context = ProviderRequestContext {
        base_url: "https://media.example.test///".into(),
        ..context()
    };
    let request = JellyfinRequestFactory
        .create_request(&context, "Items/item-1")
        .unwrap();
    assert_eq!(
        request.url.as_str(),
        "https://media.example.test/Items/item-1"
    );

    let redacted = |url: &str| JellyfinRequestFactory.redacted_url(&Url::parse(url).unwrap());
    let shown = redacted(
        "https://user:password@media.example.test/Items/item-1?ApiKey=secret&api_key=legacy&width=480",
    );
    assert_eq!(
        shown,
        "https://media.example.test/Items/item-1?ApiKey=[REDACTED]&api_key=[REDACTED]&width=480"
    );
    // Quick Connect's secret is exchanged for a token.
    let shown = redacted("https://jf.test/QuickConnect/Connect?secret=qc-secret");
    assert_eq!(
        shown,
        "https://jf.test/QuickConnect/Connect?secret=[REDACTED]"
    );
}

fn account(user: Value) -> ProviderAuthenticationResult {
    JellyfinAuthenticator
        .parse_session_validation_response(user.to_string().as_bytes())
        .unwrap()
}

#[test]
fn the_account_brings_playback_defaults() {
    let defaults = |configuration: Value| {
        account(json!({"Id": "user-1", "Configuration": configuration})).playback_defaults
    };
    let smart = defaults(
        json!({"AudioLanguagePreference": "jpn", "PlayDefaultAudioTrack": false,
        "SubtitleLanguagePreference": "eng", "SubtitleMode": "Smart", "RememberAudioSelections": true,
        "EnableNextEpisodeAutoPlay": true}),
    );
    let expected = ServerTrackPreferences {
        audio_language: "jpn".into(),
        play_default_audio_track: false,
        subtitle_mode: Some(ServerSubtitleMode::Auto),
        subtitle_language: "eng".into(),
        ..Default::default()
    };
    assert_eq!(smart, Some(expected));
    let mode = |mode: &str| defaults(json!({"SubtitleMode": mode})).unwrap();
    assert_eq!(
        mode("Always").subtitle_mode,
        Some(ServerSubtitleMode::Always)
    );
    assert_eq!(
        mode("OnlyForced").subtitle_mode,
        Some(ServerSubtitleMode::Forced)
    );
    assert_eq!(mode("None").subtitle_mode, Some(ServerSubtitleMode::Off));
    assert_eq!(mode("None").show_forced_subtitles, Some(false));
    // Default leaves subtitles to the file, and the file's default audio track is on unless told.
    let unset =
        defaults(json!({"SubtitleMode": "Default", "AudioLanguagePreference": ""})).unwrap();
    assert!(unset.is_empty() && unset.play_default_audio_track);
    assert_eq!(account(json!({"Id": "user-1"})).playback_defaults, None);

    let login = br#"{"AccessToken":"token-1","User":{"Id":"user-1",
        "Configuration":{"SubtitleMode":"Always","SubtitleLanguagePreference":"fre"}}}"#;
    let login = JellyfinAuthenticator.parse_login_response(login).unwrap();
    assert_eq!(login.playback_defaults.unwrap().subtitle_language, "fre");
}

#[test]
fn password_sign_in_and_validation() {
    let authenticator = JellyfinAuthenticator;
    let request = authenticator.create_login_request("Alice", "password", "");
    assert_eq!(
        (request.method, request.endpoint.as_str()),
        (HttpMethod::Post, "/Users/AuthenticateByName")
    );
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body, json!({"Username": "Alice", "Pw": "password"}));
    assert!(!format!("{request:?}").contains("Alice"));
    assert_eq!(
        authenticator.session_validation_endpoint("user-1"),
        "/Users/user-1"
    );

    let login = |body: Value| authenticator.parse_login_response(body.to_string().as_bytes());
    let result =
        login(json!({"AccessToken": "token-1", "User": {"Id": "user-1", "Name": "Alice"}}))
            .unwrap();
    assert!(result.is_valid());
    assert_eq!(result.access_token.expose(), "token-1");
    assert_eq!(
        (result.account_id.as_str(), result.username.as_str()),
        ("user-1", "Alice")
    );
    assert_eq!(result.is_administrator, None);
    assert!(!format!("{result:?}").contains("token-1"));
    let admin = json!({"AccessToken": "token-1", "User": {"Id": "user-1", "Policy": {"IsAdministrator": true}}});
    assert_eq!(login(admin).unwrap().is_administrator, Some(true));

    // A stored token counts only when the server names the same account.
    let identity = account(json!({"Id": "user-1", "Name": "Alice"}));
    assert_eq!(
        (identity.account_id.as_str(), identity.is_administrator),
        ("user-1", None)
    );
    let viewer = account(json!({"Id": "user-1", "Policy": {"IsAdministrator": false}}));
    assert_eq!(viewer.is_administrator, Some(false));
    let invalid =
        |result: Option<ProviderAuthenticationResult>| !result.unwrap_or_default().is_valid();
    assert!(invalid(
        authenticator.parse_session_validation_response(b"not-json")
    ));
    assert!(invalid(authenticator.parse_login_response(b"not-json")));
    assert!(invalid(login(
        json!({"AccessToken": "token-only", "User": {}})
    )));
    assert_eq!(
        authenticator.create_refresh_request(&Secret::new("refresh-token")),
        None
    );
}

#[test]
fn subtitle_rights_come_from_the_policy() {
    let rights = |policy| account(json!({"Id": "user-1", "Policy": policy})).can_manage_subtitles;
    assert_eq!(
        rights(json!({"EnableSubtitleManagement": true, "IsAdministrator": false})),
        Some(true)
    );
    assert_eq!(
        rights(json!({"EnableSubtitleManagement": false, "IsAdministrator": true})),
        Some(true)
    );
    assert_eq!(
        rights(json!({"EnableSubtitleManagement": false, "IsAdministrator": false})),
        Some(false)
    );
    assert_eq!(rights(json!({})), None);
}

#[test]
fn quick_connect() {
    use ProviderDeviceAuthorizationStatus as Status;
    let authenticator = JellyfinAuthenticator;
    assert_eq!(
        authenticator
            .device_authorization_capability_endpoint()
            .as_deref(),
        Some("/QuickConnect/Enabled")
    );
    let enabled = |body: &str| authenticator.parse_device_authorization_capability(body.as_bytes());
    assert_eq!(
        enabled("true\n"),
        Some(ProviderDeviceAuthorizationCapability {
            available: true,
            cancel: false
        })
    );
    assert!(!enabled("false").unwrap().available);
    assert_eq!((enabled("{}"), enabled("<html>")), (None, None));
    // The password form stays; Jellyfin reports no sign-in methods.
    assert_eq!(authenticator.sign_in_methods_endpoint(), None);

    let initiate = authenticator
        .create_device_authorization_request("Living room", "linux")
        .unwrap();
    assert_eq!(
        initiate,
        ProviderAuthenticationRequest::post("/QuickConnect/Initiate", Vec::new())
    );
    let result = |secret: &str, authenticated: bool| {
        json!({"Secret": secret, "Code": "482173", "Authenticated": authenticated}).to_string()
    };
    let started = |body: &str| authenticator.parse_device_authorization_response(body.as_bytes());
    let code = started(&result("qc-secret", false)).unwrap();
    assert!(code.is_valid());
    assert_eq!(
        (code.device_code.expose(), code.user_code.as_str()),
        ("qc-secret", "482173")
    );
    assert_eq!(
        (
            code.expires_in_seconds,
            code.interval_seconds,
            code.expires_at
        ),
        (600, 5, None)
    );
    assert!(code.verification_uri.is_empty() && code.verification_uri_complete.is_empty());
    assert!(!format!("{code:?}").contains("qc-secret"));
    for refused in [
        r#"{"Code":"482173","Authenticated":false}"#,
        r#"{"Secret":"s","Code":" "}"#,
        "true",
    ] {
        assert_eq!(started(refused), None);
    }

    let poll = authenticator
        .create_device_authorization_poll_request(&Secret::new("a+b/c"))
        .unwrap();
    assert_eq!(
        poll,
        ProviderAuthenticationRequest::get("/QuickConnect/Connect?secret=a%2Bb%2Fc")
    );
    assert!(!format!("{poll:?}").contains("a%2Bb"));
    assert_eq!(
        authenticator.create_device_authorization_poll_request(&Secret::default()),
        None
    );
    let status = |body: &str| {
        authenticator
            .parse_device_authorization_poll_response(body.as_bytes())
            .status
    };
    assert_eq!(status(&result("s", false)), Status::Pending);
    // The poll never carries tokens; the exchange does.
    assert_eq!(status(&result("s", true)), Status::Authorized);
    assert_eq!(status(&result("", true)), Status::Expired);
    assert_eq!(status(r#"{"Secret":"s"}"#), Status::Invalid);
    assert_eq!(status("nope"), Status::Invalid);

    let secret = Secret::new("qc-secret");
    assert_eq!(
        authenticator.create_device_authorization_cancel_request(&secret),
        None
    );
    let exchange = authenticator
        .create_device_authorization_exchange_request(&secret)
        .unwrap();
    assert_eq!(
        (exchange.method, exchange.endpoint.as_str()),
        (HttpMethod::Post, "/Users/AuthenticateWithQuickConnect")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&exchange.body).unwrap(),
        json!({"Secret": "qc-secret"})
    );
    assert_eq!(
        authenticator.create_device_authorization_exchange_request(&Secret::default()),
        None
    );

    // Every step names the device and has no token yet.
    for endpoint in [initiate.endpoint, poll.endpoint, exchange.endpoint] {
        let header = authorization(&context(), &endpoint);
        assert!(header.contains(r#"DeviceId="device-1""#) && header.contains(r#"Client="Bloom""#));
        assert!(!header.contains("Token="));
    }
}
