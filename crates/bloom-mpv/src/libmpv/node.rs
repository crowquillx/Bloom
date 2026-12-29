//! Conversion between mpv's value trees and JSON values.

use std::ffi::{CString, c_char, c_int, c_void};

use serde_json::{Map, Number, Value};

use super::api::{Node, NodeList, NodeValue, c_string, format, text};

/// Copies a node. Byte arrays and other unknown kinds become null.
///
/// # Safety
/// `node` is a valid node from libmpv.
pub(super) unsafe fn read(node: &Node) -> Value {
    // SAFETY: `format` says which union field is set; lists hold `count` valid entries.
    unsafe {
        match node.format {
            format::STRING => Value::String(text(node.value.string)),
            format::FLAG => Value::Bool(node.value.flag != 0),
            format::INT64 => node.value.int64.into(),
            format::DOUBLE => double(node.value.double),
            format::NODE_ARRAY => Value::Array(entries(node).iter().map(|entry| read(entry)).collect()),
            format::NODE_MAP => {
                let entries = entries(node);
                if entries.is_empty() || (*node.value.list).keys.is_null() { return Value::Object(Map::new()); }
                let keys = std::slice::from_raw_parts((*node.value.list).keys, entries.len());
                Value::Object(entries.iter().zip(keys).map(|(entry, key)| (text(*key), read(entry))).collect())
            }
            _ => Value::Null,
        }
    }
}

unsafe fn entries(node: &Node) -> &[Node] {
    // SAFETY: the caller checked that this node holds a list.
    unsafe {
        let Some(list) = node.value.list.as_ref() else { return &[] };
        if list.count <= 0 || list.values.is_null() { &[] } else { std::slice::from_raw_parts(list.values, list.count as usize) }
    }
}

fn double(value: f64) -> Value { Number::from_f64(value).map_or(Value::Null, Value::Number) }

/// Copies the value of a property event.
///
/// # Safety
/// `data` points to a value of kind `kind`, as in `mpv_event_property`.
pub(super) unsafe fn read_property(kind: c_int, data: *const c_void) -> Value {
    if data.is_null() { return Value::Null; }
    // SAFETY: see above.
    unsafe {
        match kind {
            format::DOUBLE => double(*data.cast()),
            format::INT64 => (*data.cast::<i64>()).into(),
            format::FLAG => Value::Bool(*data.cast::<c_int>() != 0),
            format::STRING => Value::String(text(*data.cast())),
            format::NODE => read(&*data.cast()),
            _ => Value::Null,
        }
    }
}

/// A value tree in mpv's layout. Owns everything `root` points to.
pub(super) struct OwnedNode { root: Node, _strings: Vec<CString>, _lists: Vec<List> }

struct List { header: Box<NodeList>, _values: Vec<Node>, _keys: Vec<*mut c_char> }

impl OwnedNode {
    pub fn new(value: &Value) -> Result<Self, String> {
        let (mut strings, mut lists) = (Vec::new(), Vec::new());
        let root = build(value, &mut strings, &mut lists)?;
        Ok(Self { root, _strings: strings, _lists: lists })
    }

    /// libmpv only reads through this pointer.
    pub fn as_ptr(&mut self) -> *mut Node { &raw mut self.root }
}

fn build(value: &Value, strings: &mut Vec<CString>, lists: &mut Vec<List>) -> Result<Node, String> {
    // Moving a CString or a Vec leaves its heap buffer in place, so pointers into it stay valid.
    let mut store = |value: &str| -> Result<*mut c_char, String> {
        strings.push(c_string(value)?);
        Ok(strings[strings.len() - 1].as_ptr().cast_mut())
    };
    let (kind, value) = match value {
        Value::Null => return Ok(Node::NONE),
        Value::Bool(value) => (format::FLAG, NodeValue { flag: c_int::from(*value) }),
        Value::Number(value) => match value.as_i64() {
            Some(value) => (format::INT64, NodeValue { int64: value }),
            None => (format::DOUBLE, NodeValue { double: value.as_f64().unwrap_or_default() }),
        },
        Value::String(value) => (format::STRING, NodeValue { string: store(value)? }),
        Value::Array(entries) => {
            let values = entries.iter().map(|entry| build(entry, strings, lists)).collect::<Result<_, _>>()?;
            (format::NODE_ARRAY, NodeValue { list: list(values, Vec::new(), lists) })
        }
        Value::Object(entries) => {
            let keys = entries.keys().map(|key| store(key)).collect::<Result<_, _>>()?;
            let values = entries.values().map(|entry| build(entry, strings, lists)).collect::<Result<_, _>>()?;
            (format::NODE_MAP, NodeValue { list: list(values, keys, lists) })
        }
    };
    Ok(Node { value, format: kind })
}

fn list(mut values: Vec<Node>, mut keys: Vec<*mut c_char>, lists: &mut Vec<List>) -> *mut NodeList {
    let names = if keys.is_empty() { std::ptr::null_mut() } else { keys.as_mut_ptr() };
    let header = NodeList { count: values.len() as c_int, values: values.as_mut_ptr(), keys: names };
    lists.push(List { header: Box::new(header), _values: values, _keys: keys });
    // Only once the box is where it stays: moving one ends the pointers taken from it before.
    let at = lists.len() - 1;
    &raw mut *lists[at].header
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_survive_the_round_trip() {
        let value = json!(["loadfile", "é", true, -3, 1.5, null, {"start": "10", "nested": [1, {}]}, []]);
        let mut node = OwnedNode::new(&value).unwrap();
        // SAFETY: built by `OwnedNode`, which is still alive.
        assert_eq!(unsafe { read(&*node.as_ptr()) }, value);
        assert!(OwnedNode::new(&json!("a\0b")).is_err());
    }

    #[test]
    fn a_map_without_names_is_empty() {
        let mut node = OwnedNode::new(&json!([1])).unwrap();
        node.root.format = format::NODE_MAP;
        // SAFETY: as above. An array's list has no names.
        assert_eq!(unsafe { read(&*node.as_ptr()) }, json!({}));
    }
}
