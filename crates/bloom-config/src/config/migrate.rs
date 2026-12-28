//! Brings a settings document up to date, one version at a time, so a file from any release
//! loads.

use super::connections::{PENDING, SCOPED_KEYS};
use super::mpv::{ART_PROFILES, default_profiles, legacy_profiles, v22_profiles};
use super::schema::{VERSION, no_bloom_profiles, no_input_bindings};
use super::settings::{PlayerBackend, ScreensaverMode, StartupBufferingMode};
use bloom_models::provider::{ProviderKind, ServerConnection};
use crate::json::{at, empty, int, map, object_mut, put, text};
use serde_json::{Value, json};
use uuid::Uuid;

/// `None` for a version this Bloom does not know.
pub(super) fn migrate(doc: Value) -> Option<Value> {
    let version = int(at(&doc, &["version"])).unwrap_or(0);
    if !(0..=VERSION).contains(&version) { return None; }
    if version == VERSION { return Some(doc); }
    let mut doc = if version == 0 { from_unversioned(doc) } else { doc };
    object_mut(&mut doc, &["settings"]);
    for from in version..VERSION { step(from, &mut doc["settings"]); }
    doc["version"] = VERSION.into();
    Some(doc)
}

/// The first files had no version, and settings next to or instead of a `settings` object.
fn from_unversioned(doc: Value) -> Value {
    let mut settings = map(at(&doc, &["settings"]));
    for (key, value) in map(&doc) {
        if key != "version" && !(key == "settings" && value.is_object()) { settings.insert(key, value); }
    }
    json!({ "settings": settings })
}

fn step(from: i32, settings: &mut Value) {
    let mut default = |path: &[&str], value: Value| if at_opt(settings, path).is_none() { put(settings, path, value) };
    match from {
        0 => {
            let had_playback = at(settings, &["playback"]).is_object();
            let mut default = |key: &str, value: Value| { object_mut(settings, &["playback"]).entry(key).or_insert(value); };
            default("completion_threshold", 90.into());
            default("autoplay_next_episode", true.into());
            if had_playback { default("audio_delay", 0.into()); }
        }
        1 => {
            default(&["mpv_profiles"], default_profiles());
            default(&["default_profile"], "Default".into());
            default(&["library_profiles"], empty());
            default(&["series_profiles"], empty());
        }
        2 => {
            default(&["playback", "theme_song_volume"], 0.into());
            default(&["playback", "theme_song_loop"], false.into());
            default(&["playback", "audio_delay"], 0.into());
        }
        3 => default(&["cache", "image_cache_size_mb"], 500.into()),
        4 => {
            default(&["cache", "rounded_image_mode"], "auto".into());
            default(&["cache", "rounded_preprocess_enabled"], true.into());
        }
        5 => {
            default(&["playback", "ui_sounds_enabled"], true.into());
            default(&["playback", "ui_sounds_volume"], 3.into());
        }
        6 => default(&["playback", "performance_mode_enabled"], false.into()),
        7 => default(&["ui", "launch_in_fullscreen"], true.into()),
        8 => default(&["manualDpiScaleOverride"], 1.0.into()),
        9 => default(&["ui", "ui_animations_enabled"], true.into()),
        10 => {
            let playback = object_mut(settings, &["playback"]);
            if let Some(saved) = playback.remove("player_backend") && let Some(backend) = PlayerBackend::from_name(text(&saved)) {
                playback.insert("player_backend".into(), backend.as_str().into());
            }
        }
        11 => default(&["playback", "skip_button_auto_hide_seconds"], 6.into()),
        12 => {
            default(&["playback", "auto_skip_intro"], false.into());
            default(&["playback", "auto_skip_outro"], false.into());
        }
        13 => default(&["playback", "autoplay_countdown_seconds"], 10.into()),
        14 => {
            default(&["updates", "channel"], "stable".into());
            default(&["updates", "auto_check_enabled"], false.into());
            default(&["updates", "last_check_at"], "".into());
            default(&["updates", "skipped_update_version"], "".into());
        }
        15 => default(&["video", "skip_refresh_rate_on_compatible_multiple"], true.into()),
        16 => {
            default(&["playback", "playback_cache_size_mb"], 500.into());
            default(&["playback", "auto_recover_playback"], true.into());
        }
        17 => {
            default(&["playback", "default_audio_track_selection"], "jellyfin-default".into());
            default(&["playback", "default_subtitle_track_selection"], "jellyfin-default".into());
        }
        18 => {
            default(&["media_segments", "external_providers_enabled"], true.into());
            default(&["media_segments", "provider_order"], json!(["theintrodb", "introdb"]));
        }
        19 => {
            default(&["ui", "theme_flavor"], "".into());
            default(&["ui", "theme_color_scheme"], "blue".into());
        }
        20 => replace_builtin_profiles(settings),
        21 => for name in ART_PROFILES { put(settings, &["mpv_profiles", name], default_profiles()[name].take()); },
        22 => add_hdr_metadata(settings),
        23 => normalize_buffering(settings),
        24 => {
            default(&["ui", "screensaver", "enabled"], false.into());
            let screensaver = object_mut(settings, &["ui", "screensaver"]);
            let mode = ScreensaverMode::or_default(screensaver.get("mode").map_or("", text));
            let timeout = screensaver.get("timeout_seconds").and_then(int).unwrap_or(300).clamp(15, 86400);
            screensaver.insert("mode".into(), mode.as_str().into());
            screensaver.insert("timeout_seconds".into(), timeout.into());
        }
        25 => default(&["ui", "hero_banner", "episode_synopsis_enabled"], false.into()),
        26 => if !at(settings, &["input_bindings"]).is_object() { put(settings, &["input_bindings"], no_input_bindings()); },
        27 => put(settings, &["connections"], connections_from_session(at(settings, &["jellyfin"]))),
        28 => scope_assignments(settings),
        _ => put(settings, &["bloom_profiles"], first_bloom_profile(at(settings, &["connections"]))),
    }
}

fn at_opt<'a>(settings: &'a Value, path: &[&str]) -> Option<&'a Value> { path.iter().try_fold(settings, |value, key| value.get(key)) }

/// "Default" became "Medium Quality" and "High Quality" got new shaders. A profile the user had
/// changed stays as a copy.
fn replace_builtin_profiles(settings: &mut Value) {
    let (legacy, current) = (legacy_profiles(), default_profiles());
    let profiles = object_mut(settings, &["mpv_profiles"]);
    for name in ["Default", "High Quality"] {
        let Some(saved) = profiles.get(name).cloned() else { continue };
        if saved == legacy[name] || saved == *at(&current, &[name]) { continue; }
        let copy = format!("{name} (custom backup)");
        let copy = (1..).map(|n| if n == 1 { copy.clone() } else { format!("{copy} {n}") }).find(|copy| !profiles.contains_key(copy));
        profiles.extend(copy.map(|copy| (copy, saved)));
    }
    profiles.remove("Default");
    profiles.extend(map(&current));

    let renamed = |value: &mut Value| if value == "Default" { *value = "Medium Quality".into(); };
    for key in ["library_profiles", "series_profiles"] { object_mut(settings, &[key]).values_mut().for_each(renamed); }
    let default = text(at(settings, &["default_profile"])).trim();
    if default.is_empty() || default == "Default" { put(settings, &["default_profile"], "Medium Quality".into()); }
}

/// The art profiles moved to Vulkan, unless the user had changed them.
fn add_hdr_metadata(settings: &mut Value) {
    let (old, current) = (v22_profiles(), map(&default_profiles()));
    let profiles = object_mut(settings, &["mpv_profiles"]);
    for (name, profile) in current {
        let untouched = ART_PROFILES.contains(&name.as_str()) && profiles.get(&name).is_some_and(|saved| *saved == old[&name]);
        if untouched || !profiles.contains_key(&name) { profiles.insert(name, profile); }
    }
    for profile in profiles.values_mut() {
        let profile = object_mut(profile, &[]);
        profile.entry("hdr_metadata_mode").or_insert("target".into());
        profile.entry("windows_10bit_output").or_insert(false.into());
    }
}

fn normalize_buffering(settings: &mut Value) {
    let mode = StartupBufferingMode::or_default(text(at(settings, &["playback", "startup_buffering_mode"])));
    put(settings, &["playback", "startup_buffering_mode"], mode.as_str().into());
    let modes = object_mut(settings, &["library_startup_buffering_modes"]);
    modes.retain(|_, mode| super::connections::library_buffering(text(mode)).is_some());
    for mode in modes.values_mut() { *mode = StartupBufferingMode::or_default(text(mode)).as_str().into(); }
}

/// The one Jellyfin session became a connection. The old block stays until its token has moved
/// to the credential store.
fn connections_from_session(session: &Value) -> Value {
    let field = |key| text(at(session, &[key])).trim().to_owned();
    let (base_url, account_id, username) = (ServerConnection::normalize_base_url(&field("server_url")), field("user_id"), field("username"));
    if base_url.is_empty() || account_id.is_empty() || username.is_empty() { return json!({ "version": 1, "active": "", "items": [] }); }
    let id = ServerConnection::create_deterministic_connection_id(ProviderKind::Jellyfin, &base_url, &account_id);
    let connection = ServerConnection {
        credential_reference: ServerConnection::create_credential_reference(&id),
        base_url,
        profile_id: account_id.clone(),
        account_id,
        display_name: username.clone(),
        username,
        connection_id: id,
        ..ServerConnection::default()
    };
    json!({ "version": 1, "active": connection.connection_id, "items": [connection.to_json()] })
}

/// Assignments by library and series became per connection, since ids only mean something there.
fn scope_assignments(settings: &mut Value) {
    let root = object_mut(settings, &[]);
    let scope: serde_json::Map<_, _> = SCOPED_KEYS[..3].iter()
        .map(|key| ((*key).to_owned(), Value::Object(root.remove(*key).as_ref().map(map).unwrap_or_default()))).collect();
    let connections = at(settings, &["connections"]);
    let sole = at(connections, &["items"]).as_array().filter(|items| items.len() == 1).map(|items| text(at(&items[0], &["id"])));
    let owner = [text(at(connections, &["active"])), sole.unwrap_or_default(), PENDING].map(str::trim).into_iter().find(|id| !id.is_empty());
    let state = json!({ "version": 1, "scopes": { owner.unwrap_or(PENDING): scope } });
    put(settings, &["connection_state"], state);
}

/// The first space holds the connection in use, or the only one.
fn first_bloom_profile(connections: &Value) -> Value {
    const NAMESPACE: Uuid = Uuid::from_u128(0xa3f7c2e1_9b4d_5e8a_b1c6_2d4f8a0e7b93);
    let mut ids: Vec<&str> = at(connections, &["items"]).as_array().into_iter().flatten().map(|item| text(at(item, &["id"])).trim()).collect();
    ids.retain(|id| !id.is_empty());
    ids.sort_unstable();
    ids.dedup();
    let active = text(at(connections, &["active"])).trim();
    let Some(connection) = ids.iter().copied().find(|id| *id == active).or(if ids.len() == 1 { Some(ids[0]) } else { None }) else { return no_bloom_profiles() };
    let id = Uuid::new_v5(&NAMESPACE, format!("bloom-profile\n{connection}").as_bytes()).to_string();
    let member = Uuid::new_v5(&NAMESPACE, format!("bloom-member\n{id}\n{connection}").as_bytes()).to_string();
    let now = bloom_models::jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
    json!({
        "version": 1,
        "active_profile_id": id,
        "items": [{
            "id": id,
            "name": "Default",
            "mode": "single",
            "members": [{ "member_id": member, "connection_id": connection, "enabled": true, "priority": 0 }],
            "default_member_id": member,
            "created_at": now,
            "updated_at": now,
        }],
    })
}
