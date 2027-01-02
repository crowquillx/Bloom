//! Every plain setting: its key, default, range and what it means.

use super::{Config, Save};
use crate::json::{at, int, map, object_mut, put, text, texts};
use crate::language::track_language;
use crate::logging::LogLevel;
use bloom_models::{AudioPassthroughMode, AudioPreferences};
use serde_json::{Value, json};

/// What [`Config::changes`] reports.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Setting {
    CompletionThreshold, SkipButtonAutoHideSeconds, AudioDelay, AudioOutputDevice, AudioExclusiveMode, AudioPassthrough,
    PlaybackVolume, PlaybackMuted, AutoplayNextEpisode, MergeContinueWatching, AutoplayCountdownSeconds, AutoSkipIntro,
    AutoSkipOutro, DefaultAudioTrack, DefaultSubtitleTrack, UseServerTrackPreferences, PlayerBackend, PlaybackCacheSize,
    AutoRecoverPlayback, StartupBufferingMode, LibraryStartupBufferingModes, VersionPreference, StillWatchingEpisodes,
    SleepTimerDefault, SubtitleAppearance,
    /// The user changed how subtitles look, as opposed to a server's look being adopted.
    SubtitleAppearanceEdited,
    SubtitleAppearanceReset,
    ServerTrickplay, LocalSeekPreviews, ThemeSongVolume, ThemeSongLoop, UiSounds, UiSoundsVolume, PerformanceMode,
    FramerateMatching, SkipRefreshRateOnCompatibleMultiple, FramerateMatchDelay, Hdr, HdrOutputMode, DolbyVisionFallback,
    LinuxRefreshRateCommand, LinuxHdrCommand, WindowsCustomHdrCommand,
    LayoutMode, OnboardingCompleted, BackdropRotationInterval, LaunchInFullscreen, UiAnimations, ServerPosterBadges, Theme,
    ThemeFlavor, ThemeColorScheme, ManualDpiScale, NextUpRewatching, NextUpCutoffDays, HomeFavoritesRow, HomeRecommendations,
    HomeWatchTonight,
    /// Holds the connection scope.
    TasteSeedDone(String),
    HeroEnabled, HeroSource, HeroMaxItems, HeroAutoCycle, HeroAutoCycleInterval, HeroBackdropSync, HeroHiddenItemTypes,
    HeroLibraryUnwatchedOnly, HeroLibraryIds, HeroLogoPlacement, HeroInfoPlacement, HeroEpisodeSynopsis,
    ScreensaverEnabled, ScreensaverMode, ScreensaverTimeout,
    ImageCacheSize, RoundedImageMode, RoundedImagePreprocess, MdbListApiKey, SeerrBaseUrl, SeerrApiKey,
    ExternalSegmentProviders, SegmentProviderOrder, UpdateChannel, AutoUpdateCheck, LastUpdateCheck, SkippedUpdateVersion,
    LogLevel, InputBindings,
    /// The saved servers, or which one is active.
    Connections,
    /// Who is signed in where.
    Session,
    MpvProfiles, DefaultMpvProfile, LibraryProfiles, SeriesProfiles, LibraryShelves,
}

text_enum! {
    /// Which interface Bloom shows.
    LayoutMode, default TenFoot { TenFoot = "tenFoot", Desktop = "desktop" }
}

/// Formats the user can choose to send undecoded.
pub const PASSTHROUGH_CODECS: [&str; 5] = ["ac3", "eac3", "truehd", "dts", "dts-hd"];

text_enum! {
    PlayerBackend { ExternalMpv = "external-mpv-ipc", LinuxLibmpv = "linux-libmpv-opengl", WindowsLibmpv = "win-libmpv" }
}

text_enum! {
    StartupBufferingMode, default Normal { Normal = "normal", RemoteMount = "remote-mount" | "remote_mount" | "remote" }
}

text_enum! {
    /// Which file plays when a title has several.
    VersionPreference, default HighestQuality { HighestQuality = "highest-quality", Smallest = "smallest", Ask = "ask" }
}

text_enum! {
    HdrOutputMode, default MatchContent {
        MatchContent = "match-content",
        ToneMapToSdr = "tone-map-to-sdr" | "tonemaptosdr" | "tone_map_to_sdr",
        ForceHdr = "force-hdr-experimental" | "forcehdrexperimental" | "force_hdr_experimental",
    }
}

text_enum! {
    DolbyVisionFallback, default PreferCompatibleHdr {
        PreferCompatibleHdr = "prefer-compatible-hdr",
        ToneMapUnsupported = "tone-map-unsupported" | "tonemapunsupported" | "tone_map_unsupported",
        DirectPlay = "experimental-direct-play" | "experimentaldirectplay" | "experimental_direct_play",
    }
}

text_enum! {
    HeroSource, default RecentlyAdded {
        RecentlyAdded = "recentlyAdded",
        ContinueWatching = "continueWatching" | "continue" | "continue-watching",
        UpNext = "upNext" | "up-next" | "nextup" | "next-up",
        Library = "library" | "from-library",
        Mixed = "mixed",
    }
}

text_enum! {
    /// Where a hero puts its logo or text.
    HeroPlacement, default BottomLeft {
        TopLeft = "topLeft", TopCenter = "topCenter", TopRight = "topRight", Center = "center",
        BottomLeft = "bottomLeft", BottomCenter = "bottomCenter", BottomRight = "bottomRight",
        /// For the logo only.
        CenterLarge = "centerLarge" | "largeCenter",
    }
}

text_enum! {
    ScreensaverMode, default LibraryBackdrops {
        LibraryBackdrops = "libraryBackdrops", BouncingLogo = "bouncingLogo", Black = "black",
    }
}

text_enum! {
    /// Who rounds artwork corners: the renderer, or the image cache beforehand.
    RoundedImageMode, default Auto { Auto = "auto", Shader = "shader", Prerender = "prerender" }
}

text_enum! {
    UpdateChannel, default Stable { Stable = "stable", Dev = "dev" }
}

/// Which track plays when nothing more specific was chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackSelection {
    /// The server's choice.
    #[default]
    ServerDefault,
    /// The file's default flag.
    FileDefault,
    /// Subtitles only.
    Off,
    /// Subtitles only: forced ones.
    Forced,
    /// One of [`crate::language::TRACK_LANGUAGES`].
    Language(&'static str),
}

impl TrackSelection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ServerDefault => "jellyfin-default",
            Self::FileDefault => "file-default",
            Self::Off => "off",
            Self::Forced => "forced",
            Self::Language(code) => code,
        }
    }

    pub fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "file-default" => Self::FileDefault,
            "off" => Self::Off,
            "forced" => Self::Forced,
            other => track_language(other).map_or(Self::ServerDefault, Self::Language),
        }
    }

    fn for_audio(self) -> Self { if matches!(self, Self::Off | Self::Forced) { Self::ServerDefault } else { self } }
}

impl From<TrackSelection> for Value { fn from(selection: TrackSelection) -> Self { selection.as_str().into() } }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SleepTimer { #[default] Off, Minutes(i32), EndOfEpisode }

impl SleepTimer {
    pub const CHOICES: [Self; 7] =
        [Self::Off, Self::Minutes(15), Self::Minutes(30), Self::Minutes(45), Self::Minutes(60), Self::Minutes(90), Self::EndOfEpisode];

    fn stored(self) -> i32 { match self { Self::Off => 0, Self::Minutes(minutes) => minutes, Self::EndOfEpisode => -1 } }
    fn from_stored(value: i32) -> Self { Self::CHOICES.into_iter().find(|choice| choice.stored() == value).unwrap_or_default() }
}

/// The saved output device. mpv resolves `auto` itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioOutput {
    /// mpv's name, or `auto`.
    pub device: String,
    /// The device's label when it was chosen, to find it again under a new id.
    pub description: String,
}

macro_rules! flags {
    ($($(#[$doc:meta])* $get:ident, $set:ident: [$($key:literal),+] = $default:literal => $setting:ident;)+) => {
        impl Config { $(
            $(#[$doc])*
            pub fn $get(&self) -> bool { self.read(|settings| at(settings, &[$($key),+]).as_bool().unwrap_or($default)) }
            pub fn $set(&self, on: bool) {
                self.store(&[$($key),+], on, |value| value.as_bool().unwrap_or($default), Save::Now, Setting::$setting);
            }
        )+ }
    };
}

/// Integers, brought into range when read and when set.
macro_rules! numbers {
    ($($(#[$doc:meta])* $get:ident, $set:ident: [$($key:literal),+] = $default:literal, $fit:expr, $save:ident => $setting:ident;)+) => {
        impl Config { $(
            $(#[$doc])*
            pub fn $get(&self) -> i32 {
                let fit: fn(i32) -> i32 = $fit;
                self.read(|settings| fit(int(at(settings, &[$($key),+])).unwrap_or($default)))
            }
            pub fn $set(&self, value: i32) {
                let fit: fn(i32) -> i32 = $fit;
                self.store(&[$($key),+], fit(value), |value| fit(int(value).unwrap_or($default)), Save::$save, Setting::$setting);
            }
        )+ }
    };
}

macro_rules! choices {
    ($($(#[$doc:meta])* $get:ident, $set:ident: $kind:ident [$($key:literal),+] => $setting:ident;)+) => {
        impl Config { $(
            $(#[$doc])*
            pub fn $get(&self) -> $kind { self.read(|settings| $kind::from_name(text(at(settings, &[$($key),+]))).unwrap_or_default()) }
            pub fn $set(&self, choice: $kind) {
                self.store(&[$($key),+], choice.as_str(), |value| $kind::from_name(text(value)).unwrap_or_default().as_str(), Save::Now, Setting::$setting);
            }
        )+ }
    };
}

/// Text, trimmed.
macro_rules! strings {
    ($($(#[$doc:meta])* $get:ident, $set:ident: [$($key:literal),+] => $setting:ident;)+) => {
        impl Config { $(
            $(#[$doc])*
            pub fn $get(&self) -> String { self.read(|settings| text(at(settings, &[$($key),+])).trim().to_owned()) }
            pub fn $set(&self, value: &str) {
                self.store(&[$($key),+], value.trim().to_owned(), |value| text(value).trim().to_owned(), Save::Now, Setting::$setting);
            }
        )+ }
    };
}

flags! {
    /// WASAPI only; every other driver shares the device.
    audio_exclusive_mode, set_audio_exclusive_mode: ["playback", "audio_exclusive_mode"] = true => AudioExclusiveMode;
    playback_muted, set_playback_muted: ["playback", "playback_muted"] = false => PlaybackMuted;
    autoplay_next_episode, set_autoplay_next_episode: ["playback", "autoplay_next_episode"] = true => AutoplayNextEpisode;
    merge_continue_watching_with_next_up, set_merge_continue_watching_with_next_up:
        ["playback", "merge_continue_watching_with_next_up"] = false => MergeContinueWatching;
    auto_skip_intro, set_auto_skip_intro: ["playback", "auto_skip_intro"] = false => AutoSkipIntro;
    auto_skip_outro, set_auto_skip_outro: ["playback", "auto_skip_outro"] = false => AutoSkipOutro;
    use_server_track_preferences, set_use_server_track_preferences:
        ["playback", "use_server_track_preferences"] = true => UseServerTrackPreferences;
    auto_recover_playback, set_auto_recover_playback: ["playback", "auto_recover_playback"] = true => AutoRecoverPlayback;
    server_trickplay_enabled, set_server_trickplay_enabled: ["playback", "server_trickplay_enabled"] = true => ServerTrickplay;
    local_seek_previews_enabled, set_local_seek_previews_enabled:
        ["playback", "local_seek_previews_enabled"] = true => LocalSeekPreviews;
    theme_song_loop, set_theme_song_loop: ["playback", "theme_song_loop"] = false => ThemeSongLoop;
    ui_sounds_enabled, set_ui_sounds_enabled: ["playback", "ui_sounds_enabled"] = true => UiSounds;
    /// Keeps fewer images in memory.
    performance_mode_enabled, set_performance_mode_enabled: ["playback", "performance_mode_enabled"] = false => PerformanceMode;

    framerate_matching_enabled, set_framerate_matching_enabled: ["video", "enable_framerate_matching"] = false => FramerateMatching;
    /// Leaves the display alone when its rate is already a whole multiple of the video's.
    skip_refresh_rate_on_compatible_multiple, set_skip_refresh_rate_on_compatible_multiple:
        ["video", "skip_refresh_rate_on_compatible_multiple"] = false => SkipRefreshRateOnCompatibleMultiple;
    hdr_enabled, set_hdr_enabled: ["video", "enable_hdr"] = false => Hdr;

    ui_animations_enabled, set_ui_animations_enabled: ["ui", "ui_animations_enabled"] = true => UiAnimations;
    server_poster_badges_enabled, set_server_poster_badges_enabled: ["ui", "server_poster_badges_enabled"] = true => ServerPosterBadges;
    next_up_rewatching, set_next_up_rewatching: ["ui", "home", "next_up_rewatching"] = false => NextUpRewatching;
    home_favorites_row_enabled, set_home_favorites_row_enabled: ["ui", "home", "favorites_row_enabled"] = true => HomeFavoritesRow;
    home_recommendations_enabled, set_home_recommendations_enabled:
        ["ui", "home", "recommendations_enabled"] = true => HomeRecommendations;
    home_watch_tonight_enabled, set_home_watch_tonight_enabled: ["ui", "home", "watch_tonight_enabled"] = true => HomeWatchTonight;
    hero_enabled, set_hero_enabled: ["ui", "hero_banner", "enabled"] = true => HeroEnabled;
    hero_auto_cycle_enabled, set_hero_auto_cycle_enabled: ["ui", "hero_banner", "auto_cycle_enabled"] = true => HeroAutoCycle;
    hero_backdrop_sync_enabled, set_hero_backdrop_sync_enabled:
        ["ui", "hero_banner", "backdrop_sync_enabled"] = true => HeroBackdropSync;
    hero_library_unwatched_only, set_hero_library_unwatched_only:
        ["ui", "hero_banner", "library_unwatched_only"] = false => HeroLibraryUnwatchedOnly;
    hero_episode_synopsis_enabled, set_hero_episode_synopsis_enabled:
        ["ui", "hero_banner", "episode_synopsis_enabled"] = false => HeroEpisodeSynopsis;
    screensaver_enabled, set_screensaver_enabled: ["ui", "screensaver", "enabled"] = false => ScreensaverEnabled;

    external_segment_providers_enabled, set_external_segment_providers_enabled:
        ["media_segments", "external_providers_enabled"] = true => ExternalSegmentProviders;
    auto_update_check_enabled, set_auto_update_check_enabled: ["updates", "auto_check_enabled"] = false => AutoUpdateCheck;
}

numbers! {
    /// Percent watched that counts as played.
    completion_threshold, set_completion_threshold: ["playback", "completion_threshold"] = 90, |n| n, Later => CompletionThreshold;
    skip_button_auto_hide_seconds, set_skip_button_auto_hide_seconds:
        ["playback", "skip_button_auto_hide_seconds"] = 6, |n| n.clamp(0, 120), Now => SkipButtonAutoHideSeconds;
    /// Milliseconds.
    audio_delay, set_audio_delay: ["playback", "audio_delay"] = 0, |n| n, Later => AudioDelay;
    /// Percent.
    playback_volume, set_playback_volume: ["playback", "playback_volume"] = 100, |n| n.clamp(0, 200), Later => PlaybackVolume;
    /// Steps of five.
    autoplay_countdown_seconds, set_autoplay_countdown_seconds:
        ["playback", "autoplay_countdown_seconds"] = 10, |n| (n.clamp(5, 30) + 2) / 5 * 5, Now => AutoplayCountdownSeconds;
    playback_cache_size_mb, set_playback_cache_size_mb:
        ["playback", "playback_cache_size_mb"] = 500, |n| n.clamp(50, 2048), Now => PlaybackCacheSize;
    /// Episodes in a row before Bloom asks. Zero never asks.
    still_watching_episodes, set_still_watching_episodes:
        ["playback", "still_watching_episodes"] = 3, |n| if n <= 0 { 0 } else { n.clamp(2, 5) }, Now => StillWatchingEpisodes;
    /// Zero is off, four is loudest.
    theme_song_volume, set_theme_song_volume: ["playback", "theme_song_volume"] = 0, |n| n.clamp(0, 4), Later => ThemeSongVolume;
    ui_sounds_volume, set_ui_sounds_volume: ["playback", "ui_sounds_volume"] = 3, |n| n.clamp(0, 4), Later => UiSoundsVolume;
    /// Seconds to wait after a refresh rate switch.
    framerate_match_delay, set_framerate_match_delay: ["video", "framerate_match_delay"] = 1, |n| n.clamp(0, 5), Now => FramerateMatchDelay;
    /// Milliseconds.
    backdrop_rotation_interval, set_backdrop_rotation_interval:
        ["ui", "backdrop_rotation_interval"] = 30000, |n| n, Later => BackdropRotationInterval;
    /// Zero keeps everything; other values go to the nearest choice.
    next_up_cutoff_days, set_next_up_cutoff_days: ["ui", "home", "next_up_cutoff_days"] = 0, nearest_cutoff, Now => NextUpCutoffDays;
    hero_max_items, set_hero_max_items: ["ui", "hero_banner", "max_items"] = 10, |n| n.clamp(1, 25), Now => HeroMaxItems;
    /// Milliseconds.
    hero_auto_cycle_interval, set_hero_auto_cycle_interval:
        ["ui", "hero_banner", "auto_cycle_interval"] = 10000, |n| n.clamp(3000, 120000), Now => HeroAutoCycleInterval;
    screensaver_timeout_seconds, set_screensaver_timeout_seconds:
        ["ui", "screensaver", "timeout_seconds"] = 300, |n| n.clamp(15, 86400), Now => ScreensaverTimeout;
    image_cache_size_mb, set_image_cache_size_mb: ["cache", "image_cache_size_mb"] = 500, |n| n.max(50), Now => ImageCacheSize;
}

/// The first of equally near choices wins.
fn nearest_cutoff(days: i32) -> i32 { [0, 30, 90, 180, 365].into_iter().min_by_key(|choice| (choice - days.max(0)).abs()).unwrap_or(0) }

choices! {
    layout_mode, set_layout_mode: LayoutMode ["ui", "layout_mode"] => LayoutMode;
    audio_passthrough_mode, set_audio_passthrough_mode: AudioPassthroughMode ["playback", "audio_passthrough_mode"] => AudioPassthrough;
    startup_buffering_mode, set_startup_buffering_mode: StartupBufferingMode ["playback", "startup_buffering_mode"] => StartupBufferingMode;
    version_preference, set_version_preference: VersionPreference ["playback", "version_preference"] => VersionPreference;
    hdr_output_mode, set_hdr_output_mode: HdrOutputMode ["video", "hdr_output_mode"] => HdrOutputMode;
    dolby_vision_fallback, set_dolby_vision_fallback: DolbyVisionFallback ["video", "dolby_vision_fallback_mode"] => DolbyVisionFallback;
    hero_source, set_hero_source: HeroSource ["ui", "hero_banner", "source"] => HeroSource;
    screensaver_mode, set_screensaver_mode: ScreensaverMode ["ui", "screensaver", "mode"] => ScreensaverMode;
    update_channel, set_update_channel: UpdateChannel ["updates", "channel"] => UpdateChannel;
    log_level, set_log_level: LogLevel ["logging", "level"] => LogLevel;
}

strings! {
    linux_refresh_rate_command, set_linux_refresh_rate_command: ["video", "linux_refresh_rate_command"] => LinuxRefreshRateCommand;
    linux_hdr_command, set_linux_hdr_command: ["video", "linux_hdr_command"] => LinuxHdrCommand;
    windows_custom_hdr_command, set_windows_custom_hdr_command: ["video", "windows_custom_hdr_command"] => WindowsCustomHdrCommand;
    /// A secret: never log it.
    mdblist_api_key, set_mdblist_api_key: ["mdblist", "api_key"] => MdbListApiKey;
    /// A secret: never log it.
    seerr_api_key, set_seerr_api_key: ["seerr", "api_key"] => SeerrApiKey;
    /// ISO 8601, or empty.
    last_update_check_at, set_last_update_check_at: ["updates", "last_check_at"] => LastUpdateCheck;
    skipped_update_version, set_skipped_update_version: ["updates", "skipped_update_version"] => SkippedUpdateVersion;
}

/// The settings with a rule of their own.
impl Config {
    /// True once the user has been through the first-run screens. An installation from before
    /// those existed counts as done when it has a saved server. Adding the first server flips
    /// that, so read this once at startup, not while the screens are up.
    pub fn onboarding_completed(&self) -> bool {
        self.read(|settings| at(settings, &["ui", "onboarding_completed"]).as_bool()).unwrap_or_else(|| !self.connections().is_empty())
    }

    pub fn set_onboarding_completed(&self, done: bool) {
        self.store(&["ui", "onboarding_completed"], Value::Bool(done), Value::clone, Save::Now, Setting::OnboardingCompleted);
    }

    /// Configurations from before the user could choose hold a value nobody chose, so it only
    /// counts next to `launch_in_fullscreen_user_set`.
    pub fn launch_in_fullscreen(&self) -> bool {
        self.read(|settings| {
            let ui = at(settings, &["ui"]);
            ui.get("launch_in_fullscreen_user_set").is_none() || at(ui, &["launch_in_fullscreen"]).as_bool().unwrap_or(true)
        })
    }

    pub fn set_launch_in_fullscreen(&self, on: bool) {
        if on == self.launch_in_fullscreen() { return; }
        self.edit(Save::Now, |settings| {
            put(settings, &["ui", "launch_in_fullscreen"], on.into());
            put(settings, &["ui", "launch_in_fullscreen_user_set"], true.into());
            vec![Setting::LaunchInFullscreen]
        });
    }

    pub fn theme(&self) -> String { self.read(|settings| at(settings, &["ui", "theme"]).as_str().unwrap_or("Jellyfin").to_owned()) }

    pub fn set_theme(&self, theme: &str) {
        self.store(&["ui", "theme"], theme.to_owned(), |value| value.as_str().unwrap_or("Jellyfin").to_owned(), Save::Now, Setting::Theme);
    }

    /// Lowercase; empty for the theme's own.
    pub fn theme_flavor(&self) -> String { self.read(|settings| lower(at(settings, &["ui", "theme_flavor"]))) }

    /// An empty flavor changes nothing.
    pub fn set_theme_flavor(&self, flavor: &str) {
        let flavor = flavor.trim().to_lowercase();
        if !flavor.is_empty() { self.store(&["ui", "theme_flavor"], flavor, lower, Save::Now, Setting::ThemeFlavor); }
    }

    pub fn theme_color_scheme(&self) -> String { self.read(|settings| color_scheme(at(settings, &["ui", "theme_color_scheme"]))) }

    /// An empty scheme changes nothing.
    pub fn set_theme_color_scheme(&self, scheme: &str) {
        let scheme = scheme.trim().to_lowercase();
        if !scheme.is_empty() { self.store(&["ui", "theme_color_scheme"], scheme, color_scheme, Save::Now, Setting::ThemeColorScheme); }
    }

    /// Multiplies the automatic interface scale.
    pub fn manual_dpi_scale(&self) -> f64 { self.read(|settings| dpi_scale(at(settings, &["manualDpiScaleOverride"]))) }

    pub fn set_manual_dpi_scale(&self, scale: f64) {
        if !scale.is_finite() || (scale.clamp(0.5, 2.0) - self.manual_dpi_scale()).abs() < 1e-9 { return; }
        self.edit(Save::Later, |settings| {
            put(settings, &["manualDpiScaleOverride"], scale.clamp(0.5, 2.0).into());
            vec![Setting::ManualDpiScale]
        });
    }

    pub fn audio_output(&self) -> AudioOutput { self.read(audio_output) }

    /// Keeps the label when the device stays the same.
    pub fn set_audio_output_device(&self, device: &str) {
        let current = self.audio_output();
        let label = if device.trim() == current.device { current.description } else { String::new() };
        self.set_audio_output(device, &label);
    }

    pub fn set_audio_output(&self, device: &str, description: &str) {
        let wanted = AudioOutput::new(device, description);
        self.edit(Save::Now, |settings| {
            if audio_output(settings) == wanted { return Vec::new(); }
            let choice = json!({ "device": wanted.device, "description": wanted.description });
            put(settings, &["playback", "audio_output_devices", PLATFORM], choice);
            object_mut(settings, &["playback"]).remove("audio_output_device");
            vec![Setting::AudioOutputDevice]
        });
    }

    /// Some of [`PASSTHROUGH_CODECS`], for [`AudioPassthroughMode::Custom`].
    pub fn audio_passthrough_codecs(&self) -> Vec<String> { self.read(|settings| codecs(at(settings, &["playback", "audio_passthrough_codecs"]))) }

    pub fn set_audio_passthrough_codecs(&self, wanted: &[String]) {
        self.store(&["playback", "audio_passthrough_codecs"], codecs(&wanted.into()), codecs, Save::Now, Setting::AudioPassthrough);
    }

    /// The three audio settings the output plan is made from.
    pub fn audio_preferences(&self) -> AudioPreferences {
        AudioPreferences { mode: self.audio_passthrough_mode(), custom_codecs: self.audio_passthrough_codecs(), exclusive: self.audio_exclusive_mode() }
    }

    pub fn default_audio_track(&self) -> TrackSelection {
        self.read(|settings| TrackSelection::parse(text(at(settings, &["playback", "default_audio_track_selection"]))).for_audio())
    }

    pub fn set_default_audio_track(&self, selection: TrackSelection) {
        self.store(&["playback", "default_audio_track_selection"], selection.for_audio(),
            |value| TrackSelection::parse(text(value)).for_audio(), Save::Now, Setting::DefaultAudioTrack);
    }

    pub fn default_subtitle_track(&self) -> TrackSelection {
        self.read(|settings| TrackSelection::parse(text(at(settings, &["playback", "default_subtitle_track_selection"]))))
    }

    pub fn set_default_subtitle_track(&self, selection: TrackSelection) {
        self.store(&["playback", "default_subtitle_track_selection"], selection,
            |value| TrackSelection::parse(text(value)), Save::Now, Setting::DefaultSubtitleTrack);
    }

    /// `None` lets Bloom choose.
    pub fn player_backend(&self) -> Option<PlayerBackend> {
        self.read(|settings| PlayerBackend::from_name(text(at(settings, &["playback", "player_backend"]))))
    }

    pub fn set_player_backend(&self, backend: Option<PlayerBackend>) {
        if backend == self.player_backend() { return; }
        self.edit(Save::Now, |settings| {
            let playback = object_mut(settings, &["playback"]);
            match backend {
                Some(backend) => { playback.insert("player_backend".into(), backend.as_str().into()); }
                None => { playback.remove("player_backend"); }
            }
            vec![Setting::PlayerBackend]
        });
    }

    pub fn sleep_timer_default(&self) -> SleepTimer {
        self.read(|settings| SleepTimer::from_stored(int(at(settings, &["playback", "sleep_timer_default"])).unwrap_or(0)))
    }

    pub fn set_sleep_timer_default(&self, timer: SleepTimer) {
        self.store(&["playback", "sleep_timer_default"], SleepTimer::from_stored(timer.stored()).stored(),
            |value| SleepTimer::from_stored(int(value).unwrap_or(0)).stored(), Save::Now, Setting::SleepTimerDefault);
    }

    /// Whether the taste seeding page is finished for a connection scope.
    pub fn is_taste_seed_done(&self, scope: &str) -> bool {
        !scope.is_empty() && self.read(|settings| texts(at(settings, &["ui", "home", "taste_seed_done"])).iter().any(|done| done == scope))
    }

    pub fn set_taste_seed_done(&self, scope: &str, done: bool) {
        if scope.is_empty() || done == self.is_taste_seed_done(scope) { return; }
        self.edit(Save::Now, |settings| {
            let mut scopes = texts(at(settings, &["ui", "home", "taste_seed_done"]));
            if done { scopes.push(scope.to_owned()); } else { scopes.retain(|other| other != scope); }
            let home = object_mut(settings, &["ui", "home"]);
            if scopes.is_empty() { home.remove("taste_seed_done"); } else { home.insert("taste_seed_done".into(), scopes.into()); }
            vec![Setting::TasteSeedDone(scope.to_owned())]
        });
    }

    pub fn hero_hidden_item_types(&self) -> Vec<String> { self.read(|settings| texts(at(settings, &["ui", "hero_banner", "hidden_item_types"]))) }

    pub fn set_hero_hidden_item_types(&self, types: Vec<String>) {
        self.store(&["ui", "hero_banner", "hidden_item_types"], types, texts, Save::Now, Setting::HeroHiddenItemTypes);
    }

    /// Empty means every library.
    pub fn hero_library_ids(&self) -> Vec<String> { self.read(|settings| texts(at(settings, &["ui", "hero_banner", "library_ids"]))) }

    pub fn set_hero_library_ids(&self, ids: Vec<String>) {
        self.store(&["ui", "hero_banner", "library_ids"], ids, texts, Save::Now, Setting::HeroLibraryIds);
    }

    pub fn hero_logo_placement(&self) -> HeroPlacement { self.read(|settings| placement(at(settings, &["ui", "hero_banner", "logo_placement"]))) }

    pub fn set_hero_logo_placement(&self, wanted: HeroPlacement) {
        self.store(&["ui", "hero_banner", "logo_placement"], wanted.as_str(), |value| placement(value).as_str(), Save::Now, Setting::HeroLogoPlacement);
    }

    pub fn hero_info_placement(&self) -> HeroPlacement { self.read(|settings| info_placement(placement(at(settings, &["ui", "hero_banner", "info_placement"])))) }

    /// `CenterLarge` is not a place for text and reads as the default.
    pub fn set_hero_info_placement(&self, wanted: HeroPlacement) {
        self.store(&["ui", "hero_banner", "info_placement"], info_placement(wanted).as_str(),
            |value| info_placement(placement(value)).as_str(), Save::Now, Setting::HeroInfoPlacement);
    }

    /// `BLOOM_ROUNDED_IMAGE_MODE` wins.
    pub fn rounded_image_mode(&self) -> RoundedImageMode {
        env("BLOOM_ROUNDED_IMAGE_MODE").map_or_else(|| self.read(saved_rounded_mode), |mode| RoundedImageMode::or_default(&mode))
    }

    pub fn set_rounded_image_mode(&self, mode: RoundedImageMode) {
        self.store(&["cache", "rounded_image_mode"], mode.as_str(), |value| RoundedImageMode::or_default(text(value)).as_str(),
            Save::Now, Setting::RoundedImageMode);
    }

    /// `BLOOM_ROUNDED_PREPROCESS`, or its older name `BLOOM_ROUNDED_IMAGE_PREPROCESS`, wins.
    pub fn rounded_image_preprocess_enabled(&self) -> bool {
        let forced = env("BLOOM_ROUNDED_PREPROCESS").or_else(|| env("BLOOM_ROUNDED_IMAGE_PREPROCESS")).as_deref().and_then(switch);
        forced.unwrap_or_else(|| self.read(|settings| at(settings, &["cache", "rounded_preprocess_enabled"]).as_bool().unwrap_or(true)))
    }

    pub fn set_rounded_image_preprocess_enabled(&self, on: bool) {
        self.store(&["cache", "rounded_preprocess_enabled"], Value::Bool(on), Value::clone, Save::Now, Setting::RoundedImagePreprocess);
    }

    /// Without a trailing slash.
    pub fn seerr_base_url(&self) -> String { self.read(|settings| text(at(settings, &["seerr", "base_url"])).trim().to_owned()) }

    pub fn set_seerr_base_url(&self, url: &str) {
        self.store(&["seerr", "base_url"], url.trim().trim_end_matches('/').to_owned(), |value| text(value).trim().to_owned(), Save::Now, Setting::SeerrBaseUrl);
    }

    pub fn segment_provider_order(&self) -> Vec<String> { self.read(|settings| provider_order(at(settings, &["media_segments", "provider_order"]))) }

    pub fn set_segment_provider_order(&self, order: &[String]) {
        let order: Vec<String> = clean(order.iter().map(String::as_str));
        self.store(&["media_segments", "provider_order"], order, provider_order, Save::Now, Setting::SegmentProviderOrder);
    }

    /// Extra log rules, one per line; see [`crate::logging::Rules`]. Only editable in the file.
    pub fn log_rules(&self) -> String { self.read(|settings| text(at(settings, &["logging", "qt_rules"])).to_owned()) }

    /// Names this installation to servers. Made up on first use, then kept.
    pub fn device_id(&self) -> String {
        let mut made = false;
        let id = {
            let mut state = crate::json::lock(&self.0.state);
            let settings = object_mut(&mut state.doc, &["settings"]);
            match settings.get("device_id").map(text).filter(|id| !id.is_empty()) {
                Some(id) => id.to_owned(),
                None => {
                    let host = gethostname::gethostname().to_string_lossy().replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-");
                    let id = format!("Bloom-{}-{}", if host.is_empty() { "unknown" } else { &host }, uuid::Uuid::new_v4());
                    settings.insert("device_id".into(), id.as_str().into());
                    made = true;
                    id
                }
            }
        };
        if made { self.save(); }
        id
    }
}

// Output device names are driver-specific, so a file shared between systems keeps one per system.
const PLATFORM: &str = if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "macos" } else { "linux" };

impl AudioOutput {
    fn new(device: &str, description: &str) -> Self {
        let device = device.trim();
        if device.is_empty() || device.eq_ignore_ascii_case("auto") { return Self { device: "auto".into(), description: String::new() }; }
        Self { device: device.to_owned(), description: description.trim().to_owned() }
    }

    pub fn is_auto(&self) -> bool { self.device == "auto" }
}

fn audio_output(settings: &Value) -> AudioOutput {
    let saved = map(at(settings, &["playback", "audio_output_devices", PLATFORM]));
    match saved.get("device") {
        Some(device) => AudioOutput::new(text(device), saved.get("description").map_or("", text)),
        // From before devices were kept per system; it counts until the user chooses again.
        None => AudioOutput::new(text(at(settings, &["playback", "audio_output_device"])), ""),
    }
}

fn codecs(value: &Value) -> Vec<String> {
    let mut codecs = clean(value.as_array().into_iter().flatten().map(text));
    codecs.retain(|codec| PASSTHROUGH_CODECS.contains(&codec.as_str()));
    let mut seen = std::collections::HashSet::new();
    codecs.retain(|codec| seen.insert(codec.clone()));
    codecs
}

fn provider_order(value: &Value) -> Vec<String> {
    let order = clean(value.as_array().into_iter().flatten().map(text));
    if order.is_empty() { vec!["theintrodb".into(), "introdb".into()] } else { order }
}

fn clean<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    names.map(|name| name.trim().to_lowercase()).filter(|name| !name.is_empty()).collect()
}

fn lower(value: &Value) -> String { text(value).trim().to_lowercase() }

fn color_scheme(value: &Value) -> String { Some(lower(value)).filter(|scheme| !scheme.is_empty()).unwrap_or_else(|| "blue".into()) }

fn dpi_scale(value: &Value) -> f64 { value.as_f64().unwrap_or(1.0).clamp(0.5, 2.0) }

fn placement(value: &Value) -> HeroPlacement { HeroPlacement::or_default(&text(value).replace(['-', '_'], "")) }

fn info_placement(placement: HeroPlacement) -> HeroPlacement {
    if placement == HeroPlacement::CenterLarge { HeroPlacement::default() } else { placement }
}

fn saved_rounded_mode(settings: &Value) -> RoundedImageMode { RoundedImageMode::or_default(text(at(settings, &["cache", "rounded_image_mode"]))) }

fn env(name: &str) -> Option<String> { std::env::var(name).ok().filter(|value| !value.is_empty()) }

fn switch(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_snap_to_the_nearest_value() {
        for (days, snapped) in [(-5, 0), (0, 0), (15, 0), (16, 30), (60, 30), (61, 90), (200, 180), (5000, 365)] {
            assert_eq!(nearest_cutoff(days), snapped, "{days}");
        }
        assert_eq!(SleepTimer::from_stored(-1), SleepTimer::EndOfEpisode);
        assert_eq!(SleepTimer::from_stored(20), SleepTimer::Off);
    }

    #[test]
    fn stored_names_accept_their_old_spellings() {
        assert_eq!(HdrOutputMode::or_default(" ToneMapToSdr "), HdrOutputMode::ToneMapToSdr);
        assert_eq!(DolbyVisionFallback::or_default("experimental_direct_play"), DolbyVisionFallback::DirectPlay);
        // The Qt app stored this source but never matched it when reading.
        assert_eq!(HeroSource::or_default("continueWatching"), HeroSource::ContinueWatching);
        assert_eq!(placement(&"Large-Center".into()), HeroPlacement::CenterLarge);
        assert_eq!(info_placement(HeroPlacement::CenterLarge), HeroPlacement::BottomLeft);
        assert_eq!(TrackSelection::parse("Fra"), TrackSelection::Language("fre"));
        assert_eq!(TrackSelection::parse("forced").for_audio(), TrackSelection::ServerDefault);
        assert_eq!((switch(" ON "), switch("no"), switch("maybe")), (Some(true), Some(false), None));
    }
}
