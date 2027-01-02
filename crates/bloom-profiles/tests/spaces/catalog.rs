//! Reading merged spaces: the catalog cases of `tests/WorkspaceRoutingTest.cpp`, under the same
//! names, and what the rewrite adds.

use std::sync::{Arc, Mutex};

use bloom_models::LibraryView;
use bloom_profiles::{CatalogError, CatalogEvent, PersonMatch, SourceState, SpaceMode, SpacesEvent};
use serde_json::json;

use crate::support::{App, Gate, app, eventually, lock, movie, playable, refs, series, started, view};

fn view_refs(views: &[LibraryView]) -> Vec<String> {
    views.iter().map(|view| format!("{}/{}", view.media.connection_id, view.library_id())).collect()
}

fn people_refs(people: &[PersonMatch]) -> Vec<String> {
    let of = |found: &PersonMatch| format!("{}/{}", found.person.media.connection_id, found.person.media.item_id);
    people.iter().map(of).collect()
}

fn libraries(app: &App) -> Vec<String> {
    view_refs(&app.catalog.libraries(|_| {}).unwrap())
}

#[test]
fn merged_reads_use_each_members_own_credentials() {
    let app = app();
    app.household();
    assert!(app.catalog.is_active());
    assert_eq!(app.source_state("bob"), SourceState::Loading);
    app.servers.clear();
    let views = app.catalog.libraries(|_| {}).unwrap();
    // The same library ID of two users on one server stays two libraries.
    assert_eq!(view_refs(&views), ["alice/lib-movies", "bob/lib-movies", "carol/lib-shows"]);
    assert_eq!(views[1].source_label, "u-bob · media.test");
    let mut sent: Vec<_> = app.servers.requests().into_iter().map(|sent| (sent.host, sent.token, sent.path)).collect();
    sent.sort();
    let request = |host: &str, token: &str| (host.to_owned(), token.to_owned(), "/UserViews".to_owned());
    let expected = [
        request("media.test", "token-alice"),
        request("media.test", "token-bob"),
        request("other.test", "token-carol"),
    ];
    assert_eq!(sent, expected);
    assert_eq!(app.live(), "alice");
    assert_eq!(app.source_state("bob"), SourceState::Ready);
}

#[test]
fn unavailable_member_degrades_only_its_source() {
    let app = app();
    app.household();
    app.servers.account("token-carol", |carol| carol.offline = true);
    assert_eq!(libraries(&app), ["alice/lib-movies", "bob/lib-movies"]);
    assert!(matches!(app.source_state("carol"), SourceState::Failed(message) if !message.is_empty()));
    assert_eq!((app.source_state("alice"), app.live()), (SourceState::Ready, "alice".into()));
    app.servers.account("token-carol", |carol| carol.offline = false);
    assert_eq!(libraries(&app).len(), 3);
    assert_eq!(app.source_state("carol"), SourceState::Ready);
}

#[test]
fn every_source_failing_is_an_error() {
    let app = app();
    app.household();
    for token in ["token-alice", "token-bob", "token-carol"] {
        app.servers.account(token, |account| account.offline = true);
    }
    // Two servers down for the same reason say so once.
    let Err(CatalogError::Unavailable(message)) = app.catalog.libraries(|_| {}) else { panic!("no source answers") };
    assert!(!message.is_empty() && !message.contains('\n'), "{message}");
    assert!(app.catalog.next_up(|_| {}).is_err());
    assert!(app.catalog.search("heist", 50, |_| {}).is_err());
    assert_eq!(app.live(), "alice");
}

#[test]
fn a_signed_out_source_says_so() {
    let app = app();
    app.household();
    // The server refuses Bob, and Jellyfin cannot renew. Carol has no saved sign-in any more.
    app.servers.account("token-bob", |bob| bob.host = "elsewhere.test".into());
    app.auth.remove_credentials(&app.config.connection("carol").unwrap());
    assert_eq!(libraries(&app), ["alice/lib-movies"]);
    for (id, label) in [("bob", "u-bob · media.test"), ("carol", "u-carol · other.test")] {
        let message = format!("Sign in to {label} again to include it.");
        assert_eq!(app.source_state(id), SourceState::SignInRequired(message));
    }
    assert_eq!(app.token_of("bob"), "token-bob");
    // Signing in again brings it back.
    app.servers.account("token-bob", |bob| bob.host = "media.test".into());
    app.workspace.route("bob").unwrap();
    assert_eq!(libraries(&app), ["alice/lib-movies", "bob/lib-movies"]);
    assert_eq!(app.source_state("bob"), SourceState::Ready);
}

#[test]
fn profile_switch_drops_in_flight_merged_results() {
    let app = app();
    app.household();
    let single = app.spaces.create("Just Alice", SpaceMode::Single, &["alice"]).unwrap();
    let gate = Gate::default();
    let held = gate.clone();
    app.servers.hook(move |request| {
        if request.path == "/UserViews" {
            held.pass();
        }
        None
    });
    let events = Arc::<Mutex<Vec<_>>>::default();
    let seen = events.clone();
    app.catalog.events().subscribe(move |event| lock(&seen).push(*event)).forever();
    app.servers.clear();
    let catalog = app.catalog.clone();
    let reading = std::thread::spawn(move || catalog.libraries(|_| panic!("nothing to show")));
    eventually("the reads", || app.servers.to("/UserViews").len() == 3);
    app.workspace.switch(&single).unwrap();
    assert!(!app.catalog.is_active() && app.catalog.sources().get().is_empty());
    assert_eq!(*lock(&events), [CatalogEvent::SourcesReplaced]);
    gate.open();
    assert_eq!(reading.join().unwrap(), Err(CatalogError::Superseded));
    assert!(app.catalog.sources().get().is_empty());
    assert_eq!(app.catalog.libraries(|_| {}), Err(CatalogError::Inactive));
}

#[test]
fn results_arrive_source_by_source() {
    let app = app();
    app.household();
    let gate = Gate::default();
    let held = gate.clone();
    app.servers.hook(move |request| {
        if request.path == "/UserViews" && request.token != "token-carol" {
            held.pass();
        }
        None
    });
    let partial = Arc::<Mutex<Vec<_>>>::default();
    let (seen, opener) = (partial.clone(), gate.clone());
    let progress = move |views: Vec<LibraryView>| {
        lock(&seen).push(view_refs(&views));
        opener.open();
    };
    let all = view_refs(&app.catalog.libraries(progress).unwrap());
    // In the order of the space, whichever answers first.
    assert_eq!(all, ["alice/lib-movies", "bob/lib-movies", "carol/lib-shows"]);
    let partial = lock(&partial);
    assert_eq!(partial.len(), 2);
    assert_eq!(partial[0], ["carol/lib-shows"]);
    assert_eq!(partial[1].len(), 2);
}

#[test]
fn merged_workspace_active_at_startup_loads_member_sessions() {
    let app = started(&[("Household", &["alice", "bob", "carol"])]);
    assert!(app.catalog.is_active());
    app.auth.restore().unwrap();
    for id in ["alice", "bob", "carol"] {
        assert!(app.auth.loaded_session(id).is_some(), "{id}");
    }
    assert!(app.auth.loaded_session("dave").is_none());
    assert_eq!(libraries(&app).len(), 3);
}

#[test]
fn merged_space_hides_and_unsearches_chosen_libraries() {
    let app = app();
    let id = app.household();
    app.servers.account("token-alice", |alice| {
        alice.views.push(view("lib-kids", "Kids"));
        alice.items.insert("lib-movies".into(), vec![movie("m-alice", "Heist")]);
        alice.items.insert("lib-kids".into(), vec![movie("k-alice", "Heist Jr")]);
    });
    app.servers.account("token-bob", |bob| {
        bob.items.insert("lib-movies".into(), vec![movie("m-bob", "Heist Again")]);
    });
    // Alice browses only Movies and searches only Kids. Bob is untouched.
    let alice = app.member_id(&id, "alice");
    app.spaces.set_member_libraries(&id, &alice, &["lib-kids".into()], &["lib-movies".into()]).unwrap();
    assert_eq!(libraries(&app), ["alice/lib-movies", "bob/lib-movies", "carol/lib-shows"]);
    // The settings still list a hidden one, so that it can be shown again.
    let every = app.catalog.source_libraries("alice").unwrap();
    assert_eq!(view_refs(&every), ["alice/lib-movies", "alice/lib-kids"]);

    app.servers.clear();
    let found = app.catalog.search(" Heist ", 50, |_| {}).unwrap();
    assert_eq!(refs(&found.movies), ["alice/k-alice", "bob/m-bob"]);
    assert_eq!(found.movies[1].source_label, "u-bob · media.test");
    assert!(found.series.is_empty());
    let scopes = |token: &str| -> Vec<String> {
        let searches = app.servers.to("/Items").into_iter().filter(|request| request.token == token);
        searches.map(|request| request.query("ParentId").to_owned()).collect()
    };
    assert_eq!(scopes("token-alice"), ["lib-kids"]);
    assert_eq!(scopes("token-bob"), [""]);
}

#[test]
fn single_space_hides_and_unsearches_chosen_libraries() {
    let app = app();
    let space = app.spaces.active().unwrap();
    let member = space.members[0].id.clone();
    assert!(!app.catalog.is_active());
    app.servers.account("token-alice", |alice| alice.views.push(view("lib-kids", "Kids")));

    let events = Arc::<Mutex<Vec<_>>>::default();
    let seen = events.clone();
    app.spaces.events().subscribe(move |event| lock(&seen).push(*event)).forever();
    let kids = vec!["lib-kids".to_owned()];
    app.spaces.set_member_libraries(&space.id, &member, &[" lib-kids ".into(), "lib-kids".into()], &kids).unwrap();
    let told = [SpacesEvent::Changed, SpacesEvent::ActiveChanged, SpacesEvent::LibrariesChanged];
    assert_eq!(*lock(&events), told);
    assert_eq!(app.spaces.hidden_library_ids("alice"), kids);
    // The same choices again change nothing.
    app.spaces.set_member_libraries(&space.id, &member, &kids, &kids).unwrap();
    assert_eq!(lock(&events).len(), 3);

    // A library ID is unique within its connection only.
    let library = |connection: &str, id: &str| {
        let mut view = LibraryView::default();
        (view.media.connection_id, view.media.item_id) = (connection.into(), id.into());
        view
    };
    let views = vec![library("alice", "lib-movies"), library("alice", "lib-kids"), library("bob", "lib-kids")];
    assert_eq!(view_refs(&app.spaces.visible_libraries(views)), ["alice/lib-movies", "bob/lib-kids"]);
    assert_eq!(app.spaces.search_hidden_library_ids("alice"), kids);
    assert!(app.spaces.search_hidden_library_ids("bob").is_empty());

    // The live connection lists its libraries without a merged space, others need a sign-in.
    let every = app.catalog.source_libraries("alice").unwrap();
    assert_eq!(view_refs(&every), ["alice/lib-movies", "alice/lib-kids"]);
    let message = "Sign in to u-carol · other.test to choose its libraries.";
    assert_eq!(app.catalog.source_libraries("carol"), Err(CatalogError::Unavailable(message.into())));
}

#[test]
fn search_takes_turns_by_rank_across_kinds() {
    let app = app();
    app.merged("Pair", &["alice", "bob"]);
    app.servers.account("token-alice", |alice| {
        alice.items.insert("lib-movies".into(), vec![series("a1", "Heat"), movie("a2", "Heat"), movie("a3", "Heat")]);
    });
    app.servers.account("token-bob", |bob| {
        bob.items.insert("lib-movies".into(), vec![movie("b1", "Heat"), series("b2", "Heat")]);
    });
    let found = app.catalog.search("heat", 50, |_| {}).unwrap();
    // Bob's best title comes before Alice's second.
    assert_eq!(refs(&found.movies), ["bob/b1", "alice/a2", "alice/a3"]);
    assert_eq!(refs(&found.series), ["alice/a1", "bob/b2"]);
}

#[test]
fn a_blank_search_finds_nothing_and_asks_nobody() {
    let app = app();
    assert_eq!(app.catalog.search("heat", 50, |_| {}), Err(CatalogError::Inactive));
    assert_eq!(app.catalog.search_people(" ", 20, |_| {}), Err(CatalogError::Inactive));
    app.household();
    app.servers.clear();
    assert_eq!(app.catalog.search("  ", 50, |_| {}), Ok(Default::default()));
    assert_eq!(app.catalog.search_people("", 20, |_| {}), Ok(Vec::new()));
    assert!(app.servers.requests().is_empty());
}

#[test]
fn replaced_search_does_not_publish_results() {
    let app = app();
    app.household();
    let gate = Gate::default();
    let held = gate.clone();
    app.servers.hook(move |request| {
        if request.query("SearchTerm") == "old" {
            held.pass();
        }
        None
    });
    let catalog = app.catalog.clone();
    let old = std::thread::spawn(move || catalog.search("old", 50, |_| panic!("nothing to show")));
    eventually("the old search", || app.servers.to("/Items").len() == 3);
    assert!(app.catalog.search("new", 50, |_| {}).is_ok());
    gate.open();
    assert_eq!(old.join().unwrap(), Err(CatalogError::Superseded));
}

#[test]
fn latest_media_is_read_from_its_owner() {
    let app = app();
    app.household();
    app.servers.hook(|request| {
        let latest = json!([movie("new", "New")]).to_string();
        request.path.ends_with("/Latest").then(|| bloom_http::testing::Reply::json(200, latest))
    });
    app.servers.clear();
    let items = app.catalog.latest("carol", "lib-shows").unwrap();
    assert_eq!(refs(&items), ["carol/new"]);
    assert_eq!(items[0].source_label, "u-carol · other.test");
    let [request] = &app.servers.requests()[..] else { panic!("one request") };
    assert_eq!((request.token.as_str(), request.query("ParentId")), ("token-carol", "lib-shows"));
    assert_eq!(app.catalog.latest("dave", "lib"), Err(CatalogError::Inactive));
}

#[test]
fn merged_next_up_adds_each_jellyfin_members_resume_list() {
    let app = app();
    app.servers.account("token-alice", |alice| {
        alice.resume = vec![playable("movie-a", "Movie", 1_000_000_000, "2026-10-29T18:00:00Z")];
        alice.next_up = vec![playable("episode-a", "Episode", 0, "")];
    });
    app.servers.account("token-carol", |carol| {
        carol.resume = vec![playable("episode-c", "Episode", 2_000_000_000, "2026-10-31T18:00:00Z")];
        carol.next_up = vec![playable("episode-c2", "Episode", 0, "")];
    });
    app.household();
    app.config.set_next_up_rewatching(true);
    app.servers.clear();
    let items = refs(&app.catalog.next_up(|_| {}).unwrap());
    // Most recently played first across the sources.
    assert_eq!(items[..2], ["carol/episode-c", "alice/movie-a"]);
    assert_eq!(items.len(), 4);
    assert!(items.contains(&"alice/episode-a".into()) && items.contains(&"carol/episode-c2".into()));
    assert_eq!(app.servers.to("/UserItems/Resume").len(), 3);
    for request in app.servers.to("/Shows/NextUp") {
        let query = |name: &str| request.query.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).unwrap().1;
        assert_eq!((query("EnableResumable").as_str(), query("EnableRewatching").as_str()), ("true", "true"));
    }

    // Without its resume list a source keeps its Next Up and stays ready.
    app.servers.account("token-carol", |carol| carol.resume_status = Some(404));
    let items = refs(&app.catalog.next_up(|_| {}).unwrap());
    assert!(!items.contains(&"carol/episode-c".into()));
    assert!(items.contains(&"carol/episode-c2".into()) && items.contains(&"alice/movie-a".into()));
    assert_eq!(app.source_state("carol"), SourceState::Ready);
}

#[test]
fn older_next_up_refresh_never_publishes_after_newer_one() {
    let app = app();
    app.household();
    let gate = Gate::default();
    let held = gate.clone();
    let asked = Arc::new(Mutex::new(0));
    let count = asked.clone();
    app.servers.hook(move |request| {
        if request.path != "/Shows/NextUp" {
            return None;
        }
        let first = {
            let mut asked = lock(&count);
            *asked += 1;
            *asked <= 3
        };
        if first {
            held.pass();
        }
        let id = if first { "episode-old" } else { "episode-new" };
        let items = json!({"Items": [playable(id, "Episode", 0, "")], "TotalRecordCount": 1, "StartIndex": 0});
        Some(bloom_http::testing::Reply::json(200, items.to_string()))
    });
    let catalog = app.catalog.clone();
    let older = std::thread::spawn(move || catalog.next_up(|_| panic!("nothing to show")));
    eventually("the older reads", || *lock(&asked) == 3);
    let newer = refs(&app.catalog.next_up(|_| {}).unwrap());
    assert_eq!(newer, ["alice/episode-new", "bob/episode-new", "carol/episode-new"]);
    gate.open();
    assert_eq!(older.join().unwrap(), Err(CatalogError::Superseded));
}

/// Alice on Jellyfin and Erin on Silo, who both know the same name.
fn mixed(capabilities: (u16, &str)) -> (App, String) {
    let app = app();
    app.add_erin();
    let id = app.merged("Mixed", &["alice", "erin"]);
    app.servers.account("token-alice", |alice| {
        alice.people = vec![json!({"Id": "p-alice", "Name": "Al Pacino", "Type": "Person"})];
    });
    app.servers.account("erin-a1", |erin| {
        erin.people = vec![json!({"id": "7", "name": "Al Pacino"})];
        erin.search_capabilities = Some((capabilities.0, capabilities.1.into()));
    });
    app.servers.clear();
    (app, id)
}

const CAPABILITIES: &str = "/api/v2/catalog/search/capabilities";
const SILO_PEOPLE: &str = "/api/v2/catalog/people";

#[test]
fn merged_people_search_reads_each_members_capability() {
    let scoped = r#"{"revision":"r1","state":"available","allowed":true,"people_media_scope":true}"#;
    let (app, mixed) = mixed((200, scoped));
    let people = app.catalog.search_people(" pacino ", 20, |_| {}).unwrap();
    // One name on two servers stays two people, each with its source.
    assert_eq!(people_refs(&people), ["alice/p-alice", "erin/7"]);
    assert_eq!(people[1].source_label, "u-erin · silo.test");
    assert_eq!((app.servers.to(CAPABILITIES).len(), app.servers.to(SILO_PEOPLE).len()), (1, 1));
    let jellyfin = &app.servers.to("/Persons")[0];
    assert_eq!(jellyfin.token, "token-alice");
    let silo = &app.servers.to(SILO_PEOPLE)[0];
    assert_eq!((silo.token.as_str(), silo.query("media_scope")), ("erin-a1", "video"));
    // Who is found says nothing about the sources.
    assert_eq!(app.source_state("erin"), SourceState::Loading);

    app.servers.clear();
    app.catalog.search_people("pacino", 20, |_| {}).unwrap();
    assert_eq!((app.servers.to(CAPABILITIES).len(), app.servers.to(SILO_PEOPLE).len()), (0, 1));

    // Back in the space, the server may be another version.
    let own = app.spaces.spaces()[0].id.clone();
    app.workspace.switch(&own).unwrap();
    app.workspace.switch(&mixed).unwrap();
    app.servers.clear();
    app.catalog.search_people("pacino", 20, |_| {}).unwrap();
    assert_eq!(app.servers.to(CAPABILITIES).len(), 1);
}

#[test]
fn merged_people_search_skips_members_that_cannot_scope() {
    let (app, _) = mixed((200, r#"{"revision":"r1","state":"available","allowed":true}"#));
    for _ in 0..2 {
        let people = app.catalog.search_people("pacino", 20, |_| {}).unwrap();
        assert_eq!(people_refs(&people), ["alice/p-alice"]);
    }
    assert_eq!((app.servers.to(CAPABILITIES).len(), app.servers.to(SILO_PEOPLE).len()), (1, 0));
    assert_eq!(app.source_state("erin"), app.source_state("alice"));
}

#[test]
fn merged_people_search_keeps_working_members() {
    let (app, _) = mixed((403, r#"{"type":"about:blank","title":"Forbidden","status":403}"#));
    let people = app.catalog.search_people("pacino", 20, |_| {}).unwrap();
    assert_eq!(people_refs(&people), ["alice/p-alice"]);
    assert!(!app.servers.to(CAPABILITIES).is_empty() && app.servers.to(SILO_PEOPLE).is_empty());
    assert_eq!(app.source_state("erin"), SourceState::Loading);

    // Not asked again for every key pressed.
    app.servers.clear();
    app.catalog.search_people("pacin", 20, |_| {}).unwrap();
    assert!(app.servers.to(CAPABILITIES).is_empty() && app.servers.to(SILO_PEOPLE).is_empty());

    // Alice fails too: no people, and no error either.
    app.servers.account("token-alice", |alice| alice.offline = true);
    assert_eq!(app.catalog.search_people("pacino", 20, |_| {}), Ok(Vec::new()));
}

#[test]
fn sources_follow_the_space() {
    let app = app();
    let id = app.household();
    let labels = || -> Vec<String> { app.catalog.sources().get().into_iter().map(|source| source.label).collect() };
    libraries(&app);
    // Renaming the space replaces nothing.
    app.spaces.rename(&id, "Family").unwrap();
    assert_eq!(app.source_state("alice"), SourceState::Ready);
    app.spaces.set_member_label(&id, &app.member_id(&id, "bob"), "Bob").unwrap();
    assert_eq!(labels(), ["u-alice · media.test", "Bob", "u-carol · other.test"]);
    assert_eq!(app.source_state("alice"), SourceState::Loading);
    assert_eq!(app.catalog.source_label("bob").as_deref(), Some("Bob"));

    app.spaces.set_member_enabled(&id, &app.member_id(&id, "bob"), false).unwrap();
    assert!(!app.catalog.is_source("bob") && app.catalog.source_label("bob").is_none());
    assert!(app.auth.loaded_session("bob").is_none() && app.auth.loaded_session("carol").is_some());
    assert_eq!(libraries(&app), ["alice/lib-movies", "carol/lib-shows"]);
    // Alice's account gets another name on the server.
    let mut alice = app.config.connection("alice").unwrap();
    alice.display_name = "Alice".into();
    app.config.upsert_connection(alice, false).unwrap();
    assert_eq!(labels()[0], "Alice · media.test");
}
