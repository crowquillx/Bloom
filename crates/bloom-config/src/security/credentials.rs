//! Which name each credential is stored under, and the move of logins saved before Bloom could
//! talk to more than one server.

use super::SecretStore;
use bloom_models::Secret;
use bloom_models::provider::{ProviderKind, ServerConnection};
use std::sync::Arc;

const SERVICE: &str = "Bloom/Connections";
const LEGACY_JELLYFIN_SERVICE: &str = "Bloom/Jellyfin";
const UNAVAILABLE: &str = "Credential store or connection is unavailable";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CredentialKind { AccessToken, RefreshToken, ProfileToken }

impl CredentialKind {
    pub const ALL: [Self; 3] = [Self::AccessToken, Self::RefreshToken, Self::ProfileToken];

    fn as_str(self) -> &'static str {
        match self { Self::AccessToken => "access-token", Self::RefreshToken => "refresh-token", Self::ProfileToken => "profile-token" }
    }
}

/// What a login from before connections existed may be stored under, or still sit in the settings
/// file as. Empty fields fall back to the connection's own.
#[derive(Clone, Debug, Default)]
pub struct LegacyLogin { pub server_url: String, pub username: String, pub config_token: Secret }

/// What reading an access token found, and what moving an old one did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessToken {
    /// Set even when storing it under the new name failed, so the session can still start.
    pub secret: Option<Secret>,
    /// It came from an old keyring entry.
    pub used_legacy_entry: bool,
    /// The old entries are gone.
    pub migrated_legacy_entry: bool,
    pub error: Option<String>,
    /// An old entry could not be removed. The token itself is safe.
    pub cleanup_error: Option<String>,
}

/// The credentials of saved connections. Account names hold only the connection's opaque
/// reference, never an address or a user name.
#[derive(Clone)]
pub struct CredentialStore { store: Option<Arc<dyn SecretStore>> }

impl CredentialStore {
    /// Without a store every call reports that secure storage is unavailable.
    pub fn new(store: Option<Arc<dyn SecretStore>>) -> Self { Self { store } }

    /// The platform's own store. See [`super::system_store`].
    pub fn system() -> Self { Self::new(super::system_store()) }

    fn store_for(&self, connection: &ServerConnection) -> Result<&dyn SecretStore, String> {
        self.store.as_deref().filter(|_| connection.is_valid()).ok_or_else(|| UNAVAILABLE.to_owned())
    }

    pub fn read(&self, connection: &ServerConnection, kind: CredentialKind) -> Result<Option<Secret>, String> {
        read(self.store_for(connection)?, SERVICE, &account_key(connection, kind))
    }

    pub fn write(&self, connection: &ServerConnection, kind: CredentialKind, secret: &Secret) -> Result<(), String> {
        let store = self.store_for(connection)?;
        if secret.is_empty() { return Err("Refusing to store an empty credential".into()); }
        store.set(SERVICE, &account_key(connection, kind), secret)
    }

    pub fn remove(&self, connection: &ServerConnection, kind: CredentialKind) -> Result<(), String> {
        self.store_for(connection)?.delete(SERVICE, &account_key(connection, kind))
    }

    /// Removes every credential of a connection. Carries on past a failure and reports the first.
    pub fn remove_all(&self, connection: &ServerConnection, device_id: &str, legacy: &LegacyLogin) -> Result<(), String> {
        let store = self.store_for(connection)?;
        let current = CredentialKind::ALL.map(|kind| store.delete(SERVICE, &account_key(connection, kind)));
        let old = legacy_accounts(connection, device_id, legacy).into_iter().map(|account| store.delete(LEGACY_JELLYFIN_SERVICE, &account));
        // Collected first, so that one failure does not keep the rest.
        let results: Vec<_> = current.into_iter().chain(old).collect();
        results.into_iter().collect()
    }

    /// The access token of a connection. An old Jellyfin login is copied to the new name, read
    /// back, and only then removed. A keyring entry beats a token left in the settings file.
    pub fn read_access_token(&self, connection: &ServerConnection, device_id: &str, legacy: &LegacyLogin) -> AccessToken {
        let failed = |error| AccessToken { error: Some(error), ..AccessToken::default() };
        let store = match self.store_for(connection) { Ok(store) => store, Err(error) => return failed(error) };
        let name = account_key(connection, CredentialKind::AccessToken);
        let current = match read(store, SERVICE, &name) { Ok(current) => current, Err(error) => return failed(error) };
        let accounts = legacy_accounts(connection, device_id, legacy);
        if current.is_some() {
            return with_cleanup(AccessToken { secret: current, ..AccessToken::default() }, store, &accounts);
        }
        if connection.provider_kind != ProviderKind::Jellyfin { return AccessToken::default(); }

        // Every entry is read before anything changes: an unreadable one may hold the newer token.
        let old: Result<Vec<_>, _> = accounts.iter().map(|account| read(store, LEGACY_JELLYFIN_SERVICE, account)).collect();
        let old = match old { Ok(old) => old.into_iter().flatten().next(), Err(error) => return failed(error) };
        let used_legacy_entry = old.is_some();
        let Some(token) = old.or_else(|| Some(legacy.config_token.clone()).filter(|token| !token.is_empty())) else {
            return AccessToken::default();
        };
        let found = AccessToken { secret: Some(token.clone()), used_legacy_entry, ..AccessToken::default() };
        if let Err(error) = store.set(SERVICE, &name, &token) { return AccessToken { error: Some(error), ..found }; }
        if read(store, SERVICE, &name).ok().flatten().as_ref() != Some(&token) {
            let _ = store.delete(SERVICE, &name);
            return AccessToken { error: Some("Credential migration verification failed".into()), ..found };
        }
        with_cleanup(found, store, &accounts)
    }
}

/// An empty stored secret is no secret.
fn read(store: &dyn SecretStore, service: &str, account: &str) -> Result<Option<Secret>, String> {
    Ok(store.get(service, account)?.filter(|secret| !secret.is_empty()))
}

fn with_cleanup(token: AccessToken, store: &dyn SecretStore, accounts: &[String]) -> AccessToken {
    let remove = || {
        let mut removed = false;
        for account in accounts {
            if read(store, LEGACY_JELLYFIN_SERVICE, account)?.is_none() { continue; }
            store.delete(LEGACY_JELLYFIN_SERVICE, account)?;
            removed = true;
        }
        Ok(removed)
    };
    match remove() {
        Ok(removed) => AccessToken { migrated_legacy_entry: removed, ..token },
        Err(error) => AccessToken { cleanup_error: Some(error), ..token },
    }
}

fn account_key(connection: &ServerConnection, kind: CredentialKind) -> String {
    format!("{}/{}", connection.credential_reference, kind.as_str())
}

/// Every name an old Jellyfin login may have: the address and user name as saved then or now.
fn legacy_accounts(connection: &ServerConnection, device_id: &str, legacy: &LegacyLogin) -> Vec<String> {
    if connection.provider_kind != ProviderKind::Jellyfin || device_id.is_empty() { return Vec::new(); }
    let base_url = ServerConnection::normalize_base_url(&connection.base_url);
    let old_url = if legacy.server_url.is_empty() { base_url.as_str() } else { legacy.server_url.trim() };
    let old_name = if legacy.username.is_empty() { &connection.username } else { &legacy.username };
    let mut accounts = Vec::new();
    for (url, name) in [(base_url.as_str(), &connection.username), (old_url, &connection.username), (&base_url, old_name), (old_url, old_name)] {
        let account = format!("{url}|{name}|{device_id}");
        if !url.is_empty() && !name.is_empty() && !accounts.contains(&account) { accounts.push(account); }
    }
    accounts
}
