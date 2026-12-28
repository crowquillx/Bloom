use std::borrow::Cow;

use url::Url;

const REDACTED: &str = "%5BREDACTED%5D";

/// Query items that carry a credential on Jellyfin, on Silo, or in a signed media URL.
fn is_secret_query(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    matches!(name.as_str(),
        "st" | "sig" | "signature" | "x-amz-signature" | "x-amz-credential" | "x-goog-signature"
        | "x-goog-credential" | "key" | "apikey" | "api_key" | "code" | "secret" | "password" | "pw")
        || name.contains("session") || name.contains("token")
}

pub(crate) fn is_secret_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(),
        "authorization" | "proxy-authorization" | "x-emby-authorization" | "cookie" | "set-cookie"
        | "x-api-key" | "api-key")
        || name.contains("token") || name.contains("secret")
}

/// The URL as it may be logged: no user name or password, and secret query values replaced. Text
/// that is not an absolute URL, such as an endpoint path, gets the same query treatment.
pub fn redact_url(url: &str) -> String {
    let mut text = Cow::Borrowed(url);
    if let Ok(mut parsed) = Url::parse(url) {
        if !parsed.username().is_empty() || parsed.password().is_some() {
            let cleared = parsed.set_username("").and_then(|()| parsed.set_password(None));
            // Only a URL without a host refuses, and that has no use for a user name.
            if cleared.is_err() { return format!("{}:[REDACTED]", parsed.scheme()); }
        }
        text = Cow::Owned(parsed.into());
    }
    let (rest, fragment) = match text.split_once('#') {
        Some((rest, fragment)) => (rest, Some(fragment)),
        None => (&*text, None),
    };
    let Some((path, query)) = rest.split_once('?') else { return text.into_owned() };
    let mut out = format!("{path}?");
    for (at, item) in query.split('&').enumerate() {
        if at > 0 { out.push('&'); }
        match item.split_once('=') {
            Some((name, _)) if is_secret_query(&decode(name)) => { out.push_str(name); out.push('='); out.push_str(REDACTED); }
            _ => out.push_str(item),
        }
    }
    if let Some(fragment) = fragment { out.push('#'); out.push_str(fragment); }
    out
}

/// Redacts a header value that is itself a URL, such as `Location`.
pub(crate) fn redact_text(value: &str) -> String {
    if value.contains('?') || value.contains("://") { redact_url(value) } else { value.to_owned() }
}

fn decode(name: &str) -> String {
    url::form_urlencoded::parse(name.as_bytes()).next().map(|(name, _)| name.into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_lose_their_secrets_and_keep_the_rest() {
        let url = "https://user:password@media.example.test/Items/item-1?ApiKey=abc123&api_key=legacy&width=480";
        assert_eq!(redact_url(url), "https://media.example.test/Items/item-1\
            ?ApiKey=%5BREDACTED%5D&api_key=%5BREDACTED%5D&width=480");
        assert_eq!(redact_url("/stream?X-Amz-Signature=abc&playSession%49d=9&a=b&flag#top"),
            "/stream?X-Amz-Signature=%5BREDACTED%5D&playSession%49d=%5BREDACTED%5D&a=b&flag#top");
        assert_eq!(redact_url("/Items/1"), "/Items/1");
    }
}
