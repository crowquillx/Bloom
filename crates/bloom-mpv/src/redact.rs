//! Keeps server addresses and credentials out of logs and error details.

const CREDENTIAL_KEYS: [&str; 7] = ["token", "st", "api_key", "apikey", "sig", "signature", "profile_token"];

/// Replaces URLs with `[URL]` and credential query values with `[REDACTED]`.
pub fn redact_network_text(text: &str) -> String { redact_credentials(&redact_urls(text)) }

fn ends_url(c: char) -> bool { c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>') }

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let scheme = ["https://", "http://"].into_iter().find(|scheme| starts_with_ignore_case(rest, scheme));
        let body = scheme.map(|scheme| &rest[scheme.len()..]).filter(|body| body.chars().next().is_some_and(|c| !ends_url(c)));
        if let Some(body) = body {
            out.push_str("[URL]");
            rest = &body[body.find(ends_url).unwrap_or(body.len())..];
        } else {
            out.push(first);
            rest = &rest[first.len_utf8()..];
        }
    }
    out
}

fn redact_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        out.push(first);
        rest = &rest[first.len_utf8()..];
        if !matches!(first, '?' | '&') { continue; }
        let Some(equals) = rest.find('=') else { continue };
        let (key, value) = (&rest[..equals], &rest[equals + 1..]);
        if !CREDENTIAL_KEYS.iter().any(|known| key.eq_ignore_ascii_case(known)) { continue; }
        let end = value.find(|c| ends_url(c) || c == '&').unwrap_or(value.len());
        if end == 0 { continue; }
        out.push_str(&rest[..=equals]);
        out.push_str("[REDACTED]");
        rest = &value[end..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_credentials_disappear() {
        assert_eq!(redact_network_text("loading failed https://server.invalid/v?ApiKey=secret now"), "loading failed [URL] now");
        assert_eq!(redact_network_text("GET /v?Token=abc&x=1&api_key=def"), "GET /v?Token=[REDACTED]&x=1&api_key=[REDACTED]");
        assert_eq!(redact_network_text("http:// is not é url"), "http:// is not é url");
    }
}
