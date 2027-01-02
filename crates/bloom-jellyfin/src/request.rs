use bloom_models::http::ProviderHttpRequest;
use bloom_models::provider::{ProviderRequestContext, ProviderRequestFactory, ServerConnection};
use url::Url;

use crate::query::{Query, pct, unpct};

const MAX_DEVICE_NAME: usize = 64;

/// Adds the `MediaBrowser` authorization header to every request.
#[derive(Clone, Copy, Debug, Default)]
pub struct JellyfinRequestFactory;

impl ProviderRequestFactory for JellyfinRequestFactory {
    fn create_request(
        &self,
        context: &ProviderRequestContext,
        endpoint: &str,
    ) -> Option<ProviderHttpRequest> {
        let base = ServerConnection::normalize_base_url(&context.base_url);
        let slash = if endpoint.starts_with('/') { "" } else { "/" };
        let url = Url::parse(&format!("{base}{slash}{endpoint}")).ok()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let mut request = ProviderHttpRequest::new(url);
        request.headers.insert("Content-Type", "application/json");
        request
            .headers
            .insert("Authorization", authorization(context));
        Some(request)
    }

    fn redacted_url(&self, url: &Url) -> String {
        let mut shown = url.clone();
        let _ = shown.set_username("");
        let _ = shown.set_password(None);
        let mut query = Query::parse(url.query());
        query.replace_values(|name| is_secret(&unpct(name)), "[REDACTED]");
        shown.set_query(query.encoded().as_deref());
        shown.into()
    }
}

fn is_secret(name: &str) -> bool {
    // `secret` is Quick Connect's, which is exchanged for an access token.
    [
        "ApiKey",
        "api_key",
        "X-Emby-Token",
        "X-MediaBrowser-Token",
        "access_token",
        "token",
        "secret",
    ]
    .iter()
    .any(|secret| name.eq_ignore_ascii_case(secret))
}

fn authorization(context: &ProviderRequestContext) -> String {
    let mut header = format!(
        r#"MediaBrowser Client="Bloom", Device="{}", DeviceId="{}", Version="{}""#,
        device_name(&context.device_name),
        context.device_id,
        env!("CARGO_PKG_VERSION"),
    );
    if !context.access_token.is_empty() {
        header.push_str(&format!(r#", Token="{}""#, context.access_token.expose()));
    }
    header
}

/// Jellyfin splits the header on commas outside quotes and URL-decodes each value, so the name is
/// percent-encoded. It is bounded and loses control characters, so that no hostname can break or
/// bloat the header.
fn device_name(name: &str) -> String {
    let visible: String = name.chars().filter(|c| !is_invisible(*c)).collect();
    let mut units = 0;
    let bounded: String = visible
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= MAX_DEVICE_NAME
        })
        .collect();
    let name = bounded.trim();
    pct(if name.is_empty() {
        "Bloom Device"
    } else {
        name
    })
}

/// Unicode's control and format characters, as far as the Basic Multilingual Plane goes.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(u32::from(c),
            0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E
            | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF
            | 0xFFF9..=0xFFFB)
}
