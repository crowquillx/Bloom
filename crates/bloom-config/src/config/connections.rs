//! The saved servers, which one is in use, and the settings that belong to one of them.

use super::{Config, Save, Setting, StartupBufferingMode};
use bloom_models::Secret;
use bloom_models::provider::{ProviderKind, ServerConnection};
use crate::json::{at, map, object_mut, put, text};
use crate::logging::category;
use serde_json::Value;

/// Holds per-connection settings made before any server was active.
pub(super) const PENDING: &str = "_pending";
const LOCAL: &str = "_local";

/// The maps one connection scope holds.
pub(super) const SCOPED_KEYS: [&str; 4] = [LIBRARY_PROFILES, SERIES_PROFILES, LIBRARY_BUFFERING, LIBRARY_SHELVES];
pub(super) const LIBRARY_PROFILES: &str = "library_profiles";
pub(super) const SERIES_PROFILES: &str = "series_profiles";
const LIBRARY_BUFFERING: &str = "library_startup_buffering_modes";
const LIBRARY_SHELVES: &str = "library_shelves";

/// The Jellyfin login from before connections existed. Its token waits here until it is safe in
/// the credential store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegacySession { pub server_url: String, pub user_id: String, pub username: String, pub access_token: Secret }

impl LegacySession {
    pub fn belongs_to(&self, connection: &ServerConnection) -> bool {
        connection.provider_kind == ProviderKind::Jellyfin
            && ServerConnection::normalize_base_url(&self.server_url) == connection.base_url
            && self.user_id == connection.account_id
    }
}

impl Config {
    pub fn connections(&self) -> Vec<ServerConnection> { self.read(connections) }

    pub fn connection(&self, id: &str) -> Option<ServerConnection> { self.connections().into_iter().find(|connection| connection.connection_id == id.trim()) }

    pub fn active_connection(&self) -> Option<ServerConnection> { self.read(active_connection) }

    /// Adds a connection, or replaces the one with its id. Fills in an empty id and credential
    /// reference. `None` when it has no address or a reserved id.
    pub fn upsert_connection(&self, connection: ServerConnection, make_active: bool) -> Option<ServerConnection> {
        let mut connection = ServerConnection { base_url: ServerConnection::normalize_base_url(&connection.base_url), ..connection };
        connection.connection_id = Some(connection.connection_id.trim().to_owned()).filter(|id| !id.is_empty()).unwrap_or_else(ServerConnection::create_connection_id);
        if connection.credential_reference.trim().is_empty() {
            connection.credential_reference = ServerConnection::create_credential_reference(&connection.connection_id);
        }
        if !connection.is_valid() || is_reserved_scope(&connection.connection_id) {
            log::warn!(target: category::CONFIG, "Refusing to save an invalid server connection");
            return None;
        }
        self.edit(Save::Now, |settings| {
            let block = object_mut(settings, &["connections"]);
            block.insert("version".into(), 1.into());
            if make_active { block.insert("active".into(), connection.connection_id.as_str().into()); }
            let items = block.entry("items").or_insert(Value::Null);
            if !items.is_array() { *items = Value::Array(Vec::new()); }
            let items = items.as_array_mut().expect("just made an array");
            match items.iter_mut().find(|item| text(at(item, &["id"])).trim() == connection.connection_id) {
                // Fields of a newer Bloom stay.
                Some(item) => object_mut(item, &[]).extend(map(&connection.to_json())),
                None => items.push(connection.to_json()),
            }
            if make_active { adopt_pending(settings, &connection.connection_id); }
            vec![Setting::Connections, Setting::Session]
        });
        Some(connection)
    }

    /// False when there is no such connection.
    pub fn set_active_connection(&self, id: &str) -> bool {
        let id = id.trim();
        if is_reserved_scope(id) || self.connection(id).is_none() { return false; }
        self.edit(Save::Now, |settings| {
            if text(at(settings, &["connections", "active"])) == id { return Vec::new(); }
            put(settings, &["connections", "active"], id.into());
            adopt_pending(settings, id);
            vec![Setting::Connections, Setting::Session]
        });
        true
    }

    pub fn clear_active_connection(&self) {
        self.edit(Save::Now, |settings| {
            if text(at(settings, &["connections", "active"])).is_empty() { return Vec::new(); }
            put(settings, &["connections", "active"], "".into());
            vec![Setting::Connections, Setting::Session]
        });
    }

    /// False when there was no such connection. What was set per library stays, since signing in
    /// to the same account again gives the same id.
    pub fn remove_connection(&self, id: &str) -> bool {
        let id = id.trim();
        self.edit(Save::Now, |settings| {
            let Some(items) = settings.pointer_mut("/connections/items").and_then(Value::as_array_mut) else { return Vec::new() };
            let before = items.len();
            items.retain(|item| text(at(item, &["id"])).trim() != id);
            if items.len() == before { return Vec::new(); }
            if text(at(settings, &["connections", "active"])) != id { return vec![Setting::Connections]; }
            put(settings, &["connections", "active"], "".into());
            vec![Setting::Connections, Setting::Session]
        })
    }

    /// The old login block, until [`Config::finish_legacy_session`] removes it.
    pub fn legacy_session(&self) -> Option<LegacySession> {
        self.read(|settings| {
            let block = at(settings, &["jellyfin"]);
            let field = |key| text(at(block, &[key])).to_owned();
            block.is_object().then(|| LegacySession {
                server_url: field("server_url"), user_id: field("user_id"), username: field("username"), access_token: field("access_token").into(),
            })
        })
    }

    /// Call once the token is in the credential store.
    pub fn finish_legacy_session(&self) {
        self.edit(Save::Now, |settings| {
            if !at(settings, &["jellyfin"]).is_object() { return Vec::new(); }
            object_mut(settings, &[]).remove("jellyfin");
            vec![Setting::Connections]
        });
    }

    /// Saves a Jellyfin login and makes it active, reusing the connection of the same account.
    pub fn sign_in_to_jellyfin(&self, server_url: &str, user_id: &str, username: &str) -> Option<ServerConnection> {
        let base_url = ServerConnection::normalize_base_url(server_url);
        let same = |connection: &ServerConnection| {
            connection.provider_kind == ProviderKind::Jellyfin && connection.base_url == base_url && connection.account_id == user_id
        };
        let known = self.active_connection().filter(same).or_else(|| self.connections().into_iter().find(same));
        self.upsert_connection(ServerConnection {
            provider_kind: ProviderKind::Jellyfin,
            protocol_mode: Default::default(),
            base_url,
            account_id: user_id.to_owned(),
            profile_id: user_id.to_owned(),
            username: username.to_owned(),
            display_name: username.to_owned(),
            ..known.unwrap_or_default()
        }, true)
    }

    /// Leaves the active server without forgetting it. Its unfinished old login goes too.
    pub fn sign_out(&self) {
        self.edit(Save::Now, |settings| {
            let active = active_connection(settings);
            let legacy = at(settings, &["jellyfin"]);
            if active.is_none() && legacy.is_null() { return Vec::new(); }
            let legacy = LegacySession {
                server_url: text(at(legacy, &["server_url"])).to_owned(), user_id: text(at(legacy, &["user_id"])).to_owned(), ..Default::default()
            };
            if active.is_none_or(|active| legacy.belongs_to(&active)) { object_mut(settings, &[]).remove("jellyfin"); }
            put(settings, &["connections", "active"], "".into());
            vec![Setting::Connections, Setting::Session]
        });
    }

    /// `None` follows [`Config::startup_buffering_mode`].
    pub fn library_startup_buffering_mode(&self, library: &str) -> Option<StartupBufferingMode> {
        self.read(|settings| scoped(settings, LIBRARY_BUFFERING, library).and_then(|mode| library_buffering(text(mode))))
    }

    pub fn set_library_startup_buffering_mode(&self, library: &str, mode: Option<StartupBufferingMode>) {
        if mode == self.library_startup_buffering_mode(library) { return; }
        self.assign(LIBRARY_BUFFERING, library, mode.map(|mode| mode.as_str().into()), Setting::LibraryStartupBufferingModes);
    }

    pub fn startup_buffering_mode_for(&self, library: &str) -> StartupBufferingMode {
        self.library_startup_buffering_mode(library).unwrap_or_else(|| self.startup_buffering_mode())
    }

    /// Whether a library opens as shelves instead of its grid.
    pub fn library_shelves_shown(&self, library: &str) -> bool {
        self.read(|settings| scoped(settings, LIBRARY_SHELVES, library).and_then(Value::as_bool).unwrap_or(false))
    }

    pub fn set_library_shelves_shown(&self, library: &str, shown: bool) {
        if shown == self.library_shelves_shown(library) { return; }
        self.assign(LIBRARY_SHELVES, library, shown.then_some(Value::Bool(true)), Setting::LibraryShelves);
    }

    /// Sets or removes one entry of the active connection's map.
    pub(super) fn assign(&self, key: &str, id: &str, value: Option<Value>, setting: Setting) {
        if id.is_empty() { return; }
        self.edit(Save::Now, |settings| {
            put(settings, &["connection_state", "version"], 1.into());
            let scope = active_scope(settings);
            let entries = object_mut(settings, &["connection_state", "scopes", &scope, key]);
            match value {
                Some(value) => { entries.insert(id.to_owned(), value); }
                None => { entries.remove(id); }
            }
            vec![setting]
        });
    }
}

pub(super) fn is_reserved_scope(id: &str) -> bool { matches!(id.trim(), LOCAL | PENDING) }

pub(super) fn scoped<'a>(settings: &'a Value, key: &str, id: &str) -> Option<&'a Value> {
    if id.is_empty() { return None; }
    at(settings, &["connection_state", "scopes", &active_scope(settings), key]).get(id)
}

/// A library's own mode; the words for "no own mode" give `None`.
pub(super) fn library_buffering(stored: &str) -> Option<StartupBufferingMode> {
    let follows = ["", "default", "use-default"].iter().any(|word| stored.trim().eq_ignore_ascii_case(word));
    (!follows).then(|| StartupBufferingMode::or_default(stored))
}

fn connections(settings: &Value) -> Vec<ServerConnection> {
    at(settings, &["connections", "items"]).as_array().into_iter().flatten().map(ServerConnection::from_json).filter(ServerConnection::is_valid).collect()
}

fn active_connection(settings: &Value) -> Option<ServerConnection> {
    let active = text(at(settings, &["connections", "active"])).trim();
    connections(settings).into_iter().find(|connection| connection.connection_id == active)
}

fn active_scope(settings: &Value) -> String {
    let active = text(at(settings, &["connections", "active"])).trim();
    if active.is_empty() { PENDING } else { active }.to_owned()
}

/// Gives what was set before a server was active to `id`. What `id` already has wins.
fn adopt_pending(settings: &mut Value, id: &str) {
    let scopes = object_mut(settings, &["connection_state", "scopes"]);
    let Some(pending) = scopes.remove(PENDING) else { return };
    let target = object_mut(scopes.entry(id).or_insert(Value::Null), &[]);
    for key in SCOPED_KEYS {
        let mut merged = map(at(&pending, &[key]));
        merged.extend(target.get(key).map(map).unwrap_or_default());
        target.insert(key.to_owned(), Value::Object(merged));
    }
}
