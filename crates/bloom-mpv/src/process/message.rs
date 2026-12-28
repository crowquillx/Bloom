//! mpv's JSON IPC wire format: one object per line in both directions.

use serde_json::{Map, Value, json};

use crate::event::{BackendEvent, EndFileReason, integer, number, property_event};
use crate::redact::redact_network_text;

/// Splits the byte stream into messages with a size limit.
#[derive(Default)]
pub(super) struct Framer { buffer: Vec<u8>, scanned: usize }

pub(super) enum Frame { Message(Vec<u8>), /** A complete line over the limit, skipped. */ TooLong }

impl Framer {
    /// Adds bytes and hands out complete lines. False when an unfinished line exceeds `limit`.
    #[must_use]
    pub fn push(&mut self, bytes: &[u8], limit: usize, mut each: impl FnMut(Frame)) -> bool {
        self.buffer.extend_from_slice(bytes);
        let mut start = 0;
        while let Some(at) = self.buffer[self.scanned.max(start)..].iter().position(|byte| *byte == b'\n') {
            let end = self.scanned.max(start) + at;
            let line = self.buffer[start..end].trim_ascii();
            if line.len() > limit { each(Frame::TooLong) } else if !line.is_empty() { each(Frame::Message(line.to_vec())) }
            start = end + 1;
            self.scanned = start;
        }
        self.buffer.drain(..start);
        self.scanned = self.buffer.len();
        self.buffer.len() <= limit
    }
}

/// The wire form of a command, or `None` when it is no valid command or too long.
pub(super) fn encode(command: &[Value], request: Option<u64>, limit: usize) -> Option<Vec<u8>> {
    if command.first()?.as_str()?.trim().is_empty() { return None; }
    let mut object = Map::from_iter([("command".to_owned(), Value::Array(command.to_vec()))]);
    if let Some(id) = request { object.insert("request_id".into(), json!(id)); }
    let mut line = serde_json::to_vec(&object).ok()?;
    line.push(b'\n');
    (line.len() <= limit).then_some(line)
}

pub(super) enum Message {
    /// The answer to a request; `None` when mpv could not give the property.
    Reply { request: u64, data: Option<Value> },
    Event(BackendEvent),
    PlaylistCount(i64),
    EndFile { reason: EndFileReason, detail: String },
    /// Valid, but nothing Bloom listens to.
    Other,
}

/// Reads one line. The error says what is wrong with it, without quoting it.
pub(super) fn decode(line: &[u8]) -> Result<Message, &'static str> {
    // mpv passes file metadata through as is, so a string may not be valid UTF-8.
    let text = String::from_utf8_lossy(line);
    let Ok(Value::Object(object)) = serde_json::from_str(&text) else { return Err("malformed JSON object") };
    let Some(event) = object.get("event") else { return Ok(reply(&object)) };
    let event = event.as_str().filter(|name| !name.is_empty()).ok_or("event is not a non-empty string")?;
    match event {
        "property-change" => {
            let name = object.get("name").and_then(Value::as_str).ok_or("property change lacks a name")?;
            // mpv leaves the data out while a property is unavailable.
            let Some(data) = object.get("data") else { return Ok(Message::Other) };
            if name == "playlist-count" {
                return Ok(number(data).map_or(Message::Other, |_| Message::PlaylistCount(integer(data).unwrap_or(0))));
            }
            Ok(property_event(name, data).map_or(Message::Other, Message::Event))
        }
        "file-loaded" => Ok(Message::Event(BackendEvent::FileLoaded)),
        "end-file" => {
            let text = |key: &str| object.get(key).and_then(Value::as_str).unwrap_or_default();
            Ok(Message::EndFile { reason: EndFileReason::from_name(text("reason")), detail: redact_network_text(text("file_error")) })
        }
        "client-message" => {
            let args = object.get("args").and_then(Value::as_array).ok_or("client message args is not an array")?;
            let (name, rest) = args.split_first().and_then(|(name, rest)| Some((name.as_str()?, rest))).ok_or("client message has no string name")?;
            let args = rest.iter().map(|arg| arg.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>();
            Ok(Message::Event(BackendEvent::ScriptMessage {
                name: name.to_owned(), args: args.ok_or("client message argument is not a string")?,
            }))
        }
        _ => Ok(Message::Other),
    }
}

fn reply(object: &Map<String, Value>) -> Message {
    let Some(request) = object.get("request_id").and_then(Value::as_u64) else { return Message::Other };
    let ok = object.get("error").and_then(Value::as_str) == Some("success");
    Message::Reply { request, data: object.get("data").filter(|_| ok).cloned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_framed_across_reads_and_bounded() {
        let mut framer = Framer::default();
        let mut lines = Vec::new();
        let mut push = |bytes: &[u8]| {
            let ok = framer.push(bytes, 8, |frame| lines.push(match frame { Frame::Message(line) => line, Frame::TooLong => b"!".to_vec() }));
            (ok, std::mem::take(&mut lines))
        };
        assert_eq!(push(b"ab"), (true, vec![]));
        assert_eq!(push(b"c\r\n\n123456789\nd"), (true, vec![b"abc".to_vec(), b"!".to_vec()]));
        assert_eq!(push(b"12345678"), (false, vec![]));
    }

    #[test]
    fn only_real_commands_are_encoded() {
        assert_eq!(encode(&[json!("set_property"), json!("volume"), json!(3)], Some(7), 128).unwrap(),
            b"{\"command\":[\"set_property\",\"volume\",3],\"request_id\":7}\n");
        assert!(encode(&[], None, 128).is_none());
        assert!(encode(&[json!(42)], None, 128).is_none());
        assert!(encode(&[json!("  ")], None, 128).is_none());
        assert!(encode(&[json!("x".repeat(200))], None, 128).is_none());
    }

    #[test]
    fn malformed_events_are_rejected() {
        for line in ["[]", "{bad", r#"{"event":3}"#, r#"{"event":"property-change","data":true}"#, r#"{"event":"client-message","args":[]}"#,
            r#"{"event":"client-message","args":["a",3]}"#, r#"{"event":"client-message"}"#] {
            assert!(decode(line.as_bytes()).is_err(), "{line}");
        }
        assert!(matches!(decode(br#"{"event":"idle"}"#), Ok(Message::Other)));
        assert!(matches!(decode(br#"{"event":"property-change","id":1,"name":"time-pos"}"#), Ok(Message::Other)));
        assert!(matches!(decode(br#"{"request_id":4,"error":"property unavailable","data":1}"#), Ok(Message::Reply { request: 4, data: None })));
        assert!(matches!(decode(b"{\"event\":\"client-message\",\"args\":[\"a\",\"\xff\"]}"), Ok(Message::Event(BackendEvent::ScriptMessage { .. }))));
    }
}
