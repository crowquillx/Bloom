use std::sync::Arc;

use serde_json::Value;

use super::{
    CatalogProvider, PlaybackProvider, ProtocolMode, ProviderAuthSession, ProviderAuthenticator,
    ProviderCapability, ProviderDetectionResult, ProviderKind, ProviderProfile,
    ProviderRequestFactory,
};
use crate::airing::Airing;
use crate::artwork::ArtworkSources;
use crate::collection::MediaCollection;
use crate::error::NetworkError;
use crate::extras::Extra;
use crate::library::LibraryView;
use crate::media::MediaItem;
use crate::person::Person;
use crate::playback::Chapter;
use crate::poster_badges::PosterBadgeLayout;
use crate::secret::Secret;
use crate::segments::MediaSegment;
use crate::sessions::RemoteSession;
use crate::shuffle::Shuffle;
use crate::streams::TrickplayInfo;

/// Fixed routes outside the catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProviderRoute {
    Profiles,
    VerifyProfilePin,
    AuthSessions,
    RevokeAuthSession,
    CatalogItems,
    CatalogItem,
    MediaSegments,
    PlaybackInfo,
    PlaybackCapability,
    Health,
    Ready,
    SystemInfo,
    CallerLogout,
    /// Public reads that confirm a server found on the local network: its identity, then
    /// optionally its name.
    ServerIdentity,
    ServerBranding,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProviderRouteContext<'a> {
    pub account_id: &'a str,
    pub profile_id: &'a str,
    pub item_id: &'a str,
    pub file_id: &'a str,
    pub session_id: &'a str,
}

/// How one item detail is mapped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProviderDetailMapping {
    /// Map every backdrop and the thumb, banner, clear art and disc images. Silo gates them on its
    /// image capability document; providers without a gate ignore this.
    pub extended_artwork: bool,
}

/// A page of wire items.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParsedItems {
    pub items: Vec<Value>,
    pub total_record_count: i32,
}

/// One provider's wire behaviour: its request factories and the mapping of wire JSON to canonical
/// models. Entries that cannot be mapped (no ID, no name) are dropped.
pub trait ProviderAdapter: Send + Sync {
    fn provider_kind(&self) -> ProviderKind;
    fn protocol_mode(&self) -> ProtocolMode;
    fn authenticator(&self) -> &dyn ProviderAuthenticator;
    fn request_factory(&self) -> &dyn ProviderRequestFactory;
    fn playback_provider(&self) -> &dyn PlaybackProvider;
    fn catalog_provider(&self) -> &dyn CatalogProvider;
    /// The signed addresses of the artwork this adapter mapped, for a provider that has them. Whoever
    /// owns the session clears them when it ends.
    fn artwork_sources(&self) -> Option<&Arc<ArtworkSources>> {
        None
    }

    /// `None` when the body is not an item list.
    fn parse_items_response(&self, body: &[u8]) -> Option<ParsedItems>;
    fn map_trickplay_info(&self, wire_item: &Value) -> TrickplayInfo;
    fn map_remote_sessions(&self, wire: &[Value], connection_id: &str) -> Vec<RemoteSession>;
    fn map_library_id_from_ancestors(&self, wire: &[Value]) -> Option<String>;

    /// The libraries of a `Views` response.
    fn map_libraries(&self, wire: &[Value], connection_id: &str) -> Vec<LibraryView>;
    fn map_media_item(&self, wire: &Value, connection_id: &str) -> Option<MediaItem>;
    /// One item read for a detail page.
    fn map_media_detail(
        &self,
        wire: &Value,
        connection_id: &str,
        _mapping: ProviderDetailMapping,
    ) -> Option<MediaItem> {
        self.map_media_item(wire, connection_id)
    }
    fn map_media_items(&self, wire: &[Value], connection_id: &str) -> Vec<MediaItem> {
        wire.iter()
            .filter_map(|item| self.map_media_item(item, connection_id))
            .collect()
    }
    fn map_chapters_from_item(
        &self,
        wire_item: &Value,
        connection_id: &str,
        item_id: &str,
    ) -> Vec<Chapter>;

    /// The local extras of `parent_id` from a `SpecialFeatures` or `LocalTrailers` response.
    fn map_extras(&self, _wire: &[Value], _connection_id: &str, _parent_id: &str) -> Vec<Extra> {
        Vec::new()
    }
    /// A person of a `Person` or `PersonSearch` response.
    fn map_person(&self, _wire: &Value, _connection_id: &str) -> Option<Person> {
        None
    }
    fn map_people(&self, wire: &[Value], connection_id: &str) -> Vec<Person> {
        wire.iter()
            .filter_map(|person| self.map_person(person, connection_id))
            .collect()
    }
    /// The collections of a `LibraryCollections` or `ItemCollections` response, each ID once.
    fn map_collections(&self, _wire: &[Value], _connection_id: &str) -> Vec<MediaCollection> {
        Vec::new()
    }
    /// The calendar stays empty unless the server is set up to list unaired episodes, so it is
    /// offered only after a read finds an airing (Jellyfin). False offers it with the capability.
    fn airing_calendar_needs_probe(&self) -> bool {
        false
    }
    /// The airings of an `UpcomingAirings` response, in the provider's order. Entries that are not
    /// episodes of a series are dropped.
    fn map_airings(&self, _wire: &[Value], _connection_id: &str) -> Vec<Airing> {
        Vec::new()
    }

    /// Whether an `UpcomingAirings` read failed because the server does not know the zone's name. It
    /// is then worth one more try with the viewer's plain offset.
    fn rejects_time_zone(&self, _error: &NetworkError) -> bool {
        false
    }
    /// The shuffle a server shuffle operation answered.
    fn map_shuffle(&self, _wire: &Value, _connection_id: &str) -> Option<Shuffle> {
        None
    }
    /// The playable form of a `ThemeSongPlayback` URL, which may be relative.
    fn theme_song_url(&self, _server_url: &str, _grant_url: &str) -> Option<Secret> {
        None
    }

    // Optional features are explicit: callers never take an empty URL or mapping, or an HTTP
    // success, as support.
    fn supports_capability(&self, _capability: ProviderCapability) -> bool {
        false
    }
    fn endpoint_for(
        &self,
        _route: ProviderRoute,
        _context: ProviderRouteContext<'_>,
    ) -> Option<String> {
        None
    }
    fn map_detection_result(&self, _wire: &Value) -> Option<ProviderDetectionResult> {
        None
    }
    fn map_profiles(&self, _wire: &[Value]) -> Option<Vec<ProviderProfile>> {
        None
    }
    fn map_auth_sessions(&self, _wire: &[Value]) -> Option<Vec<ProviderAuthSession>> {
        None
    }
    fn map_media_segments(&self, _item_id: &str, _wire: &Value) -> Option<Vec<MediaSegment>> {
        None
    }
    /// Poster badges from the `PosterBadgeSettings` and `PosterBadgeDefaults` responses.
    fn map_poster_badge_layout(
        &self,
        _wire_settings: &Value,
        _wire_defaults: &Value,
    ) -> Option<PosterBadgeLayout> {
        None
    }
}
