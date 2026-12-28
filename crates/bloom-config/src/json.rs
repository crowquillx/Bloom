//! Lenient reads and nested writes on a settings document. A value of the wrong type counts as
//! missing, so one bad key costs its own default and nothing else.

use serde_json::{Map, Value};
use std::sync::{Mutex, MutexGuard, PoisonError};

pub(crate) fn at<'a>(root: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(root, |value, key| value.get(key).unwrap_or(&Value::Null))
}

pub(crate) fn int(value: &Value) -> Option<i32> {
    let whole = value.as_i64().or_else(|| value.as_f64().filter(|n| n.fract() == 0.0 && n.abs() < 1e15).map(|n| n as i64))?;
    i32::try_from(whole).ok()
}

pub(crate) fn text(value: &Value) -> &str { value.as_str().unwrap_or_default() }

pub(crate) fn texts(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

pub(crate) fn map(value: &Value) -> Map<String, Value> { value.as_object().cloned().unwrap_or_default() }

pub(crate) fn empty() -> Value { Value::Object(Map::new()) }

/// The object at `path`, created on the way. Anything else in its place is replaced.
pub(crate) fn object_mut<'a>(root: &'a mut Value, path: &[&str]) -> &'a mut Map<String, Value> {
    let mut here = as_object(root);
    for key in path { here = as_object(here.entry(*key).or_insert(Value::Null)); }
    here
}

fn as_object(value: &mut Value) -> &mut Map<String, Value> {
    if !value.is_object() { *value = empty(); }
    value.as_object_mut().expect("just made an object")
}

pub(crate) fn put(root: &mut Value, path: &[&str], value: Value) {
    let Some((last, parents)) = path.split_last() else { return };
    object_mut(root, parents).insert((*last).to_owned(), value);
}

/// Pretty JSON the way Qt wrote it: four spaces and a final newline.
pub(crate) fn pretty(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    let mut writer = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(b"    "));
    serde::Serialize::serialize(value, &mut writer).expect("a JSON value always serializes");
    out.push(b'\n');
    out
}

/// A slot that panicked must not take the settings down with it.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> { mutex.lock().unwrap_or_else(PoisonError::into_inner) }
