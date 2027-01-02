use std::net::IpAddr;
use std::sync::Arc;

use bloom_models::provider::*;
use bloom_models::{ArtworkKind, ArtworkRef, Headers, ProviderHttpRequest, Secret};
use serde_json::json;
use url::Url;

/// IDs printed by the C++ code. A config that was never saved after migration gets them again.
#[test]
fn migrated_connection_ids_are_stable() {
    let id = ServerConnection::create_deterministic_connection_id;
    assert_eq!(
        id(
            ProviderKind::Jellyfin,
            "https://media.example.test/",
            " user-1 "
        ),
        "184a792b-1c1c-58fe-9115-83b7662b241c"
    );
    assert_eq!(
        id(ProviderKind::Silo, "http://silo.local:8080", "ü"),
        "d14df668-2bc2-5290-a4b7-3ac36cdd5088"
    );
}

#[test]
fn connection_json_round_trips() {
    let connection = ServerConnection {
        connection_id: "connection-1".into(),
        base_url: "https://media.example.test".into(),
        account_id: "user-1".into(),
        profile_id: "user-1".into(),
        username: "Alice".into(),
        display_name: "Alice".into(),
        capabilities: json!({ "taste": true }).as_object().cloned().unwrap(),
        credential_reference: ServerConnection::create_credential_reference(" connection-1 "),
        ..ServerConnection::default()
    };
    let saved = json!({
        "id": "connection-1", "provider": "jellyfin", "protocol_mode": "native",
        "base_url": "https://media.example.test", "server_id": "", "server_name": "",
        "account_id": "user-1", "profile_id": "user-1", "username": "Alice", "display_name": "Alice",
        "capabilities": { "taste": true }, "credential_reference": "connection:connection-1",
    });
    assert_eq!(connection.to_json(), saved);
    assert_eq!(
        serde_json::from_value::<ServerConnection>(saved).unwrap(),
        connection
    );
    assert!(connection.is_valid());

    let odd = ServerConnection::from_json(&json!({
        "id": " x ", "provider": " SILO ", "protocol_mode": "compatibility", "base_url": " http://a/b// ", "username": 5,
    }));
    assert_eq!(
        (
            odd.connection_id.as_str(),
            odd.base_url.as_str(),
            odd.username.as_str()
        ),
        ("x", "http://a/b", "")
    );
    assert_eq!(
        (odd.provider_kind, odd.protocol_mode),
        (ProviderKind::Silo, ProtocolMode::Compatibility)
    );
    assert!(!odd.is_valid());
    assert_ne!(
        ServerConnection::create_connection_id(),
        ServerConnection::create_connection_id()
    );
}

#[test]
fn advertised_addresses_must_be_reachable_from_here() {
    for host in [
        "localhost",
        "LocalHost",
        "localhost.",
        "media.localhost",
        "A.B.LOCALHOST",
        "127.0.0.1",
        "127.1.2.3",
        "::1",
        "[::1]",
        "::ffff:127.0.0.1",
        "0.0.0.0",
        "::",
        "[::]",
        "fe80::1",
        "",
        "fe80::1%eth0",
        "127.1",
        "0x7f000001",
    ] {
        assert!(!is_usable_lan_host(host), "{host}");
    }
    for host in [
        "192.168.1.5",
        "10.0.0.2",
        "169.254.3.4",
        "2001:db8::20",
        "[2001:db8::20]",
        "media.example.com",
        "silo.local",
        "localhost-nas",
        "mylocalhost.lan",
    ] {
        assert!(is_usable_lan_host(host), "{host}");
    }
    let usable = |address: &str| is_usable_lan_address(address.parse::<IpAddr>().unwrap());
    assert!(!usable("0.0.0.0") && !usable("::") && !usable("::ffff:0.0.0.0"));
    assert!(usable("::ffff:192.168.1.5"));
}

struct FixedHost(&'static str);

impl ArtworkProvider for FixedHost {
    fn resolve_artwork(&self, _: &ArtworkRef) -> Option<ProviderHttpRequest> {
        Some(ProviderHttpRequest::new(Url::parse(self.0).unwrap()))
    }
}

#[test]
fn artwork_uses_the_provider_of_its_own_connection() {
    let provider = ActiveArtworkProvider::new(
        Arc::new(FixedHost("https://jellyfin.test")),
        Arc::new(FixedHost("https://silo.test")),
        Box::new(|connection| match connection {
            "carol" => Some(ProviderKind::Jellyfin),
            "bob" => Some(ProviderKind::Silo),
            _ => None,
        }),
    );
    let host = |connection: &str| {
        let artwork = ArtworkRef::new(connection, "item-1", ArtworkKind::Primary, "");
        let resolved = provider.resolve_artwork(&artwork);
        assert_eq!(resolved, provider.refresh_artwork(&artwork));
        resolved.map(|request| request.url.host_str().unwrap().to_owned())
    };
    assert_eq!(host("carol").as_deref(), Some("jellyfin.test"));
    assert_eq!(host("bob").as_deref(), Some("silo.test"));
    assert_eq!(host("dave"), None);
}

#[test]
fn capabilities_are_a_set() {
    let set: ProviderCapabilities = [
        ProviderCapability::LocalShuffle,
        ProviderCapability::Catalog,
    ]
    .into_iter()
    .collect();
    assert!(
        set.contains(ProviderCapability::Catalog) && !set.contains(ProviderCapability::Profiles)
    );
    assert_eq!(
        set.iter().collect::<Vec<_>>(),
        [
            ProviderCapability::Catalog,
            ProviderCapability::LocalShuffle
        ]
    );
    assert_eq!(ProviderCapability::ALL.len(), 30);
}

#[test]
fn debug_output_never_shows_credentials() {
    let token = || Secret::from("secret-token");
    let mut request = ProviderHttpRequest::new(
        Url::parse("https://u:secret-token@a.test/x?api_key=secret-token").unwrap(),
    );
    request
        .headers
        .insert("Authorization", "Bearer secret-token");
    let context = ProviderRequestContext {
        access_token: token(),
        profile_token: token(),
        ..Default::default()
    };
    let login = ProviderAuthenticationRequest {
        refresh_token: token(),
        profile_token: token(),
        ..ProviderAuthenticationRequest::post(
            "/login?secret=secret-token",
            b"secret-token".to_vec(),
        )
    };
    let result = ProviderAuthenticationResult {
        access_token: token(),
        refresh_token: token(),
        ..Default::default()
    };
    let device = ProviderDeviceAuthorization {
        device_code: token(),
        ..Default::default()
    };
    let playback = PlaybackProviderContext {
        server_url: Url::parse("https://a.test").unwrap(),
        access_token: token(),
        account_id: String::new(),
        profile_id: String::new(),
        profile_token: token(),
        client_name: String::new(),
        client_version: String::new(),
        device_id: String::new(),
        device_name: String::new(),
        device_platform: String::new(),
        playback_attempt_id: String::new(),
    };
    let profile = ProviderProfileAuthenticationResult::Accepted {
        profile_token: token(),
    };
    let shown =
        format!("{request:?}{context:?}{login:?}{result:?}{device:?}{playback:?}{profile:?}");
    assert!(!shown.contains("secret-token"), "{shown}");
    assert!(shown.contains("https://a.test/x"));
}

#[test]
fn header_names_ignore_case() {
    let mut headers: Headers = [("ETag", "a"), ("etag", "b")].into_iter().collect();
    assert_eq!((headers.len(), headers.get("ETAG")), (1, Some("b")));
    headers.remove("eTag");
    assert!(headers.is_empty());
}

// Services hold these behind `dyn`, across threads.
#[test]
fn provider_traits_are_object_safe_and_shareable() {
    fn shareable<T: Send + Sync + ?Sized>() {}
    shareable::<dyn ProviderAdapter>();
    shareable::<dyn CatalogProvider>();
    shareable::<dyn PlaybackProvider>();
    shareable::<dyn ProviderAuthenticator>();
    shareable::<dyn ProviderRequestFactory>();
    shareable::<dyn ArtworkProvider>();
}

/// Logs name an operation and never what it carries.
#[test]
fn operation_names_hide_what_they_carry() {
    let search = ProviderCatalogOperation::Search {
        term: "a private wish".into(),
        library_id: "library-1".into(),
        limit: 10,
    };
    assert_eq!(search.name(), "Search");
    assert_eq!(ProviderCatalogOperation::Views.name(), "Views");
}
