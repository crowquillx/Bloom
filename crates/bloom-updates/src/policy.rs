//! Which URLs updates may come from.
//!
//! The checks read the text of a URL, not only its parsed form: parsing resolves `%2e%2e`, which
//! would hide a path that climbs out of the allowed directory.

use url::Url;

const ASSET_HOSTS: [&str; 3] =
    ["release-assets.githubusercontent.com", "objects.githubusercontent.com", "github-releases.githubusercontent.com"];

pub fn is_allowed_manifest_url(url: &str) -> bool {
    strict_https(url).is_some_and(|url| {
        url.host_str() == Some("raw.githubusercontent.com") && url.path().starts_with("/crowquillx/Bloom/")
    }) && has_canonical_path(url)
}

/// Downloads start at Bloom's own releases. A redirect may also lead to the hosts GitHub serves
/// release files from.
pub fn is_allowed_asset_url(url: &str, is_redirect: bool) -> bool {
    let Some(parsed) = strict_https(url) else { return false };
    match parsed.host_str() {
        Some("github.com") => parsed.path().starts_with("/crowquillx/Bloom/releases/download/") && has_canonical_path(url),
        Some(host) => is_redirect && ASSET_HOSTS.contains(&host),
        None => false,
    }
}

/// Where a `Location` leads from `source`. `None` for a relative one that climbs.
pub(crate) fn redirect_target(source: &str, location: &str) -> Option<String> {
    if Url::parse(location).is_ok() { return Some(location.to_owned()); }
    let climbs = path_segments(location).iter().any(|segment| matches!(segment.as_str(), "." | "..") || segment.contains('\\'));
    let target = Url::parse(source).ok()?.join(location).ok()?;
    (!climbs).then(|| target.into())
}

fn strict_https(text: &str) -> Option<Url> {
    // The parser forgives `https:/host`, `https:\\host` and stray control characters.
    let (scheme, rest) = text.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") || rest.starts_with(['/', '\\'])
        || text.contains(|c: char| c.is_whitespace() || c.is_control()) { return None; }
    let url = Url::parse(text).ok()?;
    // `port` leaves out 443, the default.
    (url.host_str().is_some_and(|host| !host.is_empty()) && url.username().is_empty() && url.password().is_none()
        && url.fragment().is_none() && url.port().is_none()).then_some(url)
}

fn has_canonical_path(url: &str) -> bool {
    let after_host = url.split_once("://").and_then(|(_, rest)| rest.split_once('/')).map_or("", |(_, path)| path);
    path_segments(after_host).iter().all(|segment| !matches!(segment.as_str(), "" | "." | "..") && !segment.contains('\\'))
}

/// The percent-decoded path, split at every slash, encoded or not.
fn path_segments(path: &str) -> Vec<String> {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let mut decoded = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let [byte, tail @ ..] = rest {
        let hex = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
        match (byte, tail) {
            (b'%', [high, low, after @ ..]) if hex(*high).is_some() && hex(*low).is_some() => {
                decoded.extend(hex(*high).zip(hex(*low)).map(|(high, low)| high << 4 | low));
                rest = after;
            }
            _ => { decoded.push(*byte); rest = tail; }
        }
    }
    String::from_utf8_lossy(&decoded).split('/').map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_come_from_bloom_on_raw_github_only() {
        let ok = is_allowed_manifest_url;
        assert!(ok("https://raw.githubusercontent.com/crowquillx/Bloom/update-manifests/stable.json"));
        assert!(ok("HTTPS://RAW.githubusercontent.com:443/crowquillx/Bloom/update-manifests/stable.json"));
        for refused in [
            "http://raw.githubusercontent.com/crowquillx/Bloom/update-manifests/stable.json",
            "https://evil.example/stable.json",
            "https://raw.githubusercontent.com.evil.example/crowquillx/Bloom/stable.json",
            "https://raw.githubusercontent.com:8443/crowquillx/Bloom/stable.json",
            "https://user@raw.githubusercontent.com/crowquillx/Bloom/stable.json",
            "https://raw.githubusercontent.com/crowquillx/Bloom/stable.json#x",
            "https://raw.githubusercontent.com/crowquillx/Other/stable.json",
            "https://raw.githubusercontent.com/crowquillx/Bloom/update-manifests/%2e%2e/main/stable.json",
            "https://raw.githubusercontent.com/crowquillx/Bloom/update-manifests/../main/stable.json",
            "https://raw.githubusercontent.com/crowquillx/Bloom/a%5c..%5cstable.json",
            "https://raw.githubusercontent.com/crowquillx/Bloom/a\\stable.json",
            "https://raw.githubusercontent.com/crowquillx/Bloom//stable.json",
            "https:/raw.githubusercontent.com/crowquillx/Bloom/stable.json",
            "https://raw.githubusercontent.com/crowquillx/Bloom/sta\tble.json",
            "",
        ] { assert!(!ok(refused), "{refused}"); }
    }

    #[test]
    fn assets_start_at_the_releases_and_may_redirect_to_github_storage() {
        let release = "https://github.com/crowquillx/Bloom/releases/download/v1/Bloom.exe";
        assert!(is_allowed_asset_url(release, false) && is_allowed_asset_url(release, true));
        assert!(!is_allowed_asset_url("https://github.com/another/repo/releases/download/v1/Bloom.exe", false));
        assert!(!is_allowed_asset_url("https://github.com/crowquillx/Bloom/releases/download/v1/%2e%2e/%2e%2e/other.exe", false));
        let storage = "https://release-assets.githubusercontent.com/object?token=redacted";
        assert!(is_allowed_asset_url(storage, true) && !is_allowed_asset_url(storage, false));
        assert!(!is_allowed_asset_url("https://evil.example/object", true));
        assert!(!is_allowed_asset_url("http://release-assets.githubusercontent.com/object", true));
    }

    #[test]
    fn relative_redirects_stay_below_their_directory() {
        let source = "https://github.com/a/b.json";
        assert_eq!(redirect_target(source, "c.json").as_deref(), Some("https://github.com/a/c.json"));
        assert_eq!(redirect_target(source, "/c.json").as_deref(), Some("https://github.com/c.json"));
        assert_eq!(redirect_target(source, "//evil.example/c").as_deref(), Some("https://evil.example/c"));
        assert_eq!(redirect_target(source, "%2e%2e/c.json"), None);
        // Absolute ones keep their text, for the checks above.
        assert_eq!(redirect_target(source, "https://x/%2e%2e/c").as_deref(), Some("https://x/%2e%2e/c"));
    }
}
