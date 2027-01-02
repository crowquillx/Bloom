use std::io::Read;
use std::time::{Duration, Instant};

use bloom_http::{CancelToken, HttpError, HttpTransport, NetworkFailure, Redirects, Request, RequestOptions};

use crate::UpdateError;
use crate::policy::redirect_target;

/// Bounds of one download, over all its redirects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limits { pub total: Duration, pub idle: Duration, pub redirects: u32, pub max_bytes: u64 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind { Manifest, Installer }

impl Kind {
    fn noun(self) -> &'static str { match self { Self::Manifest => "manifest", Self::Installer => "installer" } }

    fn too_large(self) -> UpdateError { format!("Update {} exceeds the allowed size.", self.noun()).into() }

    fn failed(self, failure: NetworkFailure) -> UpdateError {
        match (failure, self) {
            (NetworkFailure::Canceled, _) => UpdateError::Canceled,
            (NetworkFailure::Timeout, Self::Manifest) => "Update check timed out.".into(),
            (NetworkFailure::Timeout, Self::Installer) => "Update download timed out.".into(),
            (NetworkFailure::ResponseTooLarge, _) => self.too_large(),
            (_, Self::Manifest) => format!("Update check failed: {failure}").into(),
            (_, Self::Installer) => format!("Failed to download the update installer: {failure}").into(),
        }
    }

    fn refused(self, status: u16) -> UpdateError {
        match self {
            Self::Manifest => format!("Update check failed with HTTP {status}").into(),
            Self::Installer => format!("Failed to download the update installer (HTTP {status}).").into(),
        }
    }
}

/// Streams `url` into `sink`, which also gets the declared length. `is_allowed` judges every URL
/// before it is asked, and is told whether a redirect led there.
pub(crate) fn download(
    http: &HttpTransport, kind: Kind, url: &str, limits: Limits, cancel: &CancelToken, is_allowed: &dyn Fn(&str, bool) -> bool,
    mut sink: impl FnMut(&[u8], Option<u64>) -> Result<(), UpdateError>,
) -> Result<(), UpdateError> {
    if !is_allowed(url, false) { return Err(format!("Update {} URL is not an allowed HTTPS origin.", kind.noun()).into()); }
    let began = Instant::now();
    let mut url = url.to_owned();
    let mut redirects = 0;
    let mut answer = loop {
        let left = limits.total.saturating_sub(began.elapsed());
        if left.is_zero() { return Err(kind.failed(NetworkFailure::Timeout)); }
        let options = RequestOptions { idle_timeout: Some(limits.idle), ..RequestOptions::default() }.attempt_timeout(left);
        let mut request = Request::get(&url).redirects(Redirects::Manual).max_response_bytes(limits.max_bytes);
        if kind == Kind::Installer { request = request.header("User-Agent", "Bloom-Updater"); }
        let answer = http.open(&options, cancel, &request)
            .map_err(|error: HttpError| kind.failed(error.network.unwrap_or(NetworkFailure::Protocol)))?;
        if !(300..400).contains(&answer.status) { break answer; }
        let target = answer.headers.get("Location").and_then(|location| redirect_target(&url, location))
            .filter(|target| is_allowed(target, true))
            .ok_or_else(|| format!("Update {} redirect was rejected.", kind.noun()))?;
        redirects += 1;
        if redirects > limits.redirects { return Err(format!("Update {} used too many redirects.", kind.noun()).into()); }
        url = target;
    };
    if answer.status != 200 { return Err(kind.refused(answer.status)); }
    let length = answer.content_length();
    if length.is_some_and(|length| length > limits.max_bytes) { return Err(kind.too_large()); }
    let truncated = || UpdateError::from(format!("Update {} download was truncated.", kind.noun()));
    let (mut buffer, mut received) = (vec![0; 64 * 1024], 0);
    loop {
        let size = match answer.body.read(&mut buffer) {
            Ok(0) => break,
            Ok(size) => size,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(match NetworkFailure::from_io(&error) {
                _ if cancel.is_canceled() => UpdateError::Canceled,
                NetworkFailure::ConnectionClosed if length.is_some() => truncated(),
                failure => kind.failed(failure),
            }),
        };
        received += size as u64;
        if received > limits.max_bytes { return Err(kind.too_large()); }
        sink(&buffer[..size], length)?;
    }
    if cancel.is_canceled() { return Err(UpdateError::Canceled); }
    if length.is_some_and(|length| length != received) { return Err(truncated()); }
    Ok(())
}
