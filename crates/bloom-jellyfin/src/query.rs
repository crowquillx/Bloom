//! Percent-encoding and query strings, spelled the way Qt spelled them, so that servers and
//! proxies see the requests they always have.

/// Encodes everything but unreserved characters.
pub(crate) fn pct(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    text.bytes()
        .for_each(|byte| push(&mut encoded, byte, is_unreserved(byte)));
    encoded
}

/// Decodes `%XX`; a stray `%` stays.
pub(crate) fn unpct(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = escape_at(bytes, at);
        decoded.push(escaped.unwrap_or(bytes[at]));
        at += if escaped.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~".contains(&byte)
}

fn push(out: &mut String, byte: u8, literal: bool) {
    if literal {
        out.push(byte.into());
    } else {
        out.push_str(&format!("%{byte:02X}"));
    }
}

fn escape_at(bytes: &[u8], at: usize) -> Option<u8> {
    let digit = |offset: usize| char::from(*bytes.get(at + offset)?).to_digit(16);
    (bytes[at] == b'%').then_some(())?;
    Some((digit(1)? * 16 + digit(2)?) as u8)
}

/// A query string in order. Values keep `+`, `,`, `:` and most other punctuation, and a value that
/// already holds `%XX` is not encoded again. Use [`pct`] on a value whose `+` must reach the server
/// as a plus.
#[derive(Clone, Default)]
pub(crate) struct Query(Vec<(String, Option<String>)>);

impl Query {
    pub fn parse(query: Option<&str>) -> Self {
        let Some(query) = query.filter(|query| !query.is_empty()) else {
            return Self::default();
        };
        let pair = |item: &str| match item.split_once('=') {
            Some((key, value)) => (part(key), Some(part(value))),
            None => (part(item), None),
        };
        Self(query.split('&').map(pair).collect())
    }

    pub fn add(&mut self, key: &str, value: impl AsRef<str>) {
        self.0.push((part(key), Some(part(value.as_ref()))));
    }

    /// [`Self::add`], for building in one expression.
    pub fn with(mut self, key: &str, value: impl AsRef<str>) -> Self {
        self.add(key, value);
        self
    }

    pub fn number(self, key: &str, value: impl Into<i64>) -> Self {
        self.with(key, value.into().to_string())
    }

    pub fn remove(&mut self, key: &str) {
        self.0.retain(|(name, _)| name != key);
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.iter().any(|(name, _)| name == key)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        let (_, value) = self.0.iter().find(|(name, _)| name == key)?;
        Some(value.as_deref().unwrap_or_default())
    }

    pub fn replace_values(&mut self, is_replaced: impl Fn(&str) -> bool, value: &str) {
        for (name, current) in &mut self.0 {
            if is_replaced(name) {
                *current = Some(part(value));
            }
        }
    }

    /// `path?query`, or only the path.
    pub fn on(&self, path: &str) -> String {
        match self.encoded() {
            Some(query) => format!("{path}?{query}"),
            None => path.to_owned(),
        }
    }

    pub fn encoded(&self) -> Option<String> {
        let item = |(key, value): &(String, Option<String>)| match value {
            Some(value) => format!("{key}={value}"),
            None => key.clone(),
        };
        (!self.0.is_empty()).then(|| self.0.iter().map(item).collect::<Vec<_>>().join("&"))
    }
}

fn part(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut encoded = String::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if let Some(byte) = escape_at(bytes, at) {
            push(&mut encoded, byte, is_unreserved(byte));
            at += 3;
        } else {
            let byte = bytes[at];
            push(
                &mut encoded,
                byte,
                is_unreserved(byte) || b"!$'()*+,/:;?@[]".contains(&byte),
            );
            at += 1;
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_spelled_like_qt() {
        let on = |value: &str| Query::default().with("k", value).on("/x");
        assert_eq!(on("a b&c=d#e"), "/x?k=a%20b%26c%3Dd%23e");
        assert_eq!(on("Sci-Fi+,a:b/[c]|d"), "/x?k=Sci-Fi+,a:b/[c]%7Cd");
        assert_eq!(on("100% é"), "/x?k=100%25%20%C3%A9");
        assert_eq!(on(&pct("AC/DC + ü")), "/x?k=AC%2FDC%20%2B%20%C3%BC");
        assert_eq!(on("%41%2b%zz"), "/x?k=A%2B%25zz");
    }

    #[test]
    fn a_query_survives_being_read_again() {
        let mut query = Query::parse(Some("b=c&&d&=x&e=&f=1=2"));
        assert_eq!(query.on("/x"), "/x?b=c&&d&=x&e=&f=1%3D2");
        assert_eq!(
            (query.get("d"), query.get("e"), query.get("g")),
            (Some(""), Some(""), None)
        );
        query.remove("b");
        assert!(!query.contains("b"));
        assert_eq!(Query::parse(Some("")).on("/x"), "/x");
    }

    #[test]
    fn decoding_leaves_stray_percent_signs() {
        assert_eq!(unpct("api%5Fkey%"), "api_key%");
    }
}
