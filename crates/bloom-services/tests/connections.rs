//! Ports the session cases of `tests/WorkspaceRoutingTest.cpp`: several saved connections, their
//! renewals, and signing out. Which connections a space has belongs to `bloom-profiles`.

mod support;

use std::sync::{Arc, Barrier};
use std::time::Duration;

use bloom_config::security::CredentialKind::{AccessToken, RefreshToken};
use bloom_http::testing::Reply;
use bloom_http::{CancelToken, Method, RequestOptions, UnauthorizedPolicy};
use bloom_models::provider::{HomeSurface, ProviderKind};
use bloom_models::{MediaItem, MediaRef};
use bloom_services::auth::SignIn;
use bloom_services::{
    ApiRequest, AuthEvent, ConnectionRequests, ConnectionSession, Identity, LibraryService, ServiceError,
};
use support::servers::{RefreshMode, Servers, account};
use support::*;

/// Alice and Bob on one Jellyfin server, Carol and Dave on two others, Erin on Silo; signed in as
/// Alice.
fn fixture() -> (Servers, App) {
    let servers = Servers::new();
    let app = App::new(&servers.http);
    seed(&servers, &app);
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
    assert_eq!(app.auth.active().unwrap().id(), "alice");
    servers.http.clear_requests();
    app.clear_events();
    (servers, app)
}

fn seed(servers: &Servers, app: &App) {
    for (id, host) in [("alice", "media.test"), ("bob", "media.test"), ("carol", "other.test"), ("dave", "third.test")]
    {
        let user = format!("u-{id}");
        app.save(&connection(ProviderKind::Jellyfin, id, host, &user), &format!("token-{id}"), "", id == "alice");
        servers.add(&format!("token-{id}"), account(&user, host));
    }
    app.save(&connection(ProviderKind::Silo, "erin", "silo.test", "u-erin"), "erin-a1", "erin-r1", false);
    servers.add("erin-a1", account("u-erin", "silo.test"));
}

fn track(app: &App, ids: &[&str]) {
    app.auth.track(&ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>());
}

fn read(session: &ConnectionSession) -> Result<(), ServiceError> {
    let options = RequestOptions::default().unauthorized(UnauthorizedPolicy::ExpireSession);
    let path =
        if session.connection().provider_kind == ProviderKind::Silo { "/api/v2/account/me" } else { "/Users/me" };
    session.send(&options, &ApiRequest::get(path)).map(|_| ())
}

#[test]
fn tracked_connections_use_their_own_server_and_token() {
    let (servers, app) = fixture();
    track(&app, &["alice", "bob", "carol"]);
    for id in ["bob", "carol"] {
        assert_eq!(app.count(&AuthEvent::ConnectionReady { connection_id: id.into(), signed_in: true }), 1);
        assert!(app.auth.loaded_session(id).is_some());
        read(&app.auth.session(id).unwrap()).unwrap();
    }
    let sent: Vec<_> = servers.requests().iter().map(|request| (request.host.clone(), request.token.clone())).collect();
    assert_eq!(sent, [("media.test".into(), "token-bob".into()), ("other.test".to_owned(), "token-carol".to_owned())]);
    // Others load on demand, and leave with the next set.
    assert!(app.auth.loaded_session("dave").is_none());
    let dave = app.auth.session("dave").unwrap();
    track(&app, &["alice"]);
    assert_eq!(read(&dave), Err(ServiceError::SessionChanged));
    assert!(app.auth.loaded_session("bob").is_none());
    assert_eq!(app.auth.active().unwrap().id(), "alice");
    assert_eq!(app.auth.session("nobody").unwrap_err(), ServiceError::UnknownConnection);
}

#[test]
fn activating_switches_without_deleting_credentials() {
    let (servers, app) = fixture();
    track(&app, &["alice", "bob", "carol"]);
    app.clear_events();
    assert_eq!(app.auth.activate("carol"), Ok(SignIn::Done));
    assert_eq!(app.count(&AuthEvent::SignedIn { connection_id: "carol".into() }), 1);
    assert_eq!(app.auth.active().unwrap().connection().base_url, "https://other.test");
    assert_eq!(app.config.active_connection().unwrap().connection_id, "carol");
    assert_eq!(app.stored("alice", AccessToken), "token-alice");
    assert!(app.auth.loaded_session("alice").is_some());
    // Once more is done at once.
    servers.http.clear_requests();
    assert_eq!(app.auth.activate("carol"), Ok(SignIn::Done));
    assert!(servers.requests().is_empty());
    assert_eq!(app.auth.activate("gone"), Err(ServiceError::UnknownConnection));
}

#[test]
fn a_failed_activation_leaves_the_session_before_it() {
    let (servers, app) = fixture();
    servers.set_offline("token-carol", true);
    let error = app.auth.activate("carol").unwrap_err();
    assert_eq!(error.user_message(), "Could not reach the server. Your sign-in is saved, so try again later.");
    assert_eq!(app.auth.active().unwrap().id(), "alice");
    read(&app.auth.active().unwrap()).unwrap();
    assert_eq!(app.count(&AuthEvent::SignedOut), 0);
    assert_eq!(app.stored("carol", AccessToken), "token-carol");

    // Refused for good: still nothing is deleted.
    servers.remove("token-carol");
    let error = app.auth.activate("carol").unwrap_err();
    assert_eq!(error.user_message(), "Could not sign in to this server.");
    assert_eq!(app.auth.active().unwrap().id(), "alice");
    assert_eq!(app.stored("carol", AccessToken), "token-carol");
    // A later one starts from storage again.
    servers.add("token-carol", account("u-carol", "other.test"));
    assert_eq!(app.auth.activate("carol"), Ok(SignIn::Done));
}

#[test]
fn suspending_keeps_every_credential() {
    let (_, app) = fixture();
    app.auth.suspend();
    assert_eq!(app.count(&AuthEvent::SignedOut), 1);
    assert!(!app.auth.is_authenticated());
    assert_eq!(app.stored("alice", AccessToken), "token-alice");
    assert_eq!(app.auth.activate("dave"), Ok(SignIn::Done));
}

#[test]
fn a_signed_out_connection_loses_its_session() {
    let (_, app) = fixture();
    track(&app, &["alice", "bob"]);
    let alice = app.auth.active().unwrap();
    app.auth.sign_out();
    assert!(!app.auth.is_authenticated());
    assert_eq!(read(&alice), Err(ServiceError::SessionChanged));
    assert!(app.auth.loaded_session("alice").is_none());
    assert_eq!(app.auth.session("alice").unwrap_err(), ServiceError::NotSignedIn);
    assert!(app.auth.loaded_session("bob").is_some());
}

#[test]
fn an_expired_token_is_renewed_once_and_saved() {
    let (servers, app) = fixture();
    track(&app, &["alice", "erin"]);
    servers.expire("erin-a1", "erin-r1");
    let both = Arc::new(Barrier::new(2));
    let session = app.auth.session("erin").unwrap();
    let reads = [(); 2].map(|()| {
        let (session, both) = (session.clone(), both.clone());
        std::thread::spawn(move || {
            both.wait();
            read(&session)
        })
    });
    assert!(reads.into_iter().all(|read| read.join().unwrap().is_ok()));
    assert_eq!(servers.refreshes(), 1);
    // The rotated tokens are saved, so the next session starts from them.
    assert_eq!(app.stored("erin", AccessToken), "access-r1");
    assert_eq!(app.stored("erin", RefreshToken), "refresh-r1");
    assert_eq!(session.context().access_token.expose(), "access-r1");
    assert_eq!(app.auth.active().unwrap().id(), "alice");
}

#[test]
fn a_refused_renewal_needs_a_sign_in_but_keeps_the_credentials() {
    let (servers, app) = fixture();
    track(&app, &["alice", "erin"]);
    servers.remove("erin-a1");
    servers.set_refresh(RefreshMode::Reject);
    let erin = app.auth.session("erin").unwrap();
    assert_eq!(read(&erin).unwrap_err().http_status(), Some(401));
    assert!(app.auth.is_rejected("erin"));
    assert_eq!(app.count(&AuthEvent::ConnectionRejected { connection_id: "erin".into() }), 1);
    assert_eq!(app.stored("erin", AccessToken), "erin-a1");
    assert_eq!(app.stored("erin", RefreshToken), "erin-r1");
    assert!(app.auth.is_authenticated());
    // The refresh is not tried again on every read.
    read(&erin).unwrap_err();
    assert_eq!(servers.refreshes(), 1);
    assert_eq!(app.count(&AuthEvent::ConnectionRejected { connection_id: "erin".into() }), 1);
}

#[test]
fn an_unreachable_renewal_keeps_the_session_until_the_server_returns() {
    let (servers, app) = fixture();
    track(&app, &["alice", "erin"]);
    servers.expire("erin-a1", "erin-r1");
    servers.set_refresh(RefreshMode::Offline);
    let erin = app.auth.session("erin").unwrap();
    assert_eq!(read(&erin).unwrap_err().http_status(), None);
    assert!(!app.auth.is_rejected("erin"));
    servers.set_refresh(RefreshMode::Renew);
    assert_eq!(read(&erin), Ok(()));
}

#[test]
fn an_unreachable_server_at_startup_keeps_the_sign_in() {
    let servers = Servers::new();
    let mut app = App::new(&servers.http);
    seed(&servers, &app);
    servers.set_offline("token-alice", true);
    let error = app.auth.restore().unwrap_err();
    assert_eq!(error.user_message(), "Could not reach the server. Your sign-in is saved, so try again later.");
    assert!(!app.auth.is_authenticated());
    assert_eq!(app.stored("alice", AccessToken), "token-alice");
    assert_eq!(app.config.active_connection().unwrap().connection_id, "alice");
    // Once the server answers again, the next start signs straight in.
    servers.set_offline("token-alice", false);
    app.restart();
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
}

#[test]
fn nothing_saved_restores_nothing() {
    let servers = Servers::new();
    let app = App::new(&servers.http);
    assert_eq!(app.auth.restore(), Ok(None));
    app.config.upsert_connection(connection(ProviderKind::Jellyfin, "alice", "media.test", "u"), true).unwrap();
    assert_eq!(app.auth.restore(), Ok(None));
    assert!(servers.requests().is_empty());
}

#[test]
fn a_login_from_before_connections_moves_to_the_keyring() {
    let servers = Servers::new();
    let mut app = App::new(&servers.http);
    servers.add("old-token", account("u-alice", "media.test"));
    let login = serde_json::json!({
        "server_url": "https://media.test/", "user_id": "u-alice", "username": "Alice", "access_token": "old-token",
    });
    let old = serde_json::json!({ "version": 27, "settings": { "playback": { "completion_threshold": 90 }, "jellyfin": login } });
    let file = app.config.paths().app_json();
    std::fs::write(&file, old.to_string()).unwrap();
    app.config.load();
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
    let id = app.auth.active().unwrap().id().to_owned();
    assert_eq!(app.stored(&id, AccessToken), "old-token");
    assert_eq!(app.config.legacy_session(), None);
    assert!(!std::fs::read_to_string(&file).unwrap().contains("old-token"));
    app.restart();
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)));
    assert_eq!(app.auth.active().unwrap().id(), id);
}

/// A read of Erin's that waits for a renewal the server has already done.
fn held_renewal(servers: &Servers, app: &App) -> (Gate, std::thread::JoinHandle<Result<(), ServiceError>>) {
    track(app, &["alice", "erin"]);
    servers.expire("erin-a1", "erin-r1");
    let gate = Gate::default();
    let waiting = gate.clone();
    servers.on_refresh(move || waiting.pass());
    let erin = app.auth.session("erin").unwrap();
    let reading = std::thread::spawn(move || read(&erin));
    eventually("the refresh", || servers.refreshes() == 1);
    (gate, reading)
}

#[test]
fn a_renewal_finishing_after_the_connection_was_dropped_is_saved() {
    let (servers, app) = fixture();
    let (gate, reading) = held_renewal(&servers, &app);
    track(&app, &["alice"]);
    // Loaded again with the tokens the server has already retired.
    let reloaded = app.auth.session("erin").unwrap();
    gate.open();
    reading.join().unwrap().unwrap_err();
    eventually("the renewed token", || app.stored("erin", RefreshToken) == "refresh-r1");
    assert_eq!(app.stored("erin", AccessToken), "access-r1");
    eventually("the reloaded session", || reloaded.context().access_token.expose() == "access-r1");
}

#[test]
fn a_reloaded_connection_joins_the_renewal_of_the_dropped_one() {
    let (servers, app) = fixture();
    let (gate, reading) = held_renewal(&servers, &app);
    track(&app, &["alice"]);
    track(&app, &["alice", "erin"]);
    let reloaded = app.auth.session("erin").unwrap();
    let again = std::thread::spawn(move || read(&reloaded));
    // Its refused read, after that of the dropped one.
    eventually("the second read", || servers.requests().iter().filter(|request| request.token == "erin-a1").count() >= 2);
    std::thread::sleep(Duration::from_millis(20));
    gate.open();
    reading.join().unwrap().ok();
    assert_eq!(again.join().unwrap(), Ok(()));
    assert_eq!(servers.refreshes(), 1, "a refresh token is spent once");
    assert!(!app.auth.is_rejected("erin"));
}

#[test]
fn activating_joins_a_renewal_in_flight() {
    let (servers, app) = fixture();
    let (gate, reading) = held_renewal(&servers, &app);
    let auth = app.auth.clone();
    let activating = std::thread::spawn(move || auth.activate("erin"));
    // Its own check of the token, besides the read that started the renewal.
    eventually("the validation", || servers.count("/api/v2/account/me") == 2);
    std::thread::sleep(Duration::from_millis(20));
    gate.open();
    assert_eq!(activating.join().unwrap(), Ok(SignIn::Done));
    reading.join().unwrap().ok();
    let erin = app.auth.active().unwrap();
    assert_eq!((erin.id(), erin.context().access_token.expose()), ("erin", "access-r1"));
    assert_eq!(servers.refreshes(), 1);
    assert_eq!(app.stored("erin", RefreshToken), "refresh-r1");
}

#[test]
fn a_renewal_finishing_after_removal_does_not_revive_the_credentials() {
    let (servers, app) = fixture();
    let (gate, reading) = held_renewal(&servers, &app);
    let erin = app.config.connection("erin").unwrap();
    app.auth.remove_credentials(&erin);
    assert_eq!(app.stored("erin", RefreshToken), "");
    gate.open();
    reading.join().unwrap().unwrap_err();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!((app.stored("erin", AccessToken), app.stored("erin", RefreshToken)), (String::new(), String::new()));
}

#[test]
fn a_ping_checks_the_session_route() {
    let (servers, app) = fixture();
    app.auth.ping(None).unwrap();
    let requests = servers.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!((requests[0].path.as_str(), requests[0].token.as_str()), ("/Users/u-alice", "token-alice"));
    servers.set_offline("token-alice", true);
    assert_eq!(app.auth.ping(None).unwrap_err().http_status(), Some(503));
    // Refused, and Jellyfin has no refresh token. The sign-out waits until playback stops.
    servers.remove("token-alice");
    assert_eq!(app.auth.ping(None).unwrap_err().http_status(), Some(401));
    assert!(app.auth.is_authenticated());
    assert_eq!(app.count(&AuthEvent::SessionExpired { after_playback: false }), 0);
}

#[test]
fn a_ping_renews_a_silo_session_before_it_reports_an_expiry() {
    let (servers, app) = fixture();
    app.auth.activate("erin").unwrap();
    servers.http.clear_requests();
    app.auth.ping(None).unwrap();
    let requests = servers.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!((requests[0].host.as_str(), requests[0].path.as_str()), ("silo.test", "/api/v2/account/me"));

    servers.expire("erin-a1", "erin-r1");
    app.auth.ping(None).unwrap();
    assert_eq!(servers.refreshes(), 1);
    assert_eq!(app.auth.active().unwrap().context().access_token.expose(), "access-r1");

    // Expired again with the refresh endpoint down: only unreachable.
    servers.expire("access-r1", "refresh-r1");
    servers.set_refresh(RefreshMode::Offline);
    assert_eq!(app.auth.ping(None).unwrap_err().http_status(), None);
    servers.set_refresh(RefreshMode::Reject);
    assert_eq!(app.auth.ping(None).unwrap_err().http_status(), Some(401));
    assert_eq!(app.count(&AuthEvent::SessionExpired { after_playback: false }), 0);
    assert!(app.auth.is_authenticated());
}

#[test]
fn signing_out_ends_the_server_session() {
    let (servers, app) = fixture();
    app.auth.sign_out();
    assert!(!app.auth.is_authenticated());
    assert_eq!(app.count(&AuthEvent::SignedOut), 1);
    let logouts = servers.logouts();
    assert_eq!(logouts.len(), 1);
    assert_eq!((logouts[0].method, logouts[0].host.as_str()), (Method::Post, "media.test"));
    assert_eq!((logouts[0].path.as_str(), logouts[0].token.as_str()), ("/Sessions/Logout", "token-alice"));
    assert!(!servers.knows("token-alice") && servers.knows("token-bob"));
    assert_eq!(app.stored("alice", AccessToken), "");
    assert_eq!(app.config.active_connection(), None);
}

#[test]
fn signing_out_does_not_wait_for_the_server() {
    let servers = Servers::new();
    let app = App::threaded(&servers.http);
    seed(&servers, &app);
    app.auth.restore().unwrap();
    let gate = Gate::default();
    let waiting = gate.clone();
    servers.on_logout(move || waiting.pass());
    app.auth.sign_out();
    assert!(!app.auth.is_authenticated());
    assert_eq!(app.count(&AuthEvent::SignedOut), 1);
    eventually("the logout", || servers.logouts().len() == 1);
    assert!(servers.knows("token-alice"));
    gate.open();
    eventually("the server's answer", || !servers.knows("token-alice"));
}

#[test]
fn signing_out_finishes_when_the_server_is_down() {
    let (servers, app) = fixture();
    servers.set_offline("token-alice", true);
    app.auth.sign_out();
    assert!(!app.auth.is_authenticated());
    // Sent once, never repeated.
    assert_eq!(servers.logouts().len(), 1);
    assert_eq!(app.stored("alice", AccessToken), "");
}

#[test]
fn an_expired_session_is_not_ended_on_the_server() {
    let (servers, app) = fixture();
    servers.remove("token-alice");
    read(&app.auth.active().unwrap()).unwrap_err();
    assert_eq!(app.count(&AuthEvent::SessionExpired { after_playback: false }), 1);
    app.auth.sign_out();
    assert!(!app.auth.is_authenticated());
    assert!(servers.logouts().is_empty());
}

#[test]
fn silo_has_its_own_logout_route() {
    let (servers, app) = fixture();
    app.auth.activate("erin").unwrap();
    app.auth.sign_out();
    let logouts = servers.logouts();
    assert_eq!(logouts.len(), 1);
    assert_eq!((logouts[0].host.as_str(), logouts[0].path.as_str()), ("silo.test", "/api/v2/auth/logout"));
    assert_eq!(logouts[0].token, "erin-a1");
}

#[test]
fn signing_out_of_silo_renews_an_expired_token_first() {
    let (servers, app) = fixture();
    app.auth.activate("erin").unwrap();
    servers.expire("erin-a1", "erin-r1");
    app.auth.sign_out();
    let logouts = servers.logouts();
    let tokens: Vec<_> = logouts.iter().map(|request| request.token.as_str()).collect();
    assert_eq!(tokens, ["erin-a1", "access-r1"]);
    assert!(!servers.knows("access-r1"));
    assert_eq!(app.stored("erin", AccessToken), "");
}

#[test]
fn removing_a_tracked_connection_ends_its_server_session() {
    let (servers, app) = fixture();
    track(&app, &["alice", "erin"]);
    app.auth.remove_credentials(&app.config.connection("erin").unwrap());
    let logouts = servers.logouts();
    assert_eq!(logouts.len(), 1);
    assert_eq!((logouts[0].path.as_str(), logouts[0].token.as_str()), ("/api/v2/auth/logout", "erin-a1"));
    assert!(!servers.knows("erin-a1") && servers.knows("token-alice"));
}

#[test]
fn switching_never_ends_a_server_session() {
    let (servers, app) = fixture();
    track(&app, &["alice", "bob", "carol"]);
    app.auth.activate("carol").unwrap();
    track(&app, &["dave"]);
    app.auth.activate("dave").unwrap();
    app.auth.suspend();
    app.auth.activate("carol").unwrap();
    assert!(app.auth.is_authenticated());
    assert!(servers.logouts().is_empty());
}

#[test]
fn other_crates_send_requests_for_one_identity() {
    let (queue, app) = silo_app();
    let requests: &dyn ConnectionRequests = &app.auth;
    let identity = requests.identity(None).unwrap();
    assert_eq!((identity.provider_kind, identity.account_id.as_str()), (ProviderKind::Silo, "42"));
    assert_eq!(requests.identity(Some(&identity.connection_id)).as_ref(), Some(&identity));
    assert_eq!(requests.identity(Some("nobody")), None);
    queue.reply(200, "{}");
    let (options, cancel) = (RequestOptions::idempotent(), CancelToken::new());
    let request = ApiRequest::get("/api/v2/requests/mine");
    requests.send_as(&identity, &options, &cancel, &request).unwrap();
    assert_eq!(token_of(&queue.last()), "access-1");
    assert_eq!(header_of(&queue.last(), "X-Profile-Id"), "profile-1");

    // Another account's connection becomes the active one: the request still goes out as this one.
    replace_silo_account(&queue, &app);
    assert_ne!(requests.identity(None), Some(identity.clone()));
    queue.reply(200, "{}");
    requests.send_as(&identity, &options, &cancel, &request).unwrap();
    assert_eq!(token_of(&queue.last()), "access-1");

    // Another profile on the same connection is somebody else.
    let other = Identity { profile_id: "profile-2".into(), ..identity.clone() };
    queue.http.clear_requests();
    let refused = requests.send_as(&other, &options, &cancel, &request);
    assert_eq!(refused.unwrap_err(), ServiceError::SessionChanged);
    app.auth.remove_credentials(&app.config.connection(&identity.connection_id).unwrap());
    let refused = requests.send_as(&identity, &options, &cancel, &request);
    assert_eq!(refused.unwrap_err(), ServiceError::NotSignedIn);
    assert_eq!(queue.count("/api/v2/requests/mine"), 0);
}

#[test]
fn library_writes_reach_the_connection_that_owns_the_title() {
    let (servers, app) = fixture();
    let service = LibraryService::new(app.auth.clone());
    let (alice, erin) = (service.active().unwrap(), service.of(Some("erin")).unwrap());
    // Each card is offered what its own provider can do, whoever is active.
    assert!(erin.home_card_capabilities().dismissals && !erin.home_card_capabilities().resume_reset);
    assert!(!alice.home_card_capabilities().dismissals && alice.home_card_capabilities().resume_reset);

    let card = |connection: &str, id: &str| MediaItem {
        media: MediaRef::new(connection, id),
        progress_updated_at: "2026-10-30T20:15:00.000Z".into(),
        ..MediaItem::default()
    };
    servers.route(|request| request.path.starts_with("/api/v2/home/dismissals/").then(|| Reply::new(204, "")));
    servers.http.clear_requests();
    erin.set_home_dismissed(HomeSurface::ContinueWatching, &card("erin", "movie:heat"), true).unwrap();
    let requests = servers.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!((requests[0].host.as_str(), requests[0].token.as_str()), ("silo.test", "erin-a1"));
    assert!(alice.set_home_dismissed(HomeSurface::ContinueWatching, &card("alice", "m1"), true).is_err());
    assert_eq!(servers.requests().len(), 1);
}
