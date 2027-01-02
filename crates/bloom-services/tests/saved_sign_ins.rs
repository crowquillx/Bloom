//! What it takes to lose a saved sign-in: the server's own refusal, or the user's sign-out.

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bloom_config::security::CredentialKind::{AccessToken, RefreshToken};
use bloom_http::NetworkFailure;
use bloom_http::testing::Reply;
use bloom_models::provider::ProviderKind;
use bloom_services::ServiceError;
use bloom_services::auth::{Attempt, SignIn, SignInStep};
use support::*;

const ME: &str = r#"{"id":"42","username":"Alice","role":"user","permissions":[],"download_allowed":true}"#;
const TWO_PROFILES: &str = r#"{"items":[{"id":"p-1","name":"A","has_pin":false,"is_child":false,"is_primary":true},{"id":"p-2","name":"B","has_pin":false,"is_child":false,"is_primary":false}]}"#;

fn jellyfin() -> (Queue, App) {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    app.save(&connection(ProviderKind::Jellyfin, "alice", "media.test", "u"), "token-1", "", true);
    (queue, app)
}

/// A saved Silo account that has to choose its profile again.
fn silo_without_profile() -> (Queue, App) {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    let mut saved = connection(ProviderKind::Silo, "erin", "silo.example.test", "42");
    saved.profile_id = String::new();
    app.save(&saved, "access-1", "refresh-1", true);
    queue.route("/api/v2/account/me", 200, ME).route("/api/v2/profiles", 200, TWO_PROFILES);
    (queue, app)
}

#[test]
fn an_answer_that_proves_nothing_keeps_the_sign_in() {
    let answers = [
        (Reply::new(200, "<html>Welcome to the hotel</html>"), "Something other than your media server answered"),
        (Reply::new(403, "denied by the proxy"), "The server, or a proxy in front of it, refused access."),
        (Reply::new(200, r#"{"Id":"someone-else","Name":"Bob"}"#), "The server answered for another account."),
        (Reply::fail(NetworkFailure::Unreachable), "Could not reach the server."),
    ];
    for (answer, message) in answers {
        let (queue, app) = jellyfin();
        queue.route_with("/Users/u", move || answer.clone());
        let error = app.auth.restore().unwrap_err();
        assert!(error.user_message().starts_with(message), "{error}");
        assert!(error.user_message().contains("Your sign-in is saved"), "{error}");
        assert_eq!(app.stored("alice", AccessToken), "token-1", "{message}");
        // Home offers to try again, which restores again.
        queue.route("/Users/u", 200, r#"{"Id":"u","Name":"Alice"}"#);
        assert_eq!(app.auth.restore(), Ok(Some(SignIn::Done)), "{message}");
    }
}

#[test]
fn a_401_that_cannot_be_renewed_ends_the_sign_in() {
    let (queue, app) = jellyfin();
    queue.route("/Users/u", 401, "");
    assert_eq!(app.auth.restore(), Err(ServiceError::NotSignedIn));
    assert_eq!(app.stored("alice", AccessToken), "");
    assert_eq!(app.config.active_connection(), None);
}

#[test]
fn only_a_401_to_the_renewal_ends_a_silo_sign_in() {
    for (status, kept) in [(400, true), (403, true), (503, true), (401, false)] {
        let (queue, app) = silo_without_profile();
        queue.route("/api/v2/account/me", 401, problem(401, "invalid_token"));
        queue.route("/api/v2/auth/refresh", status, "");
        let error = app.auth.restore().unwrap_err();
        assert_eq!(error == ServiceError::NotSignedIn, !kept, "{status}: {error}");
        assert_eq!(app.stored("erin", RefreshToken), if kept { "refresh-1" } else { "" }, "{status}");
        if kept {
            // The refusal is not remembered against the next try.
            queue.route("/api/v2/account/me", 200, ME);
            assert_eq!(app.auth.restore(), Ok(Some(SignIn::ChooseProfile)), "{status}");
        }
    }
}

#[test]
fn choosing_a_server_type_keeps_the_sign_in_of_an_unreachable_server() {
    let (queue, app) = jellyfin();
    queue.route_with("/Users/u", unreachable);
    app.auth.restore().unwrap_err();
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    app.auth.check_sign_in_options("https://other.test");
    assert_eq!(app.stored("alice", AccessToken), "token-1");
}

#[test]
fn choosing_a_server_type_leaves_a_live_session_saved() {
    let (_queue, app) = silo_app();
    let id = app.auth.active().unwrap().id().to_owned();
    app.auth.set_provider_choice(Some(ProviderKind::Jellyfin));
    assert!(!app.auth.is_authenticated());
    assert_eq!(app.stored(&id, AccessToken), "access-1");
}

#[test]
fn backing_out_of_the_profiles_keeps_a_saved_account() {
    let (_queue, app) = silo_without_profile();
    assert_eq!(app.auth.restore(), Ok(Some(SignIn::ChooseProfile)));
    app.auth.abandon_sign_in(&app.auth.latest_attempt());
    assert_eq!(app.auth.step(), SignInStep::Credentials);
    assert_eq!((app.stored("erin", AccessToken), app.stored("erin", RefreshToken)), ("access-1".into(), "refresh-1".into()));
    assert_eq!(app.auth.activate("erin"), Ok(SignIn::ChooseProfile));

    // The same with a new password sign-in to that account, which brought newer tokens.
    let (queue, app) = silo_without_profile();
    queue.reply(200, SILO_LOGIN.replace("access-1", "access-2"));
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    assert_eq!(app.auth.sign_in(SILO, "Alice", &"password".into()), Ok(SignIn::ChooseProfile));
    app.auth.abandon_sign_in(&app.auth.latest_attempt());
    assert_eq!(app.stored("erin", AccessToken), "access-2");
}

#[test]
fn backing_out_of_a_new_sign_in_leaves_no_credentials() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    // Twice: the account is listed the second time, but still has nothing saved.
    let ways: [fn(&App); 2] = [|app| app.auth.abandon_sign_in(&app.auth.latest_attempt()), |app| app.auth.set_provider_choice(None)];
    for back_out in ways {
        queue.reply(200, SILO_LOGIN).reply(200, TWO_PROFILES);
        assert_eq!(app.auth.sign_in(SILO, "Alice", &"password".into()), Ok(SignIn::ChooseProfile));
        let id = app.auth.active_connection().unwrap().connection_id;
        assert_eq!(app.stored(&id, AccessToken), "access-1");
        back_out(&app);
        assert_eq!((app.stored(&id, AccessToken), app.stored(&id, RefreshToken)), (String::new(), String::new()));
        assert_eq!(app.auth.active_connection(), None);
    }
}

#[test]
fn an_abandoned_sign_in_touches_no_other() {
    let (queue, app) = silo_app();
    // Given up before a thread took it on: nothing is asked, and whoever is signed in stays.
    let attempt = Attempt::default();
    attempt.cancel();
    let gone = Err(ServiceError::SessionChanged);
    assert_eq!(app.auth.sign_in_as(&attempt, SILO, "Bob", &"password".into()), gone);
    assert_eq!(app.auth.select_profile_as(&attempt, "profile-1"), gone);
    app.auth.abandon_sign_in(&attempt);
    assert!(app.auth.is_authenticated() && queue.requests().is_empty() && app.events().is_empty());

    // Given up late, when another one is done already.
    let (auth, late, second) = (app.auth.clone(), Attempt::default(), Attempt::default());
    let slow = late.clone();
    queue.during(move || slow.cancel(), answer(200, SILO_LOGIN)).reply(200, SILO_LOGIN).reply(200, ONE_PROFILE);
    assert_eq!(auth.sign_in_as(&late, SILO, "Alice", &"password".into()), gone);
    assert_eq!(auth.sign_in_as(&second, SILO, "Alice", &"password".into()), Ok(SignIn::Done));
    app.clear_events();
    auth.abandon_sign_in(&late);
    assert!(auth.is_authenticated() && app.events().is_empty());
    // Its own is left.
    auth.abandon_sign_in(&second);
    assert!(!auth.is_authenticated());
}

#[test]
fn a_sign_in_abandoned_while_the_keyring_is_read_leaves_nothing_active() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    let attempt = Attempt::default();
    let (auth, abandoned) = (app.auth.clone(), attempt.clone());
    app.keyring.during_read(move || auth.abandon_sign_in(&abandoned));
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    queue.reply(200, SILO_LOGIN).reply(200, ONE_PROFILE);
    let result = app.auth.sign_in_as(&attempt, SILO, "Alice", &"password".into());
    assert_eq!(result, Err(ServiceError::SessionChanged));
    assert_eq!(app.config.active_connection(), None);
}

#[test]
fn a_new_jellyfin_sign_in_abandoned_while_it_is_saved_leaves_nothing() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    app.auth.set_provider_choice(Some(ProviderKind::Jellyfin));
    let attempt = Attempt::default();
    let abandoned = attempt.clone();
    let _watch = app.config.changes().subscribe(move |_| abandoned.cancel());
    queue.reply(200, r#"{"AccessToken":"new","User":{"Id":"a","Name":"Alice"}}"#);
    let result = app.auth.sign_in_as(&attempt, JELLYFIN, "Alice", &"password".into());
    assert_eq!(result, Err(ServiceError::SessionChanged));
    app.auth.abandon_sign_in(&attempt);
    assert!(app.auth.flush_credentials(Duration::from_secs(5)));
    assert_eq!(app.config.active_connection(), None);
    assert!(app.keyring.is_empty());
}

#[test]
fn a_late_renewal_does_not_replace_a_newer_sign_in() {
    let (queue, app) = silo_app();
    let id = app.auth.active().unwrap().id().to_owned();
    let (auth, replies) = (app.auth.clone(), queue.clone());
    let again = move || {
        auth.suspend();
        replies.reply(200, SILO_LOGIN.replace("-1", "-new")).reply(200, ONE_PROFILE);
        assert_eq!(auth.sign_in(SILO, "Alice", &"password".into()), Ok(SignIn::Done));
    };
    let renewed = r#"{"access_token":"access-2","refresh_token":"refresh-2","expires_in":900}"#;
    queue.reply(401, problem(401, "invalid_token")).during(again, answer(200, renewed));
    assert!(app.auth.ping(None).is_err());
    // The renewal goes on by itself.
    eventually("the next sign-in", || app.auth.is_authenticated() && queue.left() == 0);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!((app.stored(&id, AccessToken).as_str(), app.stored(&id, RefreshToken).as_str()), ("access-new", "refresh-new"));
}

#[test]
fn a_sign_in_waits_for_the_one_that_is_being_left() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    app.auth.set_provider_choice(Some(ProviderKind::Silo));
    queue.reply(200, SILO_LOGIN).reply(200, TWO_PROFILES);
    let first = Attempt::default();
    assert_eq!(app.auth.sign_in_as(&first, SILO, "Alice", &"password".into()), Ok(SignIn::ChooseProfile));
    queue.reply(200, SILO_LOGIN).reply(200, ONE_PROFILE);
    // The next one begins while the first is only half gone.
    let (auth, next) = (app.auth.clone(), Arc::new(Mutex::new(None)));
    let (started, begun) = (next.clone(), Mutex::new(Some(auth)));
    let _watch = app.config.changes().subscribe(move |_| {
        let auth = lock(&begun).take();
        if let Some(auth) = auth {
            *lock(&started) = Some(std::thread::spawn(move || auth.sign_in(SILO, "Alice", &"password".into())));
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    app.auth.abandon_sign_in(&first);
    let next = lock(&next).take().expect("the settings changed");
    assert_eq!(next.join().unwrap(), Ok(SignIn::Done));
    assert!(app.auth.is_authenticated());
    let id = app.config.active_connection().expect("an active connection").connection_id;
    assert_eq!(app.stored(&id, AccessToken), "access-1");
}

#[test]
fn a_change_the_keyring_refused_is_stored_later() {
    let limit = Duration::from_secs(5);
    let (queue, app) = silo_app();
    let session = app.auth.active().unwrap();
    app.keyring.refuse(usize::MAX);
    queue.reply(401, problem(401, "invalid_token"));
    queue.reply(200, r#"{"access_token":"access-2","refresh_token":"refresh-2","expires_in":900}"#).reply(200, "{}");
    app.auth.ping(None).unwrap();
    assert!(!app.auth.flush_credentials(limit), "nothing was stored");
    app.keyring.refuse(0);
    assert!(app.auth.flush_credentials(limit));
    assert_eq!(app.stored(session.id(), RefreshToken), "refresh-2");

    // A sign-out that failed must not delete the sign-in that came after it.
    app.keyring.refuse(usize::MAX);
    app.auth.discard();
    assert!(!app.auth.flush_credentials(limit));
    // Refused once more, just before the new credentials are taken.
    app.keyring.refuse(1);
    sign_in_to_silo(&queue, &app);
    assert!(app.auth.flush_credentials(limit));
    assert_eq!(app.stored(session.id(), RefreshToken), "refresh-1");
}

#[test]
fn the_next_change_brings_a_refused_removal_along() {
    let (_queue, app) = jellyfin();
    let alice = app.config.connection("alice").unwrap();
    let bob = connection(ProviderKind::Jellyfin, "bob", "media.test", "b");
    app.save(&bob, "token-2", "", false);
    app.keyring.refuse(usize::MAX);
    app.auth.remove_credentials(&alice);
    app.auth.flush_credentials(Duration::from_secs(5));
    app.keyring.refuse(0);
    let store = app.credentials();
    assert!(store.read(&alice, AccessToken).unwrap().is_some());
    app.auth.remove_credentials(&bob);
    eventually("both removals", || store.read(&alice, AccessToken).unwrap().is_none() && store.read(&bob, AccessToken).unwrap().is_none());
}
