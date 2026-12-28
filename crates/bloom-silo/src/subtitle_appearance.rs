//! Silo's subtitle appearance document against Bloom's.

use bloom_models::provider::{
    CatalogMetadata, CatalogParseError, ProviderCatalogOperation, ProviderCatalogResponse,
};
use bloom_models::subtitle_appearance::{
    SubtitleAppearance, SubtitleAppearancePatch, SubtitleBackground, SubtitleColor, SubtitleFont,
    SubtitleOutline, SubtitleShadow,
};
use serde_json::{Map, Value, json};

use crate::catalog::{answers, invalid};
use crate::json::{Wire, compact, parse_object};

type Object = Map<String, Value>;

/// Silo's font sizes in Bloom's percent: "large" is the web player's 100% (32 px at 720p).
const FONT_SIZES: &[(&str, i32)] = &[
    ("small", 75),
    ("medium", 80),
    ("large", 100),
    ("xlarge", 125),
    ("xxlarge", 150),
];

fn wire_font_size(percent: i32) -> &'static str {
    match percent {
        ..=77 => "small",
        78..=90 => "medium",
        91..=112 => "large",
        113..=137 => "xlarge",
        _ => "xxlarge",
    }
}

/// The Bloom fields a document sets. "top", `textOpacity` and anything newer have none.
fn canonical(document: &Object) -> SubtitleAppearancePatch {
    let color = |key: &str| SubtitleColor::parse_rgb(document.text(key));
    let outlined = document.flag("textOutline");
    let mut patch = SubtitleAppearancePatch {
        size_percent: FONT_SIZES
            .iter()
            .find(|(name, _)| *name == document.text("fontSize"))
            .map(|(_, percent)| *percent),
        font: match document.text("fontFamily") {
            "serif" => Some(SubtitleFont::Serif),
            "monospace" => Some(SubtitleFont::Monospace),
            // Bloom's default font, the profile's, is a sans-serif one already.
            "sans-serif" => Some(SubtitleFont::Default),
            _ => None,
        },
        text_color: color("fontColor"),
        outline_color: color("textOutlineColor"),
        background_color: color("backgroundColor"),
        background_opacity: document
            .number("backgroundOpacity")
            .filter(|opacity| (0.0..=100.0).contains(opacity))
            .map(|opacity| opacity.round() as i32),
        position_percent: match document.text("position") {
            "bottom" => Some(0),
            "lower-third" => Some(5),
            _ => None,
        },
        ..SubtitleAppearancePatch::default()
    };
    let style = document.text("backgroundStyle");
    match style {
        "box" => patch.background = Some(SubtitleBackground::Box),
        "shadow" | "outline" | "none" => {
            patch.background = Some(SubtitleBackground::Off);
            patch.shadow = Some(match style {
                "shadow" => SubtitleShadow::Medium,
                "none" => SubtitleShadow::Off,
                _ => SubtitleShadow::Default,
            });
            if style == "outline" || outlined {
                patch.outline = Some(SubtitleOutline::Medium);
            } else if style == "none" {
                patch.outline = Some(SubtitleOutline::Off);
            }
        }
        _ => {}
    }
    patch
}

/// `base` with Bloom's fields written over it, so fields Bloom does not know survive.
fn document(appearance: &SubtitleAppearance, base: Object) -> Object {
    let mut document = base;
    // The profile's colour has no Silo value: the base's stays, else the web player's default.
    for (key, color, fallback) in [
        ("fontColor", appearance.text_color, "#ffffff"),
        ("textOutlineColor", appearance.outline_color, "#000000"),
    ] {
        if color != SubtitleColor::Profile {
            document.insert(key.into(), color.to_string().to_lowercase().into());
        } else if !document.at(key).is_string() {
            document.insert(key.into(), fallback.into());
        }
    }
    let style = if appearance.background == SubtitleBackground::Box {
        "box"
    } else if matches!(
        appearance.shadow,
        SubtitleShadow::Soft | SubtitleShadow::Medium | SubtitleShadow::Strong
    ) {
        "shadow"
    } else if appearance.outline == SubtitleOutline::Off {
        "none"
    } else {
        // mpv outlines text unless the outline is off.
        "outline"
    };
    let outlined = matches!(
        appearance.outline,
        SubtitleOutline::Thin | SubtitleOutline::Medium | SubtitleOutline::Thick
    );
    for (key, value) in [
        ("fontSize", json!(wire_font_size(appearance.size_percent))),
        (
            "fontFamily",
            json!(match appearance.font {
                SubtitleFont::Serif => "serif",
                SubtitleFont::Monospace => "monospace",
                _ => "sans-serif",
            }),
        ),
        (
            "backgroundColor",
            json!(appearance.background_color.to_string().to_lowercase()),
        ),
        ("backgroundOpacity", json!(appearance.background_opacity)),
        ("backgroundStyle", json!(style)),
        (
            "textOutline",
            json!(matches!(style, "box" | "shadow") && outlined),
        ),
        (
            "position",
            json!(if appearance.position_percent >= 5 {
                "lower-third"
            } else {
                "bottom"
            }),
        ),
    ] {
        document.insert(key.into(), value);
    }
    document
}

/// The write: the document as a JSON string.
pub(crate) fn request_body(appearance: &SubtitleAppearance, base_document: &str) -> Vec<u8> {
    let document = document(appearance, parse_document(base_document));
    compact(&json!({ "value": compact(&document.into()) })).into_bytes()
}

/// The object a setting value holds. Older writers encoded it into a JSON string once more.
fn parse_document(value: &str) -> Object {
    match serde_json::from_str(value) {
        Ok(Value::Object(object)) => object,
        Ok(Value::String(inner)) => parse_object(inner.as_bytes()).unwrap_or_default(),
        _ => Object::default(),
    }
}

pub(crate) fn parse_response(
    operation: ProviderCatalogOperation,
    body: &[u8],
) -> Result<ProviderCatalogResponse, CatalogParseError> {
    // Removing the override answers 204.
    if operation == ProviderCatalogOperation::SetSubtitleAppearance && body.trim_ascii().is_empty()
    {
        return Ok(ProviderCatalogResponse::default());
    }
    let object = parse_object(body).unwrap_or_default();
    let (Some(effective), Some(has_device_override)) = (
        object.at("effective_value").as_str(),
        object.at("has_device_override").as_bool(),
    ) else {
        return invalid("Invalid Silo subtitle appearance response");
    };
    let document = parse_document(effective);
    let has_value = !document.is_empty();
    Ok(answers(CatalogMetadata::SubtitleAppearance {
        appearance: canonical(&document),
        has_value,
        has_device_override,
        document: if has_value {
            compact(&document.into())
        } else {
            String::new()
        },
    }))
}
