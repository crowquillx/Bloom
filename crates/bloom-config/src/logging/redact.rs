//! Keeping credentials out of log lines.

/// For text about a request: every web address goes, since a path can hold a signed token, and
/// so do credentials in what is left.
pub fn redact_network_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((at, scheme)) = next_url(rest) {
        out.push_str(&rest[..at]);
        let body = &rest[at + scheme..];
        let end = body.find(|c: char| c.is_whitespace() || is_quote(c)).unwrap_or(body.len());
        out.push_str(if end == 0 { &rest[at..at + scheme] } else { "[URL]" });
        rest = &body[end..];
    }
    out.push_str(rest);
    redact_query_secrets(&out)
}

fn next_url(text: &str) -> Option<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    ["https://", "http://"].iter().filter_map(|scheme| lower.find(scheme).map(|at| (at, scheme.len()))).min()
}

/// Blanks the values of credential parameters in a query string.
pub fn redact_query_secrets(text: &str) -> String {
    const NAMES: [&str; 8] = ["token", "st", "api_key", "apikey", "sig", "signature", "profile_token", "access_token"];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['?', '&']) {
        let (before, after) = rest.split_at(at + 1);
        out.push_str(before);
        rest = after;
        let Some(name) = NAMES.iter().find(|name| {
            after.get(..name.len()).is_some_and(|start| start.eq_ignore_ascii_case(name)) && after[name.len()..].starts_with('=')
        }) else { continue };
        let (key, value) = after.split_at(name.len() + 1);
        let end = value.find(|c: char| c.is_whitespace() || c == '&' || is_quote(c)).unwrap_or(value.len());
        out.push_str(key);
        if end > 0 { out.push_str("[REDACTED]"); }
        rest = &value[end..];
    }
    out.push_str(rest);
    out
}

fn is_quote(c: char) -> bool { matches!(c, '"' | '\'' | '<' | '>') }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_logs_remove_credential_urls_and_relative_query_tokens() {
        let full = redact_network_text("Failed https://media.example/api/opaque-secret?token=account-secret&st=stream-secret HTTP 401");
        assert_eq!(full, "Failed [URL] HTTP 401");
        let relative = redact_network_text("GET /api/v2/stream/id?st=stream-secret&token=account-secret&range=1 HTTP 403");
        assert!(!relative.contains("stream-secret") && !relative.contains("account-secret"));
        assert!(relative.contains("range=1 HTTP 403"));
    }

    #[test]
    fn case_quotes_and_several_addresses() {
        assert_eq!(redact_network_text("a HTTPS://x/y 'http://z' é"), "a [URL] '[URL]' é");
        assert_eq!(redact_query_secrets("/a?ApiKey=k\"&best=1&st="), "/a?ApiKey=[REDACTED]\"&best=1&st=");
        assert_eq!(redact_query_secrets("/a?é=1&token=ü x"), "/a?é=1&token=[REDACTED] x");
    }
}
