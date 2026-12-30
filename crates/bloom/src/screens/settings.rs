//! Settings: a list of sections beside the rows of one. Every row reads and writes the saved
//! configuration directly, and a change shows at once.

use super::spaces;
use crate::app::{Bloom, Page};
use crate::icons;
use crate::live::updates;
use crate::theme::{self, THEMES};
use crate::ui::Ui;
use crate::ui::dialog::Dialog;
use crate::ui::form::{Control, Form};
use crate::ui::menu::{At, Item, Menu};
use crate::ui::page;
use bloom_config::Config;
use bloom_config::config::{
    DolbyVisionFallback, HdrMetadata, HdrOutputMode, HeroPlacement, HeroSource, LayoutMode, MpvProfile, RenderApi, ScreensaverMode,
    SleepTimer, StartupBufferingMode, TrackSelection, UpdateChannel, VersionPreference,
};
use bloom_config::input::{Action, ActionGroup, Device, InputBindings};
use bloom_config::language::TRACK_LANGUAGES;
use bloom_config::logging::LogLevel;
use bloom_models::audio::AudioPassthroughMode;
use bloom_updates::Phase;
use bloom_models::subtitle_appearance::{
    SubtitleAppearance, SubtitleAppearancePatch, SubtitleBackground, SubtitleColor, SubtitleFont, SubtitleOutline, SubtitleShadow,
};
use rune::{El, Tx, col, row};
use std::rc::Rc;
use std::str::FromStr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section { #[default] Playback, Subtitles, Home, Display, Video, Mpv, Input, Integrations, Spaces, About }

pub const SECTIONS: [(Section, &str, &str); 10] = [
    (Section::Playback, "Playback", icons::PLAY_ARROW), (Section::Subtitles, "Subtitles", icons::SUBTITLES), (Section::Home, "Home", icons::HOME),
    (Section::Display, "Display", icons::MONITOR), (Section::Video, "Video", icons::HDR_ON), (Section::Mpv, "Player profiles", icons::TUNE),
    (Section::Input, "Controls", icons::GAMEPAD), (Section::Integrations, "Integrations", icons::EXPLORE), (Section::Spaces, "Spaces", icons::GROUP),
    (Section::About, "About & account", icons::INFO),
];

/// What this page remembers while Bloom runs.
#[derive(Default)]
pub struct State {
    pub section: Section,
    /// The mpv profile being edited; the default one at first.
    pub profile: Option<String>,
    pub controller: bool,
    pub group: Option<ActionGroup>,
    /// The action that takes the next key or button.
    pub capture: Option<Action>,
    /// When a controller stops being waited for.
    pub capture_until: Option<f64>,
    /// What the Spaces section has open.
    pub level: spaces::Level,
    pub libraries: spaces::Libraries,
}

/// What the connected server and this machine can do, for rows that need it.
#[derive(Clone, Copy)]
pub struct Abilities {
    pub next_up_options: bool, pub favorites_row: bool, pub recommendations: bool, pub watch_tonight: bool, pub poster_badges: bool,
    pub exclusive_audio: bool, pub display_commands: bool,
}

pub fn rail_key(section: Section) -> String { format!("settings-{section:?}") }

pub fn rail() -> Vec<String> { SECTIONS.map(|section| rail_key(section.0)).to_vec() }

pub fn from_rail(key: &str) -> Option<Section> { SECTIONS.iter().map(|section| section.0).find(|&section| rail_key(section) == key) }

/// The rows of the section on screen.
pub fn form(app: &Bloom) -> Form<'_> {
    let mut form = Form::new(&app.config);
    match app.settings.section {
        Section::Playback => playback(app, &mut form),
        Section::Subtitles => subtitles(&mut form),
        Section::Home => home(app, &mut form),
        Section::Display => display(app, &mut form),
        Section::Video => video(app, &mut form),
        Section::Mpv => mpv(app, &mut form),
        Section::Input => input(app, &mut form),
        Section::Integrations => integrations(&mut form),
        Section::Spaces => spaces::form(app, &mut form),
        Section::About => about(app, &mut form),
    }
    form
}

fn options<T: Clone>(all: &[(&str, T)]) -> Vec<(String, T)> { all.iter().map(|(label, value)| ((*label).to_owned(), value.clone())).collect() }

fn seconds(n: i32) -> String { if n == 0 { "Off".into() } else { format!("{n} s") } }

fn tracks(subtitles: bool) -> Vec<(String, TrackSelection)> {
    let mut all = options(&[("Server default", TrackSelection::ServerDefault), ("File default", TrackSelection::FileDefault)]);
    if subtitles { all.extend(options(&[("Off", TrackSelection::Off), ("Forced only", TrackSelection::Forced)])); }
    all.extend(TRACK_LANGUAGES.iter().map(|&(name, code)| (name.to_owned(), TrackSelection::Language(code))));
    all
}

const VOLUMES: [(&str, i32); 5] = [("Off", 0), ("Very low", 1), ("Low", 2), ("Medium", 3), ("High", 4)];
const BUFFERING: [(&str, StartupBufferingMode); 2] = [("Normal", StartupBufferingMode::Normal), ("Remote mount", StartupBufferingMode::RemoteMount)];

/// The sound outputs as mpv knows them, what to call them, and which one is chosen.
pub fn outputs(app: &Bloom) -> (Vec<(String, String)>, Vec<String>, Option<usize>) {
    let chosen = app.config.audio_output();
    let mut devices = app.audio_devices.clone();
    let mut names: Vec<String> = devices.iter().map(|device| device.1.clone()).collect();
    if !devices.iter().any(|(id, _)| *id == chosen.device) {
        // The choice stays visible while its device is unplugged.
        let name = if chosen.description.is_empty() { chosen.device.clone() } else { chosen.description.clone() };
        names.push(if chosen.is_auto() { "System default".into() } else { format!("{name} (not connected)") });
        devices.push((chosen.device.clone(), name));
    }
    let at = devices.iter().position(|(id, _)| *id == chosen.device);
    (devices, names, at)
}

fn playback(app: &Bloom, form: &mut Form<'_>) {
    let c = form.config;
    form.group("Next episode")
        .toggle("autoplay-next", "Autoplay next episode", "Starts the next episode when one ends.", Config::autoplay_next_episode, Config::set_autoplay_next_episode)
        .choice("autoplay-countdown", "Countdown", "Time to cancel before the next episode starts.",
            [5, 10, 15, 20, 25, 30].map(|n| (format!("{n} seconds"), n)).to_vec(), c.autoplay_countdown_seconds(), Config::set_autoplay_countdown_seconds)
        .enabled(c.autoplay_next_episode())
        .choice("still-watching", "Ask if I'm still watching", "After this many episodes in a row without a button press.",
            options(&[("Never", 0), ("2 episodes", 2), ("3 episodes", 3), ("4 episodes", 4), ("5 episodes", 5)]), c.still_watching_episodes(), Config::set_still_watching_episodes)
        .choice("sleep-timer", "Default sleep timer", "What each new playback starts with. Change it any time in the player.",
            std::iter::once(("Off".to_owned(), SleepTimer::Off)).chain([15, 30, 45, 60, 90].map(|n| (format!("{n} minutes"), SleepTimer::Minutes(n))))
                .chain([("End of episode or movie".to_owned(), SleepTimer::EndOfEpisode)]).collect(), c.sleep_timer_default(), Config::set_sleep_timer_default);
    form.group("Progress and versions")
        .number("watched-at", "Mark as watched", "How much has to play before a title counts as watched.", (50, 100, 5), c.completion_threshold(), |n| format!("{n}%"), Config::set_completion_threshold)
        .choice("version", "Preferred version", "For titles with more than one file.",
            options(&[("Highest quality", VersionPreference::HighestQuality), ("Smallest", VersionPreference::Smallest), ("Ask every time", VersionPreference::Ask)]),
            c.version_preference(), Config::set_version_preference)
        .toggle("recover", "Recover interrupted playback", "Reopens the video where it stopped after a network error.", Config::auto_recover_playback, Config::set_auto_recover_playback);

    let (devices, names, at) = outputs(app);
    form.group("Audio")
        .add("audio-device", "Output device", "", Control::Choice { options: names, at,
            set: Rc::new(move |s, at, _| s.config.set_audio_output(&devices[at].0, &devices[at].1)) });
    if app.abilities.exclusive_audio {
        form.toggle("audio-exclusive", "Exclusive mode", "Bloom takes the output for itself, so other apps are silent and the original format is kept.", Config::audio_exclusive_mode, Config::set_audio_exclusive_mode);
    }
    form.choice("passthrough", "Surround passthrough", "Sends these formats to your receiver without decoding them.",
        options(&[("Automatic", AudioPassthroughMode::Auto), ("Off", AudioPassthroughMode::Disabled), ("Custom", AudioPassthroughMode::Custom)]),
        c.audio_passthrough_mode(), Config::set_audio_passthrough_mode);
    if c.audio_passthrough_mode() == AudioPassthroughMode::Custom {
        let codecs = c.audio_passthrough_codecs();
        for (codec, name) in [("ac3", "Dolby Digital"), ("eac3", "Dolby Digital Plus"), ("truehd", "Dolby TrueHD"), ("dts", "DTS"), ("dts-hd", "DTS-HD")] {
            form.add(format!("pass-{codec}"), name, "", Control::Toggle { on: codecs.iter().any(|on| on == codec), set: Rc::new(move |s, on, _| {
                let mut wanted = s.config.audio_passthrough_codecs();
                wanted.retain(|known| known != codec);
                if on { wanted.push(codec.into()); }
                s.config.set_audio_passthrough_codecs(&wanted);
            }) });
        }
    }
    form.number("audio-delay", "Audio delay", "Positive delays the sound; negative plays it earlier.", (-5000, 5000, 50), c.audio_delay(), |n| format!("{n} ms"), Config::set_audio_delay);

    form.group("Languages")
        .choice("audio-language", "Audio", "Used when nothing is saved for a title and your server has no preference.", tracks(false), c.default_audio_track(), Config::set_default_audio_track)
        .choice("subtitle-language", "Subtitles", "", tracks(true), c.default_subtitle_track(), Config::set_default_subtitle_track)
        .toggle("server-languages", "Use my server's language preferences", "They come before the two above. A track you pick in Bloom still wins for that title.",
            Config::use_server_track_preferences, Config::set_use_server_track_preferences);
    form.group("Intros and credits")
        .toggle("skip-intro", "Skip intros automatically", "Once per episode, when the intro starts.", Config::auto_skip_intro, Config::set_auto_skip_intro)
        .toggle("skip-credits", "Skip credits automatically", "", Config::auto_skip_outro, Config::set_auto_skip_outro)
        .number("skip-popup", "Show the Skip button for", "", (0, 120, 1), c.skip_button_auto_hide_seconds(), seconds, Config::set_skip_button_auto_hide_seconds);
    form.group("Seek previews").note("Changes apply from the next playback.")
        .toggle("trickplay", "Use the server's preview images", "", Config::server_trickplay_enabled, Config::set_server_trickplay_enabled)
        .toggle("local-previews", "Make previews from the video", "Only when the server has none. Reads more from the server.", Config::local_seek_previews_enabled, Config::set_local_seek_previews_enabled);
    form.group("Sounds")
        .toggle("ui-sounds", "Interface sounds", "On moving, selecting and going back.", Config::ui_sounds_enabled, Config::set_ui_sounds_enabled)
        .choice("ui-volume", "Interface volume", "", options(&VOLUMES), c.ui_sounds_volume(), Config::set_ui_sounds_volume).enabled(c.ui_sounds_enabled())
        .choice("theme-volume", "Theme songs", "Plays a series' theme while you browse it.", options(&VOLUMES), c.theme_song_volume(), Config::set_theme_song_volume)
        .toggle("theme-loop", "Repeat theme songs", "", Config::theme_song_loop, Config::set_theme_song_loop).enabled(c.theme_song_volume() > 0);
    form.group("Buffering")
        .number("cache", "Video buffer", "Memory used to read ahead.", (50, 2048, 50), c.playback_cache_size_mb(), |n| format!("{n} MB"), Config::set_playback_cache_size_mb)
        .choice("buffering", "Startup buffering", "Remote mount waits for more video before it starts.", options(&BUFFERING), c.startup_buffering_mode(), Config::set_startup_buffering_mode);
    for view in &app.library.views {
        let id = view.id.id();
        let choices = std::iter::once(("Use default".to_owned(), None)).chain(BUFFERING.map(|(label, mode)| (label.to_owned(), Some(mode)))).collect();
        form.choice(format!("buffering-{id}"), &format!("Startup buffering for {}", view.name), "", choices, c.library_startup_buffering_mode(id),
            move |c, mode| c.set_library_startup_buffering_mode(id, mode));
    }
}

fn subtitles(form: &mut Form<'_>) {
    let look = form.config.subtitle_appearance();
    let patch = |make: fn(i32) -> SubtitleAppearancePatch| move |c: &Config, value| c.edit_subtitle_appearance(&make(value));
    let steps = |steps: bloom_models::subtitle_appearance::Steps| (steps.min, steps.max, steps.step);
    let color = |hex: &str| SubtitleColor::parse(hex).unwrap_or_default();
    // These match Silo's web player, so a synced choice keeps its name.
    let palette = |names: &[(&str, &str)], current: SubtitleColor| {
        let mut all: Vec<(String, SubtitleColor)> = names.iter().map(|(name, hex)| ((*name).to_owned(), color(hex))).collect();
        // A server's colour that has no name here stays selectable.
        if !all.iter().any(|known| known.1 == current) { all.push((current.to_string(), current)); }
        all
    };
    let default = "Player profile's own";
    form.group("Text")
        .number("sub-size", "Size", "Picture subtitles scale too.", steps(SubtitleAppearance::SIZE_PERCENT), look.size_percent, |n| format!("{n}%"),
            patch(|n| SubtitleAppearancePatch { size_percent: Some(n), ..Default::default() }))
        .choice("sub-font", "Font", "", options(&[(default, SubtitleFont::Default), ("Gandhi Sans", SubtitleFont::GandhiSans), ("Gandhi Sans Bold", SubtitleFont::GandhiSansBold),
            ("Sans-serif", SubtitleFont::SansSerif), ("Serif", SubtitleFont::Serif), ("Monospace", SubtitleFont::Monospace), ("Arial", SubtitleFont::Arial), ("Verdana", SubtitleFont::Verdana)]),
            look.font, |c, font| c.edit_subtitle_appearance(&SubtitleAppearancePatch { font: Some(font), ..Default::default() }))
        .choice("sub-color", "Colour", "", palette(&[(default, "default"), ("White", "#FFFFFF"), ("Yellow", "#FACC15"), ("Green", "#22C55E"), ("Cyan", "#06B6D4"),
            ("Magenta", "#D946EF"), ("Red", "#EF4444"), ("Blue", "#3B82F6"), ("Gray", "#9CA3AF"), ("Black", "#000000")], look.text_color),
            look.text_color, |c, color| c.edit_subtitle_appearance(&SubtitleAppearancePatch { text_color: Some(color), ..Default::default() }));
    form.group("Readability")
        .choice("sub-background", "Background", "A translucent box behind each line instead of an outline.", options(&[("Off", SubtitleBackground::Off), ("Box", SubtitleBackground::Box)]),
            look.background, |c, background| c.edit_subtitle_appearance(&SubtitleAppearancePatch { background: Some(background), ..Default::default() }));
    if look.background == SubtitleBackground::Box {
        form.choice("sub-box-color", "Box colour", "", palette(&[("Black", "#000000"), ("Dark gray", "#374151"), ("Navy", "#1E3A5F"), ("Dark red", "#7F1D1D"), ("Dark green", "#14532D")], look.background_color),
                look.background_color, |c, color| c.edit_subtitle_appearance(&SubtitleAppearancePatch { background_color: Some(color), ..Default::default() }))
            .number("sub-box-opacity", "Box opacity", "", steps(SubtitleAppearance::BACKGROUND_OPACITY), look.background_opacity, |n| format!("{n}%"),
                patch(|n| SubtitleAppearancePatch { background_opacity: Some(n), ..Default::default() }));
    } else {
        form.choice("sub-outline", "Outline", "", options(&[(default, SubtitleOutline::Default), ("Off", SubtitleOutline::Off), ("Thin", SubtitleOutline::Thin),
                ("Medium", SubtitleOutline::Medium), ("Thick", SubtitleOutline::Thick)]),
                look.outline, |c, outline| c.edit_subtitle_appearance(&SubtitleAppearancePatch { outline: Some(outline), ..Default::default() }))
            .choice("sub-outline-color", "Outline colour", "", palette(&[(default, "default"), ("Black", "#000000"), ("Dark gray", "#374151"), ("Navy", "#1E3A5F"), ("Gray", "#9CA3AF"), ("White", "#FFFFFF")], look.outline_color),
                look.outline_color, |c, color| c.edit_subtitle_appearance(&SubtitleAppearancePatch { outline_color: Some(color), ..Default::default() }))
            .choice("sub-shadow", "Shadow", "", options(&[(default, SubtitleShadow::Default), ("Off", SubtitleShadow::Off), ("Soft", SubtitleShadow::Soft),
                ("Medium", SubtitleShadow::Medium), ("Strong", SubtitleShadow::Strong)]),
                look.shadow, |c, shadow| c.edit_subtitle_appearance(&SubtitleAppearancePatch { shadow: Some(shadow), ..Default::default() }));
    }
    form.group("Position")
        .number("sub-position", "Raise subtitles", "Moves them up from the bottom of the screen.", steps(SubtitleAppearance::POSITION_PERCENT), look.position_percent, |n| format!("{n}%"),
            patch(|n| SubtitleAppearancePatch { position_percent: Some(n), ..Default::default() }))
        .add("sub-styled", "Apply to styled subtitles", "Also restyles ASS and SSA. This can break signs and typesetting, which are common in anime.", Control::Toggle { on: look.apply_to_styled,
            set: Rc::new(|s, on, _| s.config.edit_subtitle_appearance(&SubtitleAppearancePatch { apply_to_styled: Some(on), ..Default::default() })) })
        .button("sub-reset", "Start over", "Back to the player profile's styling, or your Silo profile's.", "Reset", |s, tx| {
            s.config.reset_subtitle_appearance();
            s.toast("Subtitle style reset", tx);
        });
}

fn home(app: &Bloom, form: &mut Form<'_>) {
    let c = form.config;
    let can = app.abilities;
    let on = c.hero_enabled();
    form.group("Featured titles")
        .toggle("hero", "Show featured titles", "Large artwork at the top of Home.", Config::hero_enabled, Config::set_hero_enabled)
        .choice("hero-source", "What to feature", "", options(&[("Recently added", HeroSource::RecentlyAdded), ("Continue watching", HeroSource::ContinueWatching),
            ("Up next", HeroSource::UpNext), ("Library", HeroSource::Library), ("A mix", HeroSource::Mixed)]), c.hero_source(), Config::set_hero_source).enabled(on)
        .number("hero-max", "How many", "", (1, 25, 1), c.hero_max_items(), |n| n.to_string(), Config::set_hero_max_items).enabled(on)
        .toggle("hero-cycle", "Change by itself", "", Config::hero_auto_cycle_enabled, Config::set_hero_auto_cycle_enabled).enabled(on)
        .number("hero-interval", "Change every", "", (3, 120, 1), c.hero_auto_cycle_interval() / 1000, seconds, |c, n| c.set_hero_auto_cycle_interval(n * 1000)).enabled(on && c.hero_auto_cycle_enabled())
        .toggle("hero-sync", "Match the page background", "", Config::hero_backdrop_sync_enabled, Config::set_hero_backdrop_sync_enabled).enabled(on)
        .toggle("hero-episode", "Use episode descriptions", "Instead of the series' own, when there is one.", Config::hero_episode_synopsis_enabled, Config::set_hero_episode_synopsis_enabled).enabled(on);
    let places = [("Bottom left", HeroPlacement::BottomLeft), ("Bottom right", HeroPlacement::BottomRight), ("Bottom centre", HeroPlacement::BottomCenter), ("Top left", HeroPlacement::TopLeft),
        ("Top right", HeroPlacement::TopRight), ("Top centre", HeroPlacement::TopCenter), ("Centre", HeroPlacement::Center), ("Centre, large", HeroPlacement::CenterLarge)];
    form.choice("hero-logo", "Logo position", "", options(&places), c.hero_logo_placement(), Config::set_hero_logo_placement).enabled(on)
        // Only a logo can be large.
        .choice("hero-info", "Text position", "", options(&places[..7]), c.hero_info_placement(), Config::set_hero_info_placement).enabled(on);
    for (id, title, kind) in [("hero-hide-movies", "Leave out movies", "Movie"), ("hero-hide-series", "Leave out series", "Series")] {
        let hidden = c.hero_hidden_item_types().iter().any(|hidden| hidden == kind);
        form.add(id, title, "", Control::Toggle { on: hidden, set: Rc::new(move |s, on, _| {
            let mut types = s.config.hero_hidden_item_types();
            types.retain(|known| known != kind);
            if on { types.push(kind.into()); }
            s.config.set_hero_hidden_item_types(types);
        }) }).enabled(on);
    }
    form.toggle("hero-unwatched", "Library: unwatched only", "", Config::hero_library_unwatched_only, Config::set_hero_library_unwatched_only).enabled(on);
    let shown = hero_libraries(app);
    if matches!(c.hero_source(), HeroSource::Library | HeroSource::Mixed) && shown.len() > 1 {
        let chosen = c.hero_library_ids();
        let every = !shown.iter().any(|(id, _)| chosen.contains(id));
        for (id, name) in &shown {
            let (is_on, this) = (every || chosen.contains(id), id.clone());
            form.add(format!("hero-library-{id}"), format!("Library: {name}"), "", Control::Toggle { on: is_on, set: Rc::new(move |s, on, tx| feature_library(s, &this, on, tx)) }).enabled(on);
        }
    }

    form.group("Rows")
        .toggle("merge-next-up", "Merge Continue Watching with Next Up", "Titles in progress join the Next Up row.", Config::merge_continue_watching_with_next_up, Config::set_merge_continue_watching_with_next_up);
    if can.next_up_options {
        form.toggle("rewatch", "Include rewatching in Next Up", "Also suggests the next episode of series you have finished.", Config::next_up_rewatching, Config::set_next_up_rewatching)
            .choice("cutoff", "Hide shows not watched in the last", "", options(&[("Off", 0), ("30 days", 30), ("90 days", 90), ("180 days", 180), ("365 days", 365)]), c.next_up_cutoff_days(), Config::set_next_up_cutoff_days);
    }
    if can.favorites_row { form.toggle("favorites-row", "Favorites", "Your favorite movies and series.", Config::home_favorites_row_enabled, Config::set_home_favorites_row_enabled); }
    if can.recommendations { form.toggle("recommendations", "Recommendations", "Movies picked from what you watch and like.", Config::home_recommendations_enabled, Config::set_home_recommendations_enabled); }
    if can.watch_tonight { form.toggle("watch-tonight", "Watch Tonight", "Picked for you, below Recently Added.", Config::home_watch_tonight_enabled, Config::set_home_watch_tonight_enabled); }
    let mut missing = Vec::new();
    if !can.next_up_options { missing.push("applies its own Next Up rules"); }
    if !can.favorites_row { missing.push("shows your watchlist instead of favorites"); }
    if !can.recommendations { missing.push("picks its own recommendation rows"); }
    if !can.watch_tonight { missing.push("has no Watch Tonight picks"); }
    if !missing.is_empty() { form.note(&format!("This server {}.", missing.join(", "))); }
}

fn display(app: &Bloom, form: &mut Form<'_>) {
    let c = form.config;
    let (name, flavor, scheme) = theme::chosen(c);
    let current = theme::theme(&name);
    let effective = app.ui(app.window.get()).m.scale;
    let automatic = effective / (c.manual_dpi_scale() as f32).clamp(0.5, 2.0);
    form.group("Layout")
        .choice("layout", "Layout", "TV is for a remote or controller across the room. Desktop is for a mouse and keyboard.",
            options(&[("TV", LayoutMode::TenFoot), ("Desktop", LayoutMode::Desktop)]), c.layout_mode(), Config::set_layout_mode)
        .number("scale", "Interface size", &format!("On top of the automatic size for this window: {automatic:.2} times this makes {effective:.2}."), (50, 200, 10), (c.manual_dpi_scale() * 100.0).round() as i32, |n| format!("{n}%"), |c, n| c.set_manual_dpi_scale(f64::from(n) / 100.0))
        .toggle("fullscreen", "Start in full screen", "", Config::launch_in_fullscreen, Config::set_launch_in_fullscreen)
        .toggle("animations", "Animations", "Off keeps every change but removes the movement.", Config::ui_animations_enabled, Config::set_ui_animations_enabled);
    form.group("Theme")
        .choice("theme", "Theme", "", THEMES.iter().map(|theme| (theme.name.to_owned(), theme.name)).collect(), current.name, |c, name| {
            let theme = theme::theme(name);
            c.set_theme(name);
            c.set_theme_flavor(theme.default_flavor);
            c.set_theme_color_scheme(theme.default_scheme);
        });
    if current.flavors.len() > 1 {
        form.choice("flavor", "Flavor", "", current.flavors.iter().map(|flavor| (flavor.1.to_owned(), flavor.0)).collect(),
            current.flavors.iter().map(|known| known.0).find(|known| *known == flavor).unwrap_or(""), Config::set_theme_flavor);
    }
    form.choice("accent", "Accent", "", current.schemes.iter().map(|scheme| (scheme.1.to_owned(), scheme.0)).collect(),
        current.schemes.iter().map(|known| known.0).find(|known| *known == scheme).unwrap_or(""), Config::set_theme_color_scheme);
    form.group("Artwork")
        .number("backdrop", "Change backdrops every", "On Home and title pages.", (10, 120, 5), c.backdrop_rotation_interval() / 1000, seconds, |c, n| c.set_backdrop_rotation_interval(n * 1000));
    if app.abilities.poster_badges {
        form.toggle("badges", "Silo poster badges", "Resolution, HDR and audio, as chosen in Silo's web app.", Config::server_poster_badges_enabled, Config::set_server_poster_badges_enabled);
    }
    form.toggle("performance", "Use less memory", "Keeps fewer images ready. Artwork may load again as you browse.", Config::performance_mode_enabled, Config::set_performance_mode_enabled);
    let saver = c.screensaver_enabled();
    form.group("Screensaver")
        .toggle("saver", "Screensaver", "Protects OLED screens while Bloom is idle.", Config::screensaver_enabled, Config::set_screensaver_enabled)
        .choice("saver-style", "Style", "", options(&[("Library artwork", ScreensaverMode::LibraryBackdrops), ("Moving logo", ScreensaverMode::BouncingLogo), ("Black", ScreensaverMode::Black)]),
            c.screensaver_mode(), Config::set_screensaver_mode).enabled(saver)
        .number("saver-after", "Start after", "", (1, 1440, 1), (c.screensaver_timeout_seconds() + 30) / 60, |n| if n < 60 { format!("{n} min") } else { format!("{} h {} min", n / 60, n % 60) }, |c, n| c.set_screensaver_timeout_seconds(n * 60)).enabled(saver);
}

fn video(app: &Bloom, form: &mut Form<'_>) {
    let c = form.config;
    let matching = c.framerate_matching_enabled();
    form.group("Refresh rate")
        .toggle("rate", "Match the video's frame rate", "Switches the display while a video plays.", Config::framerate_matching_enabled, Config::set_framerate_matching_enabled)
        .toggle("rate-multiple", "Leave compatible rates alone", "For example, 120 Hz already suits 24 frames a second.", Config::skip_refresh_rate_on_compatible_multiple, Config::set_skip_refresh_rate_on_compatible_multiple).enabled(matching)
        .number("rate-delay", "Wait after switching", "Gives the display time to settle.", (0, 5, 1), c.framerate_match_delay(), seconds, Config::set_framerate_match_delay).enabled(matching);
    form.group("HDR")
        .toggle("hdr", "HDR", "Turns on the display's HDR for HDR videos.", Config::hdr_enabled, Config::set_hdr_enabled)
        .choice("hdr-mode", "Output", "", options(&[("Match the video", HdrOutputMode::MatchContent), ("Always SDR", HdrOutputMode::ToneMapToSdr), ("Force HDR (experimental)", HdrOutputMode::ForceHdr)]),
            c.hdr_output_mode(), Config::set_hdr_output_mode)
        .choice("dolby-vision", "Dolby Vision without HDR10", "Such as profile 5. Bloom converts it on this computer; the server does not transcode.",
            options(&[("Send as HDR", DolbyVisionFallback::PreferCompatibleHdr), ("Convert to SDR", DolbyVisionFallback::ToneMapUnsupported)]),
            // "Play directly" was once a choice of its own and means HDR.
            if c.dolby_vision_fallback() == DolbyVisionFallback::ToneMapUnsupported { DolbyVisionFallback::ToneMapUnsupported } else { DolbyVisionFallback::PreferCompatibleHdr }, Config::set_dolby_vision_fallback);
    if app.abilities.display_commands {
        form.group("Custom commands").note("{RATE} is the exact refresh rate, such as 23.976. {RATE_INT} is the rounded one. {STATE} is on or off.");
        if cfg!(windows) {
            form.text("hdr-command", "HDR command", "Empty uses Windows itself.", "Command", false, Config::windows_custom_hdr_command, Config::set_windows_custom_hdr_command);
        } else {
            form.text("rate-command", "Refresh rate command", "Empty uses your desktop's own way.", "Command", false, Config::linux_refresh_rate_command, Config::set_linux_refresh_rate_command)
                .text("hdr-command", "HDR command", "Empty uses your desktop's own way.", "Command", false, Config::linux_hdr_command, Config::set_linux_hdr_command);
        }
    }
}

const HWDEC: [&str; 14] = ["auto", "auto-safe", "auto-copy", "vaapi", "nvdec", "nvdec-copy", "cuda", "cuda-copy", "videotoolbox", "videotoolbox-copy", "d3d11va", "d3d11va-copy", "dxva2", "dxva2-copy"];
const OUTPUTS: [&str; 5] = ["gpu-next", "gpu", "dmabuf-wayland", "x11", "drm"];

fn mpv(app: &Bloom, form: &mut Form<'_>) {
    let c = form.config;
    let names = c.mpv_profile_names();
    let named: Vec<(String, String)> = names.iter().map(|name| (name.clone(), name.clone())).collect();
    form.group("Which profile plays").note("A profile is a set of options for mpv, the player Bloom uses.")
        .choice("mpv-default", "Default profile", "", named.clone(), c.default_mpv_profile(), |c, name| c.set_default_mpv_profile(&name));
    for view in &app.library.views {
        let id = view.id.id();
        let choices = std::iter::once(("Use default".to_owned(), None)).chain(names.iter().map(|name| (name.clone(), Some(name.clone())))).collect();
        form.choice(format!("mpv-library-{id}"), &view.name, "", choices, c.library_mpv_profile(id), move |c, name| c.set_library_mpv_profile(id, name.as_deref()));
    }
    let name = app.settings.profile.clone().filter(|name| names.contains(name)).unwrap_or_else(|| c.default_mpv_profile());
    let built_in = bloom_config::config::BUILT_IN_PROFILES.contains(&name.as_str());
    let options: Vec<String> = names.clone();
    form.group("Edit a profile")
        .add("mpv-edit", "Profile", "", Control::Choice { at: options.iter().position(|known| *known == name), options, set: Rc::new(move |s, at, _| s.settings.profile = Some(names[at].clone())) });
    let source = name.clone();
    form.button("mpv-new", "New profile", "", "Create", |s, tx| s.open_dialog(Dialog::prompt("New profile", "Name", "", "Create", "mpv-new", |s, name, tx| create(s, MpvProfile { extra_args: vec!["--fullscreen".into()], ..MpvProfile::new(name) }, tx)), tx))
        .button("mpv-copy", "Duplicate this profile", "", "Duplicate", move |s, tx| {
            let source = source.clone();
            s.open_dialog(Dialog::prompt("Duplicate profile", "Name", &format!("{source} copy"), "Duplicate", "mpv-copy", move |s, name, tx| {
                let copy = MpvProfile { name: name.into(), ..s.config.mpv_profile(&source) };
                create(s, copy, tx);
            }), tx);
        })
        .button("mpv-import", "Import mpv.conf", "Makes a profile from your own mpv settings.", "Import", import);
    if !built_in {
        let (old, gone) = (name.clone(), name.clone());
        form.button("mpv-rename", "Rename this profile", "", "Rename", move |s, tx| {
            let old = old.clone();
            s.open_dialog(Dialog::prompt("Rename profile", "Name", &old.clone(), "Rename", "mpv-rename", move |s, name, tx| {
                if s.config.rename_mpv_profile(&old, name) { s.settings.profile = Some(name.into()); } else { s.toast("That name is already used", tx); }
            }), tx);
        }).button("mpv-delete", "Delete this profile", "", "Delete", move |s, tx| {
            let gone = gone.clone();
            s.open_dialog(Dialog::confirm(format!("Delete “{gone}”?"), "Libraries and series that use it go back to the default profile.", "Delete", "mpv-delete", move |s, tx| {
                if !s.config.delete_mpv_profile(&gone) { return; }
                s.settings.profile = None;
                s.focus("mpv-edit".into(), tx);
                s.toast("Profile deleted", tx);
            }).destructive(), tx);
        });
    }
    let profile = c.mpv_profile(&name);
    // Every row saves the whole profile with its own field changed.
    let toggle = |on: bool, set: fn(&mut MpvProfile, bool)| {
        let name = name.clone();
        Control::Toggle { on, set: Rc::new(move |s, on, _| {
            let mut profile = s.config.mpv_profile(&name);
            set(&mut profile, on);
            s.config.set_mpv_profile(&profile);
        }) }
    };
    let pick = |all: &[&'static str], current: &str, set: fn(&mut MpvProfile, String)| {
        let mut options: Vec<String> = all.iter().map(|&option| option.to_owned()).collect();
        if !current.is_empty() && !options.iter().any(|known| known == current) { options.push(current.to_owned()); }
        let (values, name) = (options.clone(), name.clone());
        Control::Choice { at: options.iter().position(|known| known == current), options, set: Rc::new(move |s, at, _| {
            let mut profile = s.config.mpv_profile(&name);
            set(&mut profile, values[at].clone());
            s.config.set_mpv_profile(&profile);
        }) }
    };
    form.group(&format!("Options of {name}"))
        .add("mpv-vo", "Renderer", "", pick(&OUTPUTS, &profile.video_output, |p, v| p.video_output = v))
        .add("mpv-hwdec", "Hardware decoding", "", toggle(profile.hwdec_enabled, |p, on| p.hwdec_enabled = on));
    if profile.hwdec_enabled { form.add("mpv-hwdec-method", "Decoder", "", pick(&HWDEC, &profile.hwdec_method, |p, v| p.hwdec_method = v)); }
    form.add("mpv-deinterlace", "Deinterlace", "", toggle(profile.deinterlace, |p, on| p.deinterlace = on));
    if profile.deinterlace { 
        let name = name.clone();
        form.add("mpv-deinterlace-method", "Deinterlace filter", "", Control::Text { value: profile.deinterlace_method.clone(), hint: "yadif, bwdif…", secret: false, set: Rc::new(move |s, text, _| {
            let mut profile = s.config.mpv_profile(&name);
            if profile.deinterlace_method != text { profile.deinterlace_method = text; s.config.set_mpv_profile(&profile); }
        }) });
    }
    form.add("mpv-interpolation", "Smooth motion", "Blends frames to fit the display's refresh rate.", toggle(profile.interpolation, |p, on| p.interpolation = on));
    if cfg!(windows) {
        form.add("mpv-api", "Render with", "", pick(&["auto", "d3d11", "vulkan"], profile.windows_render_api.as_str(), |p, v| p.windows_render_api = RenderApi::or_default(&v)))
            .add("mpv-10bit", "10-bit output", "For Direct3D 11.", toggle(profile.windows_10bit_output, |p, on| p.windows_10bit_output = on));
    }
    form.add("mpv-metadata", "HDR metadata", "Target describes your display. Source dynamic passes on the video's own (experimental).",
        pick(&["target", "source-dynamic"], profile.hdr_metadata.as_str(), |p, v| p.hdr_metadata = HdrMetadata::or_default(&v)));
    let owner = name.clone();
    form.group("Extra mpv options").note("One per row, such as --deband=yes. Empty a row to remove it. Options Bloom sets itself are left out.");
    for (i, arg) in profile.extra_args.iter().cloned().chain([String::new()]).enumerate() {
        let owner = owner.clone();
        let title = if arg.is_empty() { "Add an option".to_owned() } else { format!("Option {}", i + 1) };
        form.add(format!("mpv-arg-{i}"), title, "", Control::Text { value: arg, hint: "--option=value", secret: false, set: Rc::new(move |s, text, _| {
            let mut profile = s.config.mpv_profile(&owner);
            if i < profile.extra_args.len() { if profile.extra_args[i] == text { return; } profile.extra_args[i] = text; } else if text.is_empty() { return; } else { profile.extra_args.push(text); }
            profile.extra_args.retain(|arg| !arg.is_empty());
            s.config.set_mpv_profile(&profile);
        }) });
    }
}

fn create(s: &mut Bloom, profile: MpvProfile, tx: &mut Tx) {
    if s.config.mpv_profile_names().contains(&profile.name) { s.toast("That name is already used", tx); return; }
    s.config.set_mpv_profile(&profile);
    s.settings.profile = Some(profile.name);
}

/// "~" is the user's own folder.
fn home_path(s: &Bloom, path: &str) -> std::path::PathBuf {
    match path.trim().strip_prefix("~/") { Some(rest) => s.config.paths().home.join(rest), None => path.trim().into() }
}

/// Asks which file, then for a name.
fn import(s: &mut Bloom, tx: &mut Tx) {
    let found = s.config.mpv_import_candidates();
    let ask = |s: &mut Bloom, path: std::path::PathBuf, tx: &mut Tx| s.open_dialog(Dialog::prompt("Import mpv.conf", "Profile name", "Imported", "Import", "mpv-import", move |s, name, tx| {
        match s.config.import_mpv_conf(&path, name) {
            Ok(done) => {
                let left_out = done.filtered_options.len() + done.skipped_lines.len();
                s.config.set_default_mpv_profile(&done.profile_name);
                s.settings.profile = Some(done.profile_name);
                s.toast(&if left_out == 0 { format!("Imported {} options. This is the default profile now.", done.imported_count) } else { format!("Imported {} options and left out {left_out}. This is the default profile now.", done.imported_count) }, tx);
            }
            Err(reason) => s.toast(reason, tx),
        }
    }), tx);
    let other = move |s: &mut Bloom, tx: &mut Tx| s.open_dialog(Dialog::prompt("Import mpv.conf", "Where the file is", "", "Next", "mpv-import", move |s, path, tx| {
        let path = home_path(s, path);
        if path.is_file() { ask(s, path, tx); } else { s.toast("There is no such file", tx); }
    }), tx);
    if found.is_empty() { return other(s, tx); }
    let items = found.into_iter().map(|path| Item::new(path.display().to_string(), move |s: &mut Bloom, tx: &mut Tx| ask(s, path.clone(), tx))).chain([Item::new("Another file…", other)]).collect();
    s.open_menu(Menu { title: "Which file?".into(), at: At::Below("mpv-import".into()), items, opener: "mpv-import".into() }, tx);
}

fn input(app: &Bloom, form: &mut Form<'_>) {
    let device = if app.settings.controller { Device::Gamepad } else { Device::Keyboard };
    let group = app.settings.group.unwrap_or(ActionGroup::Navigation);
    let bindings = InputBindings::new(app.config.clone());
    let groups = [("Browsing", ActionGroup::Navigation), ("Playback", ActionGroup::Playback), ("Advanced playback", ActionGroup::Advanced)];
    form.group("What to change")
        .add("input-device", "Device", "", Control::Choice { options: vec!["Keyboard".into(), "Controller".into()], at: Some(usize::from(app.settings.controller)),
            set: Rc::new(|s, at, _| s.settings.controller = at == 1) })
        .add("input-group", "Where it applies", "", Control::Choice { options: groups.map(|known| known.0.to_owned()).to_vec(), at: groups.iter().position(|known| known.1 == group),
            set: Rc::new(move |s, at, _| s.settings.group = Some(groups[at].1)) });
    form.group(groups.iter().find(|known| known.1 == group).map_or("", |known| known.0));
    for &action in Action::ALL.iter().filter(|action| action.group() == group) {
        let waiting = app.settings.capture == Some(action);
        let names: Vec<String> = bindings.for_action(device, action).iter().map(bloom_config::input::Binding::label).collect();
        let label = match (waiting, names.is_empty()) {
            (true, _) => if app.settings.controller { "Press a button…".to_owned() } else { "Press a key…".to_owned() },
            (_, true) => "Not set".into(),
            _ => names.join(", "),
        };
        form.button(binding_key(action), action.label(), action.description(), label, move |s, tx| {
            let device = if s.settings.controller { Device::Gamepad } else { Device::Keyboard };
            let opener = binding_key(action);
            s.open_menu(Menu { title: action.label().into(), at: At::Below(opener.clone()), opener, items: vec![
                Item::new("Change", move |s: &mut Bloom, tx: &mut Tx| s.capture(action, tx)).icon(icons::EDIT),
                Item::new("Clear", move |s: &mut Bloom, _: &mut Tx| InputBindings::new(s.config.clone()).set(device, action, &[])).icon(icons::CLOSE),
                Item::new("Back to default", move |s: &mut Bloom, _: &mut Tx| InputBindings::new(s.config.clone()).reset(device, action)).icon(icons::REPLAY),
            ] }, tx);
        });
    }
    form.group("Reset")
        .button("input-reset-group", "Reset this list", "", "Reset", move |s, tx| {
            InputBindings::new(s.config.clone()).reset_group(device, group);
            s.toast("Controls reset", tx);
        })
        .button("input-reset-all", "Reset every control", "On the keyboard and the controller.", "Reset", |s, tx| {
            s.open_dialog(Dialog::confirm("Reset every control?", "Your own keys and buttons are replaced by the defaults.", "Reset", "input-reset-all", |s, tx| {
                InputBindings::new(s.config.clone()).reset_all();
                s.toast("Controls reset", tx);
            }).destructive(), tx);
        });
}

/// The libraries Home's featured titles may come from: those of the server in use.
fn hero_libraries(app: &Bloom) -> Vec<(String, String)> {
    let own = &app.workspace.active_connection_id;
    app.library.views.iter().filter(|view| own.is_empty() || view.id.connection() == own).map(|view| (view.id.id().to_owned(), view.name.clone())).collect()
}

/// Empty stands for every library, so that new ones are in. Other servers' libraries stay as they are.
fn feature_library(s: &mut Bloom, id: &str, on: bool, tx: &mut Tx) {
    let shown = hero_libraries(s);
    let saved = s.config.hero_library_ids();
    let every = !shown.iter().any(|(id, _)| saved.contains(id));
    let (here, mut others): (Vec<String>, Vec<String>) = saved.into_iter().partition(|id| shown.iter().any(|(known, _)| known == id));
    let chosen: Vec<String> = shown.iter().map(|(id, _)| id.clone()).filter(|known| if known == id { on } else { every || here.contains(known) }).collect();
    if chosen.is_empty() { return s.toast("At least one library has to stay", tx); }
    if chosen.len() < shown.len() { others.extend(chosen); }
    s.config.set_hero_library_ids(others);
}

pub fn binding_key(action: Action) -> String { format!("bind-{action}") }

fn integrations(form: &mut Form<'_>) {
    form.group("MDBList").note("Adds ratings from IMDb, Metacritic and other sources.")
        .text("mdblist-key", "API key", "", "Paste your key", true, Config::mdblist_api_key, Config::set_mdblist_api_key);
    form.group("Seerr").note("Search for titles you don't have yet and request them from Bloom. Works with Jellyseerr and Overseerr.")
        .text("seerr-url", "Address", "", "http://192.168.1.20:5055", false, Config::seerr_base_url, Config::set_seerr_base_url)
        .text("seerr-key", "API key", "", "Paste your key", true, Config::seerr_api_key, Config::set_seerr_api_key);
    form.group("Intros and credits")
        .toggle("segments", "Fill in missing markers", "Asks online providers when your server has no intro, recap or credits markers. Your server's own always win.",
            Config::external_segment_providers_enabled, Config::set_external_segment_providers_enabled);
}

fn about(app: &Bloom, form: &mut Form<'_>) {
    let c = form.config;
    form.group("Account");
    if let Some(space) = app.spaces.get(app.space) { form.info("account", "Signed in to", format!("{} · {}", space.name, space.sources)); }
    if !app.account.kind.is_empty() { form.info("server", "Server", format!("{} · {}", app.account.kind, app.account.server)); }
    form.button("history", "Watch history", "What you watched, newest first.", "Open", |s, tx| s.open(Page::History, tx))
        .button("devices", "Signed-in devices", "Where this account is in use.", "Open", |s, tx| s.open(Page::Devices, tx));
    if app.can.taste {
        form.button("taste", "Titles you like", "Pick a few, and recommendations start from your taste.", "Pick", |s, tx| { s.open(Page::Taste, tx); s.taste.from_settings = true; });
    }
    form.button("sign-out", "Sign out", "Bloom forgets this account's password on this device.", "Sign out", super::session::sign_out);
    updates(app, form);
    form.group("Troubleshooting")
        .choice("log-level", "Log detail", "Warnings and errors are always kept.", options(&[("Normal", LogLevel::Info), ("Verbose", LogLevel::Debug), ("Quiet", LogLevel::Quiet)]), c.log_level(), Config::set_log_level);
}

fn updates(app: &Bloom, form: &mut Form<'_>) {
    let c = form.config;
    let build = bloom_updates::Build::current();
    let version = if build.channel == UpdateChannel::Dev { format!("{} · {}", build.version, build.id) } else { build.version };
    form.group("Bloom").info("version", "Version", version);
    let Some(update) = &app.update else { return };
    let checked = jiff::Timestamp::from_str(&c.last_update_check_at()).ok().map(|at| at.to_zoned(jiff::tz::TimeZone::system()).strftime(if crate::clock::is_12_hour() { "%-d %B %Y, %-I:%M %p" } else { "%-d %B %Y, %H:%M" }).to_string());
    form.button("update-check", "Check for a new version", updates::status(update), if update.phase == Phase::Checking { "Checking…" } else { "Check now" }, |s, _| updates::check(s));
    if let Some(manifest) = update.found() {
        let name = format!("Bloom {}", manifest.version);
        if update.can_install() {
            let label = match update.phase {
                Phase::Idle => "Install".to_owned(),
                Phase::Checking => "Checking…".to_owned(),
                Phase::Downloading { progress } if progress > 0.0 => format!("Downloading {:.0}%", progress * 100.0),
                Phase::Downloading { .. } => "Downloading…".to_owned(),
                Phase::Launched => "Closing Bloom…".to_owned(),
            };
            form.button("update-install", format!("Install {name}"), "Bloom closes, and opens again when it is installed.", label, |s, _| updates::install(s));
        } else if !update.is_package_managed() && cfg!(windows) {
            if !manifest.installer.url.is_empty() { form.button("update-installer", format!("Installer for {name}"), "", "Download", |s, _| updates::open_installer(s)); }
            if !manifest.portable.url.is_empty() { form.button("update-portable", format!("Portable {name}"), "", "Download", |s, _| updates::open_portable(s)); }
        }
        if !manifest.notes.trim().is_empty() {
            let notes = manifest.notes.trim().to_owned();
            form.button("update-notes", "What's new", "", "Read", move |s, tx| s.open_dialog(Dialog::note(name.as_str(), notes.as_str(), "update-notes"), tx));
        }
        form.button("update-page", "Release page", "Opens in your browser.", "Open", |s, _| updates::open_page(s));
    }
    form.toggle("auto-update", "Check when Bloom starts", "At most twice a day.", Config::auto_update_check_enabled, Config::set_auto_update_check_enabled)
        .add("channel", "Channel", match update.next_channel {
            Some(UpdateChannel::Dev) => "Changes to development builds once the check or download is over.",
            Some(UpdateChannel::Stable) => "Changes to stable versions once the check or download is over.",
            None => "Development builds get changes first, and break more often.",
        }, Control::Choice {
            options: vec!["Stable".into(), "Development".into()], at: Some(usize::from(update.channel == UpdateChannel::Dev)),
            set: Rc::new(|s, at, _| updates::set_channel(s, if at == 1 { UpdateChannel::Dev } else { UpdateChannel::Stable })),
        })
        .info("last-check", "Last checked", checked.unwrap_or_else(|| "Never".to_owned()));
}

/// A line of text as mpv draws it with the default profile. Another profile, or a subtitle with a
/// style of its own, looks different.
fn subtitle_preview(app: &Bloom, u: &Ui) -> El {
    let (c, m) = (&u.c, &u.m);
    let name = app.config.default_mpv_profile();
    let style = bloom_policy::subtitle_style::preview_properties(&app.config.subtitle_appearance(), &app.config.mpv_profile(&name).args());
    let text = |wanted: &str| style.iter().find(|(name, _)| *name == wanted).map_or("", |(_, value)| value.as_str());
    let number = |wanted: &str, otherwise: f32| text(wanted).parse::<f32>().ok().filter(|value| value.is_finite()).unwrap_or(otherwise);
    let color = |wanted: &str, otherwise: u32| mpv_color(text(wanted)).unwrap_or(crate::theme::hex(otherwise));
    let h = m.px(if m.is_desktop() { 190.0 } else { 300.0 });
    let w = (h * 16.0 / 9.0).round();
    // mpv measures in a picture 720 lines tall.
    let scale = h / 720.0;
    let (boxed, border) = (text("sub-border-style") == "opaque-box", number("sub-border-size", 1.65).max(0.0) * scale);
    let size = (number("sub-font-size", 38.0) * number("sub-scale", 1.0) * scale).max(1.0);
    let bottom = 34.0 * scale + (100.0 - number("sub-pos", 100.0)) / 100.0 * h;
    let (family, weight) = match text("sub-font") {
        "Gandhi Sans" => (rune::Family::Named("Gandhi Sans"), 400.0), "Gandhi Sans Bold" => (rune::Family::Named("Gandhi Sans"), 700.0),
        "serif" => (rune::Family::Named("serif"), 400.0), "monospace" => (rune::Family::Mono, 400.0), "Arial" => (rune::Family::Named("Arial"), 400.0), "Verdana" => (rune::Family::Named("Verdana"), 400.0),
        _ => (rune::Family::Named("sans-serif"), 400.0),
    };
    let line = |words: &'static str| {
        let mut cue = rune::text(words).font(rune::TextStyle::new(size, weight).family(family).lh((size * 1.25).round())).color(color("sub-color", 0xffffff)).nowrap();
        if !boxed {
            let away = number("sub-shadow-offset", 0.0).max(0.0) * scale;
            if away > 0.0 { cue = cue.text_shadow(away, away, 0.0, color("sub-shadow-color", 0)); }
            cue = cue.text_stroke(border, color("sub-border-color", 0));
        }
        cue
    };
    let mut cue = col().items_center().child(line("I never said it would be easy.")).child(line("Only that it would be worth it."));
    if boxed { cue = cue.px(border.max(1.0)).py(border.max(1.0)).fill(color("sub-border-color", 0)); }
    rune::el().key("subtitle-preview").role("img").label("Subtitle preview").size(w, h).clip_rounded(m.radius_control).border(1.0, c.border)
        .linear_gradient(std::f32::consts::PI, crate::theme::scene())
        .child(row().pin(Some(0.0), None, Some(0.0), Some(bottom)).justify_center().child(cue))
        .child(u.caption(format!("Preview · {name}")).color(c.on_art.alpha(0.8)).absolute(m.space_m, m.space_s))
}

/// "#RRGGBB" or "#AARRGGBB".
fn mpv_color(text: &str) -> Option<rune::Color> {
    let digits = text.strip_prefix('#').filter(|digits| matches!(digits.len(), 6 | 8))?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    Some(crate::theme::hex(value & 0xff_ffff).alpha(if digits.len() == 8 { (value >> 24) as f32 / 255.0 } else { 1.0 }))
}

/// Says once that settings are lost when Bloom closes. A failure after they could be saved again is news.
pub fn tell_unsaved(s: &mut Bloom, tx: &mut Tx) {
    let failed = s.config.last_persistence_error();
    if let Some(why) = failed.as_ref().filter(|_| !s.told_unsaved) { s.toast_for(&format!("Your settings can't be saved. {why}"), 10.0, tx); }
    s.told_unsaved = failed.is_some();
}

/// Above every section while the settings can't be saved.
fn unsaved(app: &Bloom, u: &Ui) -> Option<El> {
    let (c, m, why) = (&u.c, &u.m, app.config.last_persistence_error()?);
    let copy = col().shrink().min_w(0.0).gap(m.space_xs).child(u.strong("Your settings can't be saved")).child(u.body(why).color(c.text_2).wrap());
    Some(row().w_full().px(m.page_x).pb(m.space_m).child(row().key("settings-unsaved").role("alert").w_full().center_y().gap(m.space_m).px(m.space_m).py(m.space_m).radius(m.radius_control).fill(c.fill).border(1.0, c.border).child(u.icon(icons::ERROR, m.icon_nav, c.error)).child(copy)))
}

pub fn view(app: &Bloom, u: &Ui) -> El {
    let (c, m) = (&u.c, &u.m);
    let rail_w = m.px(if m.is_desktop() { 200.0 } else { 440.0 });
    let rail = col().key("settings-rail").role("tablist").w(rail_w).gap(m.space_xs).children(SECTIONS.map(|(section, name, glyph)| {
        let on = app.settings.section == section;
        let key = rail_key(section);
        let watch = key.clone();
        let icon = if on { u.icon_filled(glyph, m.icon_nav, c.accent) } else { u.icon(glyph, m.icon_nav, c.text_3) };
        let line = row().key(key).role("tab").label(name).checked(on).w_full().center_y().h(if m.is_desktop() { m.nav_item_h } else { m.button_l }).px(m.space_m).gap(m.space_m)
            .radius(m.radius_control).fill(if on { c.selected } else { c.fill.alpha(0.0) }).hover_fill(if on { c.selected } else { c.fill }).cursor(rune::Cursor::Pointer)
            .child(icon).child(u.strong(name).color(if on { c.text } else { c.text_2 }).nowrap());
        u.ring(line.focusable(true), m.radius_control).press_on_return()
            // Moving through the list shows each section, so its rows are one press away.
            .on_focus_change(move |s: &mut Bloom, on, _| { s.on_focus(&watch, on); if on { s.settings.section = section; } })
            .on_press_tx(move |s: &mut Bloom, tx: &mut Tx| { s.settings.section = section; if s.config.layout_mode() == LayoutMode::TenFoot { s.enter_content(tx); } })
    }));
    let list = page::scroller(u, &format!("settings-body-{:?}{}", app.settings.section, if app.settings.section == Section::Spaces { spaces::place(&app.settings.level) } else { String::new() })).scroll_margin(m.section_gap * 1.5).scroll_edge_fade(m.shelf_room)
        .pt(m.shelf_room).px(m.space_s).child(form(app).view(app, u).max_w(m.px(if m.is_desktop() { 760.0 } else { 1500.0 })));
    // In view while the rows below it change it.
    let list = if app.settings.section == Section::Subtitles { col().absolute(0.0, 0.0).w_full().h_full().gap(m.space_m).pt(m.shelf_room).child(row().px(m.space_m).child(subtitle_preview(app, u))).child(rune::el().w_full().grow(1.0).min_h(0.0).child(list)) } else { list };
    let body = row().w_full().h_full().px(m.page_x).gap(m.space_xl).child(rail.pt(m.shelf_room))
        .child(rune::el().grow(1.0).min_w(0.0).h_full().child(list));
    let art = app.library.titles.iter().next();
    page::plain(u, art.map(|t| (t.id.tag(), &t.backdrop)), col().w_full().child(page::header(u, "Settings", "", None)).children(unsaved(app, u)), body)
}
