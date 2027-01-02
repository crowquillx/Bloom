//! Household profiles and signed-in devices.

use bloom_models::dates::parse_instant;
use bloom_models::provider::{ProviderAuthSession, ProviderProfile};
use serde_json::Value;

use crate::json::Wire;

pub(crate) fn profiles(wire: &[Value]) -> Vec<ProviderProfile> {
    wire.iter()
        .map(|profile| ProviderProfile {
            id: profile.owned("id"),
            name: profile.owned("name"),
            avatar_url: profile.owned("avatar_url"),
            has_pin: profile.flag("has_pin"),
            is_child: profile.flag("is_child"),
            is_primary: profile.flag("is_primary"),
        })
        .filter(|profile| profile.is_valid() && !profile.name.is_empty())
        .collect()
}

pub(crate) fn auth_sessions(wire: &[Value]) -> Vec<ProviderAuthSession> {
    wire.iter()
        .map(|session| ProviderAuthSession {
            id: session.owned("id"),
            device_name: session.owned("device_name"),
            ip_address: session.owned("ip_address"),
            created_at: parse_instant(session.text("created_at")),
            expires_at: parse_instant(session.text("expires_at")),
            revoked_at: parse_instant(session.text("revoked_at")),
            is_current: session.flag("is_current"),
        })
        .filter(ProviderAuthSession::is_valid)
        .collect()
}
