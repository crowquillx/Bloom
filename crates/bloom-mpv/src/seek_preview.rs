//! Seek previews made on this machine, for when the server has none.
//!
//! A second Bloom process decodes single frames with its own libmpv, at low priority and one at a
//! time, so neither a crash nor a slow file touches playback. [`LocalSeekPreview`] runs it;
//! [`run_helper`] is that process.
//!
//! The helper reads its request as JSON from standard input, which keeps signed URLs and headers
//! out of process lists. It prints `begin N` and `ready N` for each frame it writes.

mod cache;
mod client;
mod helper;

use std::time::Duration;

use url::Url;

pub use client::{LocalSeekPreview, SeekPreviewEvent, SeekPreviewOptions};
pub use helper::run_helper;

/// Starts Bloom as the seek preview helper. What follows goes to [`run_helper`].
pub const HELPER_FLAG: &str = "--seek-preview-helper";

/// One preview per this much video.
pub const INTERVAL: Duration = Duration::from_secs(10);

const INTERVAL_MS: i64 = INTERVAL.as_millis() as i64;
const MAX_DURATION_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_IMAGE_BYTES: u64 = 1024 * 1024;
const MAX_TOTAL_IMAGE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_REQUEST_BYTES: usize = 65536;
/// Between frames the helper idles, so the server's read-ahead for each seek can wind down.
const FRAME_PACE: Duration = Duration::from_secs(1);
const MAX_FRAME_PACE: Duration = Duration::from_secs(60);
const MAX_WIDTH: u32 = 320;
const MAX_HEIGHT: u32 = 180;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExitCode {
    Success = 0,
    InvalidRequest,
    Initialization,
    Source,
    /// This frame failed, the next one may work.
    Frame,
    FrameTimeout,
    Image,
    CacheLimit,
    ParentClosed,
}

fn frame_name(index: i64) -> String { format!("frame-{index}.jpg") }

/// Local files, and web addresses without a password in them.
fn is_supported_url(url: &Url) -> bool {
    match url.scheme() {
        "file" => url.to_file_path().is_ok(),
        "http" | "https" => url.has_host() && url.username().is_empty() && url.password().is_none(),
        _ => false,
    }
}
