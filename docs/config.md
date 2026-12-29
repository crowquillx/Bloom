ConfigManager & Runtime Settings

Overview
- `ConfigManager` provides app configuration management and exposes Q_PROPERTY bindings for QML.
- The main config file is `app.json` stored in platform-specific locations:
  - Linux: `~/.config/Bloom/app.json`
  - Windows: `%APPDATA%/Bloom/app.json`
- On Windows, Bloom automatically migrates legacy nested config folders (for example `%APPDATA%/Bloom/Bloom`) into `%APPDATA%/Bloom` when needed.

Responsibilities
- Persist provider-neutral connection metadata. Access, refresh, and profile tokens remain exclusively in the platform secret store.
- Persist app-specific settings: `playbackCompletionThreshold`, `autoplayNextEpisode`, `backdropRotationInterval` (how often the Home and movie and series detail backdrops change), `screensaver*`, mpv extra flags.
- Emit change signals to allow QML to react to setting updates.

Persistence lifecycle
- `ConfigStorage` owns checked filesystem reads, recovery backups, and atomic `QSaveFile` replacement. It has no schema or migration policy.
- `ConfigManager` remains the stable QML-facing façade. Setters update the in-memory document and emit their change signal synchronously.
- High-frequency values such as playback volume, audio delay, UI/theme-song volume, backdrop interval, and manual DPI scale use a 350 ms trailing debounce before writing the full document. A later immediate save also flushes those in-memory changes.
- Connection/credential-reference changes, active-connection changes, legacy-credential cleanup, and logout/session cleanup persist immediately.
- Pending changes flush on `QCoreApplication::aboutToQuit`, `ConfigManager` destruction, explicit `save()`, and `flushPendingSave()`.
- Write/open/commit failures keep the document dirty for a later retry, populate `lastPersistenceError`, and emit `persistenceFailed(message)`. Successful persistence clears the error and emits `configurationPersisted()`.
- ConfigManager starts with a valid current default document so isolated consumers remain safe before `load()`. Schema migrations and repair run only from `load()`; persistence never invokes migration code and refuses to overwrite the last known-good file with an invalid in-memory document.
- Invalid JSON and failed-schema/migration input is moved to a recovery filename using a Windows-safe UTC timestamp such as `app.json.corrupt-20260810T142233123Z` before defaults are atomically written. If the backup cannot be created, Bloom uses defaults in memory without overwriting the original. The Rust app keeps this up, also for a file it cannot read: until a load succeeds no change is written, and `last_persistence_error` says so. It treats `track_preferences.json` the same way.

Best practices
- Add Q_PROPERTY for each new setting to enable reactive QML bindings.
- Read settings at point-of-use in C++ to avoid stale cache; if you must cache, connect to change signals to refresh the cache.
- For QML, prefer binding directly to `ConfigManager.someProperty` instead of copying values into local properties (so they update automatically when configurations change).

mpv config directory
- `~/.config/Bloom/mpv/` is optional and can be used to store `mpv.conf`, `input.conf`, and scripts.
- Pass `--config-dir` and any extra mpv flags through `PlayerProcessManager` which `ConfigManager` can configure at runtime.

## Session management
- Config v28 stores versioned provider-neutral records under `settings.connections`; see [provider architecture](provider-architecture.md).
- Config v30 stores Bloom profiles ("spaces" in the UI) under `settings.bloom_profiles` schema `1`; see [profiles](profiles.md). `getBloomProfilesConfig` / `setBloomProfilesConfig` are raw accessors — `BloomProfileRepository` owns validation and CRUD.
- `removeConnection(connectionId)` drops one connection's metadata and clears `connections.active` when it was active. It keeps the connection's `connection_state` scope. Callers delete credentials first (`WorkspaceController::removeConnection`).
- `setJellyfinSession()`, `getJellyfinSession()`, and `clearJellyfinSession()` are temporary compatibility façades over the active connection.
- Credentials are stored by `CredentialStore`, never in a connection, Bloom profile, or new `app.json` writes. `app.json` stores provider-neutral connection metadata (`provider`, `protocol_mode`, normalized URL, account/profile IDs, capabilities, and opaque credential reference). Legacy `settings.jellyfin` metadata remains only until its secure-store migration is verified.
- On restoration, `CredentialStore` prefers provider-neutral credentials, then the legacy Jellyfin key, and may import a legacy plaintext token once when secure entries are absent. It writes and reads back the secure entry before deleting old keychain/config material; failed verification keeps rollback material and retries later.
- Handle 401 errors by emitting `sessionExpired()` and invoking provider-aware logout/clear-session handling.

### Native Silo connections
- Native Silo discovery uses `/health` and `/ready`, then `/api/v2/system/info` with `api_major: 2`. Compatibility `/System/Info` remains a separate protocol.
- Native connections use `protocol_mode: "native"` and the Silo adapter's bearer/device/profile headers. Compatibility connections use the separate MediaBrowser listener and `protocol_mode: "compatibility"`; a compatibility connection never silently upgrades to native.
- Native Silo support is first-class. Protocol 3, themes, and trickplay use explicit capability and profile permission checks. Build versions and contract digests do not enable features. Forward-only delivery and other optional services remain unavailable. See [provider compatibility](provider-compatibility.md) for the source-grounded matrix and endpoint setup.

Config API sample (high level)
- `getMpvConfigArgs()` returns an array of command line args to pass to mpv.
- `playbackCompletionThreshold` is a Q_PROPERTY (default 90) and `autoplayNextEpisode` default true.
- `skipButtonAutoHideSeconds` is a Q_PROPERTY (default 6; range 0-120) for skip intro/credits popup visibility timing.
- `autoSkipIntro` and `autoSkipOutro` are Q_PROPERTY booleans (both default false) for one-time-per-playback intro/credits auto-skip.
- `defaultAudioTrackSelection` and `defaultSubtitleTrackSelection` are Q_PROPERTY strings stored at `settings.playback.default_audio_track_selection` and `settings.playback.default_subtitle_track_selection`. Defaults are `jellyfin-default`. Valid values are `jellyfin-default`, `file-default`, supported language codes such as `eng`/`jpn`/`spa`, and subtitle-only `off` or `forced`. They rank below a season/movie choice and the server's preferences (see below).
- `useServerTrackPreferences` is a Q_PROPERTY bool stored at `settings.playback.use_server_track_preferences` (default `true`, also for existing configs without the key), shown as Settings > Playback > Use My Server's Language Preferences. When on, the server's audio/subtitle preferences (Silo's per-profile and per-series choices, Jellyfin's account languages and subtitle mode) rank above `defaultAudioTrackSelection`/`defaultSubtitleTrackSelection`, and a track the user picks on Silo is written back to the series (episodes) or the movie. When off, Bloom neither reads nor writes them, and writes still waiting are dropped. A local season/movie pick beats the server either way. See [Server track preferences](playback.md).
- `playbackVersionPreference` is a Q_PROPERTY string stored at `settings.playback.version_preference`. Valid values are `highest-quality` (default, also for existing configs without the key), `smallest`, and `ask`; unknown values read as `highest-quality`. Configurable via Settings > Playback > Preferred Version. See [Alternate versions](playback.md).
- `serverTrickplayEnabled` and `localSeekPreviewsEnabled` are Q_PROPERTY booleans stored at `settings.playback.server_trickplay_enabled` and `settings.playback.local_seek_previews_enabled`. Both default to `true`, also for existing configs without the keys. The first controls server trickplay images; with it off, Bloom does not request them and treats the item as having none. The second controls local generation from the stream when no server images are available. Turning both off disables seek previews. Changes apply from the next playback. Configurable via Settings > Playback. See [seek previews](seek-previews.md).
- `subtitleAppearance` is a read-only Q_PROPERTY map (`Bloom::SubtitleAppearance::toVariantMap()`, camelCase keys) stored at `settings.playback.subtitle_appearance` with snake_case keys: `size_percent` (75–200 in steps of 5, default 100), `font` (`default`, `gandhi-sans`, `gandhi-sans-bold`, `sans-serif`, `serif`, `monospace`, `arial`, `verdana`), `text_color` and `outline_color` (`#RRGGBB`, or `default` for the MPV profile's colour, which is the default; an explicit `#FFFFFF` or `#000000` applies under any profile), `outline` (`default`, `off`, `thin`, `medium`, `thick`), `shadow` (`default`, `off`, `soft`, `medium`, `strong`), `background` (`off` or `box`), `background_color` (default black), `background_opacity` (25–100 in steps of 5, default 75), `position_percent` (0–40 in steps of 5, default 0) and `apply_to_styled` (default false). Every field is validated on read: out-of-range numbers snap into range, and unknown or malformed values read as the default, so existing configs need no migration. QML changes one field with `setSubtitleAppearanceValue(key, value)` (camelCase key; invalid values change nothing) and restores the defaults with `resetSubtitleAppearance()`. `user_modified` (Q_PROPERTY `subtitleAppearanceUserModified`) records that the user changed the appearance in Bloom; until then `adoptSubtitleAppearance()` may take a Silo profile's appearance, and records its scope (`<connection>\n<profile>`) as `source_scope` (`subtitleAppearanceSourceScope()`; empty after a user change or reset). The appearance and `user_modified` are one per device, not per profile. `settings.playback.subtitle_appearance_sync` keeps `SubtitleAppearanceSync`'s state per scope across restarts: `write_pending` (a user change not yet written as that scope's device override) and `delete_pending` (a reset whose override removal has not reached the server), through `isSubtitleAppearanceWritePending`/`setSubtitleAppearanceWritePending` and `isSubtitleAppearanceDeletePending`/`setSubtitleAppearanceDeletePending`; an entry with neither is removed. A removal mark saves at once. User changes emit `subtitleAppearanceEdited` (a reset emits `subtitleAppearanceReset`), adoption only `subtitleAppearanceChanged`. Changes use the debounced save, a reset saves at once. See [playback](playback.md#subtitle-appearance).
- `playbackVolume` and `playbackMuted` persist the last playback volume/mute state across app restarts (`settings.playback.playback_volume`, `settings.playback.playback_muted`).
- `inputBindings` stores keyboard/controller binding overrides under `settings.input_bindings`; defaults live in `InputBindingManager` and omitted actions fall back to defaults. See [docs/input-bindings.md](input-bindings.md).
- `audioOutputDevice` is a Q_PROPERTY string stored per platform at `settings.playback.audio_output_devices.<windows|linux|macos>.device` (default `auto`). `auto` is canonicalized case-insensitively (so empty, `AUTO`, and `Auto` are treated as `auto`) and follows the system default output device; a specific value is an mpv audio-device id (e.g. `wasapi/{...}`). The read-only `audioOutputDeviceDescription` holds the label saved with it (`.description`), used to re-match an endpoint whose id changed. `setAudioOutputDeviceSelection(device, description)` writes both. Configs from before platform scoping keep using `settings.playback.audio_output_device` until a new choice is saved, which removes that key; no schema migration is needed. A missing device is never overwritten; playback resolves it to `auto` until it returns. See [Audio output](audio.md#output-device-selection).
- `audioExclusiveMode` is a Q_PROPERTY bool stored at `settings.playback.audio_exclusive_mode` (default `true`, also for existing configs without the key). Only WASAPI uses it; other drivers always get `audio-exclusive=no`. See [Audio output](audio.md#exclusive-mode-windows).
- `autoplayCountdownSeconds` drives the countdown shown before autoplay launches the next episode; the default is 10 seconds and disabling autoplay simply skips the timer.
- `stillWatchingEpisodeThreshold` is a Q_PROPERTY int stored at `settings.playback.still_watching_episodes`: how many episodes the Up Next countdown may start in a row with no user input before Up Next asks "Still watching?" instead. Choices are `0` (off), `2`, `3` (default, also for configs without the key), `4` and `5`; other values snap into that range. Configurable via Settings > Playback > Ask If I'm Still Watching. See [Still watching? and the sleep timer](playback.md).
- `sleepTimerDefault` is a Q_PROPERTY int stored at `settings.playback.sleep_timer_default`: the sleep timer each new playback starts with. `0` is off (default, also for configs without the key), `-1` is the end of the episode or movie, and `15`, `30`, `45`, `60`, `90` are minutes; unknown values read as off. Configurable via Settings > Playback > Default Sleep Timer; the timer can be changed during playback from the playback settings pop-out. Silo's `player.sleep_timer_default_minutes` is not read. Both settings need no schema migration.
- `mergeContinueWatchingWithNextUp` controls Home row grouping (default false): when false, in-progress movies and episodes render in a separate **Continue Watching** row above **Next Up**; when true they are merged back into **Next Up**.
- Home rows (Settings > Home > Home Rows), stored under `settings.ui.home`:
  - `nextUpRewatching` (`next_up_rewatching`, default false) also offers the next episode of series the viewer finished.
  - `nextUpCutoffDays` (`next_up_cutoff_days`, default 0) hides series not watched in that many days. The choices are 0 (off), 30, 90, 180, and 365; other stored values snap to the nearest choice.
  - Both apply to providers with `ProviderCapability::NextUpOptions` (Jellyfin `EnableRewatching` and `NextUpDateCutoff`). Silo applies its own Next Up rules, so Settings hides them there with a note. A change reloads Next Up.
  - `homeFavoritesRowEnabled` (`favorites_row_enabled`, default true) shows the Favorites row on Home for providers without a watchlist (Jellyfin). Settings hides it for Silo, which shows its watchlist instead. A change reloads the Home rows.
  - `homeRecommendationsEnabled` (`recommendations_enabled`, default true) shows Jellyfin's personalised movie rows ("Because you watched", "Starring", ...) on Home, below the Favorites row ("Show recommendations on Home"). It applies to providers with `ProviderCapability::MovieRecommendations`; Settings hides it for Silo, whose Home layout carries its own recommendation rows, with a note. Off removes the rows at once and sends no recommendation read; on reads them from the server again. Either change reloads the Home rows.
  - `homeWatchTonightEnabled` (`watch_tonight_enabled`, default true) shows Silo's Watch Tonight picks as the first row below Bloom's own shelves ("Watch Tonight row"). It applies to providers with `ProviderCapability::WatchTonight`; Settings hides it for Jellyfin, which has no such picks, with a note. Off removes the row at once and sends no Watch Tonight read; on reads it. Either change reloads the Home rows.
  - Existing configs without these keys read the defaults; no schema migration is needed.
  See [provider compatibility](provider-compatibility.md#jellyfin-home) and [Watch Tonight](provider-compatibility.md#watch-history-and-watch-tonight).
- Taste seeding: `isTasteSeedDone(scope)` / `setTasteSeedDone(scope, done)` (Q_INVOKABLE, signal `tasteSeedDoneChanged(scope)`) remember that the viewer finished or skipped the "pick a few titles you like" picker, or chose "Not now" on Home's Personalize Home prompt, or that the profile was found warm (it has favorites), for one scope (`"<connection>\n<profile>"`, `LibraryService::tasteSeedScope()`). They are stored as a string array at `settings.ui.home.taste_seed_done` (the key is removed when empty). A done scope stops the Home prompt and its one-card favorites read; Settings > About & Account > Personalize Recommendations still opens the picker. Like other connection-scoped state, entries survive removing and re-adding the same connection. An empty scope is never done; configs without the key have no done scopes, and no schema migration is needed. See [taste seeding](viewmodels.md#taste-seeding-view-models).
- `uiSoundsEnabled` / `uiSoundsVolume` keep the remote/keyboard navigation sounds available (default on at level 3) or let you mute them without touching the media volume slider.
- `performanceModeEnabled` allows the player backend to trim VRAM more aggressively when true (default false).
- `seerrBaseUrl` and `seerrApiKey` persist Seerr/Jellyseerr connection details (`settings.seerr.base_url`, `settings.seerr.api_key`).
- `externalSegmentProvidersEnabled` and `mediaSegmentProviderOrder` persist external intro/recap/credits provider settings under `settings.media_segments`. Defaults: enabled, provider order `["theintrodb", "introdb"]`. External provider reads are anonymous.

MPV profile management
- `settings.mpv_profiles` contains the base set of profiles (`Low Quality`, `Medium Quality`, `High Quality`, `ArtCNN`, `ArtCNN-Deband`, `nnedi3`, `nnedi3-deband`, plus any user-created profiles) and their structured options (hwdec, interpolation, Windows render API, extra args).
- `settings.default_profile` names the profile to use when no library/series override is present.
- `settings.connection_state.scopes.<connectionId>.library_profiles` and `.series_profiles` hold per-connection dictionaries keyed by provider library/series IDs. The `_local` scope preserves pre-login/test behavior without mixing it with authenticated connections.
- Playback requests may omit `libraryId` in direct-navigation contexts such as Home > Continue Watching / Next Up. QML should pass any known context but must not block playback waiting for a library id; `PlayerController` recovers episodic library context by resolving series ancestors to the top-level Jellyfin library (`CollectionFolder`) before starting mpv, then falls back to the default profile if no mapping is available.
- Config v21 renames the old built-in `Default` profile to `Medium Quality`, rewrites default/library/series assignments from `Default` to `Medium Quality`, removes `Default` as a built-in, and preserves user-modified old built-ins as custom backup profiles before installing canonical built-ins.
- Config v22 adds the protected `ArtCNN`, `ArtCNN-Deband`, `nnedi3`, and `nnedi3-deband` built-ins without changing existing default, library, or series assignments.
- Config v23 adds profile-level `hdr_metadata_mode` and `windows_10bit_output` fields. Missing fields default to `target` and `false`; canonical shader-heavy anime built-ins move to `windows_render_api=vulkan` unless the stored profile was customized.
- Config v24 adds startup buffering mode settings. `settings.playback.startup_buffering_mode` defaults to `normal`; config v29 moves optional per-library overrides under each `settings.connection_state.scopes.<connectionId>.library_startup_buffering_modes` dictionary. Valid values are `normal` and `remote-mount`; missing library entries use the global value.
- `settings.connection_state.scopes.<connectionId>.library_shelves` records the Silo libraries whose page opens on its curated shelves instead of the grid (`getLibraryShelvesShown` / `setLibraryShelvesShown`, set by the library page's Shelves toggle). Only `true` entries are stored, keyed by provider library ID; a missing entry opens the grid. It needs no migration.
- Config v25 adds OLED-safe screensaver settings under `settings.ui.screensaver`: `enabled` (default false), `mode` (default `libraryBackdrops`), and `timeout_seconds` (default 300).
- Config v27 adds `settings.input_bindings` with schema `1`, empty keyboard overrides, and empty gamepad overrides.
- Config v28 adds `settings.connections` schema `1`, migrates valid Jellyfin session metadata to a stable connection ID, and retains the legacy record only until credential migration succeeds.
- Config v29 adds `settings.connection_state` schema `1` and migrates MPV library/series assignments plus library startup-buffering overrides into the active connection scope so identical remote IDs cannot collide.
- Config v30 adds `settings.bloom_profiles` schema `1`. Migration creates one default `single` Bloom profile for the active connection (or sole saved connection), or an empty block when no connections exist. Deterministic UUIDv5 IDs keep retries idempotent. `settings.connections.active` is unchanged.
- Built-in profile behavior: `Low Quality` uses mpv `--profile=fast`; `Medium Quality` uses `--profile=high-quality`; `High Quality` uses `--profile=high-quality` plus bundled FSRCNNX, KrigBilateral, and SSimDownscaler GLSL shaders loaded from `~~/shaders/...`. The ArtCNN/nnedi3 profiles use `--profile=high-quality`, `--hwdec=no`, a single selected bundled shader, Gandhi Sans Bold subtitle styling from `~~/fonts`, and optional mpv deband tuning for the `-Deband` variants.
- Settings > MPV > Edit Profiles > Import Config creates a new profile from an existing `mpv.conf`. v1 imports only global top-level options before the first `[profile]` section and stores them as normalized `extra_args` entries (`--option=value` or `--option`) in `settings.mpv_profiles`; it never overwrites an existing profile.
- MPV profile import/save/load normalizes one surrounding quote pair from `--option=value` and stores common shader aliases (`--glsl-shader`, `--glsl-shader-append`, `--glsl-shaders`, `--glsl-shaders-append`) as ordered `--glsl-shaders-append=...` entries. On playback, Bloom emits a single `--glsl-shaders-clr` before the profile shader appends so multiple shaders load in profile order while replacing any inherited shader list.
- MPV profiles support `windows_render_api` for Windows embedded playback. Values are `auto`, `d3d11`, or `vulkan`; missing or unknown values load as `auto`. `auto` keeps mpv's render backend choice, `d3d11` forces `gpu-api=d3d11`/`gpu-context=d3d11`, and `vulkan` forces `gpu-api=vulkan`/`gpu-context=winvk`.
- MPV profiles support `hdr_metadata_mode` for HDR output metadata hints. Values are `target` and `source-dynamic`; missing or unknown values load as `target`. Bloom still applies `--target-colorspace-hint=auto` for HDR output, and only changes `--target-colorspace-hint-mode` from the profile when HDR output is active.
- MPV profiles support `windows_10bit_output` for Windows embedded D3D11 playback. When true and `windows_render_api=d3d11`, Bloom applies `d3d11-output-format=rgb10_a2`; Vulkan and auto render paths ignore the toggle.
- Custom MPV profiles can be renamed from Settings > MPV > Edit Profiles. Renaming preserves default, library, and series assignments; built-in profiles cannot be renamed or deleted.
- Import accepts `option=value`, `--option=value`, `option`, and `--option`. Blank lines and full-line `#` comments are ignored. Unsupported lines are skipped and profile sections are ignored in v1.
- Import and manual extra-arg saving filter options Bloom manages during playback so profiles cannot override backend/render plumbing. Filtered names include `config-dir`, `config`, `input-conf`, `include`, `script`, `script-opts`, `scripts`, `osc`, `no-osc`, arbitrary `profile` values other than safe built-ins (`fast`, `high-quality`), `fullscreen`, `wid`, `input-ipc-server`, `idle`, `vo`, `hwdec`, `gpu-context`, `gpu-api`, and `vulkan-*`, `d3d11-*`, `opengl-*`, `wayland-*`, `x11-*`.

When adding settings
- Update `ConfigManager.h` (Q_PROPERTY & signals).
- Implement getters/setters in `ConfigManager.cpp` that update the in-memory document and emit signals on change.
- Use immediate `save()` for identity, credentials/credential references, logout cleanup, or other state that must survive the next process boundary. Use `scheduleSave()` only for high-frequency UI/session values; destruction and application shutdown are guaranteed flush boundaries.
- Update docs (this file) and add UI controls in `SettingsScreen.qml` where appropriate.

Logging settings
- `settings.logging.level` controls file/console verbosity. Valid values: `info` (default), `debug`, `quiet`. Default `info` suppresses uncategorized `qDebug()` spam (for example view-model cache traces) and disables debug output for noisy Qt categories such as `bloom.imagecache` and `bloom.library`.
- Default `info` level silences routine **image** (`bloom.imagecache`), **library cache** (`bloom.viewmodels`, `bloom.librarycache`, `bloom.cache`), and **playback trace** noise while keeping **all warnings and errors** (including image load failures).
- `settings.logging.qt_rules` optional Qt logging category rules (newline-separated) appended to Bloom defaults. Use for targeted diagnostics, for example `bloom.imagecache.debug=true`. The `QT_LOGGING_RULES` environment variable is still honored by Qt before startup.
- Pass `--verbose` / `-v` on the command line to force full debug logging for one session (overrides `settings.logging.level`).
- **Settings UI:** Settings → About & Account → **Log Level** (same section as updates). Changes apply immediately without restart.


### Logging categories (for `qt_rules`)

At the default `info` level, Bloom applies filter rules in `src/utils/LoggingConfig.cpp` (`LoggingConfig::defaultQtRules()`). The table below lists every category used in the codebase. **Warnings and errors are never filtered** for any category.

| Category | Purpose | Routine output hidden at `info` |
|----------|---------|----------------------------------|
| `bloom.imagecache` | Poster/backdrop disk + memory image cache | debug, info |
| `bloom.viewmodels` | Library/series/movie view-model cache & SWR | debug, info |
| `bloom.librarycache` | SQLite library list cache | debug, info |
| `bloom.cache` | Detail-view JSON cache files | debug, info |
| `bloom.library` | Jellyfin library API requests | debug, info |
| `bloom.auth` | Login, session, keychain | debug |
| `bloom.discovery` | Local-network server discovery (mDNS, Jellyfin broadcast) | debug |
| `bloom.config` | Config load/save | debug |
| `bloom.app` | Application startup / service wiring | debug |
| `bloom.ui` | Fonts, responsive layout | debug |
| `bloom.ui.scenegraph` | Qt Quick scene graph diagnostics | debug |
| `bloom.playback` | Playback controller | debug |
| `bloom.playback.ipc` | mpv JSON IPC traffic | debug |
| `bloom.playback.trickplay` | Trickplay tile processing | debug |
| `bloom.playback.trace` | Playback state-machine trace | debug, info |
| `bloom.playback.displaytrace` | Display refresh rate / HDR switching | debug |
| `bloom.playback.backend.linux.libmpv` | Embedded libmpv on Linux | debug |
| `bloom.playback.backend.windows.libmpv` | Embedded libmpv on Windows | debug |
| `bloom.playback.backend.factory` | Player backend selection | debug |
| `bloom.playback.backend.*` | Wildcard for all backend categories | debug |
| `bloom.gpu.trim` | GPU memory trimming | debug |
| `bloom.mediaSegments` | Intro/credits segment providers | debug |
| `jellyfin.network` | Shared Jellyfin network types/helpers | debug |
| `bloom.test` | Test mode / mock services | debug |

Example — debug image cache only:

```json
"qt_rules": "bloom.imagecache.debug=true\nbloom.imagecache.info=true"
```

Cache settings
- `settings.cache.image_cache_size_mb` controls the disk image cache size in megabytes. Default 500; minimum enforced at 50MB; config-only (no UI).
- `settings.cache.rounded_image_mode` controls how rounded thumbnails are generated and cached. Defaults to `auto` (platform decides); you can force `always` (preprocess every image) or `never`.
- `settings.cache.rounded_preprocess_enabled` toggles whether rounded thumbnails are created ahead of time; keep it true for smooth UI animations or turn it off if caching takes too much work on low-end devices.

UI settings
- `settings.ui.theme` (Q_PROPERTY `theme`): Base visual theme. Built-ins are `Jellyfin`, `Rosé Pine`, and `Catppuccin`; default `Jellyfin`.
- `settings.ui.theme_flavor` (Q_PROPERTY `themeFlavor`): Optional lowercase flavor ID for themes that expose a Flavor control. Catppuccin defaults to `mocha`; Rosé Pine defaults to `main`; themes without flavors use an empty string.
- `settings.ui.theme_color_scheme` (Q_PROPERTY `themeColorScheme`): Optional lowercase accent/color-scheme ID for themes that expose a Color Scheme control. Existing Jellyfin installs migrate to `blue`; Catppuccin defaults to `mauve`.
- `settings.ui.layout_mode`: Which interface Bloom shows: `tenFoot` (TV, remote and controller) or `desktop` (mouse and keyboard). Default `tenFoot`, also for existing configs without the key and for unknown values. Rust app only; the Qt app ignores it and keeps it.
- `settings.ui.onboarding_completed`: Whether the first-run screens are done. The key is written only when the user finishes or skips them. While it is missing, it counts as true if any server connection is saved (signed in or not) and false otherwise, so existing users never see onboarding. Adding the first server flips a missing key to true, so the app reads it once at startup. Rust app only.
- `settings.ui.launch_in_fullscreen` (Q_PROPERTY `launchInFullscreen`): When true, the application starts in fullscreen mode. Default true; configurable via Settings > Display > Launch in Fullscreen.
- `settings.ui.backdrop_rotation_interval`: Backdrop rotation interval in milliseconds. Default 30000 (30 seconds).
- `settings.ui.ui_animations_enabled` (Q_PROPERTY `uiAnimationsEnabled`): Toggle the QML transition/animation flourishes for keyboard/remote navigation; defaults to true but can be toggled to reduce GPU load.
- `settings.ui.server_poster_badges_enabled` (Q_PROPERTY `serverPosterBadgesEnabled`): Show the poster badges each Silo profile chooses. Defaults to true, also for existing configs without the key. Configurable via Settings > Display > Silo Poster Badges, which appears only when a saved connection is a Silo server. See [poster badges](poster-badges.md).
- `settings.ui.screensaver.enabled` (Q_PROPERTY `screensaverEnabled`): Enables the in-app OLED-safe screensaver. Default false.
- `settings.ui.screensaver.mode` (Q_PROPERTY `screensaverMode`): `libraryBackdrops`, `bouncingLogo`, or `black`. Default `libraryBackdrops`.
- `settings.ui.screensaver.timeout_seconds` (Q_PROPERTY `screensaverTimeoutSeconds`): Inactivity timeout before activation. Default 300 seconds; Settings > Display edits it in minutes.
- Screensaver debug override: set `BLOOM_SCREENSAVER_DEBUG=1` to force-enable for one run without persisting, and optionally set `BLOOM_SCREENSAVER_DEBUG_TIMEOUT_MS=3000` or another positive millisecond value for fast testing.

Update settings
- `settings.updates.channel` (Q_PROPERTY `updateChannel`): Update track to query. Valid values are `stable` and `dev`. Default `stable`.
- `settings.updates.auto_check_enabled` (Q_PROPERTY `autoUpdateCheckEnabled`): Whether Bloom checks for updates automatically at startup. Default false; manual checks remain available from Settings > Updates.
- `settings.updates.last_check_at` (Q_PROPERTY `lastUpdateCheckAt`): UTC ISO-8601 timestamp of the last successful manifest check. Empty means Bloom has never checked.
- `settings.updates.skipped_update_version` (Q_PROPERTY `skippedUpdateVersion`): Stores the last dismissed startup-popup marker so the same update is not re-prompted on every launch.

Display settings
- `settings.manualDpiScaleOverride` (Q_PROPERTY `manualDpiScaleOverride`): Manual DPI scale multiplier applied to automatic DPI detection. Range: 0.5 to 2.0. Default: 1.0 (automatic, no override).
  - Values below 1.0 decrease content size (e.g., 0.8 = 20% smaller)
  - Values above 1.0 increase content size (e.g., 1.2 = 20% larger)
  - Useful for fine-tuning content size on high-DPI displays (4K@300% scaling), unusual display configurations, or accessibility needs
  - Configurable via Settings > Display > Content Scale Override slider
  - The final DPI scale is calculated as: `baseScale * manualDpiScaleOverride`, where baseScale is determined by screen resolution and device pixel ratio

Video settings
- `settings.video.enable_framerate_matching` (Q_PROPERTY `enableFramerateMatching`): When true, automatically switches the display refresh rate to match the video content framerate. Default: false. Configurable via Settings > Video > Enable Framerate Matching.
- `settings.video.skip_refresh_rate_on_compatible_multiple` (Q_PROPERTY `skipRefreshRateOnCompatibleMultiple`): When true, Bloom will skip the refresh rate switch if the current display refresh rate is already an integer multiple of the video framerate (for example 120Hz with 23.976/24fps content). When false, Bloom will attempt to switch to the exact video framerate, though `DisplayManager::setRefreshRateAsync` still skips switching when the current rate already matches the target within a tight tolerance. On Windows, integer-reported fractional modes are matched by family (23Hz for 23.976, 29Hz for 29.97, 59Hz for 59.94) so true 24/30/60Hz modes are not mistaken for fractional targets. Default: false. Configurable via Settings > Video > Skip switch when refresh rate is already a multiple.
- `settings.video.framerate_match_delay` (Q_PROPERTY `framerateMatchDelay`): Seconds to wait after switching refresh rate before starting playback. Range: 0-5 seconds. Default: 1 second.
  - This delay allows the display and GPU to stabilize after the mode switch, preventing dropped frames that can occur if playback starts immediately
  - The delay is only applied when a real refresh-rate mode switch was performed
  - Especially important on Windows where display mode changes can be asynchronous
  - Set to 0 to disable the delay (not recommended if experiencing dropped frames)
  - Configurable via Settings > Video > Refresh Rate Switch Delay slider (always visible; disabled/grayed out when Framerate Matching is off, interactive only when enabled)
  - When Bloom performs or confirms an exact refresh-rate match, mpv is started with an explicit `--display-fps` and `--video-sync=display-resample` override so fractional modes reported by the OS as integer 23/29/59Hz are paced as 23.976/29.97/59.94Hz.
- `settings.video.enable_hdr` (Q_PROPERTY `enableHDR`): Master HDR switch. Default: false. Configurable via Settings > Video > Enable HDR.
  - When false, Bloom keeps output in SDR and locally tone-maps detected HDR/Dolby Vision content through mpv/libplacebo.
  - When true, Bloom defaults to match-content behavior: SDR items stay SDR, and HDR-capable items attempt HDR display output.
  - HDR-specific mpv arguments are applied only when the current item is detected as HDR content (not for SDR items).
  - For HDR content, Bloom waits briefly for the HDR mode switch to settle before applying framerate matching. This avoids some Windows/TV/GPU combinations reverting to 60Hz after HDR is enabled.
  - Bloom also snapshots the pre-HDR refresh rate and uses it as the restore target when playback ends.
  - This pre-HDR restore path is applied even when framerate matching is disabled.
- `settings.video.hdr_output_mode` (Q_PROPERTY `hdrOutputMode`): HDR output policy. Default: `match-content`. Configurable via Settings > Video > Advanced > HDR Output Mode.
  - `match-content`: SDR in SDR, HDR in HDR when supported.
  - `tone-map-to-sdr`: force local SDR output for HDR/Dolby Vision content.
  - `force-hdr-experimental`: force HDR output hints for validation/debugging. On Linux mpv then sends HDR even to a screen that denies it.
  - Windows embedded libmpv preserves these output decisions while allowing per-profile `windows_render_api` selection; unsafe raw render-context overrides such as `gpu-api`, `gpu-context`, `vulkan-*`, and `d3d11-*` are filtered.
- `settings.video.dolby_vision_fallback_mode` (Q_PROPERTY `dolbyVisionFallbackMode`): Dolby Vision fallback policy. Default: `prefer-compatible-hdr`. Configurable via Settings > Video > HDR > Dolby Vision without HDR10. It is about profiles without an HDR10 or HLG picture beneath them, such as 5; the Qt app treats the default differently, as noted.
  - `prefer-compatible-hdr`: send them as HDR10, which mpv makes from the RPU. The Qt app tone-maps them to SDR.
  - `tone-map-unsupported`: tone-map them to SDR.
  - `experimental-direct-play`: means the same as the default and is no longer offered. Only the Qt app tells them apart.
- `settings.video.linux_refresh_rate_command`, `settings.video.linux_hdr_command`, and `settings.video.windows_custom_hdr_command` store the optional OS-specific commands that Bloom executes when switching refresh rate or HDR modes; leave them blank to let Bloom ask the desktop itself ([which desktops](linux-hdr.md)), or specify custom commands for your display hardware. A command goes first; each of the two is decided on its own. Commands are asynchronous, have a 5-second deadline, and have bounded output capture; a newer display request cancels the older generation.
# Hero banner

Home hero settings are stored under `settings.ui.hero_banner`: `enabled`, `source`, `max_items`,
`auto_cycle_enabled`, `auto_cycle_interval`, `backdrop_sync_enabled`, `hidden_item_types`,
`library_unwatched_only`, `library_ids`, `logo_placement`, `info_placement`, and
`episode_synopsis_enabled`. Item count is clamped to 1–25 and the interval to 3,000–120,000
milliseconds. An empty `library_ids` list means all libraries. Placement values are normalized
camelCase strings (`bottomLeft`, `topRight`, `center`, `centerLarge` for logo only); unknown values
fall back to `bottomLeft`. `episode_synopsis_enabled` defaults to false, so episode hero items use
series synopsis text unless episode synopsis display is explicitly enabled.

## Audio passthrough

`settings.playback.audio_passthrough_mode` accepts `auto`, `disabled` or `custom`.
The default is `auto`. `audio_passthrough_codecs` stores the Custom allowlist.
Settings show named Dolby and DTS formats. See [Audio output](audio.md) for
capability detection, PCM fallback and diagnostics. Existing configurations use
Auto without a migration. Bloom applies the selected audio plan after mpv profile
arguments. Use the Audio Passthrough controls to change encoded transport.
