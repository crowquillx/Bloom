//! The helper process. It trusts neither the request nor the media.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::ExitCode;

/// Runs the helper and returns the process's exit code. `args` is what follows
/// [`HELPER_FLAG`](super::HELPER_FLAG): the output directory, or `--self-test` to decode a
/// synthetic frame through the HDR filters, which packaging uses to check the bundled libmpv.
pub fn run_helper(args: &[String]) -> i32 {
    let result = match args {
        [flag] if flag == "--self-test" => self_test(),
        [directory] if Path::new(directory).is_dir() => {
            let mut bytes = Vec::new();
            let read = std::io::stdin().lock().take(super::MAX_REQUEST_BYTES as u64 + 1).read_to_end(&mut bytes);
            if read.is_err() || bytes.is_empty() || bytes.len() > super::MAX_REQUEST_BYTES { Err(ExitCode::InvalidRequest) }
            else { Request::parse(&bytes).and_then(|request| generate(&request, Path::new(directory), false)) }
        }
        _ => Err(ExitCode::InvalidRequest),
    };
    result.err().unwrap_or(ExitCode::Success) as i32
}

struct Request {
    /// A path or an encoded web address, as mpv takes it.
    media: String,
    headers: Vec<(String, String)>,
    tone_map: bool,
    order: Vec<i64>,
    pace: std::time::Duration,
}

impl Request {
    fn parse(bytes: &[u8]) -> Result<Self, ExitCode> {
        let json: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| ExitCode::InvalidRequest)?;
        Self::read(&json).ok_or(ExitCode::InvalidRequest)
    }

    fn read(json: &serde_json::Value) -> Option<Self> {
        let url = url::Url::parse(json["url"].as_str()?).ok().filter(super::is_supported_url)?;
        let media = if url.scheme() == "file" { url.to_file_path().ok()?.to_str()?.to_owned() } else { url.into() };
        let duration = json["durationMs"].as_i64().filter(|value| (1..=super::MAX_DURATION_MS).contains(value))?;
        let count = (duration - 1) / super::INTERVAL_MS + 1;
        let mut seen = std::collections::HashSet::new();
        let order = json["order"].as_array()?.iter()
            .map(|index| index.as_i64().filter(|index| (0..count).contains(index) && seen.insert(*index)))
            .collect::<Option<Vec<_>>>().filter(|order| !order.is_empty())?;
        let pace = std::time::Duration::from_millis(json["paceMs"].as_u64()?);
        if pace > super::MAX_FRAME_PACE { return None; }
        let headers = match &json["headers"] {
            serde_json::Value::Null => Vec::new(),
            serde_json::Value::Object(headers) => headers.iter().map(|(name, value)| {
                let value = value.as_str()?;
                is_header(name, value).then(|| (name.clone(), value.to_owned()))
            }).collect::<Option<_>>()?,
            _ => return None,
        };
        Some(Self { media, headers, tone_map: json["toneMap"] == true, order, pace })
    }
}

/// Keeps a request from adding header lines of its own.
fn is_header(name: &str, value: &str) -> bool {
    !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
        && !value.contains(['\r', '\n', '\0'])
}

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn filter(tone_map: bool, self_test: bool) -> String {
    let mut chain = String::from("lavfi=[");
    if self_test { chain += "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc,"; }
    chain += "scale=w=320:h=180:force_original_aspect_ratio=decrease:reset_sar=1";
    if tone_map {
        chain += ",zscale=transfer=linear:npl=100,format=gbrpf32le,tonemap=hable,\
                  zscale=primaries=bt709:transfer=bt709:matrix=bt709:range=limited";
    }
    chain + ",format=yuv420p]"
}

/// Removed with everything in it when dropped.
struct WorkDir(PathBuf);

impl WorkDir {
    fn new(parent: &Path) -> Result<Self, ExitCode> {
        let path = parent.join(format!("raw-{}", crate::process::random_hex()));
        super::cache::private_dir(&path).map_err(|_| ExitCode::Image)?;
        Ok(Self(path))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

fn self_test() -> Result<(), ExitCode> {
    let output = WorkDir::new(&std::env::temp_dir())?;
    let video = output.0.join("sample.y4m");
    let mut content = b"YUV4MPEG2 W640 H360 F1:1 Ip A1:1 C420jpeg\nFRAME\n".to_vec();
    content.resize(content.len() + 640 * 360 * 3 / 2, 128);
    std::fs::write(&video, content).map_err(|_| ExitCode::Image)?;
    let media = video.to_str().ok_or(ExitCode::Image)?.to_owned();
    generate(&Request { media, headers: Vec::new(), tone_map: true, order: vec![0], pace: Default::default() }, &output.0, true)
}

fn progress(stage: &str, index: i64) -> Result<(), ExitCode> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{stage} {index}").and_then(|()| out.flush()).map_err(|_| ExitCode::ParentClosed)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn generate(_: &Request, _: &Path, _: bool) -> Result<(), ExitCode> { Err(ExitCode::Initialization) }

#[cfg(any(windows, target_os = "linux"))]
fn generate(request: &Request, output: &Path, self_test: bool) -> Result<(), ExitCode> {
    use crate::libmpv::still::{Shown, StillPlayer};

    const FRAME_DEADLINE: std::time::Duration = std::time::Duration::from_secs(8);

    let raw = WorkDir::new(output)?;
    let position = |index: i64| index * super::INTERVAL_MS / 1000;
    let mut player = StillPlayer::new(&request.media, &request.headers, &filter(request.tone_map, self_test), &raw.0, position(request.order[0]))
        .map_err(|_| ExitCode::Initialization)?;
    let mut total: u64 = images(output, |name| name.starts_with("frame-")).iter()
        .filter_map(|path| path.metadata().ok()).map(|file| file.len()).sum();
    for (turn, index) in request.order.iter().copied().enumerate() {
        if turn > 0 { std::thread::sleep(request.pace); }
        let target = output.join(super::frame_name(index));
        if target.exists() && std::fs::remove_file(&target).is_err() { return Err(ExitCode::Image); }
        progress("begin", index)?;
        match player.show(position(index), FRAME_DEADLINE) {
            Ok(Shown::Yes) => {}
            Ok(Shown::Failed) => return Err(ExitCode::Frame),
            Ok(Shown::TimedOut) => return Err(ExitCode::FrameTimeout),
            Err(_) => return Err(if turn == 0 { ExitCode::Source } else { ExitCode::Frame }),
        }
        if !player.is_seekable() { return Err(ExitCode::Source); }
        // mpv numbers what it writes with eight digits; the last one is this frame.
        let mut written = images(&raw.0, |name| name.len() == 12);
        // Without a picture here, for example past the end, only this frame failed.
        let (Some((width, height)), Some(image)) = (player.size(), written.pop()) else { return Err(ExitCode::Frame) };
        let (max_width, max_height) = (i64::from(super::MAX_WIDTH), i64::from(super::MAX_HEIGHT));
        if width > max_width || height > max_height || self_test && (width, height) != (max_width, max_height) { return Err(ExitCode::Image); }
        std::fs::rename(image, &target).map_err(|_| ExitCode::Image)?;
        total += target.metadata().map_or(0, |file| file.len());
        if total > super::MAX_TOTAL_IMAGE_BYTES {
            let _ = std::fs::remove_file(&target);
            return Err(ExitCode::CacheLimit);
        }
        for old in written { let _ = std::fs::remove_file(old); }
        progress("ready", index)?;
    }
    Ok(())
}

/// The JPEG files in `directory` with a wanted name, sorted.
#[cfg(any(windows, target_os = "linux"))]
fn images(directory: &Path, wanted: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(directory).into_iter().flatten().flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(|name| name.ends_with(".jpg") && wanted(name)))
        .map(|entry| entry.path()).collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn requests_are_checked() {
        let good = json!({"url": "https://media.test/v.mkv?sig=a%2Fb", "headers": {"Authorization": "Bearer a,b"},
            "durationMs": 41000, "toneMap": true, "order": [2, 1, 4], "paceMs": 0});
        let request = Request::read(&good).unwrap();
        assert_eq!((request.media.as_str(), request.order.as_slice(), request.tone_map), ("https://media.test/v.mkv?sig=a%2Fb", &[2, 1, 4][..], true));
        assert_eq!(request.headers, [("Authorization".to_owned(), "Bearer a,b".to_owned())]);
        for (key, value) in [
            ("url", json!("exec://x")), ("url", json!("https://user:password@media.test/v")), ("url", json!("https://user@media.test/v")),
            ("url", json!("video.mkv")), ("durationMs", json!(0)), ("durationMs", json!(super::super::MAX_DURATION_MS + 1)), ("durationMs", json!("41000")),
            ("order", json!([])), ("order", json!([5])), ("order", json!([-1])), ("order", json!([1, 1])), ("order", json!(null)),
            ("paceMs", json!(-1)), ("paceMs", json!(60001)), ("paceMs", json!(null)),
            ("headers", json!({"Authorization": "a\r\nInjected: yes"})), ("headers", json!({"A": "a\nb"})), ("headers", json!({"A": "a\0b"})),
            ("headers", json!({"A B": "c"})), ("headers", json!({"": "c"})), ("headers", json!({"A:": "c"})), ("headers", json!({"A": 1})), ("headers", json!(["A"])),
        ] {
            let mut bad = good.clone();
            bad[key] = value.clone();
            assert!(Request::read(&bad).is_none(), "{key} = {value}");
        }
    }

    #[test]
    fn hdr_frames_are_tone_mapped() {
        assert_eq!(filter(false, false), "lavfi=[scale=w=320:h=180:force_original_aspect_ratio=decrease:reset_sar=1,format=yuv420p]");
        assert!(filter(true, false).contains(",tonemap=hable,zscale=primaries=bt709:transfer=bt709:matrix=bt709:range=limited,format=yuv420p]"));
    }
}
