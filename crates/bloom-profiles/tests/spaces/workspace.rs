//! Switching, routing and accounts: the workspace cases of `tests/WorkspaceRoutingTest.cpp`, under
//! the same names, and what the rewrite adds.

use std::sync::Arc;

use bloom_http::testing::Reply;
use bloom_models::provider::HomeSurface;
use bloom_models::{MediaItem, MediaRef};
use bloom_profiles::{SpaceError, SpaceMode, WorkspaceError, WorkspaceEvent};
use bloom_services::auth::SignIn;
use bloom_services::{AuthEvent, ServiceError};

use crate::support::{App, Gate, Sent, app, eventually, lock, started};

const LOGOUT: &str = "/Sessions/Logout";

fn single(app: &App, name: &str, connection_id: &str) -> String {
    app.spaces.create(name, SpaceMode::Single, &[connection_id]).unwrap()
}

fn active_space(app: &App) -> String {
    app.spaces.active().map(|space| space.id).unwrap_or_default()
}

#[test]
fn plain_sign_in_gives_an_account_its_own_space() {
    let app = app();
    let space = app.spaces.active().unwrap();
    assert!(!space.is_merged());
    assert_eq!((space.name.as_str(), space.members[0].connection_id.as_str()), ("u-alice · media.test", "alice"));

    // Another account outside the active space selects the first space that shows it.
    let shared = app.spaces.create("Shared", SpaceMode::Merged, &["carol", "dave"]).unwrap();
    app.auth.activate("dave").unwrap();
    assert_eq!(active_space(&app), shared);
    // One in no space gets its own.
    app.auth.activate("bob").unwrap();
    assert_eq!(app.spaces.active().unwrap().name, "u-bob · media.test");
    assert_eq!(app.spaces.spaces().len(), 3);
    // The space stays when it shows the account.
    app.workspace.switch(&shared).unwrap();
    app.auth.activate("dave").unwrap();
    assert_eq!((active_space(&app), app.live()), (shared, "dave".into()));
}

#[test]
fn state_describes_spaces_and_accounts() {
    let app = app();
    let own = active_space(&app);
    let household = app.household();
    let carol = app.member_id(&household, "carol");
    app.spaces.set_member_label(&household, &carol, "Kids").unwrap();
    app.spaces.set_member_enabled(&household, &app.member_id(&household, "bob"), false).unwrap();

    let state = app.workspace.state().get();
    assert_eq!((state.active_space_id.as_str(), state.active_space_name.as_str()), (household.as_str(), "Household"));
    assert_eq!((state.merged, state.switching, state.adding), (true, false, false));
    assert_eq!(state.active_connection_id, "alice");
    assert_eq!(state.connections.len(), 4);
    let alice = &state.connections[0];
    assert_eq!((alice.label.as_str(), alice.account_label.as_str()), ("u-alice · media.test", "u-alice"));
    assert_eq!((alice.server_label.as_str(), alice.provider_name, alice.live), ("media.test", "Jellyfin", true));
    assert!(!state.connections[1].live);

    let [first, second] = &state.spaces[..] else { panic!("two spaces") };
    // The space has the name of its only source, so the line below names the server.
    assert_eq!(
        (first.id.as_str(), first.active, first.detail.as_str()),
        (own.as_str(), false, "Jellyfin · media.test")
    );
    assert_eq!((second.active, second.merged, second.members.len()), (true, true, 3));
    assert_eq!(second.summary, "u-alice · media.test, Kids");
    assert_eq!(second.detail, "3 sources · u-alice · media.test, Kids · 1 hidden");
    let shown: Vec<_> = second.members.iter().map(|member| (member.member.enabled, member.is_default)).collect();
    assert_eq!(shown, [(true, true), (false, false), (true, false)]);
    app.spaces.rename(&own, "Mine").unwrap();
    assert_eq!(app.workspace.state().get().spaces[0].detail, "u-alice · media.test");
}

#[test]
fn switching_signs_in_to_the_primary_source() {
    let app = app();
    let carol = single(&app, "Carol", "carol");
    assert_eq!(app.workspace.switch(&carol), Ok(SignIn::Done));
    assert_eq!((app.live(), active_space(&app)), ("carol".into(), carol.clone()));
    assert_eq!(*lock(&app.events), [WorkspaceEvent::Switched { space_id: carol.clone() }]);
    // Already here.
    assert_eq!(app.workspace.switch(&carol), Ok(SignIn::Done));
    assert_eq!(app.switched(), 1);
    assert_eq!(app.workspace.switch("gone"), Err(WorkspaceError::Space(SpaceError::UnknownSpace)));

    // A space that already shows the session still goes to its primary source.
    let pair = app.spaces.create("Pair", SpaceMode::Merged, &["bob", "carol"]).unwrap();
    app.workspace.switch(&pair).unwrap();
    assert_eq!(app.live(), "bob");
    assert!(!app.workspace.state().read(|state| state.switching));
}

#[test]
fn a_switch_falls_back_to_other_sources_then_to_the_space_before() {
    let app = app();
    let own = active_space(&app);
    let pair = app.spaces.create("Pair", SpaceMode::Merged, &["carol", "dave"]).unwrap();
    app.servers.account("token-carol", |carol| carol.offline = true);
    assert_eq!(app.workspace.switch(&pair), Ok(SignIn::Done));
    assert_eq!((app.live(), active_space(&app)), ("dave".into(), pair.clone()));

    app.workspace.switch(&own).unwrap();
    app.servers.account("token-dave", |dave| dave.offline = true);
    let error = app.workspace.switch(&pair).unwrap_err();
    assert!(matches!(&error, WorkspaceError::Service(ServiceError::Refused(_))), "{error:?}");
    assert_eq!((app.live(), active_space(&app)), ("alice".into(), own));
    assert_eq!(app.switched(), 2);
    assert_eq!(lock(&app.events).last(), Some(&WorkspaceEvent::SwitchFailed(error)));
    let state = app.workspace.state().get();
    assert!(!state.switching && state.active_connection_id == "alice");
    // Alice was never signed out on the way.
    assert_eq!(app.signed_out(), 0);
    assert!(app.servers.logouts().is_empty());
}

#[test]
fn skipped_member_keeps_restoring_until_next_finishes() {
    let app = app();
    app.config.upsert_connection(
        crate::support::connection(bloom_models::provider::ProviderKind::Jellyfin, "nosignin", "media.test", "u-x"),
        false,
    );
    let id = app.spaces.create("First has none", SpaceMode::Merged, &["nosignin", "carol"]).unwrap();
    // The first source has no saved sign-in: the switch goes on to the next in one go.
    let states = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (seen, workspace) = (states.clone(), app.workspace.clone());
    app.auth.events().subscribe(move |_| lock(&seen).push(workspace.state().read(|state| state.switching))).forever();
    assert_eq!(app.workspace.switch(&id), Ok(SignIn::Done));
    assert_eq!((app.live(), app.switched(), app.failures()), ("carol".into(), 1, 0));
    assert!(!lock(&states).is_empty() && lock(&states).iter().all(|switching| *switching));
}

#[test]
fn a_newer_switch_replaces_a_running_one() {
    let app = app();
    let own = active_space(&app);
    let (carol, dave) = (single(&app, "Carol", "carol"), single(&app, "Dave", "dave"));
    let gate = Gate::default();
    let held = gate.clone();
    app.servers.hook(move |request| {
        if request.token == "token-carol" {
            held.pass();
        }
        None
    });
    let slow = |target: &str| {
        app.servers.clear();
        let (workspace, target) = (app.workspace.clone(), target.to_owned());
        let running = std::thread::spawn(move || workspace.switch(&target));
        eventually("the sign-in to start", || !app.servers.requests().is_empty());
        running
    };
    let first = slow(&carol);
    assert!(app.workspace.state().read(|state| state.switching));
    app.servers.account("token-dave", |dave| dave.offline = true);
    // It fails, and goes back to where the first switch started.
    assert!(matches!(app.workspace.switch(&dave), Err(WorkspaceError::Service(_))));
    assert_eq!((app.live(), active_space(&app)), ("alice".into(), own.clone()));
    gate.open();
    assert_eq!(first.join().unwrap(), Err(WorkspaceError::Superseded));
    assert_eq!((app.live(), active_space(&app)), ("alice".into(), own.clone()));

    // Going back to the space whose session is still live gives the switch up as well.
    let gate = Gate::default();
    let held = gate.clone();
    app.servers.hook(move |request| {
        if request.token == "token-carol" {
            held.pass();
        }
        None
    });
    let second = slow(&carol);
    assert_eq!(app.workspace.switch(&own), Ok(SignIn::Done));
    gate.open();
    assert_eq!(second.join().unwrap(), Err(WorkspaceError::Superseded));
    assert_eq!((app.live(), active_space(&app)), ("alice".into(), own));
    assert!(!app.workspace.state().read(|state| state.switching));
}

#[test]
fn routing_switches_session_without_deleting_credentials() {
    let app = app();
    app.household();
    let switched = app.switched();
    assert_eq!(app.workspace.route("carol"), Ok(()));
    assert_eq!(app.live(), "carol");
    assert_eq!(app.auth.active_connection().unwrap().base_url, "https://other.test");
    assert_eq!(app.token_of("alice"), "token-alice");
    assert!(app.workspace.state().read(|state| state.merged) && app.catalog.is_active());
    // A route is no switch: the page stays.
    assert_eq!(app.switched(), switched);

    // Already there: nothing to ask, nothing to tell.
    app.servers.clear();
    let version = app.workspace.state().version();
    assert_eq!(app.workspace.route("carol"), Ok(()));
    assert_eq!(app.workspace.route(""), Ok(()));
    assert!(app.servers.requests().is_empty());
    assert_eq!(app.workspace.state().version(), version);

    assert_eq!(app.workspace.route("dave"), Err(WorkspaceError::OutsideSpace));
    assert_eq!(app.live(), "carol");
}

#[test]
fn failed_route_falls_back_to_previous_session() {
    let app = app();
    app.household();
    app.servers.account("token-carol", |carol| carol.offline = true);
    let error = app.workspace.route("carol").unwrap_err();
    assert!(error.user_message().contains("Could not reach the server"), "{error}");
    assert_eq!((app.live(), app.signed_out()), ("alice".into(), 0));
    assert!(!app.workspace.state().read(|state| state.switching));
    // An unreachable server never costs the sign-in.
    assert_eq!(app.token_of("carol"), "token-carol");
}

#[test]
fn route_needing_sign_in_fails_without_sticking() {
    let app = app();
    app.add_erin();
    app.servers.account("erin-a1", |erin| erin.household = true);
    let id = app.merged("Mixed", &["alice", "erin"]);
    let switched = app.switched();
    assert_eq!(app.workspace.route("erin"), Err(WorkspaceError::NeedsSignIn));
    assert!(!app.workspace.state().read(|state| state.switching));
    // The login screen goes on as a plain sign-in, in the same space.
    assert_eq!(app.auth.select_profile("p-2"), Ok(SignIn::Done));
    assert_eq!((app.live(), active_space(&app)), ("erin".into(), id));
    assert_eq!(app.switched(), switched);
}

#[test]
fn switch_needing_sign_in_finishes_after_login() {
    let app = app();
    app.add_erin();
    app.servers.account("erin-a1", |erin| erin.household = true);
    let erin = single(&app, "Erin", "erin");
    assert_eq!(app.workspace.switch(&erin), Ok(SignIn::ChooseProfile));
    let state = app.workspace.state().get();
    assert!(!state.switching && state.active_space_id == erin);
    assert_eq!(app.switched(), 0);
    // Edits keep working while the login screen is up.
    app.spaces.rename(&erin, "Erin's").unwrap();
    assert_eq!(app.auth.select_profile("p-1"), Ok(SignIn::Done));
    assert_eq!((app.live(), active_space(&app)), ("erin".into(), erin));
    assert_eq!((app.switched(), app.failures()), (1, 0));
}

#[test]
fn a_login_during_a_switch_wins() {
    let app = app();
    let carol = single(&app, "Carol", "carol");
    let gate = Gate::default();
    let held = gate.clone();
    app.servers.hook(move |request| {
        if request.token == "token-carol" {
            held.pass();
        }
        None
    });
    app.servers.clear();
    let workspace = app.workspace.clone();
    let running = std::thread::spawn(move || workspace.switch(&carol));
    eventually("the sign-in to start", || !app.servers.requests().is_empty());
    assert_eq!(app.auth.activate("dave"), Ok(SignIn::Done));
    gate.open();
    assert_eq!(running.join().unwrap(), Err(WorkspaceError::Superseded));
    assert_eq!(app.live(), "dave");
    assert!(app.spaces.active().unwrap().shows("dave"));
    assert!(!app.workspace.state().read(|state| state.switching));
}

#[test]
fn added_connection_joins_target_workspace() {
    let app = app();
    let household = app.household();
    app.workspace.begin_add(Some(&household));
    assert!(app.workspace.state().read(|state| state.adding && state.active_connection_id.is_empty()));
    assert_eq!((app.signed_out(), app.live()), (1, String::new()));
    assert_eq!(app.token_of("alice"), "token-alice");

    // The login screen signs Dave in.
    app.auth.activate("dave").unwrap();
    assert!(!app.workspace.state().read(|state| state.adding));
    let space = app.spaces.active().unwrap();
    assert_eq!((space.id, space.members.len()), (household, 4));
    assert_eq!(space.members.last().unwrap().connection_id, "dave");
    assert_eq!(app.live(), "dave");
}

#[test]
fn an_added_account_gets_or_reuses_its_own_space() {
    let app = app();
    app.workspace.begin_add(None);
    app.auth.activate("dave").unwrap();
    let dave = app.spaces.active().unwrap();
    assert_eq!((dave.name.as_str(), dave.is_merged()), ("u-dave · third.test", false));

    // Also when a merged space shows it: the account was asked for by itself.
    app.merged("Pair", &["dave", "carol"]);
    app.workspace.begin_add(Some("a space that is gone"));
    app.auth.activate("dave").unwrap();
    assert_eq!(active_space(&app), dave.id);
    // A single space that gets a second source becomes a merged one.
    app.workspace.begin_add(Some(&dave.id));
    app.auth.activate("carol").unwrap();
    assert!(app.spaces.active().is_some_and(|space| space.id == dave.id && space.is_merged()));
}

#[test]
fn canceling_an_add_goes_back() {
    let app = app();
    let household = app.household();
    app.workspace.route("carol").unwrap();
    app.workspace.begin_add(None);
    // Asking twice keeps the session to go back to.
    app.workspace.begin_add(Some(&household));
    assert_eq!(app.live(), "");
    assert_eq!(app.workspace.cancel_add(), Ok(()));
    assert_eq!((app.live(), active_space(&app)), ("carol".into(), household));
    assert!(!app.workspace.state().read(|state| state.adding || state.switching));
    // Nothing to cancel any more.
    assert_eq!(app.workspace.cancel_add(), Ok(()));
}

#[test]
fn adding_again_while_going_back_keeps_the_way_back() {
    let app = app();
    app.workspace.begin_add(None);
    let gate = Gate::default();
    let held = gate.clone();
    app.servers.hook(move |_| {
        held.pass();
        None
    });
    app.servers.clear();
    let workspace = app.workspace.clone();
    let returning = std::thread::spawn(move || workspace.cancel_add());
    eventually("the way back to start", || !app.servers.requests().is_empty());
    app.workspace.begin_add(None);
    gate.open();
    assert_eq!(returning.join().unwrap(), Err(WorkspaceError::Superseded));
    assert_eq!((app.live(), app.workspace.state().read(|state| state.adding)), (String::new(), true));
    assert_eq!(app.workspace.cancel_add(), Ok(()));
    assert_eq!(app.live(), "alice");
}

#[test]
fn a_sign_in_after_a_failed_way_back_is_followed() {
    let app = app();
    let carol = single(&app, "Carol", "carol");
    app.workspace.begin_add(None);
    app.servers.account("token-alice", |account| account.offline = true);
    assert!(app.workspace.cancel_add().is_err());
    // At the login screen.
    app.auth.activate("carol").unwrap();
    assert_eq!((app.live(), active_space(&app)), ("carol".into(), carol));
}

#[test]
fn adding_an_account_while_the_server_is_down_keeps_the_saved_one() {
    let app = started(&[]);
    app.servers.account("token-alice", |account| account.offline = true);
    app.auth.restore().unwrap_err();
    app.workspace.begin_add(None);
    app.auth.set_provider_choice(Some(bloom_models::provider::ProviderKind::Silo));
    assert_eq!(app.token_of("alice"), "token-alice");
}

#[test]
fn adding_during_a_switch_returns_to_the_session_before_it() {
    let app = app();
    let carol = single(&app, "Carol", "carol");
    let gate = Gate::default();
    let held = gate.clone();
    app.servers.hook(move |request| {
        if request.token == "token-carol" {
            held.pass();
        }
        None
    });
    app.servers.clear();
    let workspace = app.workspace.clone();
    let running = std::thread::spawn(move || workspace.switch(&carol));
    eventually("the sign-in to start", || !app.servers.requests().is_empty());
    app.workspace.begin_add(None);
    gate.open();
    assert_eq!(running.join().unwrap(), Err(WorkspaceError::Superseded));
    let state = app.workspace.state().get();
    assert!(state.adding && !state.switching && state.active_connection_id.is_empty());
    assert_eq!(app.workspace.cancel_add(), Ok(()));
    // Carol's space was selected already, so her sign-in follows Alice's.
    assert_eq!(app.live(), "carol");
}

#[test]
fn removing_connection_affects_only_that_account() {
    let app = app();
    let household = app.household();
    let bob = app.config.connection("bob").unwrap();
    app.servers.clear();
    assert_eq!(app.workspace.remove_connection("bob"), Ok(()));
    assert_eq!(app.config.connection("bob"), None);
    // Bob's session is ended on the server; Alice's on the same server keeps working.
    let logouts = app.servers.logouts();
    assert_eq!((logouts.len(), logouts[0].token.as_str(), logouts[0].path.as_str()), (1, "token-bob", LOGOUT));
    assert!(!app.servers.knows("token-bob") && app.servers.knows("token-alice"));
    assert!(app.auth.loaded_session("bob").is_none());
    assert_eq!(app.token(&bob), "");
    assert_eq!((app.token_of("alice"), app.live()), ("token-alice".into(), "alice".into()));
    assert_eq!(app.spaces.space(&household).unwrap().members.len(), 2);

    // Dave is in no space, so no session is loaded that could be ended.
    app.workspace.remove_connection("dave").unwrap();
    assert_eq!(app.servers.logouts().len(), 1);
    app.workspace.remove_connection("carol").unwrap();
    let last = app.servers.logouts().pop().unwrap();
    assert_eq!((last.host.as_str(), last.token.as_str()), ("other.test", "token-carol"));
    assert_eq!(app.failures(), 0);
    assert_eq!(app.workspace.remove_connection("carol"), Err(SpaceError::UnknownAccount.into()));
}

#[test]
fn removing_the_live_account_goes_on_in_the_next_source_or_space() {
    let app = app();
    let household = app.household();
    app.workspace.remove_connection("alice").unwrap();
    assert_eq!((app.live(), active_space(&app)), ("bob".into(), household.clone()));
    assert!(!app.servers.knows("token-alice"));

    let dave = single(&app, "Dave", "dave");
    app.spaces.reorder(&[&dave, &household]).unwrap();
    for id in ["bob", "carol"] {
        app.workspace.remove_connection(id).unwrap();
    }
    assert_eq!((app.live(), active_space(&app)), ("dave".into(), dave));
    app.workspace.remove_connection("dave").unwrap();
    assert_eq!((app.live(), active_space(&app)), (String::new(), String::new()));
    assert!(app.spaces.spaces().is_empty() && app.config.connections().is_empty());
}

#[test]
fn removing_the_active_space_continues_in_the_next() {
    let app = app();
    let own = active_space(&app);
    let carol = single(&app, "Carol", "carol");
    app.workspace.switch(&carol).unwrap();
    app.spaces.remove(&carol).unwrap();
    assert_eq!((app.live(), active_space(&app)), ("alice".into(), own));
    assert_eq!(app.switched(), 2);
    // The account stays.
    assert_eq!(app.token_of("carol"), "token-carol");
}

#[test]
fn removing_to_one_source_makes_space_single() {
    let app = app();
    let id = app.merged("Pair", &["alice", "carol"]);
    // Carol is hidden, then Alice goes: what is left is shown again.
    app.spaces.set_member_enabled(&id, &app.member_id(&id, "carol"), false).unwrap();
    app.spaces.remove_member(&id, &app.member_id(&id, "alice")).unwrap();
    let space = app.spaces.space(&id).unwrap();
    assert_eq!((space.mode, space.members.len()), (SpaceMode::Single, 1));
    let carol = &space.members[0];
    assert!(carol.enabled && carol.connection_id == "carol" && carol.id == space.default_member_id);
    assert_eq!((app.live(), app.token_of("alice")), ("carol".into(), "token-alice".into()));
}

#[test]
fn hiding_the_live_source_moves_to_another() {
    let app = app();
    let id = app.household();
    app.spaces.set_member_enabled(&id, &app.member_id(&id, "alice"), false).unwrap();
    assert_eq!(app.live(), "bob");
    // No source left answers: the session stays, and the failure is told once.
    app.servers.account("token-carol", |carol| carol.offline = true);
    app.spaces.set_member_enabled(&id, &app.member_id(&id, "bob"), false).unwrap();
    assert_eq!((app.live(), app.failures()), ("bob".into(), 1));
    assert!(!app.workspace.state().read(|state| state.switching));
}

#[test]
fn switching_spaces_never_ends_server_sessions() {
    let app = app();
    let household = app.household();
    app.workspace.route("carol").unwrap();
    app.workspace.switch(&single(&app, "Just Dave", "dave")).unwrap();
    assert_eq!(app.live(), "dave");
    app.workspace.begin_add(Some(&household));
    assert_eq!(app.live(), "");
    app.workspace.cancel_add().unwrap();
    assert_eq!(app.live(), "dave");
    assert!(app.servers.logouts().is_empty());
}

#[test]
fn signing_out_keeps_the_account_and_its_space() {
    let app = app();
    let household = app.household();
    app.workspace.sign_out();
    assert_eq!((app.live(), active_space(&app)), (String::new(), household.clone()));
    assert_eq!(app.servers.logouts().len(), 1);
    assert_eq!(app.token_of("alice"), "");
    assert!(app.config.connection("alice").is_some());
    // The other sources keep their sessions, not the one signed out.
    assert!(app.auth.loaded_session("alice").is_none() && app.auth.loaded_session("bob").is_some());
    // Picking the space again finds the next source.
    app.workspace.switch(&household).unwrap();
    assert_eq!(app.live(), "bob");
}

#[test]
fn a_space_with_nothing_shown_is_refused() {
    let app = app();
    let own = active_space(&app);
    let id = single(&app, "Carol", "carol");
    let mut json = app.config.bloom_profiles();
    json["items"][1]["members"][0]["enabled"] = false.into();
    app.config.set_bloom_profiles(json);
    app.spaces.reload();
    assert_eq!(app.workspace.switch(&id), Err(SpaceError::LastShownSource.into()));
    assert_eq!((app.live(), active_space(&app)), ("alice".into(), own));
}

#[test]
fn a_merged_space_active_at_startup_keeps_its_live_source() {
    let app = started(&[("Household", &["bob", "alice"])]);
    let household = active_space(&app);
    app.auth.restore().unwrap();
    assert_eq!((app.live(), active_space(&app)), ("alice".into(), household));
    assert_eq!(app.spaces.spaces().len(), 1);
    assert_eq!((app.switched(), app.failures()), (0, 0));
    let app = app.restart();
    app.auth.restore().unwrap();
    assert_eq!((app.live(), app.spaces.spaces().len()), ("alice".into(), 1));
}

/// Others read the space on hearing of a sign-in, so it must be settled by then.
#[test]
fn listeners_find_the_space_settled() {
    let app = app();
    let (spaces, seen) = (app.spaces.clone(), Arc::new(std::sync::Mutex::new(Vec::new())));
    let log = seen.clone();
    let on_auth = move |event: &AuthEvent| {
        if let AuthEvent::SignedIn { connection_id } = event {
            lock(&log).push(spaces.active().is_some_and(|space| space.shows(connection_id)));
        }
    };
    app.auth.events().subscribe(on_auth).forever();
    app.auth.activate("dave").unwrap();
    app.workspace.switch(&single(&app, "Carol", "carol")).unwrap();
    assert_eq!(*lock(&seen), [true, true]);
}

#[test]
fn errors_name_no_address_or_token() {
    let app = app();
    app.household();
    app.servers.hook(|request| (request.token == "token-carol").then(|| Reply::json(401, "token-carol")));
    let error = app.workspace.route("carol").unwrap_err();
    for text in [format!("{error}"), format!("{error:?}"), format!("{:?}", app.workspace.state().get().spaces)] {
        assert!(!text.contains("token-carol"), "{text}");
    }
}

/// A card carries its owner, and its writes never travel on another session.
#[test]
fn home_card_writes_reach_the_owning_member() {
    let app = app();
    app.add_erin();
    app.merged("Mixed", &["alice", "erin"]);
    // Each card offers what its own server can do, whoever is live.
    let offers = |id: &str| app.library.loaded(id).unwrap().home_card_capabilities();
    assert!(offers("erin").dismissals && !offers("erin").resume_reset);
    assert!(!offers("alice").dismissals && offers("alice").resume_reset);

    let card = MediaItem {
        media: MediaRef::new("erin", "movie:heat"),
        progress_updated_at: "2026-10-30T20:15:00.000Z".into(),
        ..MediaItem::default()
    };
    let writes = |request: &Sent| request.path.contains("/dismissals/") || request.path.ends_with("/UserData");
    app.servers.hook(move |request| writes(request).then(|| Reply::json(200, "{}")));
    app.workspace.route(&card.media.connection_id).unwrap();
    app.library.active().unwrap().set_home_dismissed(HomeSurface::ContinueWatching, &card, true).unwrap();
    app.workspace.route("alice").unwrap();
    app.library.active().unwrap().clear_resume_position("m1").unwrap();
    let sent: Vec<_> = app.servers.requests().into_iter().filter(writes).map(|sent| (sent.token, sent.path)).collect();
    let dismissal = "/api/v2/home/dismissals/continue_watching/movie%3Aheat";
    assert_eq!(
        sent,
        [("erin-a1".to_owned(), dismissal.to_owned()), ("token-alice".to_owned(), "/UserItems/m1/UserData".to_owned())]
    );
}
