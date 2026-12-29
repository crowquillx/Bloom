use bloom_models::collection::MediaCollection;
use bloom_models::extras::Extra;
use bloom_models::library::{FilterOptions, LibraryView};
use bloom_models::media::MediaItem;
use bloom_models::provider::{
    CatalogProvider, ParsedItems, PlaybackProvider, ProtocolMode, ProviderAdapter,
    ProviderAuthenticator, ProviderCapability, ProviderKind, ProviderRequestFactory, ProviderRoute,
    ProviderRouteContext, ProviderServerIdentity,
};
use bloom_models::segments::MediaSegment;
use bloom_models::sessions::RemoteSession;
use bloom_models::streams::{PlaybackInfo, TrickplayInfo};
use bloom_models::{Airing, Chapter, Person};
use serde_json::Value;

use crate::wire::{Wire, parse_object, unique_names};
use crate::{
    JellyfinAuthenticator, JellyfinCatalog, JellyfinPlayback, JellyfinRequestFactory, mapper,
};

/// Everything Bloom knows about Jellyfin's API.
#[derive(Clone, Copy, Debug, Default)]
pub struct JellyfinAdapter;

/// Mappings only Jellyfin's own reads need.
impl JellyfinAdapter {
    pub fn map_playback_info(&self, wire: &Value) -> PlaybackInfo {
        mapper::playback_info(wire)
    }

    pub fn map_intro_skipper_segments(&self, item_id: &str, wire: &Value) -> Vec<MediaSegment> {
        mapper::intro_skipper(item_id, wire)
    }

    pub fn map_filter_options(&self, wire: &Value) -> FilterOptions {
        let (genres, tags) = (
            unique_names(wire.list("Genres")),
            unique_names(wire.list("Tags")),
        );
        FilterOptions {
            genres,
            tags,
            ..Default::default()
        }
    }

    pub fn map_named_items(&self, wire: &Value) -> Vec<String> {
        unique_names(wire.list("Items"))
    }

    pub fn map_server_identity(&self, wire: &Value) -> Option<ProviderServerIdentity> {
        mapper::server_identity(wire)
    }
}

impl ProviderAdapter for JellyfinAdapter {
    fn provider_kind(&self) -> ProviderKind {
        ProviderKind::Jellyfin
    }
    fn protocol_mode(&self) -> ProtocolMode {
        ProtocolMode::Native
    }
    fn authenticator(&self) -> &dyn ProviderAuthenticator {
        &JellyfinAuthenticator
    }
    fn request_factory(&self) -> &dyn ProviderRequestFactory {
        &JellyfinRequestFactory
    }
    fn playback_provider(&self) -> &dyn PlaybackProvider {
        &JellyfinPlayback
    }
    fn catalog_provider(&self) -> &dyn CatalogProvider {
        &JellyfinCatalog
    }

    fn parse_items_response(&self, body: &[u8]) -> Option<ParsedItems> {
        let root = parse_object(body)?;
        let items = root.list("Items").to_vec();
        let counted = items.len().try_into().unwrap_or(i32::MAX);
        Some(ParsedItems {
            total_record_count: root.opt_int("TotalRecordCount").unwrap_or(counted),
            items,
        })
    }
    fn map_trickplay_info(&self, wire_item: &Value) -> TrickplayInfo {
        mapper::trickplay(wire_item)
    }
    fn map_media_segments(&self, item_id: &str, wire: &Value) -> Option<Vec<MediaSegment>> {
        Some(mapper::media_segments(item_id, wire))
    }
    fn map_remote_sessions(&self, wire: &[Value], connection_id: &str) -> Vec<RemoteSession> {
        mapper::remote_sessions(wire, connection_id)
    }
    fn map_library_id_from_ancestors(&self, wire: &[Value]) -> Option<String> {
        mapper::library_id_from_ancestors(wire)
    }

    fn map_libraries(&self, wire: &[Value], connection_id: &str) -> Vec<LibraryView> {
        mapper::libraries(wire, connection_id)
    }
    fn map_media_item(&self, wire: &Value, connection_id: &str) -> Option<MediaItem> {
        mapper::item(wire, connection_id)
    }
    fn map_chapters_from_item(
        &self,
        wire_item: &Value,
        connection_id: &str,
        item_id: &str,
    ) -> Vec<Chapter> {
        mapper::chapters(wire_item, connection_id, item_id)
    }
    fn map_extras(&self, wire: &[Value], connection_id: &str, parent_id: &str) -> Vec<Extra> {
        mapper::extras(wire, connection_id, parent_id)
    }
    fn map_person(&self, wire: &Value, connection_id: &str) -> Option<Person> {
        mapper::person(wire, connection_id)
    }
    fn map_collections(&self, wire: &[Value], connection_id: &str) -> Vec<MediaCollection> {
        mapper::collections(wire, connection_id)
    }
    /// `/Shows/Upcoming` lists only the virtual episodes a metadata provider created, which is off
    /// by default.
    fn airing_calendar_needs_probe(&self) -> bool {
        true
    }
    fn map_airings(&self, wire: &[Value], connection_id: &str) -> Vec<Airing> {
        mapper::airings(wire, connection_id)
    }

    fn supports_capability(&self, capability: ProviderCapability) -> bool {
        matches!(
            capability,
            ProviderCapability::NextUpOptions
                | ProviderCapability::ResumeItems
                | ProviderCapability::MovieRecommendations
                | ProviderCapability::LikeRatings
                | ProviderCapability::LibraryScopedHistory
                | ProviderCapability::LocalShuffle
                | ProviderCapability::Collections
                | ProviderCapability::AiringCalendar
        )
    }
    fn endpoint_for(
        &self,
        route: ProviderRoute,
        _context: ProviderRouteContext<'_>,
    ) -> Option<String> {
        match route {
            ProviderRoute::Health | ProviderRoute::ServerIdentity => {
                Some("/System/Info/Public".into())
            }
            ProviderRoute::CallerLogout => Some("/Sessions/Logout".into()),
            _ => None,
        }
    }
}
