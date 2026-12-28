//! Dolby Vision through mpv: what the source carries, which filter asks mpv for it, and whether
//! this mpv can rebuild a Profile 7 enhancement layer (FEL). See `docs/dolby-vision.md`.

use bloom_models::MediaSource;

use crate::hdr::{HdrKind, is_dolby_vision};

/// Bloom's label for its filter. mpv replaces a labelled entry in place, so adding it twice never
/// duplicates it.
pub const FILTER_LABEL: &str = "bloom-dovi";

/// The first versions that build the FEL path. Keep in step with `dolby_vision_fel` in
/// `packaging/dependencies.json`.
pub const MIN_LIBPLACEBO_API: u32 = 370;
pub const MIN_LIBAVCODEC: Version = (62, 36, 100);
const MIN_FFMPEG: Version = (9, 0, 0);

pub type Version = (u32, u32, u32);

/// An enhancement layer kind, when a title or path names it. Only the metadata inside the stream
/// really tells the two apart, so Bloom never claims one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EnhancementLayer {
    Full,
    Minimal,
}

/// What the provider says about a file's Dolby Vision stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DolbyVisionSource {
    /// `None` when the provider did not say.
    pub profile: Option<i32>,
    /// 0 also stands for "not sent".
    pub compatibility_id: i32,
    pub dual_layer: bool,
    pub layer_hint: Option<EnhancementLayer>,
}

impl DolbyVisionSource {
    /// The first Dolby Vision stream of a file.
    pub fn of(source: &MediaSource) -> Option<Self> {
        source.video_streams().find_map(|stream| {
            let text = [
                &stream.codec,
                &stream.title,
                &stream.display_title,
                &stream.video_range,
                &stream.video_range_type,
                &stream.video_do_vi_title,
                &stream.codec_tag,
                &stream.codec_tag_string,
                &stream.profile,
                &source.name,
                &source.path,
            ]
            .map(String::as_str)
            .join(" ")
            .to_lowercase();
            if !is_dolby_vision(stream, &text) {
                return None;
            }
            let profile = Some(stream.dolby_vision_profile)
                .filter(|profile| *profile > 0)
                .or_else(|| profile_in(&text));
            let range_type = stream.video_range_type.to_lowercase();
            let names = |word| {
                text.split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
                    .any(|token| token == word)
            };
            Some(Self {
                profile,
                compatibility_id: stream.dolby_vision_bl_signal_compatibility_id,
                dual_layer: profile == Some(7) || range_type.contains("withel"),
                layer_hint: if names("fel") {
                    Some(EnhancementLayer::Full)
                } else if names("mel") {
                    Some(EnhancementLayer::Minimal)
                } else {
                    None
                },
            })
        })
    }

    /// One line for the log.
    pub fn summary(&self) -> String {
        let profile = self
            .profile
            .map_or("unknown".to_owned(), |profile| profile.to_string());
        let layers = match (self.dual_layer, self.layer_hint) {
            (false, _) => "single-layer",
            (true, None) => "dual-layer(el=mel-or-fel;rpu-decides)",
            (true, Some(EnhancementLayer::Full)) => "dual-layer(el=fel-by-title)",
            (true, Some(EnhancementLayer::Minimal)) => "dual-layer(el=mel-by-title)",
        };
        format!(
            "profile={profile} compatibility={} {layers}",
            self.compatibility_id
        )
    }
}

/// The profile the first codec tag (`dvhe.08`), `profile 8` or lone `p8` names.
fn profile_in(text: &str) -> Option<i32> {
    const CODEC_TAGS: [&str; 5] = ["dvhe.", "dvh1.", "dvav.", "dva1.", "dav1."];
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let digit = |text: &str| text.chars().next()?.to_digit(10);
    let ends_word = |text: &str| !text.chars().nth(1).is_some_and(is_word);
    let mut previous = None;
    for (at, c) in text.char_indices() {
        let rest = &text[at..];
        let after = |prefix: &str| rest.strip_prefix(prefix);
        let found = CODEC_TAGS
            .iter()
            .find_map(|tag| after(tag))
            .and_then(|level| level.strip_prefix('0').and_then(digit).or(digit(level)))
            .or_else(|| {
                let level = after("profile")?;
                let level = level.strip_prefix([' ', '.', '_', '-']).unwrap_or(level);
                digit(level).filter(|_| ends_word(level))
            })
            .or_else(|| {
                let level = after("p").filter(|_| !previous.is_some_and(is_word))?;
                digit(level).filter(|n| matches!(n, 5 | 7 | 8) && ends_word(level))
            });
        if let Some(profile) = found {
            return (profile > 0).then_some(profile as i32);
        }
        previous = Some(c);
    }
    None
}

/// Which Dolby Vision options mpv's `format` video filter accepts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FormatFilterSupport {
    /// Not probed yet.
    #[default]
    Unknown,
    /// Before mpv 0.37.
    Unsupported,
    DolbyVisionOnly,
    DolbyVisionAndEnhancementLayer,
}

impl FormatFilterSupport {
    /// The name in the log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Unsupported => "unsupported",
            Self::DolbyVisionOnly => "dolbyvision-only",
            Self::DolbyVisionAndEnhancementLayer => "dolbyvision+enhancement-layer",
        }
    }

    /// Bloom's filter entry. An option mpv does not know would keep it from starting, so there is
    /// none until support is known.
    fn filter(self) -> Option<String> {
        let options = match self {
            Self::DolbyVisionAndEnhancementLayer => "dolbyvision=yes:enhancement-layer=yes",
            Self::DolbyVisionOnly => "dolbyvision=yes",
            Self::Unknown | Self::Unsupported => return None,
        };
        Some(format!("@{FILTER_LABEL}:format={options}"))
    }
}

/// Adds Bloom's filter for Dolby Vision content; other content keeps its arguments untouched. Call
/// it after every other argument, since a later `--vf=` would drop the entry.
pub fn with_dolby_vision_filter(
    mut args: Vec<String>,
    kind: HdrKind,
    support: FormatFilterSupport,
) -> Vec<String> {
    let Some(filter) = support.filter().filter(|_| kind.is_dolby_vision()) else {
        return args;
    };
    let label = format!("@{FILTER_LABEL}:");
    args.retain(|arg| {
        !split_option(arg)
            .is_some_and(|(name, value)| name == "vf-append" && value.starts_with(&label))
    });
    args.push(format!("--vf-append={filter}"));
    args
}

/// Arguments whose filters switch Dolby Vision metadata or the enhancement layer off. They are the
/// user's own choice, so Bloom keeps them and only says so in the log.
pub fn stripping_filter_args(args: &[String]) -> Vec<&str> {
    args.iter()
        .filter(|arg| {
            split_option(arg).is_some_and(|(name, value)| {
                let value = value.to_lowercase();
                matches!(
                    name.as_str(),
                    "vf" | "vf-set" | "vf-add" | "vf-append" | "vf-pre"
                ) && (disables(&value, "dolbyvision") || disables(&value, "enhancement-layer"))
            })
        })
        .map(String::as_str)
        .collect()
}

/// The lowercase name and the value of `--name=value`.
fn split_option(arg: &str) -> Option<(String, &str)> {
    let option = arg.strip_prefix("--")?;
    let (name, value) = option.split_once('=').unwrap_or((option, ""));
    Some((name.to_lowercase(), value))
}

/// Whether a lowercase filter chain sets `option` to a false value.
pub(crate) fn disables(chain: &str, option: &str) -> bool {
    chain.match_indices(option).any(|(at, _)| {
        let starts = chain[..at].chars().next_back();
        let value = chain[at + option.len()..].strip_prefix('=');
        starts.is_none_or(|c| matches!(c, ':' | ',' | '='))
            && value.is_some_and(|value| {
                ["no", "false", "0"].iter().any(|off| {
                    value.strip_prefix(off).is_some_and(|rest| {
                        rest.chars()
                            .next()
                            .is_none_or(|c| matches!(c, ':' | ',' | ']'))
                    })
                })
            })
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Capability {
    #[default]
    Unknown,
    Supported,
    Unsupported,
}

impl Capability {
    fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Supported => "yes",
            Self::Unsupported => "no",
        }
    }
}

/// The renderer that puts video on screen. Only `gpu-next` reshapes Dolby Vision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RendererKind {
    #[default]
    Unknown,
    GpuNext,
    LegacyGpu,
    /// The render API always uses mpv's legacy renderer.
    LibmpvRenderApi,
}

impl RendererKind {
    /// The name in the log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::GpuNext => "gpu-next",
            Self::LegacyGpu => "gpu",
            Self::LibmpvRenderApi => "libmpv-render-api",
        }
    }
}

/// What is known about the mpv in use.
#[derive(Clone, Copy, Debug, Default)]
pub struct MpvRuntime<'a> {
    /// `9.0.2`, or `N-127602-g2d49d0e62` for a snapshot.
    pub ffmpeg_version: Option<&'a str>,
    /// `v7.376.0 (...)`.
    pub libplacebo_version: Option<&'a str>,
    pub libavcodec_version: Option<Version>,
    pub format_filter: FormatFilterSupport,
    /// The packaged mpv, whose FFmpeg and libplacebo were checked when it was packaged.
    pub matches_packaged_stack: bool,
}

/// Whether this mpv can rebuild the Profile 7 full enhancement layer, part by part.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FelCapability {
    pub overall: Capability,
    pub mpv: Capability,
    pub ffmpeg: Capability,
    pub libplacebo: Capability,
    pub renderer: Capability,
    /// Why a part is not known to work.
    pub reasons: Vec<String>,
}

impl FelCapability {
    pub fn evaluate(runtime: &MpvRuntime<'_>, renderer: RendererKind) -> Self {
        let mut reasons = Vec::new();
        let mpv = mpv_capability(runtime.format_filter, &mut reasons);
        let libplacebo = libplacebo_capability(runtime.libplacebo_version, &mut reasons);
        let ffmpeg = ffmpeg_capability(runtime, &mut reasons);
        let renderer = renderer_capability(renderer, &mut reasons);
        let parts = [mpv, libplacebo, ffmpeg, renderer];
        let overall = if parts.contains(&Capability::Unsupported) {
            Capability::Unsupported
        } else if parts.contains(&Capability::Unknown) {
            Capability::Unknown
        } else {
            Capability::Supported
        };
        Self {
            overall,
            mpv,
            ffmpeg,
            libplacebo,
            renderer,
            reasons,
        }
    }

    /// One line for the log.
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "fel={} (mpv-el={} ffmpeg-dovi_split={} libplacebo={} renderer={})",
            self.overall.as_str(),
            self.mpv.as_str(),
            self.ffmpeg.as_str(),
            self.libplacebo.as_str(),
            self.renderer.as_str()
        );
        if !self.reasons.is_empty() {
            summary += &format!(" reasons=[{}]", self.reasons.join("; "));
        }
        summary
    }
}

fn mpv_capability(filter: FormatFilterSupport, reasons: &mut Vec<String>) -> Capability {
    match filter {
        FormatFilterSupport::DolbyVisionAndEnhancementLayer => Capability::Supported,
        FormatFilterSupport::DolbyVisionOnly | FormatFilterSupport::Unsupported => {
            reasons
                .push("mpv predates PR #17932 (vf=format has no enhancement-layer option)".into());
            Capability::Unsupported
        }
        FormatFilterSupport::Unknown => {
            reasons.push("mpv vf=format options not probed".into());
            Capability::Unknown
        }
    }
}

fn libplacebo_capability(version: Option<&str>, reasons: &mut Vec<String>) -> Capability {
    match version.and_then(libplacebo_api) {
        Some(api) if api >= MIN_LIBPLACEBO_API => Capability::Supported,
        Some(api) => {
            reasons.push(format!(
                "libplacebo API {api} < {MIN_LIBPLACEBO_API} (FEL renderer path compiled out)"
            ));
            Capability::Unsupported
        }
        None => {
            reasons.push("libplacebo version unavailable".into());
            Capability::Unknown
        }
    }
}

/// FFmpeg needs the `dovi_split` bitstream filter. A new enough version is no proof that it was
/// built in; the packaged build was checked.
fn ffmpeg_capability(runtime: &MpvRuntime<'_>, reasons: &mut Vec<String>) -> Capability {
    let named = runtime.ffmpeg_version.unwrap_or_default();
    let too_old = if let Some(version) = runtime.libavcodec_version {
        let (major, minor, micro) = version;
        let (min_major, min_minor, min_micro) = MIN_LIBAVCODEC;
        (version < MIN_LIBAVCODEC).then(|| {
            format!(
                "libavcodec {major}.{minor}.{micro} < {min_major}.{min_minor}.{min_micro} (no dovi_split BSF; EL cannot be split)"
            )
        })
    } else if let Some(release) = ffmpeg_release(named) {
        (release < MIN_FFMPEG).then(|| format!("FFmpeg {named} < 9.0 (no dovi_split BSF)"))
    } else if runtime.matches_packaged_stack {
        None
    } else {
        reasons.push(format!(
            "FFmpeg {} is an unversioned snapshot; dovi_split is confirmed only when a Profile 7 EL track appears",
            or_unavailable(named)
        ));
        return Capability::Unknown;
    };
    if let Some(reason) = too_old {
        reasons.push(reason);
        Capability::Unsupported
    } else if runtime.matches_packaged_stack {
        Capability::Supported
    } else {
        reasons.push("FFmpeg meets the version floor, but dovi_split availability is unverified; check the packaged libraries or observe EL composition".into());
        Capability::Unknown
    }
}

fn renderer_capability(renderer: RendererKind, reasons: &mut Vec<String>) -> Capability {
    let (capability, reason) = match renderer {
        RendererKind::GpuNext => return Capability::Supported,
        RendererKind::LegacyGpu => (
            Capability::Unsupported,
            "vo=gpu does not apply Dolby Vision reshaping or the EL",
        ),
        RendererKind::LibmpvRenderApi => (
            Capability::Unsupported,
            "libmpv render API uses the legacy vo_gpu renderer (no Dolby Vision reshaping or EL)",
        ),
        RendererKind::Unknown => (Capability::Unknown, "renderer unknown"),
    };
    reasons.push(reason.into());
    capability
}

/// `v7.376.0 (...)` is API 376.
pub fn libplacebo_api(version: &str) -> Option<u32> {
    let version = version.trim();
    let (_, rest) = leading_number(version.strip_prefix('v').unwrap_or(version))?;
    leading_number(rest.strip_prefix('.')?).map(|(api, _)| api)
}

/// `9.0.2` or `n9.0.2`; `None` for git snapshots, which have no release number.
pub fn ffmpeg_release(version: &str) -> Option<Version> {
    let version = version.trim();
    let (major, rest) = leading_number(version.strip_prefix('n').unwrap_or(version))?;
    let (minor, rest) = leading_number(rest.strip_prefix('.')?)?;
    let micro = rest.strip_prefix('.').and_then(leading_number);
    Some((major, minor, micro.map_or(0, |(micro, _)| micro)))
}

fn leading_number(text: &str) -> Option<(u32, &str)> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    Some((text[..end].parse().ok()?, &text[end..]))
}

pub(crate) fn or_unavailable(text: &str) -> &str {
    if text.is_empty() { "unavailable" } else { text }
}
