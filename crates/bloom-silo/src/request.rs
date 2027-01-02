//! URLs and headers of Silo requests.

use bloom_models::http::ProviderHttpRequest;
use bloom_models::provider::{ProviderRequestContext, ProviderRequestFactory};
use url::Url;

use crate::encoding;

#[derive(Clone, Copy, Debug, Default)]
pub struct SiloRequestFactory;

/// Routes read or posted before anyone is signed in.
const PUBLIC_ROUTES: &[&str] = &[
    "/api/v2/auth/login",
    "/api/v2/auth/refresh",
    "/api/v2/auth/providers",
    // The device's own pairing operations carry the device code; approve and deny stay
    // authenticated.
    "/api/v2/auth/device/start",
    "/api/v2/auth/device/poll",
    "/api/v2/auth/device/cancel",
    "/api/v2/auth/device/capability",
    "/health",
    "/ready",
    "/api/v2/system/info",
    "/api/v2/system/identity",
    "/api/v2/theme/branding",
];

/// Routes that open a login session. Collecting an approved device request opens one like a
/// password login.
const LOGIN_ROUTES: &[&str] = &["/api/v2/auth/login", "/api/v2/auth/device/poll"];

impl ProviderRequestFactory for SiloRequestFactory {
    fn create_request(
        &self,
        context: &ProviderRequestContext,
        endpoint: &str,
    ) -> Option<ProviderHttpRequest> {
        let base = encoding::directory(&context.base_url)?;
        let url = resolve(&base, endpoint)?;
        let mut request = ProviderHttpRequest::new(url);
        let headers = &mut request.headers;
        headers.insert("Content-Type", "application/json");
        headers.insert("Accept", "application/json");
        if !encoding::same_origin(&base, &request.url) {
            return Some(request);
        }

        let path = request.url.path();
        let ends_with = |routes: &[&str]| routes.iter().any(|route| path.ends_with(route));
        let public = ends_with(PUBLIC_ROUTES);
        // A stale profile must not decide who signs in or whose PIN is checked.
        let profile_scoped = !public
            && !path.contains("/api/v2/auth/")
            && !(path.contains("/api/v2/profiles/") && path.ends_with("/verify-pin"));

        let mut set = |name: &str, value: &str| {
            if !value.is_empty() {
                headers.insert(name, value);
            }
        };
        if !public && !context.access_token.is_empty() {
            set(
                "Authorization",
                &format!("Bearer {}", context.access_token.expose()),
            );
        }
        if profile_scoped {
            set("X-Profile-Id", &context.profile_id);
            set("X-Profile-Token", context.profile_token.expose());
        }
        set("X-Silo-Client", &context.client_name);
        set("X-Silo-Client-Version", &context.client_version);
        set("X-Silo-Device-Id", &context.device_id);
        set("X-Silo-Device-Name", &context.device_name);
        set("X-Silo-Device-Platform", &context.device_platform);
        // Silo records the login request's User-Agent as the auth session's device name.
        if ends_with(LOGIN_ROUTES) {
            set("User-Agent", &context.device_name);
        }
        Some(request)
    }

    fn redacted_url(&self, url: &Url) -> String {
        redacted(url)
    }
}

fn resolve(base: &Url, endpoint: &str) -> Option<Url> {
    if !encoding::is_strict(endpoint) {
        return None;
    }
    Url::parse(endpoint)
        .or_else(|_| base.join(endpoint.trim_start_matches('/')))
        .ok()
}

/// The URL without user info and with the values of token-bearing query items replaced. Every
/// other byte stays, so a log shows what was sent.
pub(crate) fn redacted(url: &Url) -> String {
    let mut shown = url.clone();
    // These fail only on URLs that cannot hold user info.
    let _ = shown.set_username("");
    let _ = shown.set_password(None);
    if let Some(query) = shown.query() {
        let items: Vec<String> = query
            .split('&')
            .map(|item| match item.split_once('=') {
                Some((name, _)) if is_sensitive(name) => format!("{name}=%5BREDACTED%5D"),
                _ => item.to_owned(),
            })
            .collect();
        shown.set_query(Some(&items.join("&")));
    }
    shown.into()
}

fn is_sensitive(encoded_name: &str) -> bool {
    let name = encoding::percent_decoded(encoded_name)
        .trim()
        .to_lowercase();
    matches!(
        name.as_str(),
        "st" | "sig"
            | "signature"
            | "x-amz-signature"
            | "x-goog-signature"
            | "key"
            | "api_key"
            | "secret"
            | "password"
    ) || name.contains("session")
        || name.contains("token")
}
