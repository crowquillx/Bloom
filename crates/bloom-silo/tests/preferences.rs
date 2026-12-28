//! Ports of the Silo cases of `tests/PosterBadgesTest.cpp`, `tests/SubtitleAppearanceTest.cpp`,
//! and the adapter cases of `tests/SiloAuthenticationTest.cpp` and `tests/ServerDiscoveryTest.cpp`.

mod common;

use bloom_models::HttpMethod;
use bloom_models::poster_badges::PosterBadgeLayout;
use bloom_models::provider::{
    CatalogMetadata, ProtocolMode, ProviderAdapter, ProviderCapability,
    ProviderCatalogRetrySafety as RetrySafety, ProviderKind, ProviderRoute, ProviderRouteContext,
};
use bloom_models::subtitle_appearance::{
    SubtitleAppearance, SubtitleAppearancePatch, SubtitleBackground, SubtitleColor, SubtitleFont,
    SubtitleOutline, SubtitleShadow,
};
use bloom_silo::SiloProviderAdapter;
use common::{Op, Query, body, item, metadata, parse, parsed, request};
use serde_json::{Map, Value, json};

// siloItemCarriesBadgeInputs
#[test]
fn item_carries_badge_inputs() {
    let show = item(&json!({
        "content_id": "c-1", "type": "series", "title": "Show", "advisory_age": 13,
        "original_language": "ja", "show_status": "Returning Series",
        "overlay_summary": {
            "resolution": "2160p", "hdr": "DV", "audio_channels": "7.1", "release_type": "REMUX",
            "edition": "", "multi_audio": true, "multi_sub": false,
        },
    }));
    assert_eq!(show.media_summary.resolution, "2160p");
    assert_eq!(show.media_summary.hdr, "DV");
    assert_eq!(show.media_summary.audio_channels, "7.1");
    assert_eq!(show.media_summary.release_type, "REMUX");
    assert!(show.media_summary.multi_audio);
    assert_eq!(show.media_summary.edition, "");
    assert!(!show.media_summary.multi_sub);
    assert_eq!(show.advisory_age, Some(13));
    assert_eq!(show.original_language, "ja");
    assert_eq!(show.show_status, "Returning Series");

    let bare = item(&json!({"content_id": "c-2", "type": "movie"}));
    assert_eq!(bare.media_summary, Default::default());
    assert_eq!(bare.show_status, "");
}

fn effective_settings(overlays: &Value, enabled: Value) -> Value {
    json!({"revision": 15, "items": [
        {"key": "ui.card_overlays", "value": overlays, "source": "profile"},
        {"key": "ui.card_overlays_enabled", "value": enabled, "source": "default"},
    ]})
}

fn badge_layout(settings: &Value, defaults: &Value) -> PosterBadgeLayout {
    SiloProviderAdapter::new()
        .map_poster_badge_layout(settings, defaults)
        .unwrap()
}

/// `kind@corner`, with `+icon` when the icon shows, in render order.
fn describe(layout: &PosterBadgeLayout) -> Vec<String> {
    layout
        .badges
        .iter()
        .map(|slot| {
            let icon = if slot.show_icon { "+icon" } else { "" };
            format!("{}@{}{icon}", slot.kind, slot.corner)
        })
        .collect()
}

const CLASSIC: [&str; 4] = [
    "resolution@topLeft",
    "hdr@topLeft",
    "audio@topLeft",
    "releaseType@bottomLeft",
];

// siloDefaultsMatchTheWebRegistry
#[test]
fn badge_defaults_match_the_web_registry() {
    // No profile choice and no admin defaults: the shipped classic layout. A missing settings
    // entry reads the same as a null one.
    let null = effective_settings(&Value::Null, Value::Null);
    for settings in [null, json!({})] {
        let layout = badge_layout(&settings, &json!({}));
        assert!(layout.enabled);
        assert_eq!(describe(&layout), CLASSIC);
    }
}

// siloEnabledFollowsProfileThenServer
#[test]
fn badges_enabled_follows_profile_then_server() {
    for (profile, server, enabled) in [
        (Value::Null, false, false),
        (true.into(), false, true),
        (false.into(), true, false),
    ] {
        let layout = badge_layout(
            &effective_settings(&Value::Null, profile),
            &json!({"enabled": server}),
        );
        assert_eq!(layout.enabled, enabled);
    }
}

// siloVersionTwoPreferences
#[test]
fn badge_version_two_preferences() {
    let document = json!({
        "version": 2,
        "preset": "pill",
        "order": ["audio", "rating_imdb", "not_an_overlay"],
        "items": {
            "resolution_hdr": {"enabled": true},
            "audio": {"enabled": true, "position": "bottom-right"},
            "release_type": {"enabled": false, "position": "bottom-left"},
            "rating_imdb": {"enabled": true, "position": "top-right", "accentColor": "#f5c518"},
            "year": {"enabled": true, "position": "sideways", "showIcon": false},
            "imdb_top_250": {"enabled": true, "position": "top-right"},
        },
    });
    let layout = badge_layout(&effective_settings(&document, Value::Null), &json!({}));
    // Ranked IDs lead; the combined badge hides the standalone resolution and HDR badges; an
    // invalid position keeps the default corner; IDs without card data are dropped; the pill
    // preset prefers icons.
    assert_eq!(
        describe(&layout),
        [
            "audio@bottomRight+icon",
            "ratingImdb@topRight+icon",
            "resolutionHdr@topLeft+icon",
            "year@bottomLeft",
        ]
    );
}

// siloLegacyAndAdminDefaultDocuments
#[test]
fn badge_legacy_and_admin_default_documents() {
    // A version 1 document is a flat ID map on the classic preset, possibly stored as a string.
    let legacy = json!({
        "hdr": {"enabled": false},
        "network": {"enabled": true, "position": "top-right"},
    })
    .to_string();
    let legacy = effective_settings(&legacy.into(), Value::Null);
    let expected = [
        "resolution@topLeft",
        "audio@topLeft",
        "releaseType@bottomLeft",
        "network@topRight",
    ];
    assert_eq!(describe(&badge_layout(&legacy, &json!({}))), expected);

    // Without a profile choice the administrator's defaults apply.
    let defaults = json!({
        "version": 2, "preset": "minimal", "order": [],
        "items": {
            "resolution": {"enabled": true}, "hdr": {"enabled": false},
            "audio": {"enabled": false}, "release_type": {"enabled": false},
        },
    })
    .to_string();
    let admin = json!({"enabled": true, "defaults": defaults});
    let none = effective_settings(&Value::Null, Value::Null);
    assert_eq!(
        describe(&badge_layout(&none, &admin)),
        ["resolution@topLeft"]
    );
    // A stored profile value wins over them.
    assert_eq!(describe(&badge_layout(&legacy, &admin)), expected);

    // Garbage reads as no preference.
    let garbage = effective_settings(&"{not json".into(), Value::Null);
    assert_eq!(describe(&badge_layout(&garbage, &json!({}))), CLASSIC);
}

// siloCatalogRequestsPreferences
#[test]
fn badge_preference_requests() {
    let settings = request(Op::PosterBadgeSettings, &Query::default());
    assert_eq!(settings.method, HttpMethod::Get);
    assert_eq!(settings.retry_safety, RetrySafety::Idempotent);
    let (path, query) = settings.relative_endpoint.split_once('?').unwrap();
    assert_eq!(path, "/api/v2/settings/values/effective");
    let keys: Vec<_> = url::form_urlencoded::parse(query.as_bytes())
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(
        keys,
        ["ui.card_overlays", "ui.card_overlays_enabled"]
            .map(|key| ("keys".to_owned(), key.to_owned()))
    );
    assert_eq!(
        request(Op::PosterBadgeDefaults, &Query::default()).relative_endpoint,
        "/api/v2/settings/overlay-config"
    );

    parsed(Op::PosterBadgeSettings, r#"{"revision":15,"items":[]}"#);
    assert!(parse(Op::PosterBadgeSettings, r#"{"revision":15}"#).is_none());
    let config = parsed(
        Op::PosterBadgeDefaults,
        r#"{"enabled":false,"quick_actions_enabled":false,"quick_actions_default":"both"}"#,
    );
    assert_eq!(config.raw_item["enabled"], false);
}

/// Silo's web player default document.
fn web_default() -> Value {
    json!({
        "fontSize": "large", "fontFamily": "sans-serif", "fontColor": "#ffffff",
        "textOpacity": 100, "backgroundColor": "#000000", "backgroundStyle": "box",
        "backgroundOpacity": 75, "textOutline": false, "textOutlineColor": "#000000",
        "position": "bottom",
    })
}

fn effective_body(effective_value: &str, has_device_override: bool) -> String {
    json!({
        "key": "subtitle_appearance", "profile_id": "1", "global_value": "",
        "effective_value": effective_value, "has_device_override": has_device_override,
    })
    .to_string()
}

fn with(mut document: Value, values: &Value) -> Value {
    document
        .as_object_mut()
        .unwrap()
        .extend(values.as_object().unwrap().clone());
    document
}

/// The fields and the document of an effective value.
fn read_appearance(effective_value: &str) -> (SubtitleAppearancePatch, bool, bool, String) {
    match metadata(
        Op::SubtitleAppearance,
        &effective_body(effective_value, true),
    ) {
        CatalogMetadata::SubtitleAppearance {
            appearance,
            has_value,
            has_device_override,
            document,
        } => (appearance, has_value, has_device_override, document),
        other => panic!("{other:?}"),
    }
}

fn fields(document: &Value) -> SubtitleAppearancePatch {
    read_appearance(&document.to_string()).0
}

// siloDocumentMapsSharedFields
#[test]
fn subtitle_document_maps_shared_fields() {
    let plain = fields(&web_default());
    assert_eq!(plain.size_percent, Some(100));
    assert_eq!(plain.font, Some(SubtitleFont::Default));
    assert_eq!(plain.text_color, SubtitleColor::parse("#FFFFFF"));
    assert_eq!(plain.background, Some(SubtitleBackground::Box));
    assert_eq!(plain.background_opacity, Some(75));
    assert_eq!(plain.position_percent, Some(0));
    assert_eq!(plain.outline, None);

    let outlined = fields(&with(
        web_default(),
        &json!({"backgroundStyle": "outline", "fontSize": "xxlarge", "fontFamily": "serif",
                "textOutlineColor": "#374151", "position": "lower-third"}),
    ));
    assert_eq!(outlined.size_percent, Some(150));
    assert_eq!(outlined.font, Some(SubtitleFont::Serif));
    assert_eq!(outlined.background, Some(SubtitleBackground::Off));
    assert_eq!(outlined.outline, Some(SubtitleOutline::Medium));
    assert_eq!(outlined.outline_color, SubtitleColor::parse("#374151"));
    assert_eq!(outlined.position_percent, Some(5));

    let bare = fields(&with(
        web_default(),
        &json!({"backgroundStyle": "none", "position": "top", "fontColor": "not a colour"}),
    ));
    assert_eq!(bare.outline, Some(SubtitleOutline::Off));
    assert_eq!(bare.shadow, Some(SubtitleShadow::Off));
    assert_eq!(bare.position_percent, None);
    assert_eq!(bare.text_color, None);
}

/// The document a write sends, over the one the server has.
fn written(appearance: SubtitleAppearance, base: &str) -> Map<String, Value> {
    let write = request(
        Op::SetSubtitleAppearance,
        &Query {
            state_value: true,
            subtitle_appearance: Some(appearance),
            subtitle_appearance_document: base.into(),
            ..Query::default()
        },
    );
    assert_eq!(write.method, HttpMethod::Put);
    assert_eq!(
        write.relative_endpoint,
        "/api/v2/settings/device/subtitle-appearance"
    );
    assert_eq!(write.retry_safety, RetrySafety::Idempotent);
    let wire = body(&write);
    assert_eq!(wire.as_object().unwrap().len(), 1);
    serde_json::from_str(wire["value"].as_str().unwrap()).unwrap()
}

// siloWriteKeepsUnmappedFields
#[test]
fn subtitle_write_keeps_unmapped_fields() {
    let base = with(
        web_default(),
        &json!({"textOpacity": 60, "position": "top", "futureField": "kept"}),
    );
    let look = SubtitleAppearance {
        size_percent: 125,
        font: SubtitleFont::GandhiSans,
        text_color: SubtitleColor::parse("#FACC15").unwrap(),
        shadow: SubtitleShadow::Strong,
        outline: SubtitleOutline::Thin,
        position_percent: 10,
        ..SubtitleAppearance::default()
    };
    let document = written(look, &base.to_string());
    for (key, value) in [
        ("fontSize", json!("xlarge")),
        ("fontFamily", json!("sans-serif")),
        ("fontColor", json!("#facc15")),
        ("backgroundStyle", json!("shadow")),
        ("textOutline", json!(true)),
        ("position", json!("lower-third")),
        ("textOpacity", json!(60)),
        ("futureField", json!("kept")),
    ] {
        assert_eq!(document[key], value, "{key}");
    }

    let document = written(SubtitleAppearance::default(), &base.to_string());
    assert_eq!(document["backgroundStyle"], "outline");
    assert_eq!(document["fontSize"], "large");
    assert_eq!(document["futureField"], "kept");
}

// siloResponsesParse
#[test]
fn subtitle_responses_parse() {
    let wire = web_default().to_string();
    let (appearance, has_value, has_device_override, document) = read_appearance(&wire);
    assert!(has_value);
    assert!(has_device_override);
    assert_eq!(appearance.background, Some(SubtitleBackground::Box));
    assert!(!document.is_empty());

    assert!(!read_appearance("").1);
    assert!(!read_appearance("not json").1);
    assert!(parse(Op::SubtitleAppearance, r#"{"key":1}"#).is_none());
    // DELETE answers 204 with no body.
    parsed(Op::SetSubtitleAppearance, "");
    // A value encoded into a JSON string once more still reads.
    assert_eq!(
        read_appearance(&Value::from(wire).to_string()).0,
        appearance
    );
}

// siloRequestsFollowTheContract
#[test]
fn subtitle_requests_follow_the_contract() {
    let read = request(Op::SubtitleAppearance, &Query::default());
    assert_eq!(read.method, HttpMethod::Get);
    assert_eq!(
        read.relative_endpoint,
        "/api/v2/settings/subtitle-appearance/effective"
    );
    assert_eq!(read.retry_safety, RetrySafety::Idempotent);

    let large = SubtitleAppearance {
        size_percent: 150,
        ..SubtitleAppearance::default()
    };
    let document = written(large, r#"{"textOpacity":40}"#);
    assert_eq!(document["fontSize"], "xxlarge");
    assert_eq!(document["textOpacity"], 40);

    let remove = request(Op::SetSubtitleAppearance, &Query::default());
    assert_eq!(remove.method, HttpMethod::Delete);
    assert!(remove.body.is_empty());
    assert_eq!(remove.retry_safety, RetrySafety::Idempotent);
    assert!(SiloProviderAdapter::new().supports_capability(ProviderCapability::SubtitleAppearance));
}

// adapterExposesNativeAuthenticationBoundaries
#[test]
fn adapter_exposes_native_authentication_boundaries() {
    let adapter = SiloProviderAdapter::new();
    assert_eq!(adapter.provider_kind(), ProviderKind::Silo);
    assert_eq!(adapter.protocol_mode(), ProtocolMode::Native);
    for capability in [
        ProviderCapability::RefreshAuthentication,
        ProviderCapability::Profiles,
        ProviderCapability::ProfilePin,
        ProviderCapability::AuthSessions,
    ] {
        assert!(adapter.supports_capability(capability), "{capability:?}");
    }
}

// healthDetectionAcceptsOmittedIdentityWithoutFabricatingOne
#[test]
fn detection_accepts_an_omitted_identity() {
    let adapter = SiloProviderAdapter::new();
    let detected = adapter
        .map_detection_result(&json!({
            "api_major": 2, "links": {}, "server_version": "future-version",
            "contract_digest": "unknown-digest", "unknown_field": true,
        }))
        .unwrap();
    assert_eq!(detected.provider_kind, ProviderKind::Silo);
    assert_eq!(detected.protocol_mode, ProtocolMode::Native);
    assert_eq!(detected.server_id, "");
    assert_eq!(detected.server_name, "");
    for other in [
        json!({"status": "ok"}),
        json!({"api_major": 1, "links": {}}),
    ] {
        assert!(adapter.map_detection_result(&other).is_none());
    }
}

// adapterMapsProfilesAndRevokedAuthenticationSessions
#[test]
fn adapter_maps_profiles_and_revoked_sessions() {
    let adapter = SiloProviderAdapter::new();
    let profiles = adapter
        .map_profiles(&[
            json!({"id": "profile-1", "name": "Alice", "has_pin": true, "is_child": false,
                   "is_primary": true, "avatar_url": "https://images.example.test/alice"}),
            json!({"id": "profile-2", "name": "Child", "has_pin": false, "is_child": true,
                   "is_primary": false}),
        ])
        .unwrap();
    let [alice, child] = &profiles[..] else {
        panic!("two profiles")
    };
    assert_eq!(alice.id, "profile-1");
    assert_eq!(alice.avatar_url, "https://images.example.test/alice");
    assert!(alice.has_pin && alice.is_primary);
    assert!(child.is_child);

    let sessions = adapter
        .map_auth_sessions(&[
            json!({"id": "session-current", "device_name": "Living Room", "ip_address": "192.0.2.1",
                   "created_at": "2026-08-01T10:00:00Z", "expires_at": "2026-08-08T10:00:00Z"}),
            json!({"id": "session-revoked", "device_name": "Bedroom", "ip_address": "192.0.2.2",
                   "created_at": "2026-07-01T10:00:00Z", "expires_at": "2026-07-08T10:00:00Z",
                   "revoked_at": "2026-07-02T10:00:00Z"}),
        ])
        .unwrap();
    let [current, revoked] = &sessions[..] else {
        panic!("two sessions")
    };
    assert_eq!(current.id, "session-current");
    assert_eq!(current.device_name, "Living Room");
    assert!(current.created_at.is_some());
    assert_eq!(current.revoked_at, None);
    assert_eq!(revoked.id, "session-revoked");
    assert!(revoked.revoked_at > revoked.created_at);
}

// adapterExposesProfileAndSessionRoutes, and the Silo half of providersMapTheirIdentityReads
#[test]
fn adapter_exposes_its_routes() {
    let adapter = SiloProviderAdapter::new();
    let context = ProviderRouteContext {
        profile_id: "profile/with space",
        session_id: "session/with space",
        item_id: "content/with space",
        ..ProviderRouteContext::default()
    };
    let of_file = ProviderRouteContext {
        file_id: "file/with space",
        ..context
    };
    for (route, context, expected) in [
        (ProviderRoute::Profiles, context, "/api/v2/profiles"),
        (
            ProviderRoute::VerifyProfilePin,
            context,
            "/api/v2/profiles/profile%2Fwith%20space/verify-pin",
        ),
        (
            ProviderRoute::AuthSessions,
            context,
            "/api/v2/auth/sessions",
        ),
        (
            ProviderRoute::RevokeAuthSession,
            context,
            "/api/v2/auth/sessions/session%2Fwith%20space",
        ),
        (
            ProviderRoute::MediaSegments,
            context,
            "/api/v2/markers/items/content%2Fwith%20space",
        ),
        (
            ProviderRoute::MediaSegments,
            of_file,
            "/api/v2/markers/files/file%2Fwith%20space",
        ),
        (ProviderRoute::Health, context, "/health"),
        (ProviderRoute::CallerLogout, context, "/api/v2/auth/logout"),
        (
            ProviderRoute::ServerIdentity,
            context,
            "/api/v2/system/identity",
        ),
        (
            ProviderRoute::ServerBranding,
            context,
            "/api/v2/theme/branding",
        ),
    ] {
        assert_eq!(
            adapter.endpoint_for(route, context).as_deref(),
            Some(expected)
        );
    }

    let identity = |id: &str| adapter.map_server_identity(&json!({"server_id": id}));
    let id = "0b4f7a52-6a3c-4a57-9b8e-0d2f4c5e6a71";
    assert_eq!(identity(id).unwrap().server_id, id);
    assert!(identity("").is_none());
    assert_eq!(
        adapter
            .map_server_branding_name(&json!({"server_name": " Den "}))
            .as_deref(),
        Some("Den")
    );
}
