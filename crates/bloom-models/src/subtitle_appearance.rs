//! How text subtitles look. `bloom-policy` turns this into mpv options.

use std::fmt;

use serde::Serialize;
use serde_json::{Map, Value};

named_enum! {
    pub enum SubtitleFont {
        /// Sets no font.
        Default => "default",
        GandhiSans => "gandhi-sans",
        GandhiSansBold => "gandhi-sans-bold",
        SansSerif => "sans-serif",
        Serif => "serif",
        Monospace => "monospace",
        Arial => "arial",
        Verdana => "verdana",
    } default Default
}

impl SubtitleFont {
    /// The family mpv and the Settings preview use. Gandhi Sans ships in Bloom's mpv fonts
    /// directory; fontconfig and DirectWrite resolve the others everywhere.
    pub fn family(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::GandhiSans => Some("Gandhi Sans"),
            Self::GandhiSansBold => Some("Gandhi Sans Bold"),
            Self::SansSerif => Some("sans-serif"),
            Self::Serif => Some("serif"),
            Self::Monospace => Some("monospace"),
            Self::Arial => Some("Arial"),
            Self::Verdana => Some("Verdana"),
        }
    }
}

named_enum! {
    pub enum SubtitleOutline {
        Default => "default", Off => "off", Thin => "thin", Medium => "medium", Thick => "thick",
    } default Default
}

named_enum! {
    pub enum SubtitleShadow {
        Default => "default", Off => "off", Soft => "soft", Medium => "medium", Strong => "strong",
    } default Default
}

named_enum! {
    pub enum SubtitleBackground { Off => "off", Box => "box" } default Off
}

/// `#RRGGBB`, or the MPV profile's own colour. An explicit white still applies under a profile
/// with other colours, so the two differ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SubtitleColor {
    #[default]
    Profile,
    Rgb(u8, u8, u8),
}

impl SubtitleColor {
    /// `#RRGGBB` in any case, or `default`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("default") {
            Some(Self::Profile)
        } else {
            Self::parse_rgb(text)
        }
    }

    /// `#RRGGBB` only.
    pub fn parse_rgb(text: &str) -> Option<Self> {
        let digits = text.trim().strip_prefix('#')?;
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from_str_radix(digits, 16).ok()?;
        let [_, r, g, b] = value.to_be_bytes();
        Some(Self::Rgb(r, g, b))
    }
}

impl fmt::Display for SubtitleColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Profile => f.write_str("default"),
            Self::Rgb(r, g, b) => write!(f, "#{r:02X}{g:02X}{b:02X}"),
        }
    }
}

impl Serialize for SubtitleColor {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// The user's choice. A field at its default leaves mpv's own styling alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleAppearance {
    pub size_percent: i32,
    pub font: SubtitleFont,
    pub text_color: SubtitleColor,
    pub outline_color: SubtitleColor,
    pub outline: SubtitleOutline,
    pub shadow: SubtitleShadow,
    pub background: SubtitleBackground,
    /// Always an explicit colour.
    pub background_color: SubtitleColor,
    pub background_opacity: i32,
    /// How far above the default bottom position, in % of the screen height.
    pub position_percent: i32,
    /// Also restyle styled (ASS/SSA) subtitles.
    pub apply_to_styled: bool,
}

impl Default for SubtitleAppearance {
    fn default() -> Self {
        Self {
            size_percent: 100,
            font: SubtitleFont::Default,
            text_color: SubtitleColor::Profile,
            outline_color: SubtitleColor::Profile,
            outline: SubtitleOutline::Default,
            shadow: SubtitleShadow::Default,
            background: SubtitleBackground::Off,
            background_color: SubtitleColor::Rgb(0, 0, 0),
            background_opacity: 75,
            position_percent: 0,
            apply_to_styled: false,
        }
    }
}

/// Some appearance fields: a settings change, or what a provider's document sets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleAppearancePatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_percent: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<SubtitleFont>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_color: Option<SubtitleColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline_color: Option<SubtitleColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline: Option<SubtitleOutline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<SubtitleShadow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<SubtitleBackground>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_color: Option<SubtitleColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_opacity: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_percent: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply_to_styled: Option<bool>,
}

impl SubtitleAppearancePatch {
    /// The valid values under camelCase keys; anything else is ignored.
    pub fn from_values(values: &Map<String, Value>) -> Self {
        Self::read(|camel, _| values.get(camel))
    }

    fn read<'a>(value: impl Fn(&str, &str) -> Option<&'a Value>) -> Self {
        let number = |camel, snake| {
            let number = value(camel, snake)?
                .as_f64()
                .filter(|number| number.is_finite())?;
            Some(number.clamp(-1.0e6, 1.0e6).round() as i32)
        };
        let text = |camel, snake| value(camel, snake).and_then(Value::as_str);
        Self {
            size_percent: number("sizePercent", "size_percent"),
            font: text("font", "font").and_then(SubtitleFont::from_name),
            text_color: text("textColor", "text_color").and_then(SubtitleColor::parse),
            outline_color: text("outlineColor", "outline_color").and_then(SubtitleColor::parse),
            outline: text("outline", "outline").and_then(SubtitleOutline::from_name),
            shadow: text("shadow", "shadow").and_then(SubtitleShadow::from_name),
            background: text("background", "background").and_then(SubtitleBackground::from_name),
            background_color: text("backgroundColor", "background_color")
                .and_then(SubtitleColor::parse_rgb),
            background_opacity: number("backgroundOpacity", "background_opacity"),
            position_percent: number("positionPercent", "position_percent"),
            apply_to_styled: value("applyToStyled", "apply_to_styled").and_then(Value::as_bool),
        }
    }
}

impl SubtitleAppearance {
    pub const SIZE_PERCENT: Steps = Steps {
        min: 75,
        max: 200,
        step: 5,
    };
    pub const BACKGROUND_OPACITY: Steps = Steps {
        min: 25,
        max: 100,
        step: 5,
    };
    pub const POSITION_PERCENT: Steps = Steps {
        min: 0,
        max: 40,
        step: 5,
    };

    /// This appearance with the patch applied. Numbers snap into their range and steps.
    pub fn with(&self, patch: &SubtitleAppearancePatch) -> Self {
        let background_color = patch
            .background_color
            .filter(|color| *color != SubtitleColor::Profile);
        Self {
            size_percent: patch
                .size_percent
                .map_or(self.size_percent, |value| Self::SIZE_PERCENT.snap(value)),
            font: patch.font.unwrap_or(self.font),
            text_color: patch.text_color.unwrap_or(self.text_color),
            outline_color: patch.outline_color.unwrap_or(self.outline_color),
            outline: patch.outline.unwrap_or(self.outline),
            shadow: patch.shadow.unwrap_or(self.shadow),
            background: patch.background.unwrap_or(self.background),
            background_color: background_color.unwrap_or(self.background_color),
            background_opacity: patch
                .background_opacity
                .map_or(self.background_opacity, |value| {
                    Self::BACKGROUND_OPACITY.snap(value)
                }),
            position_percent: patch
                .position_percent
                .map_or(self.position_percent, |value| {
                    Self::POSITION_PERCENT.snap(value)
                }),
            apply_to_styled: patch.apply_to_styled.unwrap_or(self.apply_to_styled),
        }
    }

    /// The snake_case object `app.json` stores.
    pub fn to_config(&self) -> Value {
        serde_json::json!({
            "size_percent": self.size_percent,
            "font": self.font,
            "text_color": self.text_color,
            "outline_color": self.outline_color,
            "outline": self.outline,
            "shadow": self.shadow,
            "background": self.background,
            "background_color": self.background_color,
            "background_opacity": self.background_opacity,
            "position_percent": self.position_percent,
            "apply_to_styled": self.apply_to_styled,
        })
    }

    /// Reads what [`Self::to_config`] wrote; missing or invalid values keep their default.
    pub fn from_config(object: &Value) -> Self {
        Self::default().with(&SubtitleAppearancePatch::read(|_, snake| object.get(snake)))
    }
}

/// The range and steps of a numeric setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Steps {
    pub min: i32,
    pub max: i32,
    pub step: i32,
}

impl Steps {
    pub fn snap(self, value: i32) -> i32 {
        let offset = f64::from(value.clamp(self.min, self.max) - self.min);
        self.min + (offset / f64::from(self.step)).round() as i32 * self.step
    }
}
