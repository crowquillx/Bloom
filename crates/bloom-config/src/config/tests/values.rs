use super::*;
use bloom_models::{AudioPassthroughMode, SubtitleAppearance, SubtitleAppearancePatch, SubtitleColor, SubtitleFont};

#[test]
fn defaults_include_theme_variants() {
    let home = Home::new();
    let config = home.open();
    assert_eq!((config.theme().as_str(), config.theme_flavor().as_str(), config.theme_color_scheme().as_str()), ("Bloom", "dusk", "lavender"));
}

#[test]
fn every_getter_agrees_with_the_default_file() {
    // A missing key and the key the default file holds must mean the same, except for what the
    // default file sets for new installations on purpose.
    let home = Home::new();
    let fresh = home.open();
    let empty = Config::new(home.paths(), home.timers.clone());
    lock(&empty.0.state).doc = json!({ "version": schema::VERSION, "settings": { "playback": { "completion_threshold": 90 } } });
    macro_rules! same { ($($get:ident),+ $(,)?) => { $(assert_eq!(fresh.$get(), empty.$get(), stringify!($get));)+ } }
    same!(completion_threshold, skip_button_auto_hide_seconds, audio_delay, audio_output, audio_exclusive_mode, audio_passthrough_mode, audio_passthrough_codecs,
        playback_volume, playback_muted, autoplay_next_episode, merge_continue_watching_with_next_up, autoplay_countdown_seconds, auto_skip_intro, auto_skip_outro,
        default_audio_track, default_subtitle_track, use_server_track_preferences, player_backend, playback_cache_size_mb, auto_recover_playback,
        startup_buffering_mode, version_preference, still_watching_episodes, sleep_timer_default, subtitle_appearance, server_trickplay_enabled,
        local_seek_previews_enabled, theme_song_volume, theme_song_loop, ui_sounds_enabled, ui_sounds_volume, performance_mode_enabled, framerate_matching_enabled,
        skip_refresh_rate_on_compatible_multiple, framerate_match_delay, hdr_enabled, hdr_output_mode, dolby_vision_fallback, linux_refresh_rate_command,
        linux_hdr_command, windows_custom_hdr_command, layout_mode, onboarding_completed, backdrop_rotation_interval, launch_in_fullscreen, ui_animations_enabled,
        server_poster_badges_enabled, manual_dpi_scale, next_up_rewatching, next_up_cutoff_days, home_favorites_row_enabled, home_recommendations_enabled,
        home_watch_tonight_enabled, hero_enabled, hero_source, hero_max_items, hero_auto_cycle_enabled, hero_auto_cycle_interval, hero_backdrop_sync_enabled,
        hero_library_unwatched_only, hero_library_ids, hero_logo_placement, hero_info_placement, hero_episode_synopsis_enabled, screensaver_enabled,
        screensaver_mode, screensaver_timeout_seconds, image_cache_size_mb, rounded_image_mode, rounded_image_preprocess_enabled, mdblist_api_key,
        seerr_base_url, seerr_api_key, external_segment_providers_enabled, segment_provider_order, update_channel, auto_update_check_enabled,
        last_update_check_at, skipped_update_version, log_level, log_rules, default_mpv_profile);
}

#[test]
fn screensaver_settings_persist() {
    let home = Home::new();
    let config = home.open();
    assert_eq!((config.screensaver_enabled(), config.screensaver_mode(), config.screensaver_timeout_seconds()), (false, ScreensaverMode::LibraryBackdrops, 300));

    let seen = Seen::on(config.changes());
    config.set_screensaver_enabled(true);
    config.set_screensaver_mode(ScreensaverMode::BouncingLogo);
    config.set_screensaver_timeout_seconds(120);
    assert_eq!(seen.take(), [Setting::ScreensaverEnabled, Setting::ScreensaverMode, Setting::ScreensaverTimeout]);

    config.set_screensaver_timeout_seconds(1);
    assert_eq!(config.screensaver_timeout_seconds(), 15);

    let reloaded = home.open();
    assert_eq!((reloaded.screensaver_enabled(), reloaded.screensaver_mode(), reloaded.screensaver_timeout_seconds()), (true, ScreensaverMode::BouncingLogo, 15));
    drop(reloaded);
    home.edit(|settings| settings["ui"]["screensaver"]["mode"] = "invalid".into());
    assert_eq!(home.open().screensaver_mode(), ScreensaverMode::LibraryBackdrops);
}

#[test]
fn hero_episode_synopsis_persists() {
    let home = Home::new();
    let config = home.open();
    assert!(!config.hero_episode_synopsis_enabled());
    let seen = Seen::on(config.changes());
    config.set_hero_episode_synopsis_enabled(true);
    config.set_hero_episode_synopsis_enabled(true);
    assert_eq!(seen.take(), [Setting::HeroEpisodeSynopsis]);
    assert!(home.open().hero_episode_synopsis_enabled());
}

#[test]
fn home_rows_normalize_and_persist() {
    let home = Home::new();
    let config = home.open();
    // The defaults keep plain Next Up and show the Favorites and recommendation rows.
    assert!(!config.next_up_rewatching());
    assert_eq!(config.next_up_cutoff_days(), 0);
    assert!(config.home_favorites_row_enabled() && config.home_recommendations_enabled() && config.home_watch_tonight_enabled());

    let seen = Seen::on(config.changes());
    for _ in 0..2 { config.set_next_up_rewatching(true); }
    assert_eq!(seen.count(&Setting::NextUpRewatching), 1);

    // Only the offered choices are stored. Off is one too: a day or two is nearer to it than 30.
    for (days, stored, changes) in [(90, 90, 1), (100, 90, 1), (1000, 365, 2), (-5, 0, 3), (30, 30, 4), (1, 0, 5), (16, 30, 6), (180, 180, 7)] {
        config.set_next_up_cutoff_days(days);
        assert_eq!((config.next_up_cutoff_days(), seen.count(&Setting::NextUpCutoffDays)), (stored, changes), "{days}");
    }
    for _ in 0..2 {
        config.set_home_favorites_row_enabled(false);
        config.set_home_recommendations_enabled(false);
        config.set_home_watch_tonight_enabled(false);
    }
    for setting in [Setting::HomeFavoritesRow, Setting::HomeRecommendations, Setting::HomeWatchTonight] { assert_eq!(seen.count(&setting), 1); }

    let reloaded = home.open();
    assert!(reloaded.next_up_rewatching());
    assert_eq!(reloaded.next_up_cutoff_days(), 180);
    assert!(!reloaded.home_favorites_row_enabled() && !reloaded.home_recommendations_enabled() && !reloaded.home_watch_tonight_enabled());
}

#[test]
fn theme_variants_persist() {
    let home = Home::new();
    let config = home.open();
    let seen = Seen::on(config.changes());
    config.set_theme_color_scheme("   ");
    assert_eq!(config.theme_color_scheme(), "lavender");
    assert_eq!(seen.take(), []);

    config.set_theme_flavor(" Mocha ");
    config.set_theme_color_scheme(" Mauve ");
    config.set_theme_flavor("   ");
    assert_eq!((config.theme_flavor(), config.theme_color_scheme()), ("mocha".into(), "mauve".into()));
    assert_eq!(seen.take(), [Setting::ThemeFlavor, Setting::ThemeColorScheme]);

    let reloaded = home.open();
    assert_eq!((reloaded.theme_flavor(), reloaded.theme_color_scheme()), ("mocha".into(), "mauve".into()));
}

#[test]
fn quick_changes_are_saved_once() {
    let home = Home::new();
    let config = home.open();
    let saves = Seen::on(config.persistence());
    for volume in [101, 102, 103] { config.set_playback_volume(volume); }
    assert_eq!(config.playback_volume(), 103);
    home.timers.advance(Duration::from_millis(349));
    assert_eq!(saves.take(), []);
    home.timers.advance(Duration::from_millis(1));
    assert_eq!(saves.take(), [PersistenceEvent::Saved]);
    home.timers.advance(Duration::from_secs(5));
    assert_eq!(saves.take(), []);
    assert_eq!(home.open().playback_volume(), 103);
}

#[test]
fn an_immediate_save_takes_what_was_waiting_along() {
    let home = Home::new();
    let config = home.open();
    let saves = Seen::on(config.persistence());
    config.set_playback_volume(117);
    assert_eq!(saves.take(), []);
    config.set_theme("Catppuccin");
    assert_eq!(saves.take(), [PersistenceEvent::Saved]);
    home.timers.advance(Duration::from_secs(1));
    assert_eq!(saves.take(), []);
    let reloaded = home.open();
    assert_eq!((reloaded.playback_volume(), reloaded.theme().as_str()), (117, "Catppuccin"));
}

#[test]
fn dropping_the_last_handle_saves() {
    let home = Home::new();
    let config = home.open();
    let other = config.clone();
    config.set_audio_delay(275);
    drop(config);
    assert_eq!(home.saved()["settings"]["playback"]["audio_delay"], 0);
    drop(other);
    assert_eq!(home.open().audio_delay(), 275);
}

#[test]
fn passthrough_codecs_are_sanitized() {
    let home = Home::new();
    let config = home.open();
    assert_eq!(config.audio_passthrough_mode(), AudioPassthroughMode::Auto);
    assert!(config.audio_passthrough_codecs().is_empty());

    let seen = Seen::on(config.changes());
    config.set_audio_passthrough_mode(AudioPassthroughMode::Custom);
    config.set_audio_passthrough_codecs(&[" AC3 ", "dts-hd", "ac3", "TrueHD", "unknown", "eac3"].map(str::to_owned));
    assert_eq!(config.audio_passthrough_codecs(), ["ac3", "dts-hd", "truehd", "eac3"]);
    assert_eq!(seen.count(&Setting::AudioPassthrough), 2);
    config.set_audio_passthrough_mode(AudioPassthroughMode::Auto);
    assert_eq!(seen.count(&Setting::AudioPassthrough), 3);

    assert_eq!(home.open().audio_passthrough_codecs(), ["ac3", "dts-hd", "truehd", "eac3"]);
    drop(config);
    home.edit(|settings| settings["playback"]["audio_passthrough_mode"] = " CuStOm ".into());
    assert_eq!(home.open().audio_passthrough_mode(), AudioPassthroughMode::Custom);
    home.edit(|settings| settings["playback"]["audio_passthrough_mode"] = "unsupported".into());
    assert_eq!(home.open().audio_passthrough_mode(), AudioPassthroughMode::Auto);
}

#[test]
fn the_audio_output_is_kept_per_platform() {
    let home = Home::new();
    {
        let config = home.open();
        assert!(config.audio_output().is_auto());
        assert_eq!(config.audio_output().description, "");
        assert!(config.audio_exclusive_mode());
    }
    // Files from before that held one name for every system, and no exclusive mode, which is on.
    home.edit(|settings| {
        let playback = settings["playback"].as_object_mut().unwrap();
        playback.remove("audio_exclusive_mode");
        playback.insert("audio_output_device".into(), "legacy/device".into());
    });
    let config = home.open();
    assert_eq!(config.audio_output().device, "legacy/device");
    assert!(config.audio_exclusive_mode());

    let seen = Seen::on(config.changes());
    let tv = AudioOutput { device: "wasapi/{tv}".into(), description: "TV".into() };
    config.set_audio_output(" wasapi/{tv} ", " TV ");
    assert_eq!(config.audio_output(), tv);
    config.set_audio_output("wasapi/{tv}", "TV");
    // Choosing the same device by its name keeps the label.
    config.set_audio_output_device("wasapi/{tv}");
    assert_eq!(config.audio_output(), tv);
    for _ in 0..2 { config.set_audio_exclusive_mode(false); }
    assert_eq!(seen.take(), [Setting::AudioOutputDevice, Setting::AudioExclusiveMode]);

    let playback = &home.saved()["settings"]["playback"];
    assert!(playback.get("audio_output_device").is_none());
    let devices = playback["audio_output_devices"].as_object().unwrap();
    assert_eq!(devices.values().collect::<Vec<_>>(), [&json!({ "device": "wasapi/{tv}", "description": "TV" })]);

    let reloaded = home.open();
    assert_eq!(reloaded.audio_output(), tv);
    assert!(!reloaded.audio_exclusive_mode());
    reloaded.set_audio_output("AUTO", "ignored");
    assert_eq!(reloaded.audio_output(), AudioOutput { device: "auto".into(), description: String::new() });
}

#[test]
fn a_failed_save_is_reported_and_can_be_repeated() {
    let home = Home::new();
    let config = home.open();
    config.set_playback_volume(125);
    let path = home.paths().app_json();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();

    let events = Seen::on(config.persistence());
    assert!(!config.flush());
    let error = config.last_persistence_error().unwrap();
    assert_eq!(events.count(&PersistenceEvent::Failed(error)), 1);

    std::fs::remove_dir(&path).unwrap();
    assert!(config.flush());
    assert_eq!(config.last_persistence_error(), None);
    assert_eq!(home.saved()["settings"]["playback"]["playback_volume"], 125);
}

#[test]
fn an_unusable_file_is_kept_aside() {
    for (text, reason) in [("{ definitely not JSON", "corrupt"), ("[]", "corrupt"), (r#"{"version": 99, "settings": {}}"#, "migratefail"),
        (r#"{"version": "30", "settings": {}}"#, "migratefail"),
        (r#"{"version": 30, "settings": {}}"#, "badschema")] {
        let home = Home::new();
        std::fs::create_dir_all(home.paths().config_dir()).unwrap();
        std::fs::write(home.paths().app_json(), text).unwrap();
        let config = home.open();
        assert_eq!(config.theme(), "Bloom");
        let backups: Vec<_> = std::fs::read_dir(home.paths().config_dir()).unwrap().map(|entry| entry.unwrap())
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&format!("app.json.{reason}-"))).collect();
        assert_eq!(backups.len(), 1, "{text}");
        assert!(!backups[0].file_name().to_string_lossy().contains(':'));
        assert_eq!(std::fs::read_to_string(backups[0].path()).unwrap(), text);
        assert!(home.saved().is_object());
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_file_is_left_alone_until_it_loads() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    home.open().set_seerr_base_url("https://requests.test");
    let (path, before) = (home.paths().app_json(), home.text());
    let allow = |mode| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    allow(0o000);
    if std::fs::read(&path).is_ok() { return; } // Root reads everything.

    let config = home.open();
    let events = Seen::on(config.persistence());
    config.device_id();
    config.set_theme_song_loop(true);
    config.set_playback_volume(125);
    assert!(!config.flush() && !config.save());
    let error = config.last_persistence_error().unwrap();
    assert!(error.contains("for reading") && error.contains("until Bloom closes"), "{error}");
    assert!(events.count(&PersistenceEvent::Failed(error)) > 0);
    assert!(config.theme_song_loop(), "this run goes on with what was chosen");

    allow(0o600);
    assert!(!config.save(), "still not what the file holds");
    assert_eq!(home.text(), before);
    config.load();
    assert_eq!((config.last_persistence_error(), config.seerr_base_url().as_str()), (None, "https://requests.test"));
    config.set_playback_volume(110);
    assert!(config.flush());
    assert_eq!(home.saved()["settings"]["playback"]["playback_volume"], 110);
}

#[cfg(unix)]
#[test]
fn a_damaged_file_that_cannot_be_moved_is_left_alone() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    // A link into a directory that takes files, from one that does not: the move fails, though
    // writing through the link would work.
    let real = home.paths().config_dir().join("elsewhere.json");
    std::fs::create_dir_all(home.paths().config_dir()).unwrap();
    std::fs::write(&real, "{ damaged").unwrap();
    let locked = home.dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    let link = locked.join("app.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    if std::fs::write(locked.join("probe"), "").is_ok() { return; } // Root writes everywhere.

    let mut config = Config::new(home.paths(), home.timers.clone());
    std::sync::Arc::get_mut(&mut config.0).unwrap().storage = crate::storage::ConfigStorage::new(&link);
    config.load();
    config.device_id();
    assert!(!config.save());
    assert!(config.last_persistence_error().unwrap().contains("recovery backup"));
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "{ damaged");
}

#[test]
fn saving_without_loading_writes_the_current_version() {
    let home = Home::new();
    assert!(Config::new(home.paths(), home.timers.clone()).save());
    let saved = home.saved();
    assert_eq!(saved["version"], 30);
    assert_eq!(saved["settings"]["playback"]["completion_threshold"], 90);
    assert_eq!(saved["settings"]["connections"]["version"], 1);
}

#[test]
fn unknown_keys_survive_a_rewrite() {
    let home = Home::new();
    drop(home.open());
    let mut doc = home.saved();
    doc["future"] = json!({ "a": [1, 2] });
    doc["settings"]["future"] = 1.5.into();
    doc["settings"]["ui"]["home"]["future"] = "x".into();
    doc["settings"]["mpv_profiles"]["Medium Quality"]["future"] = true.into();
    home.write(&doc);

    let config = home.open();
    config.set_theme("Other");
    config.set_next_up_rewatching(true);
    config.set_mpv_profile(&MpvProfile { interpolation: true, ..config.mpv_profile("Medium Quality") });
    let saved = home.saved();
    assert_eq!(saved["future"], doc["future"]);
    assert_eq!(saved["settings"]["future"], 1.5);
    assert_eq!(saved["settings"]["ui"]["home"]["future"], "x");
    assert_eq!(saved["settings"]["mpv_profiles"]["Medium Quality"]["future"], true);
    assert_eq!(saved["settings"]["ui"]["theme"], "Other");
}

#[test]
fn values_of_the_wrong_type_read_as_defaults() {
    let home = Home::new();
    drop(home.open());
    home.edit(|settings| {
        settings["playback"]["playback_volume"] = "loud".into();
        settings["playback"]["autoplay_next_episode"] = 0.into();
        settings["ui"] = 3.into();
    });
    let config = home.open();
    assert_eq!(config.playback_volume(), 100);
    assert!(config.autoplay_next_episode());
    config.set_theme("Other");
    assert_eq!(config.theme(), "Other");
}

#[test]
fn startup_buffering_modes() {
    let home = Home::new();
    let config = home.open();
    assert_eq!(config.startup_buffering_mode(), StartupBufferingMode::Normal);
    assert_eq!(config.startup_buffering_mode_for("library-1"), StartupBufferingMode::Normal);
    assert_eq!(config.library_startup_buffering_mode("library-1"), None);

    let seen = Seen::on(config.changes());
    config.set_startup_buffering_mode(StartupBufferingMode::or_default("remote_mount"));
    assert_eq!(config.startup_buffering_mode(), StartupBufferingMode::RemoteMount);
    config.set_library_startup_buffering_mode("library-1", Some(StartupBufferingMode::Normal));
    assert_eq!(config.library_startup_buffering_mode("library-1"), Some(StartupBufferingMode::Normal));
    assert_eq!(config.startup_buffering_mode_for("library-1"), StartupBufferingMode::Normal);
    config.set_library_startup_buffering_mode("library-1", None);
    assert_eq!(config.startup_buffering_mode_for("library-1"), StartupBufferingMode::RemoteMount);
    assert_eq!(seen.take(), [Setting::StartupBufferingMode, Setting::LibraryStartupBufferingModes, Setting::LibraryStartupBufferingModes]);

    let reloaded = home.open();
    assert_eq!(reloaded.startup_buffering_mode(), StartupBufferingMode::RemoteMount);
    assert_eq!(reloaded.library_startup_buffering_mode("library-1"), None);
}

#[test]
fn the_version_preference_persists() {
    let home = Home::new();
    let config = home.open();
    assert_eq!(config.version_preference(), VersionPreference::HighestQuality);
    let seen = Seen::on(config.changes());
    for _ in 0..2 { config.set_version_preference(VersionPreference::or_default(" Ask ")); }
    assert_eq!(seen.take(), [Setting::VersionPreference]);
    assert_eq!(home.open().version_preference(), VersionPreference::Ask);
    drop(config);
    home.edit(|settings| settings["playback"]["version_preference"] = "bogus".into());
    assert_eq!(home.open().version_preference(), VersionPreference::HighestQuality);
}

#[test]
fn seek_previews_and_poster_badges_are_on_until_turned_off() {
    let home = Home::new();
    let config = home.open();
    assert!(config.server_trickplay_enabled() && config.local_seek_previews_enabled() && config.server_poster_badges_enabled());
    let seen = Seen::on(config.changes());
    for _ in 0..2 {
        config.set_server_trickplay_enabled(false);
        config.set_local_seek_previews_enabled(false);
        config.set_server_poster_badges_enabled(false);
    }
    assert_eq!(seen.take(), [Setting::ServerTrickplay, Setting::LocalSeekPreviews, Setting::ServerPosterBadges]);
    let reloaded = home.open();
    assert!(!reloaded.server_trickplay_enabled() && !reloaded.local_seek_previews_enabled() && !reloaded.server_poster_badges_enabled());
}

#[test]
fn hdr_follows_the_content_by_default() {
    let home = Home::new();
    let config = home.open();
    assert!(!config.hdr_enabled());
    assert_eq!((config.hdr_output_mode(), config.dolby_vision_fallback()), (HdrOutputMode::MatchContent, DolbyVisionFallback::PreferCompatibleHdr));
    let seen = Seen::on(config.changes());
    config.set_hdr_output_mode(HdrOutputMode::or_default("ToneMapToSdr"));
    config.set_dolby_vision_fallback(DolbyVisionFallback::or_default("ExperimentalDirectPlay"));
    assert_eq!(seen.take(), [Setting::HdrOutputMode, Setting::DolbyVisionFallback]);
    let video = &home.saved()["settings"]["video"];
    assert_eq!((&video["hdr_output_mode"], &video["dolby_vision_fallback_mode"]), (&"tone-map-to-sdr".into(), &"experimental-direct-play".into()));
}

#[test]
fn the_layout_mode_is_ten_foot_until_chosen() {
    let home = Home::new();
    let config = home.open();
    assert_eq!(config.layout_mode(), LayoutMode::TenFoot);
    assert_eq!(home.saved()["settings"]["ui"]["layout_mode"], "tenFoot");
    let seen = Seen::on(config.changes());
    config.set_layout_mode(LayoutMode::Desktop);
    assert_eq!(seen.take(), [Setting::LayoutMode]);
    assert_eq!(home.saved()["settings"]["ui"]["layout_mode"], "desktop");
    assert_eq!(home.open().layout_mode(), LayoutMode::Desktop);
    drop(config);
    home.edit(|settings| { settings["ui"].as_object_mut().unwrap().remove("layout_mode"); });
    assert_eq!(home.open().layout_mode(), LayoutMode::TenFoot);
}

#[test]
fn hero_and_misc_rules() {
    let home = Home::new();
    let config = home.open();
    config.set_autoplay_countdown_seconds(17);
    config.set_still_watching_episodes(1);
    config.set_sleep_timer_default(SleepTimer::EndOfEpisode);
    config.set_hero_info_placement(HeroPlacement::CenterLarge);
    config.set_hero_logo_placement(HeroPlacement::CenterLarge);
    config.set_seerr_base_url(" https://seerr.example.test// ");
    config.set_segment_provider_order(&[" IntroDB ".into(), String::new()]);
    config.set_player_backend(Some(PlayerBackend::ExternalMpv));
    config.set_taste_seed_done("scope-1", true);
    config.set_launch_in_fullscreen(false);
    config.set_manual_dpi_scale(9.0);
    let id = config.device_id();
    drop(config);

    let config = home.open();
    assert_eq!((config.autoplay_countdown_seconds(), config.still_watching_episodes()), (15, 2));
    assert_eq!(config.sleep_timer_default(), SleepTimer::EndOfEpisode);
    assert_eq!((config.hero_info_placement(), config.hero_logo_placement()), (HeroPlacement::BottomLeft, HeroPlacement::CenterLarge));
    assert_eq!(config.seerr_base_url(), "https://seerr.example.test");
    assert_eq!(config.segment_provider_order(), ["introdb"]);
    assert_eq!(config.player_backend(), Some(PlayerBackend::ExternalMpv));
    assert!(config.is_taste_seed_done("scope-1") && !config.is_taste_seed_done("scope-2"));
    assert!(!config.launch_in_fullscreen());
    assert_eq!(config.manual_dpi_scale(), 2.0);
    assert!(id.starts_with("Bloom-"));
    assert_eq!(config.device_id(), id);
    config.set_player_backend(None);
    config.set_taste_seed_done("scope-1", false);
    assert!(home.saved()["settings"]["playback"].get("player_backend").is_none());
    assert!(home.saved()["settings"]["ui"]["home"].get("taste_seed_done").is_none());
}

#[test]
fn a_change_handler_may_use_the_config() {
    let home = Home::new();
    let config = home.open();
    config.changes().subscribe({ let config = config.clone(); move |setting: &Setting| {
        if *setting == Setting::HeroSource { config.set_hero_max_items(5); }
    } }).forever();
    config.set_hero_source(HeroSource::Mixed);
    assert_eq!(config.hero_max_items(), 5);
}

fn patch(value: Value) -> SubtitleAppearancePatch { SubtitleAppearancePatch::from_values(value.as_object().unwrap()) }

#[test]
fn a_subtitle_look_the_user_chose_is_marked() {
    let home = Home::new();
    let config = home.open();
    assert_eq!(config.subtitle_appearance(), SubtitleAppearance::default());
    assert!(!config.is_subtitle_appearance_user_modified());

    let seen = Seen::on(config.changes());
    config.edit_subtitle_appearance(&patch(json!({ "sizePercent": 135 })));
    config.edit_subtitle_appearance(&patch(json!({ "textColor": "#facc15" })));
    assert_eq!((seen.count(&Setting::SubtitleAppearance), seen.count(&Setting::SubtitleAppearanceEdited)), (2, 2));
    assert!(config.is_subtitle_appearance_user_modified());

    // Invalid values and unchanged ones are no change.
    for value in [json!({ "textColor": "yellow" }), json!({ "sizePercent": 135 }), json!({ "bogus": 1 })] { config.edit_subtitle_appearance(&patch(value)); }
    assert_eq!(seen.count(&Setting::SubtitleAppearance), 2);
    drop(config);

    let reloaded = home.open();
    assert_eq!(reloaded.subtitle_appearance().size_percent, 135);
    assert_eq!(Some(reloaded.subtitle_appearance().text_color), SubtitleColor::parse("#FACC15"));
    assert!(reloaded.is_subtitle_appearance_user_modified());
}

#[test]
fn a_servers_subtitle_look_is_adopted_only_while_untouched() {
    let home = Home::new();
    let config = Config::new(home.paths(), home.timers.clone());
    let seen = Seen::on(config.changes());
    let server = SubtitleAppearance::default().with(&patch(json!({ "sizePercent": 150 })));
    assert!(config.adopt_subtitle_appearance(&server, "silo-1"));
    assert_eq!(config.subtitle_appearance(), server);
    assert_eq!(config.subtitle_appearance_source(), "silo-1");
    assert!(!config.is_subtitle_appearance_user_modified());
    assert_eq!(seen.count(&Setting::SubtitleAppearanceEdited), 0);

    config.edit_subtitle_appearance(&patch(json!({ "font": "serif" })));
    assert!(!config.adopt_subtitle_appearance(&SubtitleAppearance::default(), "silo-1"));
    assert_eq!(config.subtitle_appearance().font, SubtitleFont::from_name("serif").unwrap());
    assert_eq!(config.subtitle_appearance().size_percent, 150);
}

#[test]
fn a_subtitle_reset_forgets_that_the_user_changed_it() {
    let home = Home::new();
    let config = Config::new(home.paths(), home.timers.clone());
    config.edit_subtitle_appearance(&patch(json!({ "background": "box" })));
    let seen = Seen::on(config.changes());
    config.reset_subtitle_appearance();
    assert_eq!((seen.count(&Setting::SubtitleAppearanceReset), seen.count(&Setting::SubtitleAppearanceEdited)), (1, 0));
    assert_eq!(config.subtitle_appearance(), SubtitleAppearance::default());
    assert!(!config.is_subtitle_appearance_user_modified());
    assert!(config.adopt_subtitle_appearance(&SubtitleAppearance::default().with(&patch(json!({ "sizePercent": 80 }))), "silo-1"));
}

#[test]
fn unsent_subtitle_changes_are_remembered_per_server() {
    let home = Home::new();
    let config = home.open();
    config.set_subtitle_write_pending("silo-1", true);
    config.set_subtitle_delete_pending("silo-2", true);
    drop(config);
    let config = home.open();
    assert!(config.is_subtitle_write_pending("silo-1") && !config.is_subtitle_write_pending("silo-2"));
    assert!(config.is_subtitle_delete_pending("silo-2") && !config.is_subtitle_delete_pending("silo-1"));
    config.set_subtitle_delete_pending("silo-2", false);
    assert!(home.saved()["settings"]["playback"]["subtitle_appearance_sync"].get("silo-2").is_none());
}
