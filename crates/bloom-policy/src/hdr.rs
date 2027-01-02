//! Whether a file is HDR or Dolby Vision, and what the output does with it.

use bloom_models::{MediaSource, MediaStream};

/// What the video of a file needs from the output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HdrKind {
    #[default]
    Sdr,
    Hdr,
    /// Dolby Vision over a base layer that plays as HDR10 or HLG.
    DolbyVisionCompatible,
    /// Dolby Vision without such a base layer, such as profile 5.
    DolbyVisionUnsupported,
}

impl HdrKind {
    /// Classifies a file by its video streams. One unsupported Dolby Vision stream decides.
    pub fn of(source: &MediaSource) -> Self {
        let source_text = [&source.name, &source.path, &source.container]
            .map(String::as_str)
            .join(" ")
            .trim()
            .to_lowercase();
        let mut result = Self::Sdr;
        for stream in source.video_streams() {
            match classify_stream(stream, &source_text) {
                Self::DolbyVisionUnsupported => return Self::DolbyVisionUnsupported,
                Self::DolbyVisionCompatible => result = Self::DolbyVisionCompatible,
                Self::Hdr if result == Self::Sdr => result = Self::Hdr,
                Self::Hdr | Self::Sdr => {}
            }
        }
        result
    }

    pub fn is_hdr(self) -> bool {
        self != Self::Sdr
    }

    pub fn is_dolby_vision(self) -> bool {
        matches!(
            self,
            Self::DolbyVisionCompatible | Self::DolbyVisionUnsupported
        )
    }

    /// Whether the content itself forces tone mapping. mpv makes an HDR10 picture of any Dolby
    /// Vision, so that is only for those who set `convert_to_sdr`, the setting for the profiles
    /// without one of their own.
    pub fn must_tone_map(self, convert_to_sdr: bool) -> bool {
        self == Self::DolbyVisionUnsupported && convert_to_sdr
    }

    /// The name in the log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sdr => "sdr",
            Self::Hdr => "hdr",
            Self::DolbyVisionCompatible => "dolby-vision-compatible",
            Self::DolbyVisionUnsupported => "dolby-vision-unsupported",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HdrInput {
    pub content_is_hdr: bool,
    /// [`HdrKind::must_tone_map`].
    pub content_must_tone_map: bool,
    /// The HDR setting.
    pub hdr_enabled: bool,
    /// The output mode setting is "tone map to SDR".
    pub output_tone_maps: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdrOutput {
    /// SDR content: nothing to do.
    Untouched,
    ToneMapToSdr,
    /// Send HDR, and switch the display to HDR for it.
    Hdr,
}

impl HdrInput {
    pub fn output(self) -> HdrOutput {
        if !self.content_is_hdr {
            HdrOutput::Untouched
        } else if self.content_must_tone_map || !self.hdr_enabled || self.output_tone_maps {
            HdrOutput::ToneMapToSdr
        } else {
            HdrOutput::Hdr
        }
    }
}

fn classify_stream(stream: &MediaStream, source_text: &str) -> HdrKind {
    let text = [
        &stream.codec,
        &stream.title,
        &stream.display_title,
        &stream.video_range,
        &stream.video_range_type,
        &stream.video_do_vi_title,
        &stream.codec_tag,
        &stream.codec_tag_string,
        &stream.codec_id,
        &stream.profile,
    ]
    .map(String::as_str)
    .join(" ");
    let text = format!("{} {source_text}", text.trim().to_lowercase());
    let text = text.trim();

    let has_hdr_base_layer = text.contains("hdr10")
        || text.contains("hlg")
        || matches!(stream.dolby_vision_bl_signal_compatibility_id, 1 | 4 | 6);
    if is_dolby_vision(stream, text) {
        let is_layered = matches!(stream.dolby_vision_profile, 7 | 8)
            || names_profile(text, '7')
            || names_profile(text, '8');
        return if is_layered || has_hdr_base_layer {
            HdrKind::DolbyVisionCompatible
        } else {
            HdrKind::DolbyVisionUnsupported
        };
    }
    if names_hdr_range(&stream.video_range)
        || names_hdr_range(&stream.video_range_type)
        || has_hdr_base_layer
    {
        HdrKind::Hdr
    } else {
        HdrKind::Sdr
    }
}

/// `text` is the lowercase metadata of the stream and its file.
pub(crate) fn is_dolby_vision(stream: &MediaStream, text: &str) -> bool {
    stream.dolby_vision_profile > 0
        || ["dovi", "dolby vision", "dvhe", "dvh1"]
            .iter()
            .any(|name| text.contains(name))
}

/// Deliberately loose: any word that starts with `p7` or `p8` counts, in file names too.
fn names_profile(text: &str, profile: char) -> bool {
    ["dvhe.0", "dvh1.0", "profile ", "profile-", "profile.", " p"]
        .iter()
        .any(|prefix| {
            text.match_indices(prefix)
                .any(|(at, _)| text[at + prefix.len()..].starts_with(profile))
        })
}

fn names_hdr_range(range: &str) -> bool {
    // Jellyfin numbers the range in some answers: 0 is unknown, 1 is SDR.
    !matches!(
        range.trim().to_uppercase().as_str(),
        "" | "UNKNOWN" | "SDR" | "0" | "1"
    )
}
