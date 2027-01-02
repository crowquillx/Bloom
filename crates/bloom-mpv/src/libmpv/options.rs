//! Turns Bloom's mpv arguments into what an embedded core can take, and when.

use std::path::Path;

use crate::args::{is_bloom_managed, is_safe_builtin_profile, partition_shaders, resolve_portable_path, sanitize_all};

/// One edit of the video filter chain, for example `append` with `@label:format=...`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FilterEdit { pub operation: String, pub value: String }

/// Startup options split by when they can be applied.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Startup {
    /// Set before the core initializes.
    pub options: Vec<(String, String)>,
    /// Shader files appended to an empty list afterwards.
    pub shaders: Vec<String>,
    /// Replayed in order afterwards. Setting them as options would parse into an empty list and
    /// replace the whole chain.
    pub filters: Vec<FilterEdit>,
}

pub(super) fn plan(args: &[String], config_dir: &Path) -> Startup {
    let mut split = partition_shaders(&sanitize_all(args));
    let filters = take_filter_edits(&mut split.other);
    let shaders = split.shaders.iter().map(|path| resolve_portable_path(path, config_dir)).collect();
    let options = split.other.iter().filter_map(|arg| {
        let option = arg.strip_prefix("--")?;
        // `--no-video` is a command line spelling, and the client API knows only `video=no`.
        let (name, value) = option.split_once('=').or_else(|| option.strip_prefix("no-").map(|name| (name, "no"))).unwrap_or((option, "yes"));
        // Not in every libmpv.
        let allowed = is_safe_builtin_profile(arg) || !is_bloom_managed(name) && !matches!(name, "osc" | "display-fps");
        if !allowed { log::debug!("Skipping embedded mpv option {name}"); }
        allowed.then(|| (name.to_owned(), value.to_owned()))
    }).collect();
    Startup { options, shaders, filters }
}

/// Removes the `--vf...` arguments and returns them in order.
fn take_filter_edits(args: &mut Vec<String>) -> Vec<FilterEdit> {
    let mut edits = Vec::new();
    args.retain(|arg| {
        let Some(option) = arg.strip_prefix("--") else { return true };
        let (name, value) = option.split_once('=').unwrap_or((option, ""));
        let name = name.to_lowercase();
        let operation = match name.as_str() {
            "vf" | "vf-set" => "set",
            _ => match name.strip_prefix("vf-") {
                Some(suffix @ ("append" | "add" | "pre" | "remove" | "toggle" | "clr")) => suffix,
                _ => return true,
            },
        };
        edits.push(FilterEdit { operation: operation.to_owned(), value: value.to_owned() });
        false
    });
    edits
}

/// The same Bloom Dolby Vision filter without the enhancement layer, for an mpv that lacks it.
pub(super) fn without_enhancement_layer(edit: &FilterEdit) -> Option<FilterEdit> {
    let ours = edit.value.starts_with("@bloom-dovi:") && edit.value.contains("enhancement-layer");
    ours.then(|| FilterEdit { operation: edit.operation.clone(), value: "@bloom-dovi:format=dolbyvision=yes".into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(args: &[&str]) -> Vec<String> { args.iter().map(|arg| arg.to_string()).collect() }

    #[test]
    fn filter_edits_are_deferred_in_order() {
        let mut args = list(&["--vo=gpu-next", "--vf=lavfi=[bwdif]", "--vf-append=@bloom-dovi:format=dolbyvision=yes:enhancement-layer=yes",
            "--vf-pre=@user:format=colorlevels=full", "--vf-clr", "--vfoo=bar", "--af-append=lavfi=[loudnorm]"]);
        let edits = take_filter_edits(&mut args);
        assert_eq!(args, ["--vo=gpu-next", "--vfoo=bar", "--af-append=lavfi=[loudnorm]"]);
        let pairs: Vec<_> = edits.iter().map(|edit| (edit.operation.as_str(), edit.value.as_str())).collect();
        assert_eq!(pairs, [("set", "lavfi=[bwdif]"), ("append", "@bloom-dovi:format=dolbyvision=yes:enhancement-layer=yes"),
            ("pre", "@user:format=colorlevels=full"), ("clr", "")]);
        assert_eq!(without_enhancement_layer(&edits[1]).unwrap().value, "@bloom-dovi:format=dolbyvision=yes");
        assert_eq!(without_enhancement_layer(&edits[2]), None);

        let mut args = list(&["--vf-append=hflip", "--vf=vflip", "--vf-append=format=dolbyvision=yes"]);
        let edits = take_filter_edits(&mut args);
        assert!(args.is_empty());
        assert_eq!(edits.iter().map(|edit| edit.operation.as_str()).collect::<Vec<_>>(), ["append", "set", "append"]);
        assert_eq!(edits[1].value, "vflip");
    }

    #[test]
    fn only_options_bloom_does_not_manage_pass() {
        let args = list(&["--target-colorspace-hint=auto", "--target-colorspace-hint-mode=target", "--gpu-api=vulkan", "--gpu-context=winvk",
            "--vulkan-device=GPU-1", "--wid=12345", "--profile=fast", "--profile=high-quality", "--profile=custom", "--no-osc", "--no-video", "--deband",
            "--sub-font=\"Noto Sans\"", "stray"]);
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        assert_eq!(plan(&args, Path::new("/cfg")).options, [
            pair("target-colorspace-hint", "auto"), pair("target-colorspace-hint-mode", "target"), pair("profile", "fast"),
            pair("profile", "high-quality"), pair("video", "no"), pair("deband", "yes"), pair("sub-font", "Noto Sans"),
        ]);
    }

    #[test]
    fn shaders_resolve_against_the_config_directory() {
        let args = list(&["--glsl-shaders-clr", "--glsl-shaders-append=~~/shaders/FSRCNNX_x2_8-0-4-1.glsl",
            "--glsl-shaders-append=~~/shaders/KrigBilateral.glsl", "--glsl-shaders-append=~~/shaders/SSimDownscaler.glsl"]);
        let dir = Path::new("/cfg/mpv");
        let expected = ["FSRCNNX_x2_8-0-4-1.glsl", "KrigBilateral.glsl", "SSimDownscaler.glsl"].map(|name| dir.join(format!("shaders/{name}")).display().to_string());
        assert_eq!(plan(&args, dir).shaders, expected);
    }
}
