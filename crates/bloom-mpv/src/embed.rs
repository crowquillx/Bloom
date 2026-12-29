//! The parts of the Windows child-window backend that need no Windows: mpv options and the timing
//! of window updates.
#![cfg_attr(not(windows), allow(dead_code))]

use std::ffi::CStr;
use std::time::Duration;

/// After the window moved or changed size.
const MOVE_SETTLE: Duration = Duration::from_millis(75);
/// After minimize, maximize, restore or a scale change, which animate.
const STATE_SETTLE: Duration = Duration::from_millis(90);

/// Theme songs and interface sounds. Without this mpv would open a window for a cover picture.
pub(crate) fn is_audio_only(args: &[String]) -> bool { args.iter().any(|arg| arg == "--no-video") }

/// mpv's output options for the render API named in Bloom's own `--bloom-windows-*` arguments.
/// Without a choice, mpv picks one.
pub(crate) fn render_options(args: &[String]) -> Vec<(&'static str, String)> {
    let value = |name: &str| args.iter().rev().find_map(|arg| arg.strip_prefix(name)).map(|value| value.trim().to_lowercase());
    if is_audio_only(args) { return vec![("vo", "null".to_owned())]; }
    let api = value("--bloom-windows-render-api=");
    let ten_bit = matches!(value("--bloom-windows-10bit-output=").as_deref(), Some("yes" | "true" | "1"));
    let mut options = vec![("vo", "gpu-next")];
    match api.as_deref() {
        Some("d3d11") => {
            options.extend([("gpu-api", "d3d11"), ("gpu-context", "d3d11")]);
            if ten_bit { options.push(("d3d11-output-format", "rgb10_a2")); }
        }
        Some("vulkan") => options.extend([("gpu-api", "vulkan"), ("gpu-context", "winvk")]),
        _ => {}
    }
    options.into_iter().map(|(name, value)| (name, value.to_owned())).collect()
}

/// `level` is `BLOOM_WINDOWS_LIBMPV_MPV_LOG`, `debug` is `BLOOM_WINDOWS_LIBMPV_DEBUG`.
pub(crate) fn log_level(level: Option<&str>, debug: Option<&str>) -> &'static CStr {
    match level.map(|level| level.trim().to_lowercase()).as_deref() {
        Some("no" | "none" | "off" | "0") => c"no",
        Some("fatal") => c"fatal",
        Some("error") => c"error",
        Some("warn") => c"warn",
        Some("info") => c"info",
        Some("v") => c"v",
        Some("debug") => c"debug",
        Some("trace") => c"trace",
        _ if debug.is_some_and(|debug| debug.trim() == "1") => c"debug",
        _ => c"warn",
    }
}

/// Decides when the video window follows its parent. While Windows animates the parent, updates
/// wait: moving a swap chain in the middle of that flickers or leaves it clipped.
#[derive(Debug, Default)]
pub(crate) struct GeometrySync { due: Option<Duration>, settled: Option<Duration> }

impl GeometrySync {
    /// The layout or the playback state changed.
    pub fn now(&mut self, now: Duration) { self.schedule(now, Duration::ZERO); }

    /// The parent window changed. `state` for minimize, maximize, restore and scale changes.
    pub fn parent_changed(&mut self, now: Duration, state: bool) {
        let settle = if state { STATE_SETTLE } else { MOVE_SETTLE };
        self.settled = Some(now + settle);
        self.schedule(now, settle);
    }

    fn schedule(&mut self, now: Duration, delay: Duration) {
        self.due = Some(now + if self.settled.is_some() { delay.max(MOVE_SETTLE) } else { delay });
    }

    /// Whether to update the window at this moment.
    pub fn is_due(&mut self, now: Duration) -> bool {
        if self.settled.take_if(|at| *at <= now).is_some() { self.now(now); }
        self.due.take_if(|at| *at <= now).is_some()
    }

    /// When to ask [`GeometrySync::is_due`] again.
    pub fn next(&self) -> Option<Duration> { self.due.into_iter().chain(self.settled).min() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_api_profiles() {
        let options = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
            render_options(&args).into_iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>()
        };
        const TEN_BIT: &str = "--bloom-windows-10bit-output=yes";
        assert_eq!(options(&[]), ["vo=gpu-next"]);
        assert_eq!(options(&["--no-video"]), ["vo=null"]);
        assert_eq!(options(&["--bloom-windows-render-api=auto", TEN_BIT]), ["vo=gpu-next"]);
        assert_eq!(options(&["--bloom-windows-render-api=metal"]), ["vo=gpu-next"]);
        assert_eq!(options(&["--bloom-windows-render-api=d3d11"]), ["vo=gpu-next", "gpu-api=d3d11", "gpu-context=d3d11"]);
        assert_eq!(options(&["--bloom-windows-render-api=D3D11", TEN_BIT]), ["vo=gpu-next", "gpu-api=d3d11", "gpu-context=d3d11", "d3d11-output-format=rgb10_a2"]);
        assert_eq!(options(&["--bloom-windows-render-api=vulkan", TEN_BIT]), ["vo=gpu-next", "gpu-api=vulkan", "gpu-context=winvk"]);
    }

    #[test]
    fn log_levels() {
        for (level, debug, expected) in [
            (None, None, c"warn"), (None, Some("1"), c"debug"), (Some(" OFF "), Some("1"), c"no"), (Some("0"), None, c"no"),
            (Some("v"), None, c"v"), (Some("trace"), None, c"trace"), (Some("nonsense"), None, c"warn"), (None, Some("0"), c"warn"),
        ] {
            assert_eq!(log_level(level, debug), expected, "{level:?} {debug:?}");
        }
    }

    #[test]
    fn updates_wait_for_the_parent_to_settle() {
        let ms = Duration::from_millis;
        let mut sync = GeometrySync::default();
        assert_eq!(sync.next(), None);
        sync.now(ms(0));
        assert!(sync.is_due(ms(0)) && !sync.is_due(ms(1)));
        sync.parent_changed(ms(100), true);
        sync.now(ms(110));
        assert!(!sync.is_due(ms(110)), "a layout change during the animation waits as well");
        sync.parent_changed(ms(150), false);
        assert!(!sync.is_due(ms(224)));
        assert!(sync.is_due(ms(225)));
        assert_eq!(sync.next(), None);
        sync.now(ms(230));
        assert!(sync.is_due(ms(230)));
    }
}
