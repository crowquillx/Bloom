//! The subtitle appearance as mpv options.

use bloom_models::{
    SubtitleAppearance, SubtitleBackground, SubtitleColor, SubtitleOutline, SubtitleShadow,
};

/// The properties Bloom manages, in the order it applies them, with mpv 0.41's defaults. The
/// border and shadow names are the aliases every mpv release accepts.
const MANAGED: [(&str, &str); 10] = [
    ("sub-scale", "1"),
    ("sub-font", "sans-serif"),
    ("sub-color", "#FFFFFFFF"),
    ("sub-border-style", "outline-and-shadow"),
    ("sub-border-color", "#FF000000"),
    ("sub-border-size", "1.65"),
    ("sub-shadow-offset", "0"),
    ("sub-shadow-color", "#AF000000"),
    ("sub-pos", "100"),
    ("sub-ass-override", "scale"),
];

const FONT_SIZE: &str = "sub-font-size";
const DEFAULT_FONT_SIZE: &str = "38";
/// The opaque box's margin around each line, in mpv's scaled pixels.
const BOX_PADDING: &str = "4";
const SHADOW_COLOR: &str = "#C0000000";

/// An mpv property and its value.
pub type MpvProperty = (&'static str, String);

/// The mpv arguments for the fields that are not at their default. The profile's arguments go
/// first, so that these win and the rest keeps the profile's look.
pub fn mpv_arguments(appearance: &SubtitleAppearance) -> Vec<String> {
    let own = own_properties(appearance).into_iter();
    own.map(|(name, value)| format!("--{name}={value}"))
        .collect()
}

/// Every managed property as it is under `appearance`: its own value, else the last one in
/// `base_args` (what mpv started with, without [`mpv_arguments`]), else mpv's default.
pub fn mpv_properties(appearance: &SubtitleAppearance, base_args: &[String]) -> Vec<MpvProperty> {
    let own = own_properties(appearance);
    MANAGED
        .iter()
        .map(|(name, default)| {
            let value = own
                .iter()
                .find(|(own_name, _)| own_name == name)
                .map(|(_, value)| value.as_str())
                .or_else(|| base_value(base_args, name))
                .unwrap_or(default);
            (*name, value.to_owned())
        })
        .collect()
}

/// [`mpv_properties`] and the font size, for the preview in Settings.
pub fn preview_properties(
    appearance: &SubtitleAppearance,
    base_args: &[String],
) -> Vec<MpvProperty> {
    let mut properties = mpv_properties(appearance, base_args);
    let size = base_value(base_args, FONT_SIZE).unwrap_or(DEFAULT_FONT_SIZE);
    properties.push((FONT_SIZE, size.to_owned()));
    properties
}

/// The look with subtitles kept above what covers `percent` of the picture from below.
pub fn lifted(mut properties: Vec<MpvProperty>, percent: i32) -> Vec<MpvProperty> {
    for (name, value) in &mut properties {
        if *name == "sub-pos" && let Ok(place) = value.parse::<f64>() && place > f64::from(100 - percent) { *value = (100 - percent).to_string(); }
    }
    properties
}

/// What a live change must set. Both sides come from Bloom's appearances, never from mpv, so a
/// property changed with mpv's own keys is left alone until its field changes in Bloom.
pub fn changed_properties(from: &[MpvProperty], to: &[MpvProperty]) -> Vec<MpvProperty> {
    let is_new = |property: &&MpvProperty| !from.contains(property);
    to.iter().filter(is_new).cloned().collect()
}

fn own_properties(appearance: &SubtitleAppearance) -> Vec<MpvProperty> {
    let mut properties = Vec::new();
    let mut set = |name, value: String| properties.push((name, value));
    let defaults = SubtitleAppearance::default();
    if appearance.size_percent != defaults.size_percent {
        let scale = f64::from(appearance.size_percent) / 100.0;
        set("sub-scale", format!("{scale:.2}"));
    }
    if let Some(family) = appearance.font.family() {
        set("sub-font", family.into());
    }
    if appearance.text_color != SubtitleColor::Profile {
        set("sub-color", appearance.text_color.to_string());
    }
    match appearance.background {
        SubtitleBackground::Box => {
            // mpv draws the box in the outline colour with the outline size as its margin. A
            // shadow would add a second box.
            let color = with_opacity(appearance.background_color, appearance.background_opacity);
            set("sub-border-style", "opaque-box".into());
            set("sub-border-color", color);
            set("sub-border-size", BOX_PADDING.into());
            set("sub-shadow-offset", "0".into());
        }
        SubtitleBackground::Off => {
            if appearance.outline_color != SubtitleColor::Profile {
                set("sub-border-color", appearance.outline_color.to_string());
            }
            if let Some(size) = outline_size(appearance.outline) {
                set("sub-border-size", size.into());
            }
            if let Some(offset) = shadow_offset(appearance.shadow) {
                set("sub-shadow-offset", offset.into());
                if appearance.shadow != SubtitleShadow::Off {
                    set("sub-shadow-color", SHADOW_COLOR.into());
                }
            }
        }
    }
    if appearance.position_percent != defaults.position_percent {
        set("sub-pos", (100 - appearance.position_percent).to_string());
    }
    if appearance.apply_to_styled {
        // Only `force` restyles styled subtitles. It also breaks typesetting, hence the opt-in.
        set("sub-ass-override", "force".into());
    }
    properties
}

fn outline_size(outline: SubtitleOutline) -> Option<&'static str> {
    match outline {
        SubtitleOutline::Default => None,
        SubtitleOutline::Off => Some("0"),
        SubtitleOutline::Thin => Some("1.2"),
        SubtitleOutline::Medium => Some("2.4"),
        SubtitleOutline::Thick => Some("3.6"),
    }
}

fn shadow_offset(shadow: SubtitleShadow) -> Option<&'static str> {
    match shadow {
        SubtitleShadow::Default => None,
        SubtitleShadow::Off => Some("0"),
        SubtitleShadow::Soft => Some("0.75"),
        SubtitleShadow::Medium => Some("1.5"),
        SubtitleShadow::Strong => Some("2.5"),
    }
}

/// mpv's `#AARRGGBB`.
fn with_opacity(color: SubtitleColor, percent: i32) -> String {
    let alpha = (f64::from(percent.clamp(0, 100)) * 255.0 / 100.0).round() as u8;
    let (r, g, b) = match color {
        SubtitleColor::Rgb(r, g, b) => (r, g, b),
        // The box colour is always explicit; black is its default.
        SubtitleColor::Profile => (0, 0, 0),
    };
    format!("#{alpha:02X}{r:02X}{g:02X}{b:02X}")
}

/// The last value the arguments give a property, also under its newer name.
fn base_value<'a>(args: &'a [String], property: &str) -> Option<&'a str> {
    args.iter().rev().find_map(|arg| {
        let (name, value) = arg.strip_prefix("--")?.split_once('=')?;
        let name = match name {
            "sub-outline-color" => "sub-border-color",
            "sub-outline-size" => "sub-border-size",
            "sub-back-color" => "sub-shadow-color",
            name => name,
        };
        (name == property).then_some(value)
    })
}
