//! The cases of `tests/BloomProfileRepositoryTest.cpp`, under the same names.

use std::sync::{Arc, Mutex};

use bloom_config::{Config, Paths};
use bloom_models::provider::{ProviderKind, ServerConnection};
use bloom_profiles::{
    Member, Repository, Space, SpaceError, SpaceMode, SpacesEvent, deterministic_member_id, deterministic_space_id,
};
use bloom_rt::Timers;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::support::{self, lock};

struct Settings {
    config: Config,
    dir: TempDir,
}

/// Settings with these connections, none of them active.
fn settings(connections: &[&str]) -> Settings {
    let dir = tempfile::tempdir().unwrap();
    let config = open(&dir);
    for id in connections {
        config.upsert_connection(connection(id), false).unwrap();
    }
    Settings { config, dir }
}

fn open(dir: &TempDir) -> Config {
    Config::open(Paths::under(dir.path()), Timers::manual())
}

fn connection(id: &str) -> ServerConnection {
    support::connection(ProviderKind::Jellyfin, id, &format!("{id}.test"), id)
}

fn member(id: &str, connection_id: &str, enabled: bool) -> Member {
    Member { id: id.into(), enabled, ..Member::new(connection_id) }
}

fn space(name: &str, mode: SpaceMode, members: Vec<Member>, default: &str) -> Space {
    Space { name: name.into(), mode, members, default_member_id: default.into(), ..Space::default() }
}

fn single(name: &str, connection_id: &str) -> Space {
    space(name, SpaceMode::Single, vec![Member::new(connection_id)], "")
}

fn events(repository: &Repository) -> Arc<Mutex<Vec<SpacesEvent>>> {
    let events = Arc::<Mutex<Vec<_>>>::default();
    let seen = events.clone();
    repository.events().subscribe(move |event| lock(&seen).push(*event)).forever();
    events
}

fn connections(space: &Space) -> Vec<&str> {
    space.members.iter().map(|member| member.connection_id.as_str()).collect()
}

fn stored(active: &str, items: Value) -> Value {
    json!({"version": 1, "active_profile_id": active, "items": items})
}

#[test]
fn default_config_has_empty_bloom_profiles_block() {
    let settings = settings(&[]);
    assert_eq!(settings.config.bloom_profiles(), stored("", json!([])));
    let repository = Repository::new(settings.config);
    assert!(repository.spaces().is_empty());
    assert_eq!(repository.active(), None);
    assert_eq!(repository.active_context(), None);
}

#[test]
fn json_round_trip_preserves_ordered_members() {
    let settings = settings(&["conn-a", "conn-b"]);
    let repository = Repository::new(settings.config.clone());
    let first = Member { label_override: "Kids".into(), ..member("member-1", "conn-b", true) };
    let second = member("member-2", "conn-a", false);
    let merged = space("Merged Home", SpaceMode::Merged, vec![first, second], "member-1");
    let written = repository.upsert(merged).unwrap();

    let read = Repository::new(settings.config).spaces();
    assert_eq!(read, [written]);
    let [stored] = &read[..] else { panic!("one space") };
    assert!(stored.is_merged());
    assert_eq!(connections(stored), ["conn-b", "conn-a"]);
    assert_eq!((stored.members[0].priority, stored.members[1].priority), (0, 1));
    assert_eq!(stored.members[0].label_override, "Kids");
    assert_eq!(stored.default_member_id, "member-1");
    assert_ne!(deterministic_member_id("a", "conn-a"), deterministic_member_id("b", "conn-a"));
}

/// The keys and value types the C++ app reads, and nothing it does not know.
#[test]
fn the_file_has_exactly_the_keys_of_the_old_app() {
    let settings = settings(&["conn-a", "conn-b"]);
    let repository = Repository::new(settings.config.clone());
    let first = Member {
        label_override: "Kids".into(),
        hidden_library_ids: vec!["l1".into()],
        search_hidden_library_ids: vec!["l2".into()],
        ..member("m-1", "conn-a", true)
    };
    let mut merged = space("Home", SpaceMode::Merged, vec![first, member("m-2", "conn-b", false)], "m-1");
    merged.id = "space-1".into();
    repository.upsert(merged).unwrap();

    let written = settings.config.bloom_profiles();
    let item = &written["items"][0];
    for key in ["created_at", "updated_at"] {
        let time = item[key].as_str().unwrap();
        assert!(time.len() == 20 && time.ends_with('Z') && time.as_bytes()[10] == b'T', "{time}");
    }
    let expected = json!([{
        "id": "space-1",
        "name": "Home",
        "mode": "merged",
        "members": [
            {
                "member_id": "m-1", "connection_id": "conn-a", "enabled": true, "priority": 0, "label_override": "Kids",
                "hidden_library_ids": ["l1"], "search_hidden_library_ids": ["l2"],
            },
            {"member_id": "m-2", "connection_id": "conn-b", "enabled": false, "priority": 1},
        ],
        "default_member_id": "m-1",
        "created_at": item["created_at"],
        "updated_at": item["updated_at"],
    }]);
    assert_eq!(written, stored("space-1", expected));
}

#[test]
fn member_library_choices_round_trip_and_normalize() {
    let settings = settings(&["conn-a"]);
    let repository = Repository::new(settings.config.clone());
    let chosen = Member {
        hidden_library_ids: vec![" lib-kids".into(), "lib-kids ".into()],
        search_hidden_library_ids: vec!["lib-music".into(), "lib-kids".into()],
        ..member("m1", "conn-a", true)
    };
    let id = repository.upsert(space("Home", SpaceMode::Single, vec![chosen], "m1")).unwrap().id;
    let read = Repository::new(settings.config.clone()).space(&id).unwrap();
    let [member] = &read.members[..] else { panic!("one member") };
    assert_eq!(member.hidden_library_ids, ["lib-kids"]);
    assert_eq!(member.search_hidden_library_ids, ["lib-music", "lib-kids"]);
    assert!(!member.shows_library("lib-kids") && member.shows_library("lib-music"));
    assert!(!member.searches_library("lib-music") && member.searches_library("lib-movies"));

    let mut json = settings.config.bloom_profiles();
    json["items"][0]["members"][0]["hidden_library_ids"] = json!([" lib-a ", "", "lib-a", 7]);
    settings.config.set_bloom_profiles(json);
    let repository = Repository::new(settings.config.clone());
    assert_eq!(repository.spaces()[0].members[0].hidden_library_ids, ["lib-a"]);

    // Without choices, older builds see the same member as before.
    repository.set_member_libraries(&id, "m1", &[], &[]).unwrap();
    let json = settings.config.bloom_profiles()["items"][0]["members"][0].clone();
    assert!(json.get("hidden_library_ids").is_none() && json.get("search_hidden_library_ids").is_none());
}

#[test]
fn multi_server_and_two_users_on_same_physical_server() {
    let settings = settings(&["conn-other"]);
    for id in ["conn-alice", "conn-bob"] {
        let user = support::connection(ProviderKind::Jellyfin, id, "shared.example.test", id);
        settings.config.upsert_connection(user, false).unwrap();
    }
    let repository = Repository::new(settings.config);
    repository.create("Family", SpaceMode::Merged, &["conn-alice", "conn-bob", "conn-other"]).unwrap();
    assert_eq!(connections(&repository.active().unwrap()), ["conn-alice", "conn-bob", "conn-other"]);
}

#[test]
fn duplicate_same_connection_is_deduped() {
    let settings = settings(&["conn-1"]);
    let member = |id: &str, priority: i32| json!({"member_id": id, "connection_id": "conn-1", "enabled": true, "priority": priority});
    let item = json!({
        "id": "space-1", "name": "Dup", "mode": "merged",
        "members": [member("m-a", 0), member("m-b", 1)], "default_member_id": "m-a",
    });
    settings.config.set_bloom_profiles(stored("space-1", json!([item])));
    for _ in 0..2 {
        let spaces = Repository::new(settings.config.clone()).spaces();
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces[0].members.iter().map(|member| member.id.as_str()).collect::<Vec<_>>(), ["m-a"]);
    }
}

/// Settings of the version before spaces.
fn v29(active: &str, connections: &[ServerConnection]) -> Settings {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    let items: Vec<Value> = connections.iter().map(ServerConnection::to_json).collect();
    let root = json!({
        "version": 29,
        "settings": {
            "playback": {"completion_threshold": 90},
            "connections": {"version": 1, "active": active, "items": items},
            "connection_state": {"version": 1, "scopes": {}},
        },
    });
    let file = paths.app_json();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, root.to_string()).unwrap();
    Settings { config: open(&dir), dir }
}

#[test]
fn migration_seeds_only_active_connection_with_deterministic_ids() {
    let settings = v29("conn-active", &[connection("conn-active"), connection("conn-other")]);
    let space = Repository::new(settings.config.clone()).active().unwrap();
    assert_eq!(space.mode, SpaceMode::Single);
    assert_eq!(connections(&space), ["conn-active"]);
    assert_eq!(space.id, deterministic_space_id("conn-active"));
    assert_eq!(space.members[0].id, deterministic_member_id(&space.id, "conn-active"));
    assert_eq!(settings.config.active_connection().unwrap().connection_id, "conn-active");

    assert!(settings.config.flush());
    let again = Repository::new(open(&settings.dir)).active().unwrap();
    assert_eq!(again, space);
}

#[test]
fn migration_uses_sole_connection_when_no_active() {
    let settings = v29("", &[connection("conn-sole")]);
    assert_eq!(connections(&Repository::new(settings.config).active().unwrap()), ["conn-sole"]);
}

#[test]
fn migration_writes_empty_block_with_zero_connections() {
    let settings = v29("", &[]);
    assert_eq!(settings.config.bloom_profiles(), stored("", json!([])));
    assert!(Repository::new(settings.config).spaces().is_empty());
}

#[test]
fn dangling_members_are_repaired_and_persisted_idempotently() {
    let settings = settings(&["conn-live"]);
    let item = json!({
        "id": "space-1", "name": "Repair", "mode": "merged", "default_member_id": "m-gone",
        "members": [
            {"member_id": "m-live", "connection_id": "conn-live", "enabled": true, "priority": 0},
            {"member_id": "m-gone", "connection_id": "conn-gone", "enabled": true, "priority": 1},
        ],
    });
    settings.config.set_bloom_profiles(stored("space-1", json!([item])));
    let first = Repository::new(settings.config.clone()).spaces();
    assert_eq!(connections(&first[0]), ["conn-live"]);
    assert_eq!(first[0].default_member_id, "m-live");

    let persisted = settings.config.bloom_profiles();
    assert_eq!(persisted["items"][0]["members"].as_array().unwrap().len(), 1);
    assert_eq!(Repository::new(settings.config.clone()).spaces(), first);
    assert_eq!(settings.config.bloom_profiles(), persisted);
}

#[test]
fn whitespace_normalization_is_persisted() {
    let settings = settings(&["conn-1"]);
    let member = json!({"member_id": "  member-1  ", "connection_id": "  conn-1  ", "enabled": true, "priority": 0});
    let item = json!({
        "id": "  space-1  ", "name": "  Space One  ", "mode": "single", "members": [member],
        "default_member_id": "  member-1  ",
    });
    settings.config.set_bloom_profiles(stored("  space-1  ", json!([item, "malformed"])));
    let space = Repository::new(settings.config.clone()).active().unwrap();
    assert_eq!((space.id.as_str(), space.name.as_str()), ("space-1", "Space One"));

    let persisted = settings.config.bloom_profiles();
    assert_eq!(persisted["active_profile_id"], "space-1");
    assert_eq!(persisted["items"].as_array().unwrap().len(), 1);
    let item = &persisted["items"][0];
    assert_eq!((&item["id"], &item["name"]), (&json!("space-1"), &json!("Space One")));
    assert_eq!(item["members"][0]["member_id"], "member-1");
    assert_eq!(item["members"][0]["connection_id"], "conn-1");
}

#[test]
fn malformed_entries_are_persistently_removed() {
    let settings = settings(&["conn-1"]);
    Repository::new(settings.config.clone()).upsert(single("One", "conn-1")).unwrap();
    let valid = settings.config.bloom_profiles();
    let mut broken = valid.clone();
    broken["items"].as_array_mut().unwrap().push("malformed".into());
    settings.config.set_bloom_profiles(broken);
    assert_eq!(Repository::new(settings.config.clone()).spaces().len(), 1);
    assert_eq!(settings.config.bloom_profiles(), valid);
}

#[test]
fn ordering_and_default_member_repair() {
    let settings = settings(&["conn-1", "conn-2"]);
    let repository = Repository::new(settings.config);
    let hidden = Member { priority: 99, ..member("m-1", "conn-1", false) };
    let shown = Member { priority: 5, ..member("m-2", "conn-2", true) };
    let ordered = repository.upsert(space("Ordered", SpaceMode::Merged, vec![hidden, shown], "missing")).unwrap();
    assert_eq!((ordered.members[0].priority, ordered.members[1].priority), (0, 1));
    assert_eq!(ordered.default_member_id, "m-2");

    repository.reorder_members(&ordered.id, &["m-2", "m-1"]).unwrap();
    let place = |member: &Member| (member.id.clone(), member.priority);
    let members: Vec<_> = repository.space(&ordered.id).unwrap().members.iter().map(place).collect();
    assert_eq!(members, [("m-2".into(), 0), ("m-1".into(), 1)]);
    assert_eq!(repository.reorder_members(&ordered.id, &["m-2"]), Err(SpaceError::CannotMove));
    assert_eq!(repository.reorder_members(&ordered.id, &["m-2", "m-2"]), Err(SpaceError::CannotMove));

    repository.move_member_by(&ordered.id, "m-1", -1).unwrap();
    assert_eq!(repository.space(&ordered.id).unwrap().members[0].id, "m-1");
    assert_eq!(repository.move_member_by(&ordered.id, "m-1", -1), Err(SpaceError::CannotMove));
}

#[test]
fn single_mode_upsert_retains_default_or_first_member() {
    let settings = settings(&["conn-1", "conn-2"]);
    let repository = Repository::new(settings.config);
    let members = vec![member("m-1", "conn-1", true), member("m-2", "conn-2", true)];
    let stored = repository.upsert(space("Single", SpaceMode::Single, members.clone(), "m-2")).unwrap();
    assert_eq!((connections(&stored), stored.default_member_id.as_str()), (vec!["conn-2"], "m-2"));
    let stored = repository.upsert(space("Other", SpaceMode::Single, members, "")).unwrap();
    assert_eq!(connections(&stored), ["conn-1"]);
}

#[test]
fn crud_persists_across_reload() {
    let settings = settings(&["conn-1", "conn-2"]);
    let repository = Repository::new(settings.config.clone());
    let first = repository.create("Alpha", SpaceMode::Single, &["conn-1"]).unwrap();
    let second = repository.create("Beta", SpaceMode::Merged, &["conn-1", "conn-2"]).unwrap();
    assert_eq!(repository.active().unwrap().id, first);
    repository.set_active(&second).unwrap();
    repository.remove(&first).unwrap();
    assert_eq!(repository.remove(&first), Err(SpaceError::UnknownSpace));

    assert!(settings.config.flush());
    let reloaded = Repository::new(open(&settings.dir));
    assert_eq!(reloaded.spaces().len(), 1);
    let active = reloaded.active().unwrap();
    assert_eq!((active.name.as_str(), active.members.len()), ("Beta", 2));
}

#[test]
fn profile_order_persists_and_rejects_partial_lists() {
    let settings = settings(&["conn-1"]);
    let repository = Repository::new(settings.config.clone());
    let ids: Vec<String> =
        ["A", "B", "C"].iter().map(|name| repository.upsert(single(name, "conn-1")).unwrap().id).collect();
    let (active, generation) = (repository.active(), repository.generation());
    assert_eq!(repository.reorder(&[&ids[2], &ids[0]]), Err(SpaceError::CannotMove));
    assert_eq!(repository.reorder(&[&ids[2], &ids[0], &ids[0]]), Err(SpaceError::CannotMove));
    repository.reorder(&[&ids[2], &ids[0], &ids[1]]).unwrap();
    assert_eq!((repository.active(), repository.generation()), (active, generation));

    let names =
        |repository: &Repository| -> Vec<String> { repository.spaces().into_iter().map(|space| space.name).collect() };
    let reloaded = Repository::new(settings.config);
    assert_eq!(names(&reloaded), ["C", "A", "B"]);
    reloaded.move_by(&ids[2], 2).unwrap();
    assert_eq!(names(&reloaded), ["A", "B", "C"]);
    assert_eq!(reloaded.move_by(&ids[2], 1), Err(SpaceError::CannotMove));
    assert_eq!(reloaded.move_by(&ids[2], 0), Err(SpaceError::CannotMove));
}

#[test]
fn removed_connection_drops_only_its_memberships() {
    let settings = settings(&["conn-alice", "conn-bob", "conn-other"]);
    let repository = Repository::new(settings.config.clone());
    repository.create("Household", SpaceMode::Merged, &["conn-alice", "conn-bob", "conn-other"]).unwrap();
    repository.create("Bob", SpaceMode::Single, &["conn-bob"]).unwrap();
    assert!(settings.config.remove_connection("conn-bob"));
    let spaces = repository.spaces();
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0].name, "Household");
    assert_eq!(connections(&spaces[0]), ["conn-alice", "conn-other"]);
}

#[test]
fn request_context_generation_stale_guard() {
    let settings = settings(&["conn-1", "conn-2"]);
    settings.config.upsert_connection(connection("conn-1"), true).unwrap();
    let repository = Repository::new(settings.config.clone());
    let members = vec![member("m-1", "conn-1", true), member("m-2", "conn-2", true)];
    let id = repository.upsert(space("Ctx", SpaceMode::Merged, members, "m-1")).unwrap().id;
    let before = repository.active_context().unwrap();
    assert!(repository.is_current(&before));
    assert_eq!((before.connection_id.as_str(), before.member_id.as_str()), ("conn-1", "m-1"));

    repository.set_default_member(&id, "m-2").unwrap();
    assert!(repository.generation() > before.generation);
    assert!(!repository.is_current(&before));
    let after = repository.active_context().unwrap();
    assert!(repository.is_current(&after));
    assert_eq!(after.connection_id, "conn-2");
    // Choosing a source signs in to nothing by itself.
    assert_eq!(settings.config.active_connection().unwrap().connection_id, "conn-1");
}

#[test]
fn valid_external_reload_emits_and_invalidates_active_context() {
    let settings = settings(&["conn-1", "conn-2"]);
    let repository = Repository::new(settings.config.clone());
    repository.upsert(single("First", "conn-1")).unwrap();
    let second = repository.upsert(single("Second", "conn-2")).unwrap().id;
    let stale = repository.active_context().unwrap();
    let events = events(&repository);

    let mut external = settings.config.bloom_profiles();
    external["active_profile_id"] = second.as_str().into();
    settings.config.set_bloom_profiles(external);
    repository.reload();
    assert_eq!(repository.active().unwrap().id, second);
    assert!(repository.generation() > stale.generation && !repository.is_current(&stale));
    assert_eq!(*lock(&events), [SpacesEvent::Changed, SpacesEvent::ActiveChanged]);

    // Nothing new: nothing said, nothing outdated.
    let context = repository.active_context().unwrap();
    repository.reload();
    assert!(repository.is_current(&context));
    assert_eq!(lock(&events).len(), 2);
}

#[test]
fn disabled_default_cannot_become_request_target() {
    let settings = settings(&["conn-hidden", "conn-shown"]);
    let repository = Repository::new(settings.config);
    let members = vec![member("m-hidden", "conn-hidden", false), member("m-shown", "conn-shown", true)];
    let stored = repository.upsert(space("Routing", SpaceMode::Merged, members, "m-hidden")).unwrap();
    assert_eq!(stored.default_member_id, "m-shown");
    assert_eq!(repository.active_context().unwrap().member_id, "m-shown");
    assert_eq!(repository.context(&stored.id, "m-hidden"), None);
    assert_eq!(repository.set_default_member(&stored.id, "m-hidden"), Err(SpaceError::HiddenSource));
}

#[test]
fn inactive_profile_mutation_does_not_change_active_generation() {
    let settings = settings(&["conn-active", "conn-inactive"]);
    let repository = Repository::new(settings.config);
    repository.upsert(single("Active", "conn-active")).unwrap();
    let inactive = repository.upsert(single("Inactive", "conn-inactive")).unwrap();
    let (generation, events) = (repository.generation(), events(&repository));
    repository.rename(&inactive.id, " Renamed ").unwrap();
    assert_eq!(repository.space(&inactive.id).unwrap().name, "Renamed");
    assert_eq!(repository.space(&inactive.id).unwrap().created_at, inactive.created_at);
    assert_eq!(repository.generation(), generation);
    assert_eq!(*lock(&events), [SpacesEvent::Changed]);
}

#[test]
fn profile_json_excludes_credential_and_server_identity() {
    let settings = settings(&[]);
    let secret = support::connection(ProviderKind::Jellyfin, "conn-1", "secret.example.test", "SecretUser");
    settings.config.upsert_connection(secret, false).unwrap();
    let repository = Repository::new(settings.config.clone());
    repository.upsert(single("Safe", "conn-1")).unwrap();
    let json = settings.config.bloom_profiles().to_string();
    for hidden in ["https://", "secret.example", "SecretUser", "credential", "token", "account", "base_url", "server"] {
        assert!(!json.contains(hidden), "{hidden} in {json}");
    }
}

#[test]
fn refused_edits_change_and_store_nothing() {
    let settings = settings(&["conn-1", "conn-2"]);
    let repository = Repository::new(settings.config.clone());
    let id = repository.create("", SpaceMode::Merged, &["conn-1", "conn-2"]).unwrap();
    // Without a name it takes that of its first source.
    assert_eq!(repository.space(&id).unwrap().name, "conn-1 · conn-1.test");
    let members = repository.space(&id).unwrap().members;
    let [one, two] = &members[..] else { panic!("two members") };
    repository.set_member_enabled(&id, &two.id, false).unwrap();
    let (before, events) = (settings.config.bloom_profiles(), events(&repository));

    assert_eq!(repository.create::<&str>("Empty", SpaceMode::Merged, &[]), Err(SpaceError::NoSource));
    assert_eq!(repository.create("Gone", SpaceMode::Single, &["conn-gone"]), Err(SpaceError::NoSource));
    assert_eq!(repository.rename(&id, "  "), Err(SpaceError::NameRequired));
    assert_eq!(repository.rename("gone", "Name"), Err(SpaceError::UnknownSpace));
    assert_eq!(repository.set_member_enabled(&id, &one.id, false), Err(SpaceError::LastShownSource));
    assert_eq!(repository.add_member(&id, "conn-gone"), Err(SpaceError::UnknownAccount));
    assert_eq!(repository.set_member_label(&id, "gone", "Name"), Err(SpaceError::UnknownSource));
    // Already so.
    assert_eq!(repository.add_member(&id, "conn-1"), Ok(()));
    assert_eq!(repository.set_active(&id), Ok(()));
    assert_eq!(repository.set_mode(&id, SpaceMode::Merged), Ok(()));
    assert_eq!(settings.config.bloom_profiles(), before);
    assert!(lock(&events).is_empty());
}

#[test]
fn a_second_source_merges_a_space_and_single_keeps_the_primary_one() {
    let settings = settings(&["conn-1", "conn-2"]);
    let repository = Repository::new(settings.config);
    let id = repository.create("Home", SpaceMode::Single, &["conn-1", "conn-2"]).unwrap();
    assert_eq!(connections(&repository.space(&id).unwrap()), ["conn-1"]);
    repository.add_member(&id, "conn-2").unwrap();
    let merged = repository.space(&id).unwrap();
    assert!(merged.is_merged());
    assert_eq!(connections(&merged), ["conn-1", "conn-2"]);
    assert_eq!(merged.default_member_id, merged.members[0].id);

    repository.set_default_member(&id, &merged.members[1].id).unwrap();
    repository.set_member_label(&id, &merged.members[1].id, " Kids ").unwrap();
    repository.set_mode(&id, SpaceMode::Single).unwrap();
    let single = repository.space(&id).unwrap();
    assert_eq!((connections(&single), single.members[0].label_override.as_str()), (vec!["conn-2"], "Kids"));
    assert_eq!(repository.remove_member(&id, &single.members[0].id), Err(SpaceError::NoSource));
}
