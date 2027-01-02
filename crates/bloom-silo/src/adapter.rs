//! Silo's side of [`ProviderAdapter`]: routes, capabilities and the mapping entry points.

use std::sync::Arc;

use bloom_models::airing::Airing;
use bloom_models::artwork::ArtworkSources;
use bloom_models::collection::MediaCollection;
use bloom_models::error::NetworkError;
use bloom_models::extras::Extra;
use bloom_models::library::{FilterOptions, LibraryView};
use bloom_models::media::MediaItem;
use bloom_models::person::Person;
use bloom_models::playback::Chapter;
use bloom_models::poster_badges::PosterBadgeLayout;
use bloom_models::provider::{
    CatalogProvider, ParsedItems, PlaybackProvider, ProtocolMode, ProviderAdapter,
    ProviderAuthSession, ProviderAuthenticator, ProviderCapabilities, ProviderCapability,
    ProviderDetailMapping, ProviderDetectionResult, ProviderKind, ProviderProfile,
    ProviderRequestFactory, ProviderRoute, ProviderRouteContext, ProviderServerIdentity,
};
use bloom_models::secret::Secret;
use bloom_models::segments::MediaSegment;
use bloom_models::sessions::RemoteSession;
use bloom_models::shuffle::Shuffle;
use bloom_models::streams::{PlaybackInfo, TrickplayInfo};
use serde_json::Value;
use url::Url;

use crate::catalog::{self, SiloCatalogProvider};
use crate::encoding::with_id;
use crate::json::{Wire, parse_object};
use crate::mapper::artwork::Pictured;
use crate::mapper::{airing, badges, collections, item, people, segments, sessions, versions};
use crate::playback::url::absolute;
use crate::{SiloAuthenticator, SiloPlaybackProvider, SiloRequestFactory};

/// Remembers the signed addresses of the artwork it maps ([`ArtworkSources`]).
#[derive(Debug, Default)]
pub struct SiloProviderAdapter {
    authenticator: SiloAuthenticator,
    request_factory: SiloRequestFactory,
    playback: SiloPlaybackProvider,
    catalog: SiloCatalogProvider,
    artwork: Arc<ArtworkSources>,
}

impl SiloProviderAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    /// With providers of the caller's own, for example on a fixed clock.
    pub fn with_providers(playback: SiloPlaybackProvider, catalog: SiloCatalogProvider) -> Self {
        Self {
            playback,
            catalog,
            ..Self::default()
        }
    }

    /// The playback provider with its Silo-only reads
    /// ([`SiloPlaybackProvider::started_session_id`]).
    pub fn silo_playback(&self) -> &SiloPlaybackProvider {
        &self.playback
    }

    /// Remembers the artwork of what was mapped.
    fn mapped<T: Pictured>(&self, mapped: T) -> T {
        let mut pictures = Vec::new();
        mapped.pictures(&mut pictures);
        self.artwork.remember(pictures);
        mapped
    }

    pub fn map_playback_info(&self, wire: &Value) -> PlaybackInfo {
        versions::playback_info(wire)
    }

    pub fn map_filter_options(&self, wire: &Value) -> FilterOptions {
        catalog::filter_options(wire)
    }

    pub fn map_named_items(&self, wire: &Value) -> Vec<String> {
        catalog::named_items(wire)
    }

    pub fn map_server_identity(&self, wire: &Value) -> Option<ProviderServerIdentity> {
        let server_id = wire.trimmed("server_id");
        (!server_id.is_empty()).then(|| ProviderServerIdentity {
            server_id,
            ..ProviderServerIdentity::default()
        })
    }

    pub fn map_server_branding_name(&self, wire: &Value) -> Option<String> {
        Some(wire.trimmed("server_name")).filter(|name| !name.is_empty())
    }
}

/// What Bloom implements. Some also need the profile's or the server's own capability answer.
fn capabilities() -> ProviderCapabilities {
    use ProviderCapability as Can;
    [
        Can::RefreshAuthentication,
        Can::Profiles,
        Can::ProfilePin,
        Can::AuthSessions,
        Can::Catalog,
        Can::NativeState,
        Can::Playback,
        Can::PlaybackReporting,
        Can::MediaSegments,
        Can::ThemeSongs,
        Can::Trickplay,
        Can::Watchlist,
        Can::HomeSections,
        Can::LibrarySections,
        Can::MediaRequests,
        Can::NotInterested,
        Can::AiringCalendar,
        Can::HomeDismissals,
        Can::SubtitleAppearance,
        Can::StarRatings,
        Can::WatchHistoryRemoval,
        Can::WatchTonight,
        Can::ServerShuffle,
        Can::Collections,
    ]
    .into_iter()
    .collect()
}

impl ProviderAdapter for SiloProviderAdapter {
    fn provider_kind(&self) -> ProviderKind {
        ProviderKind::Silo
    }
    fn protocol_mode(&self) -> ProtocolMode {
        ProtocolMode::Native
    }
    fn authenticator(&self) -> &dyn ProviderAuthenticator {
        &self.authenticator
    }
    fn request_factory(&self) -> &dyn ProviderRequestFactory {
        &self.request_factory
    }
    fn playback_provider(&self) -> &dyn PlaybackProvider {
        &self.playback
    }
    fn catalog_provider(&self) -> &dyn CatalogProvider {
        &self.catalog
    }
    fn artwork_sources(&self) -> Option<&Arc<ArtworkSources>> {
        Some(&self.artwork)
    }

    fn parse_items_response(&self, body: &[u8]) -> Option<ParsedItems> {
        let (items, total) = match serde_json::from_slice(body).ok()? {
            Value::Array(items) => (items, None),
            page @ Value::Object(_) => (page.list("items").to_vec(), page.int("total")),
            _ => return None,
        };
        let count = i32::try_from(items.len()).unwrap_or(i32::MAX);
        Some(ParsedItems {
            items,
            total_record_count: total.map_or(count, |total| total.max(0)),
        })
    }

    fn map_trickplay_info(&self, wire_item: &Value) -> TrickplayInfo {
        versions::trickplay(wire_item)
    }

    /// Login sessions are [`ProviderAdapter::map_auth_sessions`]; Silo's playback sessions are not
    /// supported.
    fn map_remote_sessions(&self, _wire: &[Value], _connection_id: &str) -> Vec<RemoteSession> {
        Vec::new()
    }

    fn map_library_id_from_ancestors(&self, _wire: &[Value]) -> Option<String> {
        None
    }

    fn map_libraries(&self, wire: &[Value], connection_id: &str) -> Vec<LibraryView> {
        let libraries = wire
            .iter()
            .filter_map(|library| collections::library(library, connection_id));
        self.mapped(libraries.collect())
    }

    /// A single item is always a catalog item detail.
    fn map_media_item(&self, wire: &Value, connection_id: &str) -> Option<MediaItem> {
        self.mapped(item::detail(wire, connection_id, false))
    }

    fn map_media_detail(
        &self,
        wire: &Value,
        connection_id: &str,
        mapping: ProviderDetailMapping,
    ) -> Option<MediaItem> {
        self.mapped(item::detail(wire, connection_id, mapping.extended_artwork))
    }

    fn map_media_items(&self, wire: &[Value], connection_id: &str) -> Vec<MediaItem> {
        let items = wire
            .iter()
            .filter_map(|card| item::item(card, connection_id));
        self.mapped(items.collect())
    }

    fn map_chapters_from_item(
        &self,
        wire_item: &Value,
        connection_id: &str,
        item_id: &str,
    ) -> Vec<Chapter> {
        self.mapped(versions::item_chapters(wire_item, connection_id, item_id))
    }

    fn map_extras(&self, wire: &[Value], connection_id: &str, parent_id: &str) -> Vec<Extra> {
        self.mapped(item::extras(wire, connection_id, parent_id))
    }

    fn map_person(&self, wire: &Value, connection_id: &str) -> Option<Person> {
        self.mapped(people::person(wire, connection_id))
    }

    fn map_collections(&self, wire: &[Value], connection_id: &str) -> Vec<MediaCollection> {
        self.mapped(collections::collections(wire, connection_id))
    }

    fn map_airings(&self, wire: &[Value], connection_id: &str) -> Vec<Airing> {
        self.mapped(airing::calendar(wire, connection_id))
    }

    fn rejects_time_zone(&self, error: &NetworkError) -> bool {
        matches!(error.http_status, Some(400 | 422))
            && parse_object(&error.response_body).is_some_and(|problem| {
                problem
                    .list("errors")
                    .iter()
                    .any(|error| error.text("location") == "query.timezone")
            })
    }

    fn map_shuffle(&self, wire: &Value, connection_id: &str) -> Option<Shuffle> {
        let card = |key| {
            self.map_media_item(wire.at(key), connection_id)
                .unwrap_or_default()
        };
        Some(Shuffle {
            shuffle_id: wire.owned("id"),
            scope_title: wire.object("scope").owned("title"),
            current: card("current"),
            next: card("next"),
        })
    }

    /// Relative ones start at the server's origin.
    fn theme_song_url(&self, server_url: &str, grant_url: &str) -> Option<Secret> {
        let url = absolute(&Url::parse(server_url).ok()?, grant_url)?;
        Some(Secret::from(String::from(url)))
    }

    fn supports_capability(&self, capability: ProviderCapability) -> bool {
        capabilities().contains(capability)
    }

    fn endpoint_for(
        &self,
        route: ProviderRoute,
        context: ProviderRouteContext<'_>,
    ) -> Option<String> {
        let fixed = |route: &str| Some(route.to_owned());
        match route {
            ProviderRoute::Health => fixed("/health"),
            ProviderRoute::Ready => fixed("/ready"),
            ProviderRoute::SystemInfo => fixed("/api/v2/system/info"),
            ProviderRoute::CallerLogout => fixed("/api/v2/auth/logout"),
            ProviderRoute::ServerIdentity => fixed("/api/v2/system/identity"),
            ProviderRoute::ServerBranding => fixed("/api/v2/theme/branding"),
            ProviderRoute::Profiles => fixed("/api/v2/profiles"),
            ProviderRoute::VerifyProfilePin => {
                with_id("/api/v2/profiles/{}/verify-pin", context.profile_id)
            }
            ProviderRoute::AuthSessions => fixed("/api/v2/auth/sessions"),
            ProviderRoute::RevokeAuthSession => {
                with_id("/api/v2/auth/sessions/{}", context.session_id)
            }
            ProviderRoute::CatalogItems => fixed("/api/v2/catalog"),
            // The detail is also the authoritative read of the profile's state.
            ProviderRoute::CatalogItem => with_id("/api/v2/catalog/items/{}", context.item_id),
            ProviderRoute::MediaSegments if context.file_id.is_empty() => {
                with_id("/api/v2/markers/items/{}", context.item_id)
            }
            ProviderRoute::MediaSegments => with_id("/api/v2/markers/files/{}", context.file_id),
            ProviderRoute::PlaybackInfo => with_id("/api/v2/watch/{}", context.item_id),
            ProviderRoute::PlaybackCapability => fixed("/api/v2/playback/capabilities"),
        }
    }

    fn map_detection_result(&self, wire: &Value) -> Option<ProviderDetectionResult> {
        (wire.int("api_major") == Some(2) && wire.at("links").is_object()).then(|| {
            ProviderDetectionResult {
                provider_kind: ProviderKind::Silo,
                protocol_mode: ProtocolMode::Native,
                capabilities: capabilities(),
                ..ProviderDetectionResult::default()
            }
        })
    }

    fn map_profiles(&self, wire: &[Value]) -> Option<Vec<ProviderProfile>> {
        Some(sessions::profiles(wire))
    }

    fn map_auth_sessions(&self, wire: &[Value]) -> Option<Vec<ProviderAuthSession>> {
        Some(sessions::auth_sessions(wire))
    }

    fn map_media_segments(&self, item_id: &str, wire: &Value) -> Option<Vec<MediaSegment>> {
        Some(segments::segments(item_id, wire))
    }

    fn map_poster_badge_layout(
        &self,
        wire_settings: &Value,
        wire_defaults: &Value,
    ) -> Option<PosterBadgeLayout> {
        Some(badges::layout(wire_settings, wire_defaults))
    }
}
