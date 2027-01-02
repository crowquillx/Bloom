use super::*;
use bloom_models::provider::{ProtocolMode, ProviderKind, ServerConnection};

pub(super) fn jellyfin() -> ServerConnection {
    ServerConnection {
        connection_id: "connection-1".into(),
        provider_kind: ProviderKind::Jellyfin,
        protocol_mode: ProtocolMode::Native,
        base_url: "https://media.example.test".into(),
        account_id: "user-1".into(),
        profile_id: "user-1".into(),
        username: "Alice".into(),
        display_name: "Alice".into(),
        credential_reference: ServerConnection::create_credential_reference("connection-1"),
        ..ServerConnection::default()
    }
}

fn bob() -> ServerConnection {
    ServerConnection {
        connection_id: "bob-connection".into(), account_id: "user-2".into(), profile_id: "user-2".into(), username: "Bob".into(), display_name: "Bob".into(),
        credential_reference: ServerConnection::create_credential_reference("bob-connection"), ..jellyfin()
    }
}

fn silo(id: &str, base_url: &str, account: &str, profile: &str, server_id: &str) -> ServerConnection {
    ServerConnection {
        connection_id: id.into(), provider_kind: ProviderKind::Silo, protocol_mode: ProtocolMode::Native, base_url: base_url.into(), server_id: server_id.into(),
        account_id: account.into(), profile_id: profile.into(), username: account.into(), display_name: profile.into(),
        credential_reference: ServerConnection::create_credential_reference(id), ..ServerConnection::default()
    }
}

/// A login from before there were connections.
fn v27(token: &str) -> Value {
    json!({ "version": 27, "settings": {
        "playback": { "completion_threshold": 90 },
        "jellyfin": { "server_url": "https://media.example.test/", "user_id": "user-1", "username": "Alice", "access_token": token },
    } })
}

fn pending_token(config: &Config) -> Option<String> { config.legacy_session().map(|session| session.access_token.expose().to_owned()) }

#[test]
fn a_new_file_has_no_connections() {
    let home = Home::new();
    let config = home.open();
    assert!(config.connections().is_empty());
    assert_eq!(config.active_connection(), None);
    assert_eq!(home.saved()["settings"]["connection_state"], json!({ "version": 1, "scopes": {} }));
}

#[test]
fn an_old_login_becomes_the_active_connection() {
    let home = Home::with(&v27("legacy-config-token"));
    let config = home.open();
    let active = config.active_connection().unwrap();
    assert_eq!((active.provider_kind, active.protocol_mode), (ProviderKind::Jellyfin, ProtocolMode::Native));
    assert_eq!(active.base_url, "https://media.example.test");
    assert_eq!((active.account_id.as_str(), active.profile_id.as_str(), active.username.as_str()), ("user-1", "user-1", "Alice"));
    assert!(!active.connection_id.is_empty() && !active.credential_reference.is_empty());
    // The old login stays until its token is safe.
    let session = config.legacy_session().unwrap();
    assert!(session.belongs_to(&active));
    assert_eq!(session.access_token.expose(), "legacy-config-token");
    assert!(!format!("{session:?}").contains("legacy-config-token"));
}

#[test]
fn a_broken_connection_block_is_repaired() {
    let mut old = v27("legacy-config-token");
    old["settings"]["connections"] = json!({ "unexpected": true });
    let home = Home::with(&old);
    let config = home.open();
    assert_eq!(config.active_connection().unwrap().account_id, "user-1");
    assert_eq!(config.connections().len(), 1);
    let settings = &home.saved()["settings"];
    assert_eq!(settings["connections"]["version"], 1);
    assert!(settings["connections"]["active"].is_string() && settings["connections"]["items"].is_array());
    assert_eq!(settings["playback"]["completion_threshold"], 90);
}

#[test]
fn migrating_twice_gives_the_same_connection() {
    let home = Home::with(&v27("legacy-config-token"));
    let first = home.open().active_connection().unwrap().connection_id;
    home.write(&v27("legacy-config-token"));
    assert_eq!(home.open().active_connection().unwrap().connection_id, first);
}

#[test]
fn finishing_the_migration_removes_the_old_login() {
    let home = Home::with(&v27("legacy-config-token"));
    let config = home.open();
    config.finish_legacy_session();
    assert_eq!(config.legacy_session(), None);
    assert!(config.active_connection().is_some());
    assert!(!home.text().contains("legacy-config-token"));
    assert_eq!(home.saved()["version"], 30);
    assert!(home.saved()["settings"].get("jellyfin").is_none());
}

#[test]
fn signing_in_again_reuses_the_connection() {
    let home = Home::new();
    let config = home.open();
    let first = config.sign_in_to_jellyfin("https://media.example.test/", "user-1", "Alice").unwrap();
    let again = config.sign_in_to_jellyfin("https://media.example.test", "user-1", "Alice Updated").unwrap();
    assert_eq!(config.connections().len(), 1);
    assert_eq!(again.connection_id, first.connection_id);
    let active = config.active_connection().unwrap();
    assert_eq!((active.account_id.as_str(), active.username.as_str()), ("user-1", "Alice Updated"));
}

#[test]
fn a_waiting_token_belongs_to_its_own_account_only() {
    let home = Home::with(&v27("alice-token"));
    let config = home.open();
    config.upsert_connection(bob(), true).unwrap();
    let active = config.active_connection().unwrap();
    assert_eq!((active.account_id.as_str(), active.username.as_str()), ("user-2", "Bob"));
    assert!(!config.legacy_session().unwrap().belongs_to(&active));
    assert_eq!(pending_token(&config).as_deref(), Some("alice-token"));
}

#[test]
fn signing_out_keeps_another_accounts_waiting_token() {
    let home = Home::with(&v27("alice-token"));
    let config = home.open();
    config.upsert_connection(bob(), true).unwrap();
    config.sign_out();
    assert_eq!(config.active_connection(), None);
    assert_eq!(pending_token(&config).as_deref(), Some("alice-token"));

    config.upsert_connection(silo("silo-connection", "https://silo.example.test", "account-silo", "profile-silo", ""), true).unwrap();
    config.clear_active_connection();
    assert_eq!(config.active_connection(), None);
    assert_eq!(pending_token(&config).as_deref(), Some("alice-token"));
}

#[test]
fn signing_out_of_the_old_login_drops_its_token() {
    let home = Home::with(&v27("alice-token"));
    let config = home.open();
    config.sign_out();
    assert_eq!(config.active_connection(), None);
    assert_eq!(config.legacy_session(), None);
    assert!(!home.text().contains("alice-token"));
}

#[test]
fn other_servers_and_accounts_get_their_own_connection() {
    let home = Home::new();
    let config = home.open();
    let first = config.sign_in_to_jellyfin("https://one.example.test", "user-1", "Alice").unwrap();
    let second = config.sign_in_to_jellyfin("https://two.example.test", "user-2", "Bob").unwrap();
    assert_ne!(second.connection_id, first.connection_id);
    assert_eq!(config.connections().len(), 2);
    config.sign_in_to_jellyfin("https://two.example.test", "user-3", "Carol").unwrap();
    assert_eq!(config.connections().len(), 3);
    assert_eq!(config.connection(&first.connection_id).unwrap().username, "Alice");
}

#[test]
fn several_connections_can_be_saved() {
    let home = Home::new();
    let config = home.open();
    config.upsert_connection(jellyfin(), true).unwrap();
    let second = ServerConnection { connection_id: "connection-2".into(), base_url: "https://other.example.test/".into(), credential_reference: String::new(), ..jellyfin() };
    let second = config.upsert_connection(second, true).unwrap();
    assert_eq!(second.credential_reference, ServerConnection::create_credential_reference("connection-2"));
    assert_eq!(config.connections().len(), 2);
    assert_eq!(config.active_connection().unwrap().connection_id, "connection-2");
    assert!(config.set_active_connection("connection-1"));
    assert_eq!(config.active_connection().unwrap().connection_id, "connection-1");
    assert!(!config.set_active_connection("missing"));
    config.clear_active_connection();
    assert_eq!(config.active_connection(), None);
    assert_eq!(config.connections().len(), 2);

    let seen = Seen::on(config.changes());
    assert!(config.remove_connection("connection-2"));
    assert!(!config.remove_connection("connection-2"));
    assert_eq!(seen.take(), [Setting::Connections]);
    assert_eq!(home.open().connections().len(), 1);
}

#[test]
fn saving_a_connection_keeps_fields_of_a_newer_bloom() {
    let home = Home::new();
    let config = home.open();
    config.upsert_connection(jellyfin(), true).unwrap();
    drop(config);
    home.edit(|settings| settings["connections"]["items"][0]["future"] = 7.into());
    home.open().upsert_connection(ServerConnection { username: "Alicia".into(), ..jellyfin() }, true).unwrap();
    let item = &home.saved()["settings"]["connections"]["items"][0];
    assert_eq!((&item["future"], &item["username"]), (&7.into(), &"Alicia".into()));
}

#[test]
fn settings_of_one_server_do_not_reach_another() {
    let mut old = v27("");
    old["settings"]["library_profiles"] = json!({ "shared-library": "High Quality" });
    old["settings"]["series_profiles"] = json!({ "shared-series": "Low Quality" });
    old["settings"]["library_startup_buffering_modes"] = json!({ "shared-library": "remote-mount" });
    let home = Home::with(&old);
    let config = home.open();
    let first = config.active_connection().unwrap();
    assert_eq!(config.library_mpv_profile("shared-library").as_deref(), Some("High Quality"));
    assert_eq!(config.series_mpv_profile("shared-series").as_deref(), Some("Low Quality"));
    assert_eq!(config.library_startup_buffering_mode("shared-library"), Some(StartupBufferingMode::RemoteMount));

    let second = ServerConnection { connection_id: "connection-2".into(), base_url: "https://other.example.test".into(), ..first.clone() };
    config.upsert_connection(second, true).unwrap();
    assert_eq!((config.library_mpv_profile("shared-library"), config.series_mpv_profile("shared-series")), (None, None));
    assert_eq!(config.library_startup_buffering_mode("shared-library"), None);
    config.set_library_mpv_profile("shared-library", Some("Medium Quality"));
    config.set_library_shelves_shown("shared-library", true);

    assert!(config.set_active_connection(&first.connection_id));
    assert_eq!(config.library_mpv_profile("shared-library").as_deref(), Some("High Quality"));
    assert!(!config.library_shelves_shown("shared-library"));
    assert!(config.set_active_connection("connection-2"));
    assert_eq!(config.library_mpv_profile("shared-library").as_deref(), Some("Medium Quality"));
    assert!(config.library_shelves_shown("shared-library"));
}

#[test]
fn settings_made_before_signing_in_are_adopted() {
    let home = Home::new();
    let config = home.open();
    config.set_library_mpv_profile("library-1", Some("High Quality"));
    config.set_library_startup_buffering_mode("library-1", Some(StartupBufferingMode::RemoteMount));
    config.upsert_connection(jellyfin(), true).unwrap();
    assert_eq!(config.library_mpv_profile("library-1").as_deref(), Some("High Quality"));
    assert_eq!(config.library_startup_buffering_mode("library-1"), Some(StartupBufferingMode::RemoteMount));
}

#[test]
fn silo_connections_do_not_merge_on_a_missing_or_default_server_id() {
    const DEFAULT_ID: &str = "b2d9e6c9-1237-5add-a687-5dae547ece33";
    let home = Home::new();
    let config = home.open();
    let all = [
        silo("silo-one", "https://one.example.test", "account-1", "profile-1", ""),
        silo("silo-two", "https://two.example.test", "account-2", "profile-2", DEFAULT_ID),
        silo("silo-three", "https://three.example.test", "account-3", "profile-3", DEFAULT_ID),
    ];
    for connection in &all { config.upsert_connection(connection.clone(), true).unwrap(); }
    assert_eq!(config.connections(), all);
    drop(config);
    assert_eq!(home.open().connections(), all);
}

#[test]
fn profiles_of_one_silo_account_keep_their_own_settings() {
    let home = Home::new();
    let config = home.open();
    config.upsert_connection(silo("silo-adult", "https://silo.example.test", "account-1", "profile-adult", ""), true).unwrap();
    config.set_library_mpv_profile("shared-library", Some("Adult Quality"));
    config.upsert_connection(silo("silo-child", "https://silo.example.test", "account-1", "profile-child", ""), true).unwrap();
    assert_eq!(config.library_mpv_profile("shared-library"), None);
    config.set_library_mpv_profile("shared-library", Some("Child Quality"));
    for (id, profile, quality) in [("silo-adult", "profile-adult", "Adult Quality"), ("silo-child", "profile-child", "Child Quality")] {
        assert!(config.set_active_connection(id));
        assert_eq!(config.active_connection().unwrap().profile_id, profile);
        assert_eq!(config.library_mpv_profile("shared-library").as_deref(), Some(quality));
    }
}

#[test]
fn reserved_ids_are_rejected() {
    let home = Home::new();
    let config = home.open();
    for id in [" _pending ", "_local"] {
        assert_eq!(config.upsert_connection(ServerConnection { connection_id: id.into(), ..jellyfin() }, true), None);
    }
    assert!(config.connections().is_empty());
    assert_eq!(config.active_connection(), None);
}

#[test]
fn onboarding_shows_only_without_a_saved_server() {
    // A new installation has not done it, and stays that way across restarts until it is set.
    let home = Home::new();
    assert!(!home.open().onboarding_completed());
    assert!(home.saved()["settings"]["ui"].get("onboarding_completed").is_none());
    let config = home.open();
    assert!(!config.onboarding_completed());
    let seen = Seen::on(config.changes());
    config.set_onboarding_completed(true);
    config.set_onboarding_completed(true);
    assert_eq!(seen.take(), [Setting::OnboardingCompleted]);
    assert!(home.open().onboarding_completed());

    // Whoever has a server, signed in or not, came from a version without it.
    let home = Home::with(&v27(""));
    let config = home.open();
    assert!(config.onboarding_completed());
    config.clear_active_connection();
    assert!(config.onboarding_completed());

    // What was set explicitly counts, whatever is saved.
    config.set_onboarding_completed(false);
    assert!(!home.open().onboarding_completed());
}
