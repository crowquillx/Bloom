//! What a space is, and its form in the settings file.
//!
//! The file calls spaces profiles. It holds connection IDs only: no address, account or credential.

use bloom_models::provider::{ProviderKind, ServerConnection};
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use uuid::Uuid;

const NAMESPACE: Uuid = Uuid::from_u128(0xa3f7c2e1_9b4d_5e8a_b1c6_2d4f8a0e7b93);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpaceMode {
    /// Exactly one member.
    #[default]
    Single,
    /// Several connections browsed together.
    Merged,
}

/// One connection in a space.
///
/// `id` names the membership and stays inside this crate's types: item references and caches are
/// keyed by the connection alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: String,
    pub connection_id: String,
    pub enabled: bool,
    /// The place in the space, kept equal to the position in the list.
    pub priority: i32,
    /// Shown instead of the account and server when not blank.
    pub label_override: String,
    /// Libraries left out of browsing. A list of exclusions, so new libraries show up.
    pub hidden_library_ids: Vec<String>,
    /// Libraries left out of search.
    pub search_hidden_library_ids: Vec<String>,
}

/// A named, ordered set of connections.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Space {
    pub id: String,
    pub name: String,
    pub mode: SpaceMode,
    pub members: Vec<Member>,
    pub default_member_id: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl Member {
    pub fn new(connection_id: impl Into<String>) -> Self {
        Self {
            id: String::new(),
            connection_id: connection_id.into(),
            enabled: true,
            priority: 0,
            label_override: String::new(),
            hidden_library_ids: Vec::new(),
            search_hidden_library_ids: Vec::new(),
        }
    }

    pub fn shows_library(&self, id: &str) -> bool {
        !self.hidden_library_ids.iter().any(|hidden| hidden == id)
    }

    pub fn searches_library(&self, id: &str) -> bool {
        !self.search_hidden_library_ids.iter().any(|hidden| hidden == id)
    }

    /// The name cards and menus show for this source.
    pub fn label(&self, connection: &ServerConnection) -> String {
        match self.label_override.trim() {
            "" => connection_label(connection),
            label => label.to_owned(),
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut json = json!({
            "member_id": self.id,
            "connection_id": self.connection_id,
            "enabled": self.enabled,
            "priority": self.priority,
        });
        if !self.label_override.trim().is_empty() {
            json["label_override"] = self.label_override.as_str().into();
        }
        for (key, ids) in [
            ("hidden_library_ids", &self.hidden_library_ids),
            ("search_hidden_library_ids", &self.search_hidden_library_ids),
        ] {
            if !ids.is_empty() {
                json[key] = ids.as_slice().into();
            }
        }
        json
    }

    pub(crate) fn from_json(json: &Value) -> Self {
        let ids = |key: &str| {
            let ids = json[key].as_array().into_iter().flatten();
            normalized_ids(ids.map(|id| id.as_str().unwrap_or_default()))
        };
        Self {
            id: text(json, "member_id").trim().to_owned(),
            connection_id: text(json, "connection_id").trim().to_owned(),
            enabled: json["enabled"].as_bool().unwrap_or(true),
            priority: json["priority"].as_i64().and_then(|priority| priority.try_into().ok()).unwrap_or(0),
            label_override: text(json, "label_override").to_owned(),
            hidden_library_ids: ids("hidden_library_ids"),
            search_hidden_library_ids: ids("search_hidden_library_ids"),
        }
    }
}

impl Space {
    /// A space of these connections, with IDs. The first member is the primary source.
    pub fn new<S: AsRef<str>>(name: &str, mode: SpaceMode, connection_ids: &[S]) -> Self {
        let id = Uuid::new_v4().to_string();
        let members: Vec<Member> = connection_ids
            .iter()
            .map(|connection| Member {
                id: deterministic_member_id(&id, connection.as_ref()),
                ..Member::new(connection.as_ref())
            })
            .collect();
        let default_member_id = members.first().map(|member| member.id.clone()).unwrap_or_default();
        Self { id, name: name.trim().to_owned(), mode, members, default_member_id, created_at: None, updated_at: None }
    }

    pub fn is_merged(&self) -> bool {
        self.mode == SpaceMode::Merged
    }

    pub fn member(&self, id: &str) -> Option<&Member> {
        self.members.iter().find(|member| member.id == id.trim())
    }

    pub fn member_of(&self, connection_id: &str) -> Option<&Member> {
        self.members.iter().find(|member| member.connection_id == connection_id)
    }

    /// Whether this connection is one of the shown sources.
    pub fn shows(&self, connection_id: &str) -> bool {
        self.member_of(connection_id).is_some_and(|member| member.enabled)
    }

    /// The shown sources in the order to try signing in: the primary one first.
    pub fn sign_in_order(&self) -> Vec<String> {
        let mut shown: Vec<_> = self.members.iter().filter(|member| member.enabled).collect();
        shown.sort_by_key(|member| member.id != self.default_member_id);
        shown.into_iter().map(|member| member.connection_id.clone()).collect()
    }

    pub(crate) fn is_valid(&self) -> bool {
        !self.id.trim().is_empty() && !self.name.trim().is_empty() && !self.members.is_empty()
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "mode": if self.is_merged() { "merged" } else { "single" },
            "members": self.members.iter().map(Member::to_json).collect::<Vec<_>>(),
            "default_member_id": self.default_member_id,
            "created_at": format_time(self.created_at),
            "updated_at": format_time(self.updated_at),
        })
    }

    pub(crate) fn from_json(json: &Map<String, Value>) -> Self {
        let json = &Value::Object(json.clone());
        let members = json["members"].as_array().into_iter().flatten().filter(|member| member.is_object());
        Self {
            id: text(json, "id").trim().to_owned(),
            name: text(json, "name").trim().to_owned(),
            mode: if text(json, "mode").trim().eq_ignore_ascii_case("merged") {
                SpaceMode::Merged
            } else {
                SpaceMode::Single
            },
            members: members.map(Member::from_json).collect(),
            default_member_id: text(json, "default_member_id").trim().to_owned(),
            created_at: parse_time(text(json, "created_at")),
            updated_at: parse_time(text(json, "updated_at")),
        }
    }
}

/// The same for the same connection, so that repeating a migration changes nothing.
pub fn deterministic_space_id(connection_id: &str) -> String {
    Uuid::new_v5(&NAMESPACE, format!("bloom-profile\n{}", connection_id.trim()).as_bytes()).to_string()
}

pub fn deterministic_member_id(space_id: &str, connection_id: &str) -> String {
    let identity = format!("bloom-member\n{}\n{}", space_id.trim(), connection_id.trim());
    Uuid::new_v5(&NAMESPACE, identity.as_bytes()).to_string()
}

/// Trimmed, each once, without empty ones.
pub(crate) fn normalized_ids<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for id in ids.into_iter().map(str::trim).filter(|id| !id.is_empty()) {
        if !result.iter().any(|known| known == id) {
            result.push(id.to_owned());
        }
    }
    result
}

pub fn account_label(connection: &ServerConnection) -> &str {
    match connection.display_name.trim() {
        "" => connection.username.trim(),
        name => name,
    }
}

pub fn server_label(connection: &ServerConnection) -> String {
    match connection.server_name.trim() {
        "" => server_host(connection).unwrap_or_else(|| connection.base_url.clone()),
        name => name.to_owned(),
    }
}

/// The account leads, so two users on one server stay apart.
pub fn connection_label(connection: &ServerConnection) -> String {
    let (account, server) = (account_label(connection), server_label(connection));
    let parts = [account, server.as_str()];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

pub fn provider_name(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Silo => "Silo",
        ProviderKind::Jellyfin => "Jellyfin",
    }
}

pub(crate) fn server_host(connection: &ServerConnection) -> Option<String> {
    let url = url::Url::parse(&connection.base_url).ok()?;
    url.host_str().filter(|host| !host.is_empty()).map(str::to_owned)
}

pub(crate) fn text<'a>(json: &'a Value, key: &str) -> &'a str {
    json[key].as_str().unwrap_or_default()
}

/// Whole seconds in UTC, as Qt wrote them.
fn format_time(time: Option<Timestamp>) -> String {
    time.map(|time| time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()
}

fn parse_time(text: &str) -> Option<Timestamp> {
    bloom_models::dates::parse_instant(text.trim())
}
