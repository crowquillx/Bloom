//! Ports the credential half of `tests/ConnectionPersistenceTest.cpp`. The keyring is a fake.

use super::*;
use crate::json::lock;
use bloom_models::provider::{ProviderKind, ServerConnection};
use std::collections::BTreeMap;
use std::sync::Mutex;

const LEGACY: &str = "Bloom/Jellyfin";
/// Address, user name and device as saved before connections existed.
const ALICE: &str = "https://media.example.test|Alice|device-1";

#[derive(Default)]
struct Fake { secrets: Mutex<BTreeMap<(String, String), Secret>>, fail: Mutex<Fail> }

#[derive(Clone, Copy, Default)]
struct Fail { writes: bool, discard_writes: bool, reads: bool, legacy_reads: bool, deletes: bool }

impl SecretStore for Fake {
    fn set(&self, service: &str, account: &str, secret: &Secret) -> Result<(), String> {
        let fail = *lock(&self.fail);
        if fail.writes { return Err("write failed".into()); }
        if !fail.discard_writes { lock(&self.secrets).insert((service.into(), account.into()), secret.clone()); }
        Ok(())
    }

    fn get(&self, service: &str, account: &str) -> Result<Option<Secret>, String> {
        let fail = *lock(&self.fail);
        if fail.reads || (fail.legacy_reads && service == LEGACY) { return Err("read failed".into()); }
        Ok(self.peek(service, account))
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        if lock(&self.fail).deletes { return Err("delete failed".into()); }
        lock(&self.secrets).remove(&(service.into(), account.into()));
        Ok(())
    }

    fn accounts(&self, service: &str) -> Result<Vec<String>, String> {
        Ok(lock(&self.secrets).keys().filter(|(other, _)| other == service).map(|(_, account)| account.clone()).collect())
    }
}

impl Fake {
    fn peek(&self, service: &str, account: &str) -> Option<Secret> { lock(&self.secrets).get(&(service.into(), account.into())).cloned() }
}

struct Fixture { fake: Arc<Fake>, credentials: CredentialStore }

fn fixture() -> Fixture {
    let fake = Arc::new(Fake::default());
    Fixture { credentials: CredentialStore::new(Some(fake.clone())), fake }
}

impl Fixture {
    fn legacy(&self, account: &str, token: &str) { self.fake.set(LEGACY, account, &Secret::new(token)).unwrap(); }
    fn fail(&self, fail: Fail) { *lock(&self.fake.fail) = fail; }
    fn current(&self, connection: &ServerConnection) -> Option<Secret> { self.credentials.read(connection, CredentialKind::AccessToken).unwrap() }
    fn read(&self, legacy: LegacyLogin) -> AccessToken { self.credentials.read_access_token(&jellyfin(), "device-1", &legacy) }
}

fn secret(text: &str) -> Option<Secret> { Some(Secret::new(text)) }

fn connection(kind: ProviderKind, id: &str, base_url: &str) -> ServerConnection {
    ServerConnection {
        connection_id: id.into(), provider_kind: kind, base_url: base_url.into(), account_id: "user-1".into(), username: "Alice".into(),
        credential_reference: ServerConnection::create_credential_reference(id), ..ServerConnection::default()
    }
}

fn jellyfin() -> ServerConnection { connection(ProviderKind::Jellyfin, "connection-1", "https://media.example.test") }

#[test]
fn credentials_are_kept_apart_by_kind_and_connection() {
    let Fixture { credentials, .. } = fixture();
    let people = ["silo-adult", "silo-child"].map(|id| connection(ProviderKind::Silo, id, "https://silo.example.test"));
    let [adult, child] = &people;
    let name = |person: &ServerConnection, kind| format!("{} {kind:?}", person.connection_id);
    for person in &people { for kind in CredentialKind::ALL { credentials.write(person, kind, &Secret::new(name(person, kind))).unwrap(); } }
    let read = |person, kind| credentials.read(person, kind).unwrap();
    for person in &people { for kind in CredentialKind::ALL { assert_eq!(read(person, kind), secret(&name(person, kind))); } }

    credentials.remove(adult, CredentialKind::ProfileToken).unwrap();
    assert_eq!(read(adult, CredentialKind::ProfileToken), None);
    for kind in [CredentialKind::AccessToken, CredentialKind::RefreshToken] { assert_eq!(read(adult, kind), secret(&name(adult, kind))); }

    credentials.remove_all(adult, "device-1", &LegacyLogin::default()).unwrap();
    for kind in CredentialKind::ALL {
        assert_eq!(read(adult, kind), None);
        assert_eq!(read(child, kind), secret(&name(child, kind)));
    }
}

/// The names are what lets logins of the Qt app be found.
#[test]
fn stored_names_are_the_qt_apps() {
    let Fixture { fake, credentials } = fixture();
    let connection = jellyfin();
    for kind in CredentialKind::ALL { credentials.write(&connection, kind, &Secret::new("x")).unwrap(); }
    let reference = &connection.credential_reference;
    assert_eq!(fake.accounts("Bloom/Connections").unwrap(), ["access-token", "profile-token", "refresh-token"].map(|kind| format!("{reference}/{kind}")));
}

#[test]
fn an_old_entry_is_moved_after_a_checked_copy() {
    let store = fixture();
    store.legacy(ALICE, "legacy-token");
    let found = store.read(LegacyLogin::default());
    assert_eq!(found, AccessToken { secret: secret("legacy-token"), used_legacy_entry: true, migrated_legacy_entry: true, ..AccessToken::default() });
    assert_eq!(store.current(&jellyfin()), secret("legacy-token"));
    assert_eq!(store.fake.peek(LEGACY, ALICE), None);
    assert!(!format!("{found:?}").contains("legacy-token"));
}

#[test]
fn an_old_entry_is_found_under_its_original_address_and_name() {
    let store = fixture();
    let account = "https://media.example.test/|Alice|device-1";
    store.legacy(account, "legacy-token");
    let renamed = ServerConnection { username: "Alice Renamed".into(), ..jellyfin() };
    let legacy = LegacyLogin { server_url: "https://media.example.test/".into(), username: "Alice".into(), ..LegacyLogin::default() };
    let found = store.credentials.read_access_token(&renamed, "device-1", &legacy);
    assert_eq!(found.secret, secret("legacy-token"));
    assert!(found.migrated_legacy_entry);
    assert_eq!(store.fake.peek(LEGACY, account), None);
}

#[test]
fn an_old_entry_stays_when_the_copy_fails_or_cannot_be_checked() {
    for fail in [Fail { writes: true, ..Fail::default() }, Fail { discard_writes: true, ..Fail::default() }] {
        let store = fixture();
        store.legacy(ALICE, "legacy-token");
        store.fail(fail);
        let found = store.read(LegacyLogin::default());
        assert_eq!(found.secret, secret("legacy-token"));
        assert!(found.used_legacy_entry && !found.migrated_legacy_entry && found.error.is_some());
        assert_eq!(store.fake.peek(LEGACY, ALICE), secret("legacy-token"));
    }
}

#[test]
fn an_old_entry_is_removed_when_there_is_a_new_one() {
    let store = fixture();
    store.legacy(ALICE, "old-token");
    store.credentials.write(&jellyfin(), CredentialKind::AccessToken, &Secret::new("current-token")).unwrap();
    let found = store.read(LegacyLogin::default());
    assert_eq!(found, AccessToken { secret: secret("current-token"), migrated_legacy_entry: true, ..AccessToken::default() });
    assert_eq!(store.fake.peek(LEGACY, ALICE), None);
}

#[test]
fn a_failed_cleanup_does_not_spoil_the_token() {
    for (fail, error) in [(Fail { deletes: true, ..Fail::default() }, "delete failed"), (Fail { legacy_reads: true, ..Fail::default() }, "read failed")] {
        let store = fixture();
        store.legacy(ALICE, "old-token");
        store.credentials.write(&jellyfin(), CredentialKind::AccessToken, &Secret::new("current-token")).unwrap();
        store.fail(fail);
        assert_eq!(store.read(LegacyLogin::default()), AccessToken { secret: secret("current-token"), cleanup_error: Some(error.into()), ..AccessToken::default() });
    }
}

#[test]
fn a_token_in_the_settings_file_is_the_last_resort() {
    let legacy = || LegacyLogin { config_token: Secret::new("config-token"), ..LegacyLogin::default() };
    let store = fixture();
    assert_eq!(store.read(legacy()), AccessToken { secret: secret("config-token"), ..AccessToken::default() });
    assert_eq!(store.current(&jellyfin()), secret("config-token"));

    store.credentials.write(&jellyfin(), CredentialKind::AccessToken, &Secret::new("current-token")).unwrap();
    assert_eq!(store.read(legacy()), AccessToken { secret: secret("current-token"), ..AccessToken::default() });
    assert_eq!(store.current(&jellyfin()), secret("current-token"));

    // An unreadable keyring may hold a newer token, so nothing is written over it.
    store.fail(Fail { reads: true, ..Fail::default() });
    assert_eq!(store.read(legacy()), AccessToken { error: Some("read failed".into()), ..AccessToken::default() });
    store.fail(Fail::default());
    assert_eq!(store.current(&jellyfin()), secret("current-token"));
}

#[test]
fn removing_everything_goes_on_after_a_failure() {
    let store = fixture();
    store.legacy(ALICE, "old-token");
    store.credentials.write(&jellyfin(), CredentialKind::AccessToken, &Secret::new("token")).unwrap();
    store.fail(Fail { deletes: true, ..Fail::default() });
    assert_eq!(store.credentials.remove_all(&jellyfin(), "device-1", &LegacyLogin::default()), Err("delete failed".into()));
    store.fail(Fail::default());
    store.credentials.remove_all(&jellyfin(), "device-1", &LegacyLogin::default()).unwrap();
    assert!(lock(&store.fake.secrets).is_empty());
}

#[test]
fn nothing_works_without_a_store_or_a_connection() {
    let none = CredentialStore::new(None);
    assert!(none.read(&jellyfin(), CredentialKind::AccessToken).is_err());
    assert!(none.read_access_token(&jellyfin(), "device-1", &LegacyLogin::default()).error.is_some());
    let store = fixture();
    assert!(store.credentials.write(&ServerConnection::default(), CredentialKind::AccessToken, &Secret::new("x")).is_err());
    assert!(store.credentials.write(&jellyfin(), CredentialKind::AccessToken, &Secret::new("")).is_err());
}
