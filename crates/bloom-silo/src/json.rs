//! Lenient reads of wire JSON: a missing or mistyped member reads as empty, so one bad field costs
//! that field and not the whole answer.

use std::sync::LazyLock;

use serde_json::{Map, Number, Value};

static NULL: Value = Value::Null;
pub(crate) static EMPTY_MAP: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);

/// Largest integer a double, and so JSON from any sender, holds exactly.
const MAX_EXACT_INTEGER: f64 = 9_007_199_254_740_991.0;

pub(crate) trait Wire {
    /// The member, or `null`.
    fn at(&self, key: &str) -> &Value;
    fn has(&self, key: &str) -> bool;

    /// The string member; anything else is empty.
    fn text(&self, key: &str) -> &str {
        self.at(key).as_str().unwrap_or_default()
    }
    fn owned(&self, key: &str) -> String {
        self.text(key).to_owned()
    }
    fn trimmed(&self, key: &str) -> String {
        self.text(key).trim().to_owned()
    }
    /// The first member of `keys` that is a non-empty string.
    fn first_text(&self, keys: &[&str]) -> String {
        keys.iter()
            .map(|key| self.text(key))
            .find(|text| !text.is_empty())
            .unwrap_or_default()
            .to_owned()
    }
    fn flag(&self, key: &str) -> bool {
        self.at(key).as_bool().unwrap_or_default()
    }
    fn int(&self, key: &str) -> Option<i32> {
        int32(self.at(key))
    }
    fn number(&self, key: &str) -> Option<f64> {
        self.at(key).as_f64()
    }
    fn list(&self, key: &str) -> &[Value] {
        self.at(key).as_array().map_or(&[], Vec::as_slice)
    }
    fn object(&self, key: &str) -> &Map<String, Value> {
        self.at(key).as_object().unwrap_or(&EMPTY_MAP)
    }
    /// The strings of an array member.
    fn texts(&self, key: &str) -> Vec<String> {
        strings(self.list(key))
    }
}

impl Wire for Map<String, Value> {
    fn at(&self, key: &str) -> &Value {
        self.get(key).unwrap_or(&NULL)
    }
    fn has(&self, key: &str) -> bool {
        self.contains_key(key)
    }
}

impl Wire for Value {
    fn at(&self, key: &str) -> &Value {
        self.get(key).unwrap_or(&NULL)
    }
    fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
}

pub(crate) fn strings(values: &[Value]) -> Vec<String> {
    values
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// A whole number in range. `7.0` counts, `7.5` does not.
pub(crate) fn int32(value: &Value) -> Option<i32> {
    int64(value).and_then(|number| i32::try_from(number).ok())
}

pub(crate) fn int64(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        let number = value.as_f64()?;
        (number.fract() == 0.0 && number.abs() < i64::MAX as f64).then_some(number as i64)
    })
}

/// A whole number above zero that JSON holds exactly.
pub(crate) fn positive_integer(value: &Value) -> Option<i64> {
    let number = value.as_f64()?;
    (number > 0.0 && number <= MAX_EXACT_INTEGER && number.fract() == 0.0).then_some(number as i64)
}

/// The number as JSON writes it shortest: `7`, not `7.0`.
pub(crate) fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() <= MAX_EXACT_INTEGER {
        Value::from(value as i64)
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// JSON without spaces and with sorted keys, whichever map `serde_json` is built with.
pub(crate) fn compact(value: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(object) => {
                let mut entries: Vec<_> = object.iter().collect();
                entries.sort_by_key(|(key, _)| *key);
                entries
                    .into_iter()
                    .map(|(key, value)| (key.clone(), sorted(value)))
                    .collect()
            }
            Value::Array(values) => values.iter().map(sorted).collect(),
            other => other.clone(),
        }
    }
    sorted(value).to_string()
}

/// The object a body holds.
pub(crate) fn parse_object(body: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice(body) {
        Ok(Value::Object(object)) => Some(object),
        _ => None,
    }
}

/// An ID. `/api/v2` sends strings; a few fields and the protocol fixtures use integers.
pub(crate) fn identity(value: &Value) -> String {
    match value {
        Value::String(id) => id.clone(),
        value => int64(value).map(|id| id.to_string()).unwrap_or_default(),
    }
}
