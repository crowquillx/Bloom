# Parity: bloom-config

C++ reference: `src/utils` (without `DisplayManager`), `src/security`, and the logging and cache
migration parts of `src/core`. Rust paths are under `crates/bloom-config/src`.

## Behaviour

| Behaviour | Status | Rust |
|---|---|---|
| `app.json` in the same place, loaded at start; defaults written when missing | done | `paths.rs`, `config/mod.rs`, `config/schema.rs` |
| Migrations from every version up to 30, which stays the version so both apps can share the file. A version that is no number keeps the file aside (new; C++ took it for the oldest and dropped the connections) | done | `config/migrate.rs` |
| Unknown keys survive a rewrite, also inside connections and mpv profiles | done | `config/mod.rs`, `json.rs` |
| Corrupt, unknown-version or malformed file moved to `app.json.<reason>-<time>`; one that cannot be read or moved is not written over until a load succeeds | done; C++ overwrote an unreadable file with the next change | `config/mod.rs`, `storage.rs` (`OnDisk`) |
| Atomic writes through a symlink, private permissions for a new file | done | `storage.rs` |
| Steppers and sliders save after 350 ms, other settings at once; flush, and a save when the last handle goes | done | `config/mod.rs` |
| Failed saves reported, kept as the last error, and repeated by the next change or flush | done | `config/mod.rs`, `PersistenceEvent` |
| Change signal naming the setting | done | `Config::changes`, `Setting` |
| Bundled mpv shaders and fonts copied to the config directory; crate has its own copies in `assets/` | done | `config/assets.rs` |
| Settings moved out of the nested Windows directory | done, unverified: no Windows machine | `config/assets.rs` |
| mpv profiles: built-in, custom, rename, delete, per library and series, normalized options | done | `config/mpv.rs` |
| mpv options per video: HDR hints, tone mapping, metadata mode; base options, user files, scripts | done; the Dolby Vision filter belongs to `bloom-policy` | `config/mpv.rs` |
| `mpv.conf` candidates and import | done | `config/mpv.rs` |
| Options Bloom manages are filtered; shader lists normalized, partitioned and joined per platform | done | `mpv_args.rs` |
| Connections: add, replace, activate, remove, reserved ids; settings per connection; settings from before signing in adopted | done | `config/connections.rs` |
| The Jellyfin login from before connections, kept until its token is safe | done | `LegacySession` |
| Credential names per connection and kind; old Jellyfin entries copied, checked, then removed | done | `security/credentials.rs` |
| Linux Secret Service with libsecret's schema and attributes | done: checked against a private gnome-keyring in both directions with `secret-tool`, and across a daemon restart. Unverified: KWallet, an unlock prompt, a user without any keyring | `security/linux.rs` |
| Logins saved by the Flatpak | partial: inside a Flatpak libsecret may have used its own encrypted file instead of the Secret Service. That file is not read, so those users sign in again | `security/linux.rs` |
| Windows Credential Manager with the same target names | done, unverified: type-checked for MSVC, never run | `security/windows.rs` |
| No secure storage on other platforms, with an error on use | done | `security/mod.rs` |
| Secrets never in `Debug`, errors or logs | done; the MDBList and Seerr keys are plain settings, as before | `bloom_models::Secret` |
| Actions with labels, descriptions, groups and defaults; navigation and playback contexts | done | `input/action.rs` |
| Bindings: Shift falls back to the plain key, conflicts, taking a binding over, empty means unassigned, reset per action, group or all, unknown entries kept | done | `input/bindings.rs` |
| Playback shortcuts that work wherever the focus is; labels for people | done | `InputBindings::shortcuts`, `Binding::label` |
| Key and button names as the Qt app saved them | done for keys remotes and keyboards send; Qt's launcher, office and Asian input keys are kept in the file but do nothing | `input/key.rs`, `input/button.rs` |
| Controller polling at 16 ms, hold to repeat after 360 ms every 120 ms for moving, seeking and volume only | done | `input/gamepad.rs` |
| Hotplug, held buttons ignored on connect, first controller only | done, unverified: no controller here; a new one is found within a second | `input/gamepad.rs`, `input/pads` |
| Capturing the next button for a binding | done; a button held after capture no longer acts until it is let go | `Gamepad::begin_capture` |
| Controller layouts: SDL's Linux list, `SDL_GAMECONTROLLERCONFIG`, or the kernel's standard codes | done, unverified: no controller here | `input/pads/mapping.rs`, `input/pads/linux.rs` |
| Controllers on Windows, through Windows.Gaming.Input in place of SDL | done, unverified: type-checked for MSVC, never run | `input/pads/windows.rs` |
| Pointer or keys in use, cursor hidden while navigating, cues for UI sounds | done; `bloom` feeds it events and hides the cursor | `input/mode.rs` |
| Controller navigation acts as key presses | done: the key is named here, `bloom` sends it | `Action::navigation_key` |
| Track picks per season and movie and connection, with delays; schema 2 to 4; retries; adoption at sign-in | done | `track_preferences.rs` |
| Damaged or newer track picks moved to `track_preferences.json.<reason>-<time>`; an unreadable file left alone and reported | done; C++ deleted or overwrote it | `track_preferences.rs` |
| Library cache: paged snapshots, freshness, pruning, damaged rows | done | `library_cache.rs` |
| Detail cache in memory and on disk, per connection | dropped: nothing used it; details are read again, with validators (`bloom-services`) | |
| Old cache directory moved | done | `cache_migration.rs` |
| Log file with levels, categories and rules; five old files of 5 MB, kept for a week | done; lines also name their category | `logging/` |
| Credentials removed from logged addresses | done, now for every line | `logging/redact.rs` |
| Ratings: source names, order, AniList merge, MDBList, Wikidata and AniList requests | done; `bloom-services` sends them | `ratings.rs` |
| Library order and reduced motion in `Bloom.ini` | done | `sidebar.rs` |
| Restart and power actions, restart of Bloom | done, unverified: the real commands were not run | `power.rs` |
| Saved output device matched to the UI sound device | done; opening the device belongs to `bloom` | `audio_device.rs` |
| `GpuMemoryTrimmer` | done: `bloom_images::PlaybackTrimmer` and `bloom`'s `live/pictures.rs` give pictures back during playback | |

## Settings

Keys are below `settings`. The Rust column names the getter in `config/`; the setter is `set_` plus
the same name unless the method says otherwise.

| Key | Default and range | Status | Rust |
|---|---|---|---|
| `playback.audio_exclusive_mode` | true | done | `audio_exclusive_mode` |
| `playback.playback_muted` | false | done | `playback_muted` |
| `playback.autoplay_next_episode` | true | done | `autoplay_next_episode` |
| `playback.merge_continue_watching_with_next_up` | false | done | `merge_continue_watching_with_next_up` |
| `playback.auto_skip_intro` | false | done | `auto_skip_intro` |
| `playback.auto_skip_outro` | false | done | `auto_skip_outro` |
| `playback.use_server_track_preferences` | true | done | `use_server_track_preferences` |
| `playback.auto_recover_playback` | true | done | `auto_recover_playback` |
| `playback.server_trickplay_enabled` | true | done | `server_trickplay_enabled` |
| `playback.local_seek_previews_enabled` | true | done | `local_seek_previews_enabled` |
| `playback.theme_song_loop` | false | done | `theme_song_loop` |
| `playback.ui_sounds_enabled` | true | done | `ui_sounds_enabled` |
| `playback.performance_mode_enabled` | false | done | `performance_mode_enabled` |
| `video.enable_framerate_matching` | false | done | `framerate_matching_enabled` |
| `video.skip_refresh_rate_on_compatible_multiple` | false | done | `skip_refresh_rate_on_compatible_multiple` |
| `video.enable_hdr` | false | done | `hdr_enabled` |
| `ui.ui_animations_enabled` | true | done | `ui_animations_enabled` |
| `ui.server_poster_badges_enabled` | true | done | `server_poster_badges_enabled` |
| `ui.home.next_up_rewatching` | false | done | `next_up_rewatching` |
| `ui.home.favorites_row_enabled` | true | done | `home_favorites_row_enabled` |
| `ui.home.recommendations_enabled` | true | done | `home_recommendations_enabled` |
| `ui.home.watch_tonight_enabled` | true | done | `home_watch_tonight_enabled` |
| `ui.hero_banner.enabled` | true | done | `hero_enabled` |
| `ui.hero_banner.auto_cycle_enabled` | true | done | `hero_auto_cycle_enabled` |
| `ui.hero_banner.backdrop_sync_enabled` | true | done | `hero_backdrop_sync_enabled` |
| `ui.hero_banner.library_unwatched_only` | false | done | `hero_library_unwatched_only` |
| `ui.hero_banner.episode_synopsis_enabled` | false | done | `hero_episode_synopsis_enabled` |
| `ui.screensaver.enabled` | false | done | `screensaver_enabled` |
| `media_segments.external_providers_enabled` | true | done | `external_segment_providers_enabled` |
| `updates.auto_check_enabled` | false | done | `auto_update_check_enabled` |
| `playback.completion_threshold` | 90 | done | `completion_threshold` |
| `playback.skip_button_auto_hide_seconds` | 6, 0 to 120 | done | `skip_button_auto_hide_seconds` |
| `playback.audio_delay` | 0 | done | `audio_delay` |
| `playback.playback_volume` | 100, 0 to 200 | done | `playback_volume` |
| `playback.autoplay_countdown_seconds` | 10, 5 to 30, steps of 5 | done | `autoplay_countdown_seconds` |
| `playback.playback_cache_size_mb` | 500, 50 to 2048 | done | `playback_cache_size_mb` |
| `playback.still_watching_episodes` | 3, 0 or 2 to 5 | done | `still_watching_episodes` |
| `playback.theme_song_volume` | 0, 0 to 4 | done | `theme_song_volume` |
| `playback.ui_sounds_volume` | 3, 0 to 4 | done | `ui_sounds_volume` |
| `video.framerate_match_delay` | 1, 0 to 5 | done | `framerate_match_delay` |
| `ui.backdrop_rotation_interval` | 30000 | done | `backdrop_rotation_interval` |
| `ui.home.next_up_cutoff_days` | 0, nearest of 0, 30, 90, 180, 365 | done | `next_up_cutoff_days` |
| `ui.hero_banner.max_items` | 10, 1 to 25 | done | `hero_max_items` |
| `ui.hero_banner.auto_cycle_interval` | 10000, 3000 to 120000 | done | `hero_auto_cycle_interval` |
| `ui.screensaver.timeout_seconds` | 300, 15 to 86400 | done | `screensaver_timeout_seconds` |
| `cache.image_cache_size_mb` | 500, at least 50 | done | `image_cache_size_mb` |
| `ui.layout_mode` | `tenFoot` (new) | done | `layout_mode` |
| `playback.audio_passthrough_mode` | `auto` | done | `audio_passthrough_mode` |
| `playback.startup_buffering_mode` | `normal` | done | `startup_buffering_mode` |
| `playback.version_preference` | `highest-quality` | done | `version_preference` |
| `video.hdr_output_mode` | `match-content` | done | `hdr_output_mode` |
| `video.dolby_vision_fallback_mode` | `prefer-compatible-hdr` | done | `dolby_vision_fallback` |
| `ui.hero_banner.source` | `recentlyAdded` | done | `hero_source` |
| `ui.screensaver.mode` | `libraryBackdrops` | done | `screensaver_mode` |
| `updates.channel` | `stable` | done | `update_channel` |
| `logging.level` | `info` | done | `log_level` |
| `video.linux_refresh_rate_command` | empty | done | `linux_refresh_rate_command` |
| `video.linux_hdr_command` | empty | done | `linux_hdr_command` |
| `video.windows_custom_hdr_command` | empty | done | `windows_custom_hdr_command` |
| `mdblist.api_key` | empty | done | `mdblist_api_key` |
| `seerr.api_key` | empty | done | `seerr_api_key` |
| `updates.last_check_at` | empty | done | `last_update_check_at` |
| `updates.skipped_update_version` | empty | done | `skipped_update_version` |
| `ui.onboarding_completed` | missing: true with a saved server, else false (new) | done | `onboarding_completed` |
| `ui.launch_in_fullscreen (+_user_set)` | true; an old value nobody chose does not count | done | `launch_in_fullscreen` |
| `ui.theme` | `Bloom`, missing: `Jellyfin` | done | `theme` |
| `ui.theme_flavor` | `dusk`, missing: empty | done | `theme_flavor` |
| `ui.theme_color_scheme` | `lavender`, missing: `blue` | done | `theme_color_scheme` |
| `manualDpiScaleOverride` | 1.0, 0.5 to 2.0 | done | `manual_dpi_scale` |
| `playback.audio_output_devices.<platform>` | `auto`; reads the old `audio_output_device` | done | `audio_output` |
| `playback.audio_passthrough_codecs` | none; known ones only, once each | done | `audio_passthrough_codecs` |
| `playback.default_audio_track_selection` | server default | done | `default_audio_track` |
| `playback.default_subtitle_track_selection` | server default | done | `default_subtitle_track` |
| `playback.player_backend` | missing: Bloom chooses | done | `player_backend` |
| `playback.sleep_timer_default` | off | done | `sleep_timer_default` |
| `ui.home.taste_seed_done` | none, per connection scope | done | `is_taste_seed_done` |
| `ui.hero_banner.hidden_item_types` | none | done | `hero_hidden_item_types` |
| `ui.hero_banner.library_ids` | all | done | `hero_library_ids` |
| `ui.hero_banner.logo_placement` | `bottomLeft` | done | `hero_logo_placement` |
| `ui.hero_banner.info_placement` | `bottomLeft` | done | `hero_info_placement` |
| `cache.rounded_image_mode` | `auto`; `BLOOM_ROUNDED_IMAGE_MODE` wins | done | `rounded_image_mode` |
| `cache.rounded_preprocess_enabled` | true; `BLOOM_ROUNDED_PREPROCESS` wins | done | `rounded_image_preprocess_enabled` |
| `seerr.base_url` | empty, without trailing slash | done | `seerr_base_url` |
| `media_segments.provider_order` | `theintrodb`, `introdb` | done | `segment_provider_order` |
| `logging.qt_rules` | empty | done | `log_rules` |
| `device_id` | made up on first use | done | `device_id` |
| `playback.subtitle_appearance (+user flag, source)` | `SubtitleAppearance::default` | done | `subtitle_appearance` |
| `playback.subtitle_appearance_sync` | none, per server | done | `is_subtitle_write_pending, is_subtitle_delete_pending` |
| `bloom_profiles` | none | done | `bloom_profiles` |
| `input_bindings` | none | done | `input_bindings` |
| `connections` | none | done | `connections, active_connection` |
| `connection_state.scopes.<id>.library_profiles, series_profiles` | none | done | `library_mpv_profile, series_mpv_profile` |
| `connection_state.scopes.<id>.library_startup_buffering_modes` | follows the global one | done | `library_startup_buffering_mode` |
| `connection_state.scopes.<id>.library_shelves` | grid | done | `library_shelves_shown` |
| `mpv_profiles, default_profile` | seven built-in, `Medium Quality` | done | `mpv_profile, default_mpv_profile` |
| `jellyfin (old login)` | removed once its token is safe | done | `legacy_session` |

## Differences from the Qt app

- Numbers out of range and values of the wrong type are corrected when read, not only when set.
- The hero source `continueWatching` works. The Qt app saved it but read it as `recentlyAdded`.
- `--verbose` stays in force when the log level setting changes.
- On Windows, `mpv.conf` is looked for in `%APPDATA%/mpv`, where mpv keeps it.
- User scripts are passed to mpv in name order.

## Tests

| C++ test | Status | Rust |
|---|---|---|
| `ConfigManagerThemeTest` | done, except the `bloom-policy` half of `dolbyVisionArgsComposeWithHdrOutputModes` | `config/tests/`, `mpv_args.rs` |
| `ConnectionPersistenceTest` | done | `config/tests/connections.rs`, `security/tests.rs` |
| `SubtitleAppearanceTest`, config cases | done | `config/tests/values.rs` |
| `InputBindingManagerTest` | done | `input/bindings/tests.rs` |
| `TrackPreferencesManagerTest` | done | `track_preferences/tests.rs` |
| `LibraryCacheStoreTest` | done | `library_cache.rs` |
| `LoggingConfigTest` | done | `logging/` |
| `connectionScopeCacheKeysAreCollisionResistant` (`SimilarItemsRetryTest`) | dropped with the detail cache | |
| `serverRatingsLeadExternalRatings` (`HomeRowsAndWatchlistTest`) | done | `ratings.rs` |
