//! Reading mpv property snapshots. mpv may send a number, flag or choice in any JSON type.

use serde_json::{Map, Value};

/// mpv properties by name. A missing or null one was unavailable.
pub type Properties = Map<String, Value>;

pub(crate) fn text(properties: &Properties, name: &str) -> String {
    properties.get(name).map(scalar_text).unwrap_or_default()
}

/// Empty for lists and objects.
pub(crate) fn scalar_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => match number.as_f64() {
            // `10.0` reads as "10".
            Some(value) if number.is_f64() => value.to_string(),
            _ => number.to_string(),
        },
        Value::Null | Value::Array(_) | Value::Object(_) => String::new(),
    }
}

pub(crate) fn flag(properties: &Properties, name: &str) -> bool {
    match properties.get(name) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !matches!(text.to_lowercase().as_str(), "" | "0" | "false"),
        _ => false,
    }
}

pub(crate) fn number(properties: &Properties, name: &str) -> f64 {
    let number = match properties.get(name) {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    };
    number.unwrap_or_default()
}

pub(crate) fn object<'a>(properties: &'a Properties, name: &str) -> Option<&'a Properties> {
    properties.get(name)?.as_object()
}

pub(crate) fn list<'a>(properties: &'a Properties, name: &str) -> &'a [Value] {
    properties
        .get(name)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}
