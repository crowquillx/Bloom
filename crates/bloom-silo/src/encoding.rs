//! URL text. Silo URLs are opaque and may be signed, so their bytes are kept as sent.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use sha2::{Digest, Sha256};
use url::{Host, Url};

/// Everything but RFC 3986 unreserved characters.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

pub(crate) fn percent_encoded(text: &str) -> String {
    utf8_percent_encode(text, COMPONENT).to_string()
}

pub(crate) fn percent_decoded(text: &str) -> String {
    percent_encoding::percent_decode_str(text)
        .decode_utf8_lossy()
        .into_owned()
}

/// `route` with `{}` replaced by the encoded, trimmed ID; `None` without one.
pub(crate) fn with_id(route: &str, id: &str) -> Option<String> {
    let id = id.trim();
    (!id.is_empty()).then(|| route.replacen("{}", &percent_encoded(id), 1))
}

/// A strictly written URL. [`Url::parse`] repairs what it is given (it drops tabs, turns `\` into
/// `/`, encodes spaces); a server value that needs repair is not trusted.
pub(crate) fn strict_url(text: &str) -> Option<Url> {
    if !is_strict(text) {
        return None;
    }
    Url::parse(text).ok()
}

pub(crate) fn is_strict(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.iter().enumerate().all(|(at, byte)| match byte {
        b'%' => bytes
            .get(at + 1..at + 3)
            .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit)),
        b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}' => false,
        byte => *byte > b' ' && *byte != 0x7f,
    })
}

pub(crate) fn is_web(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && has_host(url)
}

pub(crate) fn has_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => !name.is_empty(),
        Some(_) => true,
        None => false,
    }
}

pub(crate) fn has_user_info(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

pub(crate) fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host() == b.host()
        && a.port_or_known_default() == b.port_or_known_default()
}

/// The base URL as a directory, so relative endpoints land below a server's sub path.
pub(crate) fn directory(base_url: &str) -> Option<Url> {
    let mut base = strict_url(base_url.trim())?;
    let path = format!("{}/", base.path().trim_end_matches('/'));
    base.set_path(&path);
    base.set_query(None);
    base.set_fragment(None);
    Some(base)
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// At most `units` UTF-16 units, never splitting a character.
pub(crate) fn truncated(text: &str, units: usize) -> &str {
    let mut used = 0;
    let end = text
        .char_indices()
        .find(|(_, c)| {
            used += c.len_utf16();
            used > units
        })
        .map_or(text.len(), |(at, _)| at);
    &text[..end]
}

/// A query value. Unlike in a path, `/ : , @` stay readable; `+` is always encoded, since servers
/// read a bare one as a space.
pub(crate) fn query_value(text: &str) -> String {
    const QUERY: &AsciiSet = &COMPONENT
        .remove(b'/')
        .remove(b':')
        .remove(b',')
        .remove(b'@');
    utf8_percent_encode(text, QUERY).to_string()
}
