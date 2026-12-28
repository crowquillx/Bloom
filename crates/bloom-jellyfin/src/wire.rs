//! Reading wire JSON: a missing or mistyped member reads as empty, as every Jellyfin mapping wants.

use serde_json::{Map, Value};

/// Members of a JSON object.
pub(crate) trait Wire {
    fn member(&self, key: &str) -> Option<&Value>;

    fn text(&self, key: &str) -> String {
        self.str(key).to_owned()
    }
    fn str(&self, key: &str) -> &str {
        self.member(key).and_then(Value::as_str).unwrap_or_default()
    }
    fn flag(&self, key: &str) -> bool {
        self.member(key)
            .and_then(Value::as_bool)
            .unwrap_or_default()
    }
    fn number(&self, key: &str) -> f64 {
        self.member(key).and_then(Value::as_f64).unwrap_or_default()
    }
    fn int(&self, key: &str) -> i32 {
        self.opt_int(key).unwrap_or_default()
    }
    fn opt_int(&self, key: &str) -> Option<i32> {
        whole(self.member(key)?)?.try_into().ok()
    }
    /// An index, where the server's -1 means there is none.
    fn index(&self, key: &str) -> Option<i32> {
        self.opt_int(key).filter(|index| *index >= 0)
    }
    /// A 64-bit count, which some serializers write as text.
    fn long(&self, key: &str) -> i64 {
        let value = self.member(key);
        value
            .and_then(whole)
            .or_else(|| value?.as_str()?.trim().parse().ok())
            .unwrap_or_default()
    }
    /// .NET ticks (100 ns) in milliseconds, never negative.
    fn ticks_ms(&self, key: &str) -> i64 {
        self.long(key).max(0) / TICKS_PER_MS
    }
    fn list(&self, key: &str) -> &[Value] {
        self.member(key)
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }
}

impl Wire for Value {
    fn member(&self, key: &str) -> Option<&Value> {
        self.get(key)
    }
}

impl Wire for Map<String, Value> {
    fn member(&self, key: &str) -> Option<&Value> {
        self.get(key)
    }
}

const TICKS_PER_MS: i64 = 10_000;

pub(crate) fn ms_to_ticks(ms: i64) -> i64 {
    ms.max(0).saturating_mul(TICKS_PER_MS)
}

fn whole(value: &Value) -> Option<i64> {
    // `1.0` is a whole number too.
    value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|n| n.fract() == 0.0 && n.abs() < 9.2e18)
            .map(|n| n as i64)
    })
}

/// Text, or a whole number as text: codec tags come as either.
pub(crate) fn loose_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(number @ Value::Number(_)) => {
            whole(number).map_or_else(|| number.to_string(), |n| n.to_string())
        }
        _ => String::new(),
    }
}

/// A number, or text that holds one.
pub(crate) fn loose_int(value: Option<&Value>) -> i32 {
    let number = match value {
        Some(Value::String(text)) => text.trim().parse().ok(),
        Some(value) => whole(value),
        None => None,
    };
    number
        .and_then(|n: i64| n.try_into().ok())
        .unwrap_or_default()
}

/// Parses a body, with or without a byte order mark.
pub(crate) fn parse(body: &[u8]) -> serde_json::Result<Value> {
    serde_json::from_slice(body.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(body))
}

pub(crate) fn parse_object(body: &[u8]) -> Option<Map<String, Value>> {
    match parse(body).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// Names from a list of strings or `{"Name"}` objects.
pub(crate) fn names(values: &[Value]) -> Vec<String> {
    let name = |value: &Value| match value {
        Value::String(name) => Some(name.clone()),
        Value::Object(object) => Some(object.text("Name")).filter(|name| !name.is_empty()),
        _ => None,
    };
    values.iter().filter_map(name).collect()
}

/// [`names`] without empty and repeated ones.
pub(crate) fn unique_names(values: &[Value]) -> Vec<String> {
    let mut unique: Vec<String> = Vec::new();
    for name in names(values) {
        if !name.is_empty() && !unique.contains(&name) {
            unique.push(name);
        }
    }
    unique
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ticks_stay_in_range() {
        let ms = |ticks: i64| json!({ "t": ticks }).ticks_ms("t");
        assert_eq!((ms(10_000_000), ms(-1)), (1000, 0));
        assert_eq!((ms_to_ticks(1000), ms_to_ticks(-1)), (10_000_000, 0));
        assert_eq!(ms_to_ticks(i64::MAX), i64::MAX);
    }
}
