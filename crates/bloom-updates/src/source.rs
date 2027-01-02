use std::sync::Arc;
use std::time::Duration;

use bloom_config::config::UpdateChannel;
use bloom_http::{CancelToken, HttpTransport};

use crate::download::{Kind, Limits, download};
use crate::manifest::{MAX_ENVELOPE_BYTES, Manifest, TRUSTED_KEYS, TrustedKey};
use crate::policy::is_allowed_manifest_url;
use crate::UpdateError;

/// Where manifests come from. Blocks, for a bounded time.
pub trait ManifestSource: Send + Sync {
    fn fetch(&self, channel: UpdateChannel, cancel: &CancelToken) -> Result<Manifest, UpdateError>;
}

const LIMITS: Limits = Limits {
    total: Duration::from_secs(15), idle: Duration::from_secs(10), redirects: 3, max_bytes: MAX_ENVELOPE_BYTES as u64,
};

/// Reads `<channel>.json` from the `update-manifests` branch of Bloom's repository.
pub struct GitHubManifests {
    http: HttpTransport,
    base_url: String,
    keys: &'static [TrustedKey],
    limits: Limits,
    is_allowed: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl GitHubManifests {
    pub fn new(http: HttpTransport) -> Self {
        let base_url = crate::build::MANIFEST_BASE_URL.trim().to_owned();
        Self { http, base_url, keys: TRUSTED_KEYS, limits: LIMITS, is_allowed: Arc::new(is_allowed_manifest_url) }
    }
}

impl ManifestSource for GitHubManifests {
    fn fetch(&self, channel: UpdateChannel, cancel: &CancelToken) -> Result<Manifest, UpdateError> {
        let url = format!("{}/{}.json", self.base_url, channel.as_str());
        let mut envelope = Vec::new();
        download(&self.http, Kind::Manifest, &url, self.limits, cancel, &|url, _| (self.is_allowed)(url), |chunk, _| {
            envelope.extend_from_slice(chunk);
            Ok(())
        })?;
        let manifest = Manifest::parse(&envelope, self.keys)?;
        if manifest.channel != channel { return Err("Update manifest channel does not match the request.".into()); }
        Ok(manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::tests::{envelope, manifest, test_keys, to_json};
    use crate::server::{Behavior, serve};
    use bloom_http::testing::{FakeHttp, Reply};
    use bloom_http::Redirects;

    const PATH: &str = "/crowquillx/Bloom/update-manifests/stable.json";

    fn fetch(source: &GitHubManifests) -> Result<Manifest, String> {
        source.fetch(UpdateChannel::Stable, &CancelToken::new()).map_err(|error| error.to_string())
    }

    fn scripted(fake: &FakeHttp) -> GitHubManifests { GitHubManifests { keys: test_keys(), ..GitHubManifests::new(fake.transport()) } }

    /// Reads from a server on this machine, with the real client.
    fn local(base_url: String) -> GitHubManifests {
        GitHubManifests {
            base_url, keys: test_keys(), is_allowed: Arc::new(|url| url.starts_with("http://127.0.0.1:")),
            ..GitHubManifests::new(HttpTransport::system())
        }
    }

    fn signed(channel: UpdateChannel) -> String { envelope(&to_json(&manifest(channel, "99.99.99"))).to_string() }

    #[test]
    fn the_channel_names_the_file() {
        let fake = FakeHttp::new();
        fake.on("GET", PATH, Reply::json(200, signed(UpdateChannel::Stable)));
        assert_eq!(fetch(&scripted(&fake)), Ok(manifest(UpdateChannel::Stable, "99.99.99")));
        let request = &fake.requests()[0];
        assert_eq!(request.url, format!("https://raw.githubusercontent.com{PATH}"));
        assert_eq!((request.redirects, request.max_response_bytes), (Redirects::Manual, 1024 * 1024));
        // The real source trusts the released key only.
        assert_eq!(fetch(&GitHubManifests::new(fake.transport())).unwrap_err(), "Update manifest was signed by an unknown key.");
        // The dev file must not answer for stable, even though it is signed.
        let fake = FakeHttp::new();
        fake.on("GET", PATH, Reply::json(200, signed(UpdateChannel::Dev)));
        assert_eq!(fetch(&scripted(&fake)).unwrap_err(), "Update manifest channel does not match the request.");
    }

    #[test]
    fn redirects_are_checked_and_counted() {
        let to = |location: &str| {
            let fake = FakeHttp::new();
            fake.on("GET", PATH, Reply::new(302, "").header("Location", location));
            (fetch(&scripted(&fake)).unwrap_err(), fake.requests().len())
        };
        let rejected = "Update manifest redirect was rejected.".to_owned();
        assert_eq!(to("https://evil.example/update"), (rejected.clone(), 1));
        assert_eq!(to(&format!("http://raw.githubusercontent.com{PATH}")), (rejected.clone(), 1));
        assert_eq!(to("../main/%2e%2e/stable.json"), (rejected, 1));
        // Three are followed, the fourth is not.
        assert_eq!(to("stable.json"), ("Update manifest used too many redirects.".to_owned(), 4));
    }

    #[test]
    fn bad_answers_are_told_apart() {
        let fails = |reply: Reply| { let fake = FakeHttp::new(); fake.on("GET", PATH, reply); fetch(&scripted(&fake)).unwrap_err() };
        assert_eq!(fails(Reply::new(404, "")), "Update check failed with HTTP 404");
        assert_eq!(fails(Reply::fail(bloom_http::NetworkFailure::HostNotFound)), "Update check failed: Host not found");
        assert_eq!(fails(Reply::new(200, "").header("Content-Length", "1048577")), "Update manifest exceeds the allowed size.");
        assert_eq!(fails(Reply::new(200, vec![b' '; MAX_ENVELOPE_BYTES + 1])), "Update manifest exceeds the allowed size.");
    }

    #[test]
    fn a_real_server_is_held_to_the_limits() {
        let read = |behavior, body: &str, limits| fetch(&GitHubManifests { limits, ..local(serve(behavior, body)) });
        assert!(read(Behavior::Answer, &signed(UpdateChannel::Stable), LIMITS).is_ok());
        assert_eq!(read(Behavior::Redirect, "", LIMITS).unwrap_err(), "Update manifest redirect was rejected.");
        assert_eq!(read(Behavior::Truncate, "short", LIMITS).unwrap_err(), "Update manifest download was truncated.");
        assert_eq!(read(Behavior::Answer, &"x".repeat(256), Limits { max_bytes: 64, ..LIMITS }).unwrap_err(), "Update manifest exceeds the allowed size.");
        let hasty = Limits { total: Duration::from_millis(50), ..LIMITS };
        assert_eq!(read(Behavior::Hang, "", hasty).unwrap_err(), "Update check timed out.");
        assert_eq!(read(Behavior::Stall, "", hasty).unwrap_err(), "Update check timed out.");
        let idle = Limits { idle: Duration::from_millis(50), ..LIMITS };
        assert_eq!(read(Behavior::Stall, "", idle).unwrap_err(), "Update check timed out.");
    }

    #[test]
    fn a_canceled_check_says_so() {
        let fake = FakeHttp::new();
        fake.on("GET", PATH, Reply::hang());
        let (source, cancel) = (scripted(&fake), CancelToken::new());
        std::thread::scope(|scope| {
            let running = scope.spawn(|| source.fetch(UpdateChannel::Stable, &cancel));
            fake.wait_for_requests(1);
            cancel.cancel();
            assert_eq!(running.join().unwrap(), Err(UpdateError::Canceled));
        });
    }
}
