//! What a settings document looks like: the defaults, and the check before one is used or saved.

use super::connections::is_reserved_scope;
use super::mpv::default_profiles;
use bloom_models::provider::ServerConnection;
use crate::json::{at, int};
use serde_json::{Value, json};
use std::collections::HashSet;

/// The version the Qt app wrote last. Keys added since read as their default when missing, so
/// both apps can use one file.
pub(super) const VERSION: i32 = 30;

pub(super) fn default_document() -> Value {
    json!({
        "version": VERSION,
        "settings": {
            "connections": { "version": 1, "active": "", "items": [] },
            "bloom_profiles": no_bloom_profiles(),
            "playback": {
                "completion_threshold": 90,
                "autoplay_next_episode": true,
                "autoplay_countdown_seconds": 10,
                "auto_skip_intro": false,
                "auto_skip_outro": false,
                "audio_delay": 0,
                "audio_exclusive_mode": true,
                "audio_passthrough_mode": "auto",
                "audio_passthrough_codecs": [],
                "playback_volume": 100,
                "playback_muted": false,
                "skip_button_auto_hide_seconds": 6,
                "theme_song_volume": 0,
                "theme_song_loop": false,
                "ui_sounds_enabled": true,
                "ui_sounds_volume": 3,
                "performance_mode_enabled": false,
                "playback_cache_size_mb": 500,
                "auto_recover_playback": true,
                "startup_buffering_mode": "normal",
                "version_preference": "highest-quality",
                "server_trickplay_enabled": true,
                "local_seek_previews_enabled": true,
                "default_audio_track_selection": "jellyfin-default",
                "default_subtitle_track_selection": "jellyfin-default",
            },
            "video": {
                "enable_framerate_matching": false,
                "skip_refresh_rate_on_compatible_multiple": false,
                "framerate_match_delay": 1,
                "enable_hdr": false,
                "hdr_output_mode": "match-content",
                "dolby_vision_fallback_mode": "prefer-compatible-hdr",
            },
            "cache": { "image_cache_size_mb": 500, "rounded_image_mode": "auto", "rounded_preprocess_enabled": true },
            "ui": {
                "layout_mode": "tenFoot",
                "backdrop_rotation_interval": 30000,
                "launch_in_fullscreen": true,
                "launch_in_fullscreen_user_set": false,
                "ui_animations_enabled": true,
                "server_poster_badges_enabled": true,
                "theme": "Bloom",
                "theme_flavor": "dusk",
                "theme_color_scheme": "lavender",
                "hero_banner": {
                    "enabled": true,
                    "source": "recentlyAdded",
                    "max_items": 10,
                    "auto_cycle_enabled": true,
                    "auto_cycle_interval": 10000,
                    "backdrop_sync_enabled": true,
                    "hidden_item_types": [],
                    "library_unwatched_only": false,
                    "library_ids": [],
                    "logo_placement": "bottomLeft",
                    "info_placement": "bottomLeft",
                    "episode_synopsis_enabled": false,
                },
                "screensaver": { "enabled": false, "mode": "libraryBackdrops", "timeout_seconds": 300 },
            },
            "manualDpiScaleOverride": 1.0,
            "mpv_profiles": default_profiles(),
            "default_profile": "Medium Quality",
            "connection_state": { "version": 1, "scopes": {} },
            "seerr": { "base_url": "", "api_key": "" },
            "media_segments": { "external_providers_enabled": true, "provider_order": ["theintrodb", "introdb"] },
            "updates": { "channel": "stable", "auto_check_enabled": false, "last_check_at": "", "skipped_update_version": "" },
            "input_bindings": no_input_bindings(),
        },
    })
}

pub(super) fn no_bloom_profiles() -> Value { json!({ "version": 1, "active_profile_id": "", "items": [] }) }
pub(super) fn no_input_bindings() -> Value { json!({ "schema": 1, "keyboard": {}, "gamepad": {} }) }

/// Checks what Bloom cannot do without, not every key.
pub(super) fn is_valid(doc: &Value) -> bool {
    let settings = at(doc, &["settings"]);
    let playback = at(settings, &["playback"]);
    let Some(version) = int(at(doc, &["version"])).filter(|version| (1..=VERSION).contains(version)) else { return false };
    if playback.get("completion_threshold").is_none() || playback.get("player_backend").is_some_and(|backend| !backend.is_string()) { return false; }
    let block = |name, version_1_since| version < version_1_since || int(at(settings, &[name, "version"])) == Some(1);
    (version < 28 || are_connections_valid(at(settings, &["connections"])))
        && block("connections", 28) && block("connection_state", 29) && block("bloom_profiles", 30)
        && (version < 29 || at(settings, &["connection_state", "scopes"]).is_object())
        && (version < 30 || at(settings, &["bloom_profiles", "items"]).is_array() && at(settings, &["bloom_profiles", "active_profile_id"]).is_string())
}

fn are_connections_valid(connections: &Value) -> bool {
    let (Some(items), Some(active)) = (at(connections, &["items"]).as_array(), at(connections, &["active"]).as_str()) else { return false };
    let mut ids = HashSet::new();
    let usable = items.iter().all(|item| {
        let connection = ServerConnection::from_json(item);
        connection.is_valid() && !is_reserved_scope(&connection.connection_id) && ids.insert(connection.connection_id)
    });
    usable && (active.is_empty() || ids.contains(active))
}
