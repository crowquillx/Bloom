use bloom_models::dates::parse_instant;
use bloom_models::provider::ProviderServerIdentity;
use bloom_models::sessions::RemoteSession;
use serde_json::Value;

use crate::wire::Wire;

pub(crate) fn remote_sessions(wire: &[Value], connection_id: &str) -> Vec<RemoteSession> {
    let session = |wire: &Value| RemoteSession {
        connection_id: connection_id.to_owned(),
        id: wire.text("Id"),
        device_id: wire.text("DeviceId"),
        device_name: wire.text("DeviceName"),
        client: wire.text("Client"),
        client_version: wire.text("ApplicationVersion"),
        user_id: wire.text("UserId"),
        user_name: wire.text("UserName"),
        last_activity_date: parse_instant(wire.str("LastActivityDate")),
        last_playback_check_in: parse_instant(wire.str("LastPlaybackCheckIn")),
        is_remote_session: wire.flag("IsRemoteSession"),
        supports_remote_control: wire.flag("SupportsRemoteControl"),
        play_state: wire
            .get("PlayState")
            .map(|state| state.text("PlayMethod"))
            .unwrap_or_default(),
        has_custom_device_name: wire.flag("HasCustomDeviceName"),
    };
    wire.iter()
        .filter(|session| session.is_object())
        .map(session)
        .collect()
}

/// The library among an item's ancestors, or the outermost ancestor when none says it is one.
pub(crate) fn library_id_from_ancestors(wire: &[Value]) -> Option<String> {
    let library = wire.iter().find(|ancestor| {
        ancestor.str("Type") == "CollectionFolder" || !ancestor.str("CollectionType").is_empty()
    });
    Some(library.or(wire.last())?.text("Id")).filter(|id| !id.is_empty())
}

pub(crate) fn server_identity(wire: &Value) -> Option<ProviderServerIdentity> {
    let text = |key: &str| wire.str(key).trim().to_owned();
    let identity = ProviderServerIdentity {
        server_id: text("Id"),
        server_name: text("ServerName"),
    };
    (!identity.server_id.is_empty()).then_some(identity)
}
