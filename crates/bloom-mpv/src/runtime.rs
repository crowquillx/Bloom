//! What the mpv behind a backend is and can do: version provenance, Dolby Vision filter support and
//! the properties Bloom samples for diagnostics.

use std::path::PathBuf;

pub use bloom_policy::audio::AudioDevice;
pub use bloom_policy::dolby_vision::{FormatFilterSupport, MpvRuntime, RendererKind};

pub fn renderer_for_vo(vo: &str) -> RendererKind {
    match vo.trim().to_lowercase().as_str() {
        "gpu-next" => RendererKind::GpuNext,
        "gpu" => RendererKind::LegacyGpu,
        "libmpv" => RendererKind::LibmpvRenderApi,
        _ => RendererKind::Unknown,
    }
}

/// The renderer the last `--vo=` selects. Without one mpv picks its own default.
pub fn renderer_for_args(args: &[String]) -> RendererKind {
    let vo = args.iter().rev().find_map(|arg| arg.strip_prefix("--vo="));
    vo.map_or(RendererKind::Unknown, |list| renderer_for_vo(list.split(',').next().unwrap_or(list)))
}

/// Best-known provenance of an mpv runtime. Fields stay `None` until discovery filled them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MpvRuntimeInfo {
    pub backend: String,
    /// For example `mpv v0.41.0-1200-gdde067107`.
    pub mpv_version: Option<String>,
    pub ffmpeg_version: Option<String>,
    pub libplacebo_version: Option<String>,
    pub libavcodec_version: Option<(u32, u32, u32)>,
    pub executable: Option<PathBuf>,
    pub library: Option<PathBuf>,
    /// Embedded libmpv client API as (major, minor).
    pub client_api: Option<(u32, u32)>,
    pub format_filter: FormatFilterSupport,
    /// The version equals the packaged build whose FFmpeg and libplacebo were checked at packaging.
    pub matches_packaged_stack: bool,
}

impl MpvRuntimeInfo {
    /// The part that Dolby Vision decisions need.
    pub fn for_policy(&self) -> MpvRuntime<'_> {
        MpvRuntime {
            ffmpeg_version: self.ffmpeg_version.as_deref(),
            libplacebo_version: self.libplacebo_version.as_deref(),
            libavcodec_version: self.libavcodec_version,
            format_filter: self.format_filter,
            matches_packaged_stack: self.matches_packaged_stack,
        }
    }
}

/// `git describe` of the mpv that packaging verified, when the build provides it.
const PINNED_DESCRIBE: Option<&str> = option_env!("BLOOM_PINNED_MPV_DESCRIBE");

pub(crate) fn is_packaged_version(version: &str) -> bool {
    PINNED_DESCRIBE.is_some_and(|pin| !pin.is_empty() && version.strip_prefix("mpv ") == Some(pin))
}

pub const PROVENANCE_PROPERTIES: [&str; 3] = ["mpv-version", "ffmpeg-version", "libplacebo-version"];

pub const PLAYBACK_DIAGNOSTIC_PROPERTIES: [&str; 17] = [
    "current-vo", "current-gpu-context", "options/gpu-api", "options/hwdec", "hwdec-current",
    "options/target-colorspace-hint", "options/target-colorspace-hint-mode", "options/show-dependent-tracks",
    "vf", "track-list", "video-dec-params", "video-out-params", "video-target-params", "vo-passes",
    "frame-drop-count", "decoder-frame-drop-count", "vo-delayed-frame-count",
];

pub const AUDIO_DIAGNOSTIC_PROPERTIES: [&str; 11] = [
    "audio-device", "current-ao", "audio-codec-name", "current-tracks/audio/decoder",
    "current-tracks/audio/codec", "current-tracks/audio/id", "audio-params", "audio-out-params",
    "audio-spdif", "audio-channels", "audio-exclusive",
];

/// Reads `mpv --version` output.
pub fn parse_version_output(text: &str) -> MpvRuntimeInfo {
    let mut info = MpvRuntimeInfo::default();
    let mut library_list = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with("mpv ") {
            let version = line.split(" Copyright").next().unwrap_or(line);
            info.mpv_version = Some(version.trim().to_owned());
        } else if let Some(version) = line.strip_prefix("libplacebo version:") {
            info.libplacebo_version = Some(version.trim().to_owned());
        } else if let Some(version) = line.strip_prefix("FFmpeg version:") {
            info.ffmpeg_version = Some(runtime_part(version).unwrap_or(version).trim().to_owned());
        } else if line.starts_with("FFmpeg library versions:") {
            library_list = true;
        } else if library_list && line.starts_with("libavcodec") {
            info.libavcodec_version = version_triplet(runtime_part(line).unwrap_or(line));
        }
    }
    info
}

/// mpv prints `built (runtime actual)` when the two differ; the runtime one is what decodes.
fn runtime_part(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once("(runtime ")?;
    rest.split_once(')').map(|(version, _)| version)
}

fn version_triplet(text: &str) -> Option<(u32, u32, u32)> {
    text.split_whitespace().find_map(|word| {
        let mut parts = word.split('.').map(str::parse);
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(Ok(major)), Some(Ok(minor)), Some(Ok(micro)), None) => Some((major, minor, micro)),
            _ => None,
        }
    })
}

/// Reads `mpv --audio-device=help`: lines of `'name' (description)`.
pub fn parse_device_help(output: &str) -> Vec<AudioDevice> {
    output.lines().filter_map(|line| {
        let body = line.trim().strip_prefix('\'')?.strip_suffix(')')?;
        // The name may hold quotes and the description parentheses, so take the last separator.
        let (at, space) = body.match_indices('\'').rev().find_map(|(at, _)| {
            let rest = &body[at + 1..];
            let gap = rest.len() - rest.trim_start().len();
            (gap > 0 && rest[gap..].starts_with('(')).then_some((at, gap))
        })?;
        let name = &body[..at];
        (!name.is_empty()).then(|| AudioDevice { name: name.to_owned(), description: body[at + 1 + space + 1..].to_owned() })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_versions_win_over_build_versions() {
        let info = parse_version_output("mpv v0.41.0-1200-gdde067107 Copyright © 2000-2026 mpv\nlibplacebo version: v7.376.0 (v7.360.0-171-g0df80ae)\nFFmpeg version: 8.0 (runtime 9.0.2)\nFFmpeg library versions:\n   libavutil 60.1.1\n   libavcodec      62.1.1 (runtime 63.1.102)\n");
        assert_eq!(info.mpv_version.as_deref(), Some("mpv v0.41.0-1200-gdde067107"));
        assert_eq!(info.libplacebo_version.as_deref(), Some("v7.376.0 (v7.360.0-171-g0df80ae)"));
        assert_eq!(info.ffmpeg_version.as_deref(), Some("9.0.2"));
        assert_eq!(info.libavcodec_version, Some((63, 1, 102)));
        assert_eq!(parse_version_output("nonsense"), MpvRuntimeInfo::default());
    }

    #[test]
    fn device_help_lines_become_devices() {
        let text = "List of detected audio devices:\n  'auto' (Autoselect device)\n  'pipewire/alsa_output.hdmi' (HDMI (AV Receiver))\nnoise\n";
        let names = |device: &AudioDevice| (device.name.clone(), device.description.clone());
        assert_eq!(parse_device_help(text).iter().map(names).collect::<Vec<_>>(), [
            ("auto".to_owned(), "Autoselect device".to_owned()),
            ("pipewire/alsa_output.hdmi".to_owned(), "HDMI (AV Receiver)".to_owned()),
        ]);
    }

    #[test]
    fn the_last_vo_names_the_renderer() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(renderer_for_args(&args(&["--vo=gpu", "--vo=gpu-next,gpu"])), RendererKind::GpuNext);
        assert_eq!(renderer_for_args(&args(&["--deband=yes"])), RendererKind::Unknown);
    }
}
