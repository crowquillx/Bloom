//! Listing the devices of an account and signing them out.

mod support;

use bloom_http::Method;
use bloom_models::provider::ProviderKind;
use bloom_services::auth::SignIn;
use bloom_services::{AuthEvent, DeviceList, DeviceListKind, Devices, Revoked, ServiceError};
use support::*;

const NOT_ADMINISTRATOR: &str = r#","Policy":{"IsAdministrator":false}"#;
const ADMINISTRATOR: &str = r#","Policy":{"IsAdministrator":true}"#;

/// Signed in to Jellyfin, as a user with these policy members.
fn jellyfin(policy: &str) -> (Queue, App, Devices) {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    let saved = connection(ProviderKind::Jellyfin, "connection-jellyfin", "jellyfin.example.test", "user-1");
    app.save(&saved, "token-1", "", true);
    queue.reply(200, format!(r#"{{"Id":"user-1","Name":"Alice"{policy}}}"#));
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
    assert_eq!(path_of(&queue.last()), "/Users/user-1");
    queue.http.clear_requests();
    app.clear_events();
    let devices = Devices::of(&app.auth, None).unwrap();
    (queue, app, devices)
}

/// This device, and a phone with two sessions.
fn sessions(app: &App) -> String {
    format!(
        r#"[{{"Id":"session-own","DeviceId":"{}","DeviceName":"htpc","Client":"Bloom"}},
            {{"Id":"session-other","DeviceId":"device/other","DeviceName":"Phone","Client":"Jellyfin Android"}},
            {{"Id":"session-more","DeviceId":"device/other","DeviceName":"Phone","Client":"Jellyfin Web"}}]"#,
        app.config.device_id()
    )
}

fn load(queue: &Queue, app: &App, devices: &Devices) -> DeviceList {
    queue.reply(200, sessions(app));
    let list = devices.list().unwrap();
    assert_eq!((list.len(), list.current_id()), (3, Some("session-own")));
    queue.http.clear_requests();
    list
}

#[test]
fn the_accounts_rights_decide_what_is_offered() {
    // Without a policy the server still enforces the route, so the action stays.
    for (policy, administrator, can_revoke) in
        [(ADMINISTRATOR, Some(true), true), (NOT_ADMINISTRATOR, Some(false), false), ("", None, true)]
    {
        let (_queue, app, devices) = jellyfin(policy);
        assert_eq!(app.auth.facts().is_administrator, administrator);
        assert_eq!(devices.kind(), DeviceListKind::Playback);
        assert_eq!(devices.can_revoke_others(), can_revoke);
    }
}

#[test]
fn other_users_cannot_sign_out_devices() {
    let (queue, app, devices) = jellyfin(NOT_ADMINISTRATOR);
    let list = load(&queue, &app, &devices);
    let refused = devices.revoke(&list, "session-other").unwrap_err();
    assert!(refused.user_message().contains("administrator"));
    assert_eq!(devices.revoke_others().unwrap_err(), refused);
    // Neither a deletion nor the refresh before it reached the server.
    assert_eq!(queue.requests(), []);
}

#[test]
fn an_administrator_removes_the_whole_device() {
    let (queue, app, devices) = jellyfin(ADMINISTRATOR);
    let list = load(&queue, &app, &devices);
    queue.reply(204, "");
    let Revoked::Other(left) = devices.revoke(&list, "session-other").unwrap() else { panic!("another device") };
    assert_eq!((left.len(), left.current_id()), (1, Some("session-own")));
    let request = queue.last();
    assert_eq!((request.method, path_of(&request)), (Method::Delete, "/Devices".into()));
    assert_eq!(query_of(&request, "id").as_deref(), Some("device/other"));

    queue.reply(204, "");
    assert_eq!(devices.revoke(&list, "session-own"), Ok(Revoked::ThisDevice));
    let sent = queue.requests().len();
    for id in ["", "session-unknown"] {
        assert!(matches!(devices.revoke(&list, id), Err(ServiceError::Refused(_))));
    }
    assert_eq!(queue.requests().len(), sent);
}

#[test]
fn a_refusal_by_the_server_explains_itself_and_sticks() {
    let (queue, app, devices) = jellyfin("");
    let list = load(&queue, &app, &devices);
    queue.reply(403, "");
    let refused = devices.revoke(&list, "session-other").unwrap_err();
    assert!(refused.user_message().contains("administrator"));
    assert_eq!(refused.http_status(), Some(403));
    assert!(app.auth.is_authenticated());
    assert!(!devices.can_revoke_others());
    assert_eq!(app.count(&AuthEvent::FactsChanged), 1);
}

#[test]
fn every_other_device_is_signed_out_once() {
    let (queue, app, devices) = jellyfin(ADMINISTRATOR);
    let list = sessions(&app).replacen('[', r#"[{"Id":"session-tv","DeviceId":"device-tv"},"#, 1);
    queue.reply(200, list).reply(500, "").reply(204, "");
    let revoked = devices.revoke_others().unwrap();
    // One failure does not keep the others signed in.
    assert_eq!(revoked.failure.unwrap().http_status(), Some(500));
    assert_eq!(revoked.left.len(), 2);
    let ids: Vec<_> = queue.requests().iter().skip(1).filter_map(|request| query_of(request, "id")).collect();
    assert_eq!(ids, ["device-tv", "device/other"]);

    queue.reply(200, r#"{"not":"a list"}"#);
    assert_eq!(devices.list(), Err(ServiceError::InvalidResponse("Invalid response format from server".into())));
}

#[test]
fn signing_out_forgets_the_rights() {
    let (_queue, app, devices) = jellyfin(NOT_ADMINISTRATOR);
    assert!(!devices.can_revoke_others());
    app.auth.sign_out();
    assert_eq!(app.auth.facts().is_administrator, None);
    assert_eq!(app.count(&AuthEvent::SignedOut), 1);
    assert_eq!(devices.list(), Err(ServiceError::SessionChanged));
}

#[test]
fn silo_ends_sign_ins() {
    let (queue, app) = silo_app();
    let devices = Devices::of(&app.auth, None).unwrap();
    assert_eq!(devices.kind(), DeviceListKind::SignIns);
    assert!(devices.can_revoke_others());
    let list = r#"{"items":[{"id":"own","device_name":"htpc","ip_address":"192.0.2.1","created_at":"2026-01-01T00:00:00Z","expires_at":"2999-01-01T00:00:00Z","is_current":true},{"id":"other","device_name":"Phone","ip_address":"192.0.2.2","created_at":"2026-01-01T00:00:00Z","expires_at":"2999-01-01T00:00:00Z","is_current":false}]}"#;
    queue.reply(200, list);
    let list = devices.list().unwrap();
    assert_eq!((list.len(), list.current_id()), (2, Some("own")));
    assert_eq!(app.auth.auth_sessions().len(), 2);

    // The list may not come again; the entry is gone all the same.
    queue.reply(204, "").reply(500, "");
    let Revoked::Other(left) = devices.revoke(&list, "other").unwrap() else { panic!("another device") };
    assert_eq!((left.len(), left.current_id()), (1, Some("own")));
    assert!(devices.revoke_others().is_err());

    queue.reply(204, "");
    assert_eq!(devices.revoke(&list, "own"), Ok(Revoked::ThisDevice));
    assert!(!app.auth.is_authenticated());
}
