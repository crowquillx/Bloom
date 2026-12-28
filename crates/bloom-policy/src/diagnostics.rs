//! What mpv is really doing with the video, read from its properties.

use serde_json::Value;

use crate::dolby_vision::{DolbyVisionSource, disables, or_unavailable};
use crate::properties::{Properties, flag, list, number, object, scalar_text, text};

/// A snapshot of the video pipeline. Text is empty and options are `None` when mpv did not
/// report the value, which is never the same as "no".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaybackDiagnostics {
    pub vo: String,
    pub gpu_context: String,
    pub gpu_api: String,
    pub hwdec_requested: String,
    /// `no` when mpv decodes in software.
    pub hwdec_current: String,
    pub target_colorspace_hint: String,
    pub target_colorspace_hint_mode: String,
    pub video_filters: Option<String>,

    pub video_codec: String,
    pub video_decoder: String,
    /// 0 when the selected track is not Dolby Vision.
    pub dolby_vision_profile: i64,
    pub bit_depth: Option<u32>,
    pub pixel_format: String,
    pub source_transfer: String,
    pub source_primaries: String,
    pub source_colormatrix: String,
    pub output_transfer: String,
    pub output_primaries: String,
    pub output_signal_peak: f64,

    /// The metadata reached the renderer.
    pub dolby_vision_applied: Option<bool>,
    /// A filter removes the metadata.
    pub dolby_vision_stripped: bool,
    /// A dependent Dolby Vision video track exists.
    pub enhancement_layer_track: Option<bool>,
    /// No filter switches the enhancement layer off.
    pub enhancement_layer_enabled: Option<bool>,
    /// The renderer composed the enhancement layer.
    pub enhancement_layer_rendered: Option<bool>,

    pub dropped_frames: Option<i64>,
    pub decoder_dropped_frames: Option<i64>,
    pub delayed_frames: Option<i64>,
}

impl PlaybackDiagnostics {
    pub fn read(properties: &Properties) -> Self {
        let mut result = Self {
            vo: text(properties, "current-vo"),
            gpu_context: text(properties, "current-gpu-context"),
            gpu_api: joined(properties, "options/gpu-api"),
            hwdec_requested: joined(properties, "options/hwdec"),
            hwdec_current: text(properties, "hwdec-current"),
            target_colorspace_hint: text(properties, "options/target-colorspace-hint"),
            target_colorspace_hint_mode: text(properties, "options/target-colorspace-hint-mode"),
            video_filters: properties.get("vf").and_then(describe_filters),
            ..Self::default()
        };
        let filters = result
            .video_filters
            .as_ref()
            .map(|chain| chain.to_lowercase());
        result.dolby_vision_stripped = filters
            .as_ref()
            .is_some_and(|chain| disables(chain, "dolbyvision"));
        result.enhancement_layer_enabled =
            filters.map(|chain| !disables(&chain, "enhancement-layer"));
        result.read_tracks(properties);
        result.read_formats(properties);
        result.enhancement_layer_rendered = properties
            .get("vo-passes")
            .filter(|passes| !passes.is_null())
            .map(renders_enhancement_layer);
        let counter = |name| {
            let value = properties.get(name).filter(|value| !value.is_null())?;
            Some(value.as_i64().unwrap_or(number(properties, name) as i64))
        };
        result.dropped_frames = counter("frame-drop-count");
        result.decoder_dropped_frames = counter("decoder-frame-drop-count");
        result.delayed_frames = counter("vo-delayed-frame-count");
        result
    }

    pub fn is_software_decoding(&self) -> bool {
        self.hwdec_current == "no"
    }

    /// Hardware decoding was asked for, but mpv decodes in software.
    pub fn fell_back_to_software(&self) -> bool {
        self.is_software_decoding() && !matches!(self.hwdec_requested.as_str(), "" | "no")
    }

    fn read_tracks(&mut self, properties: &Properties) {
        let mut has_layer = false;
        let tracks = list(properties, "track-list").iter();
        for track in tracks.filter_map(Value::as_object) {
            if text(track, "type") != "video" {
                continue;
            }
            if flag(track, "dependent") {
                has_layer |= track.contains_key("dolby-vision-profile");
            } else if flag(track, "selected") {
                self.video_codec = text(track, "codec");
                self.video_decoder = text(track, "decoder");
                self.dolby_vision_profile = number(track, "dolby-vision-profile") as i64;
            }
        }
        // mpv lists dependent tracks only with this option.
        self.enhancement_layer_track =
            flag(properties, "options/show-dependent-tracks").then_some(has_layer);
    }

    fn read_formats(&mut self, properties: &Properties) {
        let decoded = object(properties, "video-dec-params").filter(|params| !params.is_empty());
        if let Some(source) = decoded.or_else(|| object(properties, "video-params")) {
            self.pixel_format = text(source, "hw-pixelformat");
            if self.pixel_format.is_empty() {
                self.pixel_format = text(source, "pixelformat");
            }
            self.bit_depth = bit_depth(&self.pixel_format);
            self.source_transfer = text(source, "gamma");
            self.source_primaries = text(source, "primaries");
            self.source_colormatrix = text(source, "colormatrix");
        }
        // What the renderer receives after the filters: this matrix means the metadata got there.
        self.dolby_vision_applied = object(properties, "video-out-params")
            .map(|params| text(params, "colormatrix"))
            .filter(|matrix| !matrix.is_empty())
            .map(|matrix| matrix == "dolbyvision");
        if let Some(target) = object(properties, "video-target-params") {
            self.output_transfer = text(target, "gamma");
            self.output_primaries = text(target, "primaries");
            self.output_signal_peak = number(target, "sig-peak");
        }
    }

    /// One line for the log. `source` is what the provider said about the file.
    pub fn summary(&self, source: Option<&DolbyVisionSource>) -> String {
        let or = or_unavailable;
        let count = |frames: Option<i64>| frames.unwrap_or(-1);
        let hwdec = if self.is_software_decoding() {
            "software"
        } else {
            or(&self.hwdec_current)
        };
        let fallback = if self.fell_back_to_software() {
            "(fallback)"
        } else {
            ""
        };
        let depth = self
            .bit_depth
            .map_or("unknown".to_owned(), |depth| depth.to_string());
        let mut parts = vec![
            format!("vo={}", or(&self.vo)),
            format!("gpu-context={}", or(&self.gpu_context)),
            format!("gpu-api={}", or(&self.gpu_api)),
            format!("hwdec={}->{hwdec}{fallback}", or(&self.hwdec_requested)),
            format!(
                "target-colorspace-hint={}/{}",
                or(&self.target_colorspace_hint),
                or(&self.target_colorspace_hint_mode)
            ),
            format!(
                "vf=[{}]",
                self.video_filters.as_deref().unwrap_or("unavailable")
            ),
            format!(
                "codec={} decoder={} depth={depth} pixfmt={}",
                or(&self.video_codec),
                or(&self.video_decoder),
                or(&self.pixel_format)
            ),
            format!(
                "source={}/{}/{}",
                or(&self.source_transfer),
                or(&self.source_primaries),
                or(&self.source_colormatrix)
            ),
            format!(
                "output={}/{} peak={:.2}",
                or(&self.output_transfer),
                or(&self.output_primaries),
                self.output_signal_peak
            ),
            format!(
                "drops={} decoder-drops={} delayed={}",
                count(self.dropped_frames),
                count(self.decoder_dropped_frames),
                count(self.delayed_frames)
            ),
        ];
        if source.is_some() || self.dolby_vision_profile > 0 {
            parts.push(self.dolby_vision_summary(source));
        }
        parts.join(" ")
    }

    /// Whether the file is Dolby Vision Profile 7, by mpv or by the provider.
    pub fn is_profile_7(&self, source: Option<&DolbyVisionSource>) -> bool {
        self.dolby_vision_profile == 7 || source.is_some_and(|source| source.profile == Some(7))
    }

    fn dolby_vision_summary(&self, source: Option<&DolbyVisionSource>) -> String {
        let answer = |value: Option<bool>, yes, no, unknown| match value {
            Some(true) => yes,
            Some(false) => no,
            None => unknown,
        };
        let profile = if self.dolby_vision_profile > 0 {
            self.dolby_vision_profile.to_string()
        } else {
            "unavailable".into()
        };
        let mut summary = format!(
            "dv-source=[{}] mpv-dv-profile={profile} dv-metadata-applied={}{}",
            source.map_or("not-dolby-vision".into(), DolbyVisionSource::summary),
            answer(self.dolby_vision_applied, "yes", "no", "unavailable"),
            if self.dolby_vision_stripped {
                " (stripped-by-filter)"
            } else {
                ""
            }
        );
        if self.is_profile_7(source) {
            summary += &format!(
                " el-track={} el-enabled={} el-rendered={} el-decoder=not-exposed-by-mpv",
                answer(
                    self.enhancement_layer_track,
                    "detected",
                    "absent",
                    "unobservable"
                ),
                answer(self.enhancement_layer_enabled, "yes", "no", "unavailable"),
                answer(self.enhancement_layer_rendered, "yes", "no", "unobservable")
            );
        }
        summary
    }
}

/// An option that is a list in some mpv versions and a string in others.
fn joined(properties: &Properties, name: &str) -> String {
    match properties.get(name) {
        Some(Value::Array(values)) => {
            let values: Vec<_> = values.iter().map(scalar_text).collect();
            values.join(",")
        }
        Some(value) => scalar_text(value),
        None => String::new(),
    }
}

/// The `vf` property in mpv's own filter syntax; a disabled filter gets a `!`.
fn describe_filters(chain: &Value) -> Option<String> {
    let entries = match chain {
        Value::String(text) => return Some(text.clone()),
        Value::Array(entries) => entries,
        _ => return None,
    };
    let filters = entries.iter().map(|entry| {
        let Some(entry) = entry.as_object() else {
            return String::new();
        };
        let mut filter = String::new();
        let label = text(entry, "label");
        if !label.is_empty() {
            filter += &format!("@{label}:");
        }
        if entry.contains_key("enabled") && !flag(entry, "enabled") {
            filter.push('!');
        }
        filter += &text(entry, "name");
        let mut params: Vec<_> = object(entry, "params").into_iter().flatten().collect();
        params.sort_by_key(|(name, _)| *name);
        let params: Vec<_> = params
            .into_iter()
            .map(|(name, value)| format!("{name}={}", scalar_text(value)))
            .collect();
        if !params.is_empty() {
            filter += &format!("={}", params.join(":"));
        }
        filter
    });
    Some(filters.collect::<Vec<_>>().join(","))
}

fn renders_enhancement_layer(passes: &Value) -> bool {
    let Some(passes) = passes.as_object() else {
        return false;
    };
    ["fresh", "redraw"]
        .iter()
        .flat_map(|kind| list(passes, kind))
        .filter_map(Value::as_object)
        .any(|pass| {
            text(pass, "desc")
                .to_lowercase()
                .contains("enhancement layer")
        })
}

fn bit_depth(pixel_format: &str) -> Option<u32> {
    let name = pixel_format.trim().to_lowercase();
    // Planar formats end in `p10`, with or without a byte order.
    let base = name
        .strip_suffix("le")
        .or_else(|| name.strip_suffix("be"))
        .unwrap_or(&name);
    if let Some((_, digits)) = base.rsplit_once('p')
        && digits.len() == 2
        && let Ok(depth) = digits.parse()
    {
        return Some(depth).filter(|depth| *depth > 0);
    }
    match name.as_str() {
        "p010" => Some(10),
        "p012" => Some(12),
        "p016" => Some(16),
        "nv12" => Some(8),
        name if name.starts_with("yuv") => Some(8),
        _ => None,
    }
}
