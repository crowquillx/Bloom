//! What this build is, set by the release scripts through environment variables at compile time.

use bloom_config::config::UpdateChannel;

/// Which build runs, and so what counts as newer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub version: String,
    pub channel: UpdateChannel,
    /// `YYYYMMDDhhmmss-<sha>` for dev builds.
    pub id: String,
}

const CHANNEL: &str = or(option_env!("BLOOM_BUILD_CHANNEL"), "stable");
const ID: &str = or(option_env!("BLOOM_BUILD_ID"), env!("CARGO_PKG_VERSION"));
pub(crate) const MANIFEST_BASE_URL: &str =
    or(option_env!("BLOOM_UPDATE_MANIFEST_BASE_URL"), "https://raw.githubusercontent.com/crowquillx/Bloom/update-manifests");
/// The name Windows installers must be signed under. Empty accepts unsigned ones.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const AUTHENTICODE_PUBLISHER: &str = or(option_env!("BLOOM_UPDATE_AUTHENTICODE_PUBLISHER"), "");

const _: () = assert!(matches!(CHANNEL.as_bytes(), b"stable" | b"dev"), "BLOOM_BUILD_CHANNEL must be stable or dev");

const fn or(set: Option<&'static str>, default: &'static str) -> &'static str {
    match set { Some(value) if !value.is_empty() => value, _ => default }
}

impl Build {
    pub fn current() -> Self {
        let channel = if CHANNEL == "dev" { UpdateChannel::Dev } else { UpdateChannel::Stable };
        Self { version: env!("CARGO_PKG_VERSION").into(), channel, id: ID.trim().into() }
    }
}
