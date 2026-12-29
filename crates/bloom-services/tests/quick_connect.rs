//! Ports the service cases of `tests/JellyfinQuickConnectTest.cpp`.

mod support;

use std::time::Duration;

use bloom_http::Method;
use bloom_models::provider::ProviderKind;
use bloom_services::auth::{Attempt, DeviceSignInMethod, DeviceSignInState, SignInOptionsState, SignInStep};
use serde_json::json;
use support::*;

const ENABLED: &str = "/QuickConnect/Enabled";
const INITIATE: &str = "/QuickConnect/Initiate";
const CONNECT: &str = "/QuickConnect/Connect";
const EXCHANGE: &str = "/Users/AuthenticateWithQuickConnect";
const LOGIN: &str = r#"{"AccessToken":"jf-access","ServerId":"server-1","User":{"Id":"user-1","Name":"Alice"},"SessionInfo":{"DeviceId":"bloom-device"}}"#;

fn result(authenticated: bool) -> String {
    json!({"Secret": "qc-secret", "Code": "482173", "DeviceId": "bloom-device", "DeviceName": "Desktop",
           "AppName": "Bloom", "AppVersion": "1.0", "DateAdded": "2026-01-02T03:04:05.0000000Z",
           "Authenticated": authenticated})
    .to_string()
}

fn fixture() -> (Queue, App) {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    (queue, app)
}

/// Discovery (Silo's system info answers 404, Quick Connect is on), then a code.
fn begin(queue: &Queue, app: &App) {
    if app.auth.sign_in_options().state != SignInOptionsState::Ready {
        queue.reply(404, "Not Found").reply(200, "true");
        app.auth.check_sign_in_options(JELLYFIN);
    }
    assert!(app.auth.sign_in_options().quick_connect);
    queue.reply(200, result(false));
    app.auth.start_device_sign_in(JELLYFIN).unwrap();
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Waiting);
}

/// Long enough for `polls` polls at the provider's pace.
fn poll(app: &App, polls: usize, queue: &Queue) {
    let wanted = queue.count(CONNECT) + polls;
    for _ in 0..600 {
        if queue.count(CONNECT) == wanted {
            return;
        }
        app.timers.advance(Duration::from_secs(1));
    }
    panic!("no poll was sent");
}

#[test]
fn quick_connect_is_offered_only_when_enabled() {
    let (queue, app) = fixture();
    // Not Silo, then Quick Connect is on: offered beside the password form.
    queue.reply(404, "Not Found").reply(200, "true");
    app.auth.check_sign_in_options(JELLYFIN);
    let options = app.auth.sign_in_options();
    assert_eq!(options.state, SignInOptionsState::Ready);
    assert!(!options.silo && options.device && options.quick_connect && options.password);
    let requests = queue.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(path_of(&requests[0]), "/api/v2/system/info");
    assert_eq!(
        (requests[1].method, requests[1].url.as_str()),
        (Method::Get, "https://jellyfin.example.test/QuickConnect/Enabled")
    );
    assert!(!header_of(&requests[1], "Authorization").contains("Token="));

    // Turned off: password only, and starting is refused.
    queue.reply(404, "Not Found").reply(200, "false");
    app.auth.check_sign_in_options("https://jellyfin-two.example.test");
    let options = app.auth.sign_in_options();
    assert!(!options.device && !options.quick_connect && options.password);
    let before = queue.requests().len();
    assert!(app.auth.start_device_sign_in("https://jellyfin-two.example.test").is_err());
    assert_eq!(queue.requests().len(), before);
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Idle);

    // A failing read (an older server, a proxy) hides it too.
    queue.reply(404, "Not Found").reply(404, "Not Found");
    app.auth.check_sign_in_options("https://jellyfin-three.example.test");
    assert!(!app.auth.sign_in_options().device && app.auth.sign_in_options().password);
    queue.reply(404, "Not Found").reply(500, "oops").reply(500, "oops");
    app.auth.check_sign_in_options("https://jellyfin-four.example.test");
    let options = app.auth.sign_in_options();
    assert_eq!((options.state, options.device, options.quick_connect), (SignInOptionsState::Ready, false, false));
    assert_eq!(queue.left(), 0);

    // Choosing Jellyfin skips the Silo probe.
    app.auth.set_provider_choice(Some(ProviderKind::Jellyfin));
    let before = queue.requests().len();
    queue.reply(200, "true");
    app.auth.check_sign_in_options("https://jellyfin-five.example.test");
    assert!(app.auth.sign_in_options().quick_connect);
    assert_eq!(queue.requests().len(), before + 1);
    assert_eq!(path_of(&queue.last()), ENABLED);

    // Choosing Silo never asks Jellyfin.
    let reads = queue.count(ENABLED);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    queue.reply(404, "Not Found");
    app.auth.check_sign_in_options("https://jellyfin-six.example.test");
    let options = app.auth.sign_in_options();
    assert_eq!((options.state, options.device), (SignInOptionsState::Ready, false));
    assert_eq!(queue.count(ENABLED), reads);
}

#[test]
fn the_code_is_shown_without_a_link() {
    let (queue, app) = fixture();
    begin(&queue, &app);
    let initiate = queue.last();
    assert_eq!(
        (initiate.method, initiate.url.as_str()),
        (Method::Post, "https://jellyfin.example.test/QuickConnect/Initiate")
    );
    let authorization = header_of(&initiate, "Authorization");
    assert!(authorization.starts_with("MediaBrowser ") && authorization.contains("DeviceId=\""));
    assert!(!authorization.contains("Token="));
    let shown = app.auth.device_sign_in();
    assert_eq!((shown.method, shown.user_code.as_str()), (DeviceSignInMethod::QuickConnect, "482173"));
    assert_eq!((shown.verification_url.as_str(), shown.verification_page.as_str()), ("", ""));
    assert!(shown.seconds_remaining > 590);
    assert!(!format!("{shown:?}").contains("qc-secret"));
    assert_eq!(app.auth.step(), SignInStep::Credentials);
}

#[test]
fn an_authorized_code_is_exchanged_once_and_signs_in_like_a_password() {
    let (queue, app) = fixture();
    begin(&queue, &app);
    queue.reply(200, result(false)).reply(200, result(true)).reply(200, LOGIN);
    poll(&app, 2, &queue);
    assert!(app.auth.is_authenticated());
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Idle);
    assert_eq!((queue.count(CONNECT), queue.count(EXCHANGE)), (2, 1));
    let requests = queue.requests();
    let of = |path: &str| requests.iter().filter(|request| path_of(request) == path).collect::<Vec<_>>();
    let device = header_of(of(INITIATE)[0], "Authorization");
    for request in of(CONNECT) {
        assert_eq!(request.method, Method::Get);
        assert_eq!(query_of(request, "secret").as_deref(), Some("qc-secret"));
        // The same device through every step.
        assert_eq!(header_of(request, "Authorization"), device);
    }
    let exchange = of(EXCHANGE)[0];
    assert_eq!((exchange.method, &body_of(exchange)["Secret"]), (Method::Post, &json!("qc-secret")));
    assert_eq!(header_of(exchange, "Authorization"), device);
    app.timers.advance(Duration::from_secs(700));
    assert_eq!(queue.requests().len(), requests.len());

    let (other_queue, other) = fixture();
    other_queue.reply(200, LOGIN);
    other.auth.set_provider_choice(Some(ProviderKind::Jellyfin));
    other.auth.sign_in(JELLYFIN, "Alice", &"password".into()).unwrap();
    let (code, password) = (app.auth.active().unwrap(), other.auth.active().unwrap());
    assert_eq!(code.connection(), password.connection());
    assert_eq!(code.context().access_token.expose(), "jf-access");
    assert_eq!(code.context().access_token, password.context().access_token);
    assert_eq!(code.connection().provider_kind, ProviderKind::Jellyfin);
}

#[test]
fn a_code_expires_when_the_server_or_the_deadline_says_so() {
    let (queue, app) = fixture();
    // The server forgot the request.
    begin(&queue, &app);
    queue.reply(404, "Not Found");
    poll(&app, 1, &queue);
    let shown = app.auth.device_sign_in();
    assert_eq!((shown.state, shown.user_code.as_str()), (DeviceSignInState::Expired, ""));

    // Ten minutes pass while the server still says pending.
    begin(&queue, &app);
    (0..400).for_each(|_| {
        queue.reply(200, result(false));
    });
    app.timers.advance(Duration::from_secs(605));
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Expired);
    let polls = queue.count(CONNECT);
    app.timers.advance(Duration::from_secs(60));
    assert_eq!((queue.count(CONNECT), queue.count(EXCHANGE)), (polls, 0));

    queue.clear();
    begin(&queue, &app);
}

#[test]
fn turning_quick_connect_off_withdraws_the_offer() {
    let (queue, app) = fixture();
    begin(&queue, &app);
    let reads = queue.count(ENABLED);
    queue.reply(401, "Quick connect is disabled").reply(404, "Not Found").reply(200, "false");
    poll(&app, 1, &queue);
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Expired);
    assert_eq!(app.auth.sign_in_options().state, SignInOptionsState::Ready);
    assert_eq!(queue.count(ENABLED), reads + 1);
    assert!(!app.auth.sign_in_options().quick_connect);
}

#[test]
fn a_failed_exchange_ends_the_code() {
    let (queue, app) = fixture();
    // Refused: never repeated, never signed in.
    begin(&queue, &app);
    queue.reply(200, result(true)).reply(401, "");
    poll(&app, 1, &queue);
    let shown = app.auth.device_sign_in();
    assert_eq!((shown.state, shown.user_code.as_str()), (DeviceSignInState::Failed, ""));
    assert_eq!(shown.error, "The server no longer accepts this code. Get a new code.");
    assert_eq!(queue.count(EXCHANGE), 1);
    assert!(!app.auth.is_authenticated());
    let requests = queue.requests().len();
    app.timers.advance(Duration::from_secs(700));
    assert_eq!(queue.requests().len(), requests);

    // A passing failure is not repeated either: the secret is spent.
    begin(&queue, &app);
    queue.reply(200, result(true)).reply(503, "");
    poll(&app, 1, &queue);
    assert_eq!((app.auth.device_sign_in().state, queue.count(EXCHANGE)), (DeviceSignInState::Failed, 2));

    // An answer without a token is a failure, not a sign-in.
    begin(&queue, &app);
    queue.reply(200, result(true)).reply(200, r#"{"User":{"Id":"user-1"}}"#);
    poll(&app, 1, &queue);
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Failed);
    assert_eq!(app.auth.step(), SignInStep::Credentials);
}

#[test]
fn abandoning_a_sign_in_also_ends_its_code() {
    let (queue, app) = fixture();
    begin(&queue, &app);
    app.auth.cancel_device_sign_in();
    let attempt = Attempt::default();
    queue.reply(200, result(false));
    app.auth.start_device_sign_in_as(&attempt, JELLYFIN).unwrap();
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Waiting);
    app.auth.abandon_sign_in(&attempt);
    assert_ne!(app.auth.device_sign_in().state, DeviceSignInState::Waiting);
}

#[test]
fn a_code_abandoned_before_it_was_asked_for_is_not_asked_for() {
    let (queue, app) = fixture();
    begin(&queue, &app);
    let requests = queue.requests().len();
    let late = Attempt::default();
    late.cancel();
    assert!(app.auth.start_device_sign_in_as(&late, JELLYFIN).is_err());
    app.auth.abandon_sign_in(&late);
    // The code that is shown is another one.
    assert_eq!(app.auth.device_sign_in().state, DeviceSignInState::Waiting);
    assert_eq!(queue.requests().len(), requests);
}

#[test]
fn backing_out_stops_polling_without_a_cancel_request() {
    let (queue, app) = fixture();
    begin(&queue, &app);
    queue.reply(200, result(false));
    poll(&app, 1, &queue);
    let requests = queue.requests().len();
    app.auth.cancel_device_sign_in();
    let shown = app.auth.device_sign_in();
    assert_eq!((shown.state, shown.user_code.as_str()), (DeviceSignInState::Idle, ""));
    app.timers.advance(Duration::from_secs(700));
    // Jellyfin has no cancel endpoint: nothing is sent at all.
    assert_eq!(queue.requests().len(), requests);
}
