//! Ports the service cases of `tests/SiloAuthenticationTest.cpp`.

mod support;

use std::sync::{Arc, Barrier, Mutex};

use bloom_config::security::CredentialKind;
use bloom_http::{Method, RequestOptions, UnauthorizedPolicy};
use bloom_models::provider::ProviderKind;
use bloom_services::auth::{ApiRequest, Attempt, DeviceSignInState, SignIn, SignInOptionsState, SignInStep};
use bloom_services::{AuthEvent, ServiceError};
use serde_json::{Value, json};
use std::time::Duration;
use support::*;

const EXPIRED: AuthEvent = AuthEvent::SessionExpired { after_playback: false };

fn expiring() -> RequestOptions {
    RequestOptions::default().unauthorized(UnauthorizedPolicy::ExpireSession)
}

#[test]
fn an_explicit_silo_choice_does_not_become_an_auth_provider() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    queue.reply(200, SILO_LOGIN).reply(200, ONE_PROFILE);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    assert_eq!(app.auth.sign_in(SILO, "Alice", &"password".into()), Ok(SignIn::Done));
    assert!(app.auth.is_authenticated());
    assert_eq!(body_of(&queue.requests()[0]), json!({"username": "Alice", "password": "password"}));
}

#[test]
fn the_account_is_published_before_the_authenticated_step() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    queue.reply(200, SILO_LOGIN).reply(200, ONE_PROFILE);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    app.clear_events();
    app.auth.sign_in(SILO, "Alice", &"password".into()).unwrap();
    let events = app.events();
    let step = events.iter().position(|event| *event == AuthEvent::StepChanged(SignInStep::Authenticated)).unwrap();
    assert_eq!(events[step - 1], AuthEvent::AccountChanged);
    let id = app.auth.active_connection().unwrap().connection_id;
    assert_eq!(events[step + 1], AuthEvent::SignedIn { connection_id: id });
}

#[test]
fn a_refused_request_renews_and_repeats_exactly_once() {
    let (queue, app) = silo_app();
    queue.reply(401, problem(401, "invalid_token"));
    queue.reply(200, r#"{"access_token":"access-2","refresh_token":"refresh-2","expires_in":1800}"#);
    queue.reply(401, problem(401, "invalid_token"));
    let error = app.auth.active().unwrap().send(&expiring(), &ApiRequest::get("/api/v2/protected")).unwrap_err();
    assert_eq!(error.http_status(), Some(401));
    assert_eq!(app.count(&EXPIRED), 1);

    let requests = queue.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(header_of(&requests[0], "Authorization"), "Bearer access-1");
    assert_eq!(path_of(&requests[1]), "/api/v2/auth/refresh");
    assert_eq!(requests[1].headers.get("Authorization"), None);
    assert_eq!(body_of(&requests[1])["refresh_token"], "refresh-1");
    assert_eq!(header_of(&requests[2], "Authorization"), "Bearer access-2");
}

#[test]
fn an_unreachable_refresh_keeps_the_session() {
    let (queue, app) = silo_app();
    queue.reply(401, problem(401, "invalid_token")).reply(503, "");
    let error = app.auth.active().unwrap().send(&expiring(), &ApiRequest::get("/api/v2/protected")).unwrap_err();
    assert_eq!(app.count(&EXPIRED), 0);
    assert!(app.auth.is_authenticated());
    assert!(matches!(error, ServiceError::Request(_)));
    assert_eq!(error.http_status(), None);
    assert_eq!(path_of(&queue.last()), "/api/v2/auth/refresh");
}

/// Two requests that both get their 401 before either renews.
fn send_two(app: &App) -> Vec<Result<(), ServiceError>> {
    let ready = Arc::new(Barrier::new(2));
    let send = |path: &'static str| {
        let (session, ready) = (app.auth.active().unwrap(), ready.clone());
        std::thread::spawn(move || {
            ready.wait();
            session.send(&expiring(), &ApiRequest::get(path)).map(|_| ())
        })
    };
    let running = [send("/api/v2/first"), send("/api/v2/second")];
    running.into_iter().map(|thread| thread.join().unwrap()).collect()
}

/// Refuses `access-1`, holding the first answer back until both requests have arrived.
fn refuse_first_token(app: &App, refresh: (u16, String)) {
    let both = Arc::new(Barrier::new(2));
    app.http.handle(move |request| {
        Some(match (path_of(request).as_str(), token_of(request).as_str()) {
            ("/api/v2/auth/refresh", _) => answer(refresh.0, refresh.1.as_str()),
            (_, "access-1") => {
                both.wait();
                answer(401, problem(401, "invalid_token"))
            }
            _ => answer(200, r#"{"ok":true}"#),
        })
    });
}

#[test]
fn concurrent_refused_requests_share_one_refresh() {
    let (_queue, app) = silo_app();
    let renewed = json!({"access_token": "access-2", "refresh_token": "refresh-2", "expires_in": 1800});
    refuse_first_token(&app, (200, renewed.to_string()));
    assert_eq!(send_two(&app), [Ok(()), Ok(())]);
    let requests = app.http.requests();
    assert_eq!(requests.iter().filter(|request| path_of(request) == "/api/v2/auth/refresh").count(), 1);
    assert_eq!(requests.len(), 5);
    assert_eq!(header_of(requests.last().unwrap(), "Authorization"), "Bearer access-2");
}

#[test]
fn a_failed_shared_refresh_expires_the_session_once() {
    let (_queue, app) = silo_app();
    refuse_first_token(&app, (401, problem(401, "invalid_token")));
    assert!(send_two(&app).iter().all(|answer| answer.as_ref().is_err_and(|error| error.http_status() == Some(401))));
    let requests = app.http.requests();
    assert_eq!(requests.iter().filter(|request| path_of(request) == "/api/v2/auth/refresh").count(), 1);
    assert_eq!(requests.len(), 3);
    assert_eq!(app.count(&EXPIRED), 1);
}

#[test]
fn an_expiry_during_playback_waits_for_its_end() {
    let (queue, app) = silo_app();
    queue.reply(401, "").reply(401, "");
    let options = RequestOptions::default().unauthorized(UnauthorizedPolicy::DeferSessionExpiry);
    app.auth.active().unwrap().send(&options, &ApiRequest::get("/api/v2/protected")).unwrap_err();
    assert_eq!(app.count(&EXPIRED), 0);
    app.auth.check_pending_expiry();
    app.auth.check_pending_expiry();
    assert_eq!(app.count(&AuthEvent::SessionExpired { after_playback: true }), 1);
}

#[test]
fn a_profile_token_belongs_to_the_choice_and_goes_on_a_switch() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    let locked = ONE_PROFILE.replace(r#""has_pin":false"#, r#""has_pin":true"#);
    queue.reply(200, SILO_LOGIN).reply(200, locked);
    assert_eq!(app.auth.sign_in(SILO, "Alice", &"password".into()), Ok(SignIn::EnterPin));
    assert_eq!(app.auth.step(), SignInStep::Pin);
    assert_eq!(app.auth.active().unwrap_err(), ServiceError::NotSignedIn);

    queue.reply(200, r#"{"valid":false}"#);
    let error = app.auth.verify_pin("profile-1", &"0000".into()).unwrap_err();
    assert_eq!(error.user_message(), "Invalid profile PIN");
    assert_eq!(app.auth.step(), SignInStep::Pin);

    queue.reply(200, r#"{"valid":true,"profile_token":"profile-token-1"}"#);
    assert_eq!(app.auth.verify_pin("profile-1", &"1234".into()), Ok(SignIn::Done));
    let session = app.auth.active().unwrap();
    queue.reply(200, "{}").reply(200, "{}");
    session.send(&RequestOptions::default(), &ApiRequest::get("/api/v2/catalog")).unwrap();
    let chosen = queue.last();
    assert_eq!(header_of(&chosen, "Authorization"), "Bearer access-1");
    assert_eq!(header_of(&chosen, "X-Profile-Id"), "profile-1");
    assert_eq!(header_of(&chosen, "X-Profile-Token"), "profile-token-1");
    let id = session.id().to_owned();
    assert_eq!(app.stored(&id, CredentialKind::ProfileToken), "profile-token-1");

    queue.clear();
    queue.reply(503, "");
    app.auth.switch_profile().unwrap_err();
    let after = queue.last();
    assert_eq!(header_of(&after, "Authorization"), "Bearer access-1");
    assert_eq!(after.headers.get("X-Profile-Id"), None);
    assert_eq!(after.headers.get("X-Profile-Token"), None);
    assert_eq!(app.auth.step(), SignInStep::Profile);
    assert_eq!(app.stored(&id, CredentialKind::ProfileToken), "");
    // What held the old profile's session cannot act for the next one.
    let sent = queue.requests().len();
    let stale = session.send(&RequestOptions::default(), &ApiRequest::get("/api/v2/catalog"));
    assert_eq!((stale.unwrap_err(), queue.requests().len()), (ServiceError::SessionChanged, sent));
}

#[test]
fn leaving_a_profile_leaves_nobody_signed_in_on_the_way() {
    let (queue, app) = silo_app();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (auth, notes) = (app.auth.clone(), seen.clone());
    let _heard = app.auth.events().subscribe(move |_| lock(&notes).push(auth.active().is_ok()));
    queue.reply(503, "");
    app.auth.switch_profile().unwrap_err();
    let seen = lock(&seen);
    assert!(!seen.is_empty() && !seen.contains(&true), "{seen:?}");
    let id = app.auth.config().connections()[0].connection_id.clone();
    assert_eq!(app.auth.session(&id).err(), Some(ServiceError::NotSignedIn), "nor by its name");
}

const TWO_SESSIONS: &str = r#"{"items":[{"id":"session-current","device_name":"Living Room","ip_address":"192.0.2.1","created_at":"2026-08-01T10:00:00Z","expires_at":"2026-08-08T10:00:00Z","is_current":true},{"id":"session-revoked","device_name":"Bedroom","ip_address":"192.0.2.2","created_at":"2026-07-01T10:00:00Z","expires_at":"2026-07-08T10:00:00Z","revoked_at":"2026-07-02T10:00:00Z","is_current":false}]}"#;
const ONE_SESSION: &str = r#"{"items":[{"id":"session-current","device_name":"Living Room","is_current":true}]}"#;

#[test]
fn loads_revoked_sessions_and_revokes() {
    let (queue, app) = silo_app();
    queue.reply(200, TWO_SESSIONS);
    let sessions = app.auth.load_auth_sessions().unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[1].id, "session-revoked");
    assert!(sessions[1].revoked_at.is_some());
    let load = &queue.requests()[0];
    assert_eq!((load.method, path_of(load).as_str()), (Method::Get, "/api/v2/auth/sessions"));
    assert_eq!(header_of(load, "Authorization"), "Bearer access-1");

    queue.reply(204, "").reply(200, ONE_SESSION);
    app.auth.revoke_auth_session("session-revoked").unwrap();
    assert_eq!(app.auth.auth_sessions().len(), 1);
    let revoke = &queue.requests()[1];
    assert_eq!((revoke.method, path_of(revoke).as_str()), (Method::Delete, "/api/v2/auth/sessions/session-revoked"));
    assert_eq!(header_of(revoke, "Authorization"), "Bearer access-1");

    queue.reply(204, "");
    app.auth.revoke_auth_session("session-current").unwrap();
    assert!(!app.auth.is_authenticated());
    assert_eq!(app.count(&AuthEvent::SignedOut), 1);
}

#[test]
fn a_failed_session_load_keeps_the_known_list() {
    let (queue, app) = silo_app();
    queue.reply(200, ONE_SESSION).reply(400, problem(400, "invalid_request"));
    app.auth.load_auth_sessions().unwrap();
    let error = app.auth.load_auth_sessions().unwrap_err();
    assert_eq!(error.user_message(), "Unable to load authentication sessions: Detail of invalid_request");
    assert_eq!(app.auth.auth_sessions().len(), 1);
    assert_eq!(app.auth.auth_sessions()[0].id, "session-current");
}

#[test]
fn a_refresh_without_rotation_keeps_the_old_token() {
    let (queue, app) = silo_app();
    let session = app.auth.active().unwrap();
    for access in ["access-2", "access-3"] {
        queue.reply(401, problem(401, "invalid_token"));
        queue.reply(200, format!(r#"{{"access_token":"{access}","expires_in":1800}}"#));
        queue.reply(200, r#"{"ok":true}"#);
        session.send(&expiring(), &ApiRequest::get("/api/v2/protected")).unwrap();
    }
    let refreshes: Vec<_> =
        queue.requests().into_iter().filter(|request| path_of(request) == "/api/v2/auth/refresh").collect();
    assert_eq!(refreshes.len(), 2);
    assert!(refreshes.iter().all(|request| body_of(request)["refresh_token"] == "refresh-1"));
    assert_eq!(app.stored(session.id(), CredentialKind::RefreshToken), "refresh-1");
    assert_eq!(app.stored(session.id(), CredentialKind::AccessToken), "access-3");
}

#[test]
fn no_profiles_after_a_switch_is_an_error_in_the_authenticated_step() {
    let (queue, app) = silo_app();
    queue.reply(200, r#"{"profiles": []}"#);
    let error = app.auth.switch_profile().unwrap_err();
    assert_eq!(error.user_message(), "No profiles are available for this account.");
    assert_eq!(app.auth.step(), SignInStep::Authenticated);
}

#[test]
fn restoring_refuses_another_accounts_answer_but_keeps_the_sign_in() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    let saved = connection(ProviderKind::Silo, "silo", "silo.example.test", "42");
    app.save(&saved, "stale-access", "", true);
    queue.reply(200, r#"{"id":"43","username":"Bob","role":"user","permissions":[],"download_allowed":true}"#);
    let error = app.auth.restore().unwrap_err();
    assert!(error.user_message().starts_with("The server answered for another account."), "{error}");
    assert!(!app.auth.is_authenticated());
    assert_eq!(app.config.active_connection().unwrap().connection_id, "silo");
    let requests = queue.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(path_of(&requests[0]), "/api/v2/account/me");
    assert_eq!(app.stored("silo", CredentialKind::AccessToken), "stale-access");
}

#[test]
fn a_bare_address_falls_back_to_http_when_https_is_unreachable() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    queue.push(unreachable()).reply(200, SILO_LOGIN).reply(200, ONE_PROFILE);
    app.auth.sign_in("silo.example.test:8096/", "Alice", &"password".into()).unwrap();
    assert_eq!(app.auth.active_connection().unwrap().base_url, "http://silo.example.test:8096");
    let schemes: Vec<_> = queue.requests().iter().take(2).map(|request| url_of(request).scheme().to_owned()).collect();
    assert_eq!(schemes, ["https", "http"]);
}

#[test]
fn a_bare_address_stays_on_https_once_the_server_answers() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    queue.reply(401, "");
    let error = app.auth.sign_in("silo.example.test", "Alice", &"wrong".into()).unwrap_err();
    assert_eq!(error.user_message(), "Invalid username or password");
    assert_eq!(error.http_status(), Some(401));
    assert_eq!(queue.requests().len(), 1);
    assert!(queue.last().url.starts_with("https://"));
}

#[test]
fn a_typed_https_is_never_downgraded() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    queue.push(unreachable());
    let error = app.auth.sign_in(SILO, "Alice", &"password".into()).unwrap_err();
    assert!(error.user_message().starts_with("Authentication failed: "), "{error}");
    assert_eq!(queue.requests().len(), 1);
}

#[test]
fn detection_tells_silo_from_jellyfin() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    queue.reply(200, "ok").reply(200, "ok").reply(200, SYSTEM_INFO);
    queue.reply(200, SILO_LOGIN).reply(200, ONE_PROFILE);
    app.auth.sign_in(SILO, "Alice", &"password".into()).unwrap();
    let saved = app.auth.active_connection().unwrap();
    assert_eq!(saved.provider_kind, ProviderKind::Silo);
    assert_eq!(saved.capabilities["profiles"], json!(true));
    assert_eq!(saved.capabilities["next_up_options"], json!(false));

    queue.clear();
    queue.http.clear_requests();
    queue.push(unreachable()).reply(404, "Not Found");
    queue.reply(200, r#"{"AccessToken":"jf","ServerId":"s","User":{"Id":"user-1","Name":"Alice"}}"#);
    app.auth.sign_in("jellyfin.example.test", "Alice", &"password".into()).unwrap();
    let saved = app.auth.active_connection().unwrap();
    assert_eq!(
        (saved.provider_kind, saved.base_url.as_str()),
        (ProviderKind::Jellyfin, "http://jellyfin.example.test")
    );
    assert_eq!(saved.profile_id, "user-1");
    assert_eq!(queue.requests().len(), 3);
}

// ---------------------------------------------------------------------------------------------
// Signing in with a code.

const SYSTEM_INFO: &str = r#"{"api_major":2,"links":{}}"#;
const POLL: &str = "/api/v2/auth/device/poll";
const CANCEL: &str = "/api/v2/auth/device/cancel";

fn capability(state: &str) -> String {
    json!({"state": state, "protocol_versions": [2], "cancel": true, "opened_signal": true,
           "remote_playback_handoff": true, "jellyfin_quick_connect": true, "revision": "r1"})
    .to_string()
}

fn providers(password: bool) -> String {
    json!({"password_login": password,
           "items": [{"id": "sso", "display_name": "Company SSO", "mode": "oauth", "default": true}]})
    .to_string()
}

fn started(expires_in: i64) -> String {
    json!({"device_code": "device-secret", "user_code": "4821-7730", "match_code": "warm pony",
           "verification_uri": "https://silo.example.test/activate",
           "verification_uri_complete": "https://silo.example.test/activate?code=48217730",
           "expires_at": "2026-01-02T03:14:05.678Z", "expires_in": expires_in, "interval": 1,
           "device_name": "tv", "device_platform": "linux", "client_purpose": "device_login", "temporary": false})
    .to_string()
}

fn polled(status: &str, opened: bool) -> String {
    json!({"status": status, "poll_after": 1, "opened": opened, "profile_id": "", "profile_token": "",
           "temporary": false})
    .to_string()
}

fn approved() -> String {
    let mut poll: Value = serde_json::from_str(&polled("approved", true)).unwrap();
    poll["tokens"] = serde_json::from_str(SILO_LOGIN).unwrap();
    poll.to_string()
}

/// Discovery, then a started code.
fn begin_code(queue: &Queue, app: &App, expires_in: i64) {
    if app.auth.sign_in_options().state != SignInOptionsState::Ready {
        queue.reply(200, SYSTEM_INFO).reply(200, capability("available")).reply(200, providers(true));
        app.auth.check_sign_in_options(SILO);
    }
    assert!(app.auth.sign_in_options().device);
    queue.reply(201, started(expires_in));
    app.auth.start_device_sign_in(SILO).unwrap();
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Waiting);
}

fn wait(app: &App, seconds: u64) {
    app.timers.advance(Duration::from_secs(seconds));
}

#[test]
fn codes_are_offered_only_by_servers_that_support_them() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    // An SSO-only Silo server: codes are the way in, the password form hides.
    queue.reply(200, SYSTEM_INFO).reply(200, capability("available")).reply(200, providers(false));
    app.auth.check_sign_in_options("  https://silo.example.test  ");
    let options = app.auth.sign_in_options();
    assert_eq!((options.server.as_str(), options.state), (SILO, SignInOptionsState::Ready));
    assert!(options.silo && options.device && !options.password && !options.quick_connect);
    let requests = queue.requests();
    let paths: Vec<_> = requests.iter().map(path_of).collect();
    assert_eq!(paths, ["/api/v2/system/info", "/api/v2/auth/device/capability", "/api/v2/auth/providers"]);
    assert!(
        requests.iter().all(|request| request.method == Method::Get && request.headers.get("Authorization").is_none())
    );
    // The same address is not asked again.
    app.auth.check_sign_in_options(SILO);
    assert_eq!(queue.requests().len(), 3);

    // Silo with codes turned off keeps the password form.
    queue.reply(200, SYSTEM_INFO).reply(200, capability("disabled")).reply(200, providers(false));
    app.auth.check_sign_in_options("https://silo-two.example.test");
    let options = app.auth.sign_in_options();
    assert!(options.silo && !options.device && options.password);

    // A server that is no Silo: password only.
    queue.reply(404, "Not Found").reply(404, "Not Found");
    app.auth.check_sign_in_options(JELLYFIN);
    let options = app.auth.sign_in_options();
    assert_eq!(options.state, SignInOptionsState::Ready);
    assert!(!options.silo && !options.device && options.password);
    let before = queue.requests().len();
    assert!(app.auth.start_device_sign_in(JELLYFIN).is_err());
    assert_eq!(queue.requests().len(), before);
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Idle);

    queue.push(unreachable()).push(unreachable());
    app.auth.check_sign_in_options("nowhere.example.test");
    assert_eq!(app.auth.sign_in_options().state, SignInOptionsState::Unreachable);
}

#[test]
fn a_code_is_requested_and_shown() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    begin_code(&queue, &app, 900);
    let start = queue.last();
    assert_eq!(
        (start.method, start.url.as_str()),
        (Method::Post, "https://silo.example.test/api/v2/auth/device/start")
    );
    assert_eq!(start.headers.get("Authorization"), None);
    assert_eq!(body_of(&start)["device_name"], "Test Device");
    let shown = app.auth.device_sign_in();
    assert_eq!(shown.user_code, "4821 7730");
    assert_eq!(shown.verification_url, "https://silo.example.test/activate?code=48217730");
    assert_eq!(shown.verification_page, "https://silo.example.test/activate");
    assert!(!shown.opened);
    assert!(shown.seconds_remaining > 890);
    let debug = format!("{shown:?}");
    assert!(["device-secret", "4821 7730", "48217730"].iter().all(|secret| !debug.contains(secret)), "{debug}");
    assert_eq!(app.auth.step(), SignInStep::Credentials);
}

#[test]
fn an_approved_code_signs_in_like_a_password() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    begin_code(&queue, &app, 900);
    queue.reply(200, polled("pending", false)).reply(200, polled("pending", true));
    wait(&app, 1);
    assert!(!app.auth.device_sign_in().opened);
    wait(&app, 1);
    let shown = app.auth.device_sign_in();
    assert_eq!((shown.state, shown.opened, queue.count(POLL)), (DeviceSignInState::Waiting, true, 2));
    let poll = queue.last();
    assert_eq!(body_of(&poll)["device_code"], "device-secret");
    assert_eq!(poll.headers.get("Authorization"), None);

    queue.reply(200, approved()).reply(200, ONE_PROFILE);
    wait(&app, 1);
    assert!(app.auth.is_authenticated());
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Idle);
    assert_eq!(queue.count(POLL), 3);
    wait(&app, 60);
    assert_eq!(queue.count(POLL), 3);

    let (_, password) = silo_app();
    let (code, password) = (app.auth.active().unwrap(), password.auth.active().unwrap());
    let sent = |session: &bloom_services::ConnectionSession| {
        let context = session.context();
        (context.base_url, context.access_token, context.profile_id, context.profile_token)
    };
    assert_eq!(sent(&code), sent(&password));
    assert_eq!(code.id(), password.id());
    assert_eq!(code.connection().username, password.connection().username);

    // The refresh token from the approval renews the session.
    code.ensure_token_valid_for(Duration::ZERO);
    assert_eq!(code.context().access_token.expose(), "access-1");
    code.ensure_token_valid_for(Duration::from_secs(4 * 3600));
    assert_eq!(code.context().access_token.expose(), "access-1", "900 s are left, and half of that is enough");
    queue
        .reply(401, "")
        .reply(200, r#"{"access_token":"access-2","refresh_token":"refresh-2","expires_in":900}"#)
        .reply(200, "{}");
    code.send(&expiring(), &ApiRequest::get("/api/v2/catalog")).unwrap();
    let refresh = &queue.requests()[queue.requests().len() - 2];
    assert_eq!(body_of(refresh)["refresh_token"], "refresh-1");
    assert_eq!(code.context().access_token.expose(), "access-2");
}

#[test]
fn a_rate_limited_poll_slows_down_for_good() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    begin_code(&queue, &app, 900);
    queue
        .reply(429, problem(429, "rate_limited"))
        .reply(200, polled("pending", false))
        .reply(200, polled("pending", false));
    wait(&app, 1);
    assert_eq!(queue.count(POLL), 1);
    // The interval grows from one second to six and stays there.
    wait(&app, 5);
    assert_eq!(queue.count(POLL), 1);
    wait(&app, 1);
    assert_eq!(queue.count(POLL), 2);
    wait(&app, 5);
    assert_eq!(queue.count(POLL), 2);
    wait(&app, 1);
    assert_eq!(queue.count(POLL), 3);
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Waiting);
}

#[test]
fn a_code_expires_when_the_server_or_the_deadline_says_so() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    begin_code(&queue, &app, 900);
    queue.reply(200, polled("expired", false));
    wait(&app, 1);
    let shown = app.auth.device_sign_in();
    assert_eq!((shown.state, shown.user_code.as_str()), (DeviceSignInState::Expired, ""));

    // The deadline passes while the server still says pending.
    begin_code(&queue, &app, 3);
    (0..10).for_each(|_| {
        queue.reply(200, polled("pending", false));
    });
    wait(&app, 6);
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Expired);
    let polls = queue.count(POLL);
    wait(&app, 60);
    assert_eq!(queue.count(POLL), polls);

    queue.clear();
    begin_code(&queue, &app, 900);
}

#[test]
fn a_denied_code_stops() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    begin_code(&queue, &app, 900);
    queue.reply(200, polled("denied", false));
    wait(&app, 1);
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Denied);
    let requests = queue.requests().len();
    wait(&app, 60);
    assert_eq!(queue.requests().len(), requests);
    assert_eq!(app.auth.step(), SignInStep::Credentials);
}

#[test]
fn an_abandoned_code_does_not_end_the_next_one() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    begin_code(&queue, &app, 900);
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (auth, timers) = (app.auth.clone(), app.timers.clone());
    let (send, threads) = std::sync::mpsc::channel();
    // While the first reads its profiles, the next one is started and approved.
    let next = move || {
        auth.start_device_sign_in(SILO).unwrap();
        let _ = send.send(std::thread::spawn(move || timers.advance(Duration::from_secs(1))));
        eventually("the next approval", || auth.device_sign_in().state == DeviceSignInState::SigningIn);
    };
    queue.reply(200, approved()).during(next, answer(200, ONE_PROFILE)).reply(201, started(900));
    queue.reply(200, approved()).during(move || { let _ = held.recv(); }, answer(200, ONE_PROFILE));
    wait(&app, 1);
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::SigningIn);
    drop(release);
    threads.recv().unwrap().join().unwrap();
    assert!(app.auth.is_authenticated());
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Idle);
}

#[test]
fn canceling_withdraws_the_code_and_stops_polling() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    begin_code(&queue, &app, 900);
    queue.reply(200, polled("pending", false)).reply(200, r#"{"status":"canceled"}"#);
    wait(&app, 1);
    app.auth.cancel_device_sign_in();
    let shown = app.auth.device_sign_in();
    assert_eq!((shown.state, shown.user_code.as_str()), (DeviceSignInState::Idle, ""));
    assert_eq!(queue.count(CANCEL), 1);
    assert_eq!(body_of(&queue.last())["device_code"], "device-secret");
    assert_eq!(queue.last().headers.get("Authorization"), None);
    wait(&app, 60);
    assert_eq!(queue.count(POLL), 1);

    // Leaving the signed-out state abandons a code the same way.
    begin_code(&queue, &app, 900);
    queue.reply(200, r#"{"status":"canceled"}"#);
    app.auth.discard();
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Idle);
    assert_eq!(queue.count(CANCEL), 2);
}

#[test]
fn three_lost_polls_in_a_row_end_the_code() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    begin_code(&queue, &app, 900);
    queue.push(unreachable()).push(unreachable());
    // One second, then two and three times the interval.
    wait(&app, 3);
    assert_eq!((queue.count(POLL), app.auth.device_sign_in().state), (2, DeviceSignInState::Waiting));
    queue.push(unreachable()).reply(200, r#"{"status":"canceled"}"#);
    wait(&app, 3);
    let shown = app.auth.device_sign_in();
    assert_eq!(shown.state, DeviceSignInState::Failed);
    assert_eq!(shown.error, "Lost contact with the server. Get a new code to try again.");
    assert_eq!(queue.count(CANCEL), 1);
}

#[test]
fn a_pin_is_not_saved_before_it_is_too_late_to_back_out() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    let locked = ONE_PROFILE.replace(r#""has_pin":false"#, r#""has_pin":true"#);
    queue.reply(200, SILO_LOGIN).reply(200, locked);
    assert_eq!(app.auth.sign_in(SILO, "Alice", &"password".into()), Ok(SignIn::EnterPin));
    let attempt = Attempt::default();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (auth, asked, saw) = (app.auth.clone(), attempt.clone(), seen.clone());
    let _watch = app.config.changes().subscribe(move |_| saw.lock().unwrap().push(auth.has_signed_in(&asked)));
    queue.reply(200, r#"{"valid":true,"profile_token":"profile-token-1"}"#);
    assert_eq!(app.auth.verify_pin_as(&attempt, "profile-1", &"1234".into()), Ok(SignIn::Done));
    let seen = seen.lock().unwrap();
    assert!(!seen.is_empty() && seen.iter().all(|signed_in| *signed_in), "{seen:?}");
}
