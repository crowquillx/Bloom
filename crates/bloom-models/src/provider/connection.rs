use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};
use uuid::Uuid;

named_enum! {
    pub enum ProviderKind { Jellyfin => "jellyfin", Silo => "silo" } default Jellyfin
}

named_enum! {
    /// Which surface of the server a connection uses.
    pub enum ProtocolMode {
        /// The provider's primary API.
        Native => "native",
        /// An emulated one, such as Silo's optional MediaBrowser listener.
        Compatibility => "compatibility",
    } default Native
}

macro_rules! capabilities {
    ($($(#[$meta:meta])* $name:ident = $bit:literal),+ $(,)?) => {
        /// Operations a provider advertises. Absence means unsupported, not unprobed. Several are
        /// still gated by a capability document of the profile.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u32)]
        pub enum ProviderCapability { $($(#[$meta])* $name = 1 << $bit),+ }

        impl ProviderCapability {
            pub const ALL: &'static [Self] = &[$(Self::$name),+];
        }
    };
}

capabilities! {
    RefreshAuthentication = 0,
    Profiles = 1,
    ProfilePin = 2,
    AuthSessions = 3,
    Catalog = 4,
    NativeState = 5,
    MediaSegments = 6,
    Playback = 7,
    PlaybackReporting = 8,
    ThemeSongs = 9,
    Trickplay = 10,
    /// A per-profile watchlist apart from favorites.
    Watchlist = 11,
    /// Server-curated Home rows for the profile.
    HomeSections = 12,
    /// Server-side media requests and Discover. Profile gated.
    MediaRequests = 13,
    /// Next Up honours `next_up_rewatching` and `next_up_cutoff` (Jellyfin). Silo applies its own
    /// rules.
    NextUpOptions = 14,
    /// `ResumeItems` lists in-progress items beside Next Up (Jellyfin).
    ResumeItems = 15,
    /// Marking a title "Not interested". Profile gated.
    NotInterested = 16,
    AiringCalendar = 17,
    /// Rows a profile curates per library (Silo).
    LibrarySections = 18,
    /// Personalised movie rows per library (Jellyfin).
    MovieRecommendations = 19,
    /// `SetHomeDismissal` hides a Home card and can undo it (Silo).
    HomeDismissals = 20,
    /// Reading and overriding the profile's subtitle appearance on this device (Silo).
    SubtitleAppearance = 21,
    /// 1 to 5 stars per movie or series (Silo). Profile gated.
    StarRatings = 22,
    /// A like or dislike per item (Jellyfin).
    LikeRatings = 23,
    /// Collections as a browse view over a library's movies and series.
    Collections = 24,
    /// `RemoveFromWatchHistory` (Silo).
    WatchHistoryRemoval = 25,
    /// Taste picks for a Home row (Silo).
    WatchTonight = 26,
    /// `WatchHistory` reads one library at a time by start index (Jellyfin); otherwise it is one
    /// cursor-paged list for the profile (Silo).
    LibraryScopedHistory = 27,
    /// Shuffles the server keeps (Silo). Profile gated.
    ServerShuffle = 28,
    /// Shuffles Bloom keeps itself from random reads (Jellyfin).
    LocalShuffle = 29,
}

/// A set of [`ProviderCapability`].
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ProviderCapabilities(u32);

impl ProviderCapabilities {
    pub fn contains(self, capability: ProviderCapability) -> bool {
        self.0 & capability as u32 != 0
    }

    pub fn insert(&mut self, capability: ProviderCapability) {
        self.0 |= capability as u32;
    }

    pub fn iter(self) -> impl Iterator<Item = ProviderCapability> {
        ProviderCapability::ALL
            .iter()
            .copied()
            .filter(move |capability| self.contains(*capability))
    }
}

impl FromIterator<ProviderCapability> for ProviderCapabilities {
    fn from_iter<I: IntoIterator<Item = ProviderCapability>>(capabilities: I) -> Self {
        let mut set = Self::default();
        capabilities
            .into_iter()
            .for_each(|capability| set.insert(capability));
        set
    }
}

impl fmt::Debug for ProviderCapabilities {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

/// A server a detection read recognised.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderDetectionResult {
    pub provider_kind: ProviderKind,
    pub protocol_mode: ProtocolMode,
    pub server_id: String,
    pub server_name: String,
    pub capabilities: ProviderCapabilities,
}

impl ProviderDetectionResult {
    pub fn is_valid(&self) -> bool {
        !self.server_id.is_empty()
    }
}

/// A household profile on the server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderProfile {
    pub id: String,
    pub name: String,
    pub avatar_url: String,
    pub has_pin: bool,
    pub is_child: bool,
    pub is_primary: bool,
}

impl ProviderProfile {
    pub fn is_valid(&self) -> bool {
        !self.id.is_empty()
    }
}

/// A signed-in device of the account (Silo).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderAuthSession {
    pub id: String,
    pub device_name: String,
    pub ip_address: String,
    pub created_at: Option<jiff::Timestamp>,
    pub expires_at: Option<jiff::Timestamp>,
    pub revoked_at: Option<jiff::Timestamp>,
    pub is_current: bool,
}

impl ProviderAuthSession {
    pub fn is_valid(&self) -> bool {
        !self.id.is_empty()
    }
}

/// The saved identity of one server, account and profile. Never holds a secret:
/// `credential_reference` names them in the platform's secret store. Its JSON is the
/// `settings.connections.items` entry of `app.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerConnection {
    /// Bloom's own stable ID, the namespace for remote IDs and preferences.
    pub connection_id: String,
    pub provider_kind: ProviderKind,
    pub protocol_mode: ProtocolMode,
    pub base_url: String,
    pub server_id: String,
    pub server_name: String,
    pub account_id: String,
    pub profile_id: String,
    pub username: String,
    pub display_name: String,
    /// Feature flags the provider advertised.
    pub capabilities: Map<String, Value>,
    pub credential_reference: String,
}

/// Namespace of the IDs given to connections migrated from older configs.
const MIGRATION_NAMESPACE: Uuid = Uuid::from_u128(0xb76c9d28_e1a4_5ee8_b86d_10d9ae8fd85a);

impl ServerConnection {
    pub fn is_valid(&self) -> bool {
        [
            &self.connection_id,
            &self.base_url,
            &self.credential_reference,
        ]
        .iter()
        .all(|text| !text.trim().is_empty())
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.connection_id,
            "provider": self.provider_kind,
            "protocol_mode": self.protocol_mode,
            "base_url": Self::normalize_base_url(&self.base_url),
            "server_id": self.server_id,
            "server_name": self.server_name,
            "account_id": self.account_id,
            "profile_id": self.profile_id,
            "username": self.username,
            "display_name": self.display_name,
            "capabilities": self.capabilities,
            "credential_reference": self.credential_reference,
        })
    }

    /// Reads a saved connection. Missing or mistyped fields read as empty, so one bad field does
    /// not lose the config; check [`Self::is_valid`].
    pub fn from_json(json: &Value) -> Self {
        let text = |key: &str| json.get(key).and_then(Value::as_str).unwrap_or_default();
        Self {
            connection_id: text("id").trim().to_owned(),
            provider_kind: ProviderKind::from_name(text("provider")).unwrap_or_default(),
            protocol_mode: ProtocolMode::from_name(text("protocol_mode")).unwrap_or_default(),
            base_url: Self::normalize_base_url(text("base_url")),
            server_id: text("server_id").to_owned(),
            server_name: text("server_name").to_owned(),
            account_id: text("account_id").to_owned(),
            profile_id: text("profile_id").to_owned(),
            username: text("username").to_owned(),
            display_name: text("display_name").to_owned(),
            capabilities: json
                .get("capabilities")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            credential_reference: text("credential_reference").trim().to_owned(),
        }
    }

    /// Trimmed, without trailing slashes.
    pub fn normalize_base_url(url: &str) -> String {
        url.trim().trim_end_matches('/').to_owned()
    }

    pub fn create_connection_id() -> String {
        Uuid::new_v4().to_string()
    }

    /// The ID a migrated connection gets, the same on every run until the config is saved.
    pub fn create_deterministic_connection_id(
        kind: ProviderKind,
        base_url: &str,
        account_id: &str,
    ) -> String {
        let identity = format!(
            "{kind}\n{}\n{}",
            Self::normalize_base_url(base_url),
            account_id.trim()
        );
        Uuid::new_v5(&MIGRATION_NAMESPACE, identity.as_bytes()).to_string()
    }

    pub fn create_credential_reference(connection_id: &str) -> String {
        format!("connection:{}", connection_id.trim())
    }
}

impl Serialize for ServerConnection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_json().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ServerConnection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Value::deserialize(deserializer).map(|json| Self::from_json(&json))
    }
}
