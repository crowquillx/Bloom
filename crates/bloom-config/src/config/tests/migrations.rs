use super::super::mpv::{ART_PROFILES, default_profiles, v22_profiles};
use super::*;

fn doc(version: i32, settings: Value) -> Value {
    let mut settings = settings;
    if settings.get("playback").is_none() { settings["playback"] = json!({ "completion_threshold": 90 }); }
    json!({ "version": version, "settings": settings })
}

fn v20() -> Value {
    let profile = |extra: &str| json!({
        "hwdec_enabled": true, "hwdec_method": "auto", "deinterlace": false, "deinterlace_method": "", "video_output": "gpu-next",
        "interpolation": false, "windows_render_api": "auto", "extra_args": ["--fullscreen", extra],
    });
    doc(20, json!({
        "mpv_profiles": { "Default": profile("--sub-auto=fuzzy"), "High Quality": profile("--profile=high-quality") },
        "default_profile": "Default", "library_profiles": { "library-1": "Default" }, "series_profiles": { "series-1": "Default" },
    }))
}

/// Version 22 with one changed built-in profile.
fn v22() -> Value {
    let mut profiles = Value::Object(v22_profiles());
    profiles["ArtCNN"]["extra_args"].as_array_mut().unwrap().push("--sub-auto=fuzzy".into());
    doc(22, json!({ "mpv_profiles": profiles, "default_profile": "Medium Quality", "library_profiles": {}, "series_profiles": {} }))
}

#[test]
fn v19_gets_theme_variants() {
    let home = Home::with(&doc(19, json!({ "ui": { "theme": "Jellyfin" } })));
    let config = home.open();
    assert_eq!((config.theme().as_str(), config.theme_flavor().as_str(), config.theme_color_scheme().as_str()), ("Jellyfin", "", "blue"));
    let saved = home.saved();
    assert_eq!(saved["version"], 30);
    assert!(saved["settings"]["ui"].get("theme_flavor").is_some());
    assert_eq!(saved["settings"]["ui"]["theme_color_scheme"], "blue");
}

#[test]
fn v20_renames_the_default_profile() {
    let home = Home::with(&v20());
    let config = home.open();
    assert_eq!(config.default_mpv_profile(), "Medium Quality");
    config.upsert_connection(connections::jellyfin(), true).unwrap();
    assert_eq!(config.library_mpv_profile("library-1").as_deref(), Some("Medium Quality"));
    assert_eq!(config.series_mpv_profile("series-1").as_deref(), Some("Medium Quality"));
    let names = config.mpv_profile_names();
    assert!(!names.contains(&"Default".to_owned()));
    assert!(names.contains(&"Default (custom backup)".to_owned()));
}

#[test]
fn v21_adds_art_profiles_and_keeps_assignments() {
    let mut old = v20();
    let mut profiles = default_profiles();
    for name in ART_PROFILES { profiles.as_object_mut().unwrap().remove(name); }
    old["version"] = 21.into();
    old["settings"]["mpv_profiles"] = profiles;
    old["settings"]["default_profile"] = "High Quality".into();
    old["settings"]["library_profiles"] = json!({ "library-1": "Low Quality" });
    old["settings"]["series_profiles"] = json!({ "series-1": "High Quality" });
    let home = Home::with(&old);
    let config = home.open();
    assert_eq!(config.default_mpv_profile(), "High Quality");
    // Assigned before there were connections, and read back without one.
    assert_eq!(config.library_mpv_profile("library-1").as_deref(), Some("Low Quality"));
    assert_eq!(config.series_mpv_profile("series-1").as_deref(), Some("High Quality"));
    let saved = home.saved();
    for name in ART_PROFILES { assert!(saved["settings"]["mpv_profiles"].get(name).is_some(), "{name}"); }
}

#[test]
fn v22_updates_built_in_profiles_the_user_left_alone() {
    let home = Home::with(&v22());
    let config = home.open();
    let art = config.mpv_profile("ArtCNN");
    assert_eq!((art.windows_render_api, art.hdr_metadata, art.windows_10bit_output), (RenderApi::Auto, HdrMetadata::Target, false));
    assert!(art.extra_args.contains(&"--sub-auto=fuzzy".to_owned()));
    for name in ["ArtCNN-Deband", "nnedi3", "nnedi3-deband"] { assert_eq!(config.mpv_profile(name).windows_render_api, RenderApi::Vulkan, "{name}"); }
}

#[test]
fn v24_gets_a_screensaver() {
    let mut old = v22();
    old["version"] = 24.into();
    old["settings"]["ui"] = json!({ "theme": "Jellyfin" });
    let home = Home::with(&old);
    let config = home.open();
    assert_eq!((config.screensaver_enabled(), config.screensaver_mode(), config.screensaver_timeout_seconds()), (false, ScreensaverMode::LibraryBackdrops, 300));
    let saved = home.saved();
    assert_eq!(saved["version"], 30);
    assert_eq!(saved["settings"]["ui"]["screensaver"], json!({ "enabled": false, "mode": "libraryBackdrops", "timeout_seconds": 300 }));
}

#[test]
fn v25_gets_the_hero_synopsis_setting() {
    let mut old = v22();
    old["version"] = 25.into();
    old["settings"]["ui"] = json!({ "hero_banner": { "enabled": true, "source": "recentlyAdded" } });
    let home = Home::with(&old);
    assert!(!home.open().hero_episode_synopsis_enabled());
    assert_eq!(home.saved()["version"], 30);
    assert_eq!(home.saved()["settings"]["ui"]["hero_banner"]["episode_synopsis_enabled"], false);
}

#[test]
fn v26_gets_input_bindings() {
    let home = Home::with(&doc(26, json!({
        "playback": { "completion_threshold": 90, "startup_buffering_mode": "normal" },
        "ui": {
            "theme": "Jellyfin", "theme_flavor": "", "theme_color_scheme": "blue",
            "screensaver": { "enabled": false, "mode": "libraryBackdrops", "timeout_seconds": 300 }, "hero_banner": { "episode_synopsis_enabled": false },
        },
        "mpv_profiles": default_profiles(), "default_profile": "Medium Quality", "library_profiles": {}, "library_startup_buffering_modes": {},
    })));
    let none = json!({ "schema": 1, "keyboard": {}, "gamepad": {} });
    assert_eq!(home.open().input_bindings(), none);
    assert_eq!(home.saved()["version"], 30);
    assert_eq!(home.saved()["settings"]["input_bindings"], none);
}

#[test]
fn every_old_version_loads() {
    for version in 1..=30 {
        let mut old = doc(version, json!({}));
        if version >= 28 { old["settings"]["connections"] = json!({ "version": 1, "active": "", "items": [] }); }
        if version >= 29 { old["settings"]["connection_state"] = json!({ "version": 1, "scopes": {} }); }
        if version >= 30 { old["settings"]["bloom_profiles"] = json!({ "version": 1, "active_profile_id": "", "items": [] }); }
        let home = Home::with(&old);
        let config = home.open();
        assert_eq!(config.last_persistence_error(), None);
        assert_eq!(home.saved()["version"], 30, "{version}");
        assert_eq!(config.completion_threshold(), 90, "{version}");
        let files = std::fs::read_dir(home.paths().config_dir()).unwrap().map(|entry| entry.unwrap().file_name());
        assert_eq!(files.filter(|name| name.to_string_lossy().starts_with("app.json.")).count(), 0, "{version}");
        // Loading its own file again changes nothing.
        let text = home.text();
        drop(config);
        drop(home.open());
        assert_eq!(home.text(), text, "{version}");
    }
}

#[test]
fn a_connection_that_was_alone_but_inactive_gets_the_old_assignments() {
    let connection = connections::jellyfin();
    let home = Home::with(&doc(28, json!({
        "connections": { "version": 1, "active": "", "items": [connection.to_json()] },
        "library_profiles": { "library-1": "High Quality" }, "series_profiles": {}, "library_startup_buffering_modes": {},
    })));
    let config = home.open();
    assert_eq!(config.active_connection(), None);
    assert!(config.set_active_connection(&connection.connection_id));
    assert_eq!(config.library_mpv_profile("library-1").as_deref(), Some("High Quality"));
}
