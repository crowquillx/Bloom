//! Cleaning up mpv options from profiles and imported `mpv.conf` files, and keeping the options
//! Bloom sets itself out of them.

use std::path::{MAIN_SEPARATOR, Path};

/// The lowercase option name of a `--name[=value]` argument.
pub fn option_name(arg: &str) -> Option<String> {
    let option = arg.strip_prefix("--")?;
    Some(option.split_once('=').map_or(option, |(name, _)| name).to_lowercase())
}

/// `--profile=fast` and `--profile=high-quality` are mpv's own and safe to pass through.
pub fn is_safe_builtin_profile(arg: &str) -> bool {
    let arg = arg.trim();
    option_name(arg).as_deref() == Some("profile")
        && arg.split_once('=').is_some_and(|(_, value)| ["fast", "high-quality"].iter().any(|safe| value.trim().eq_ignore_ascii_case(safe)))
}

fn adds_shader(name: &str) -> bool {
    matches!(name, "glsl-shader" | "glsl-shader-append" | "glsl-shaders" | "glsl-shaders-append")
}

pub fn is_shader_list_arg(arg: &str) -> bool {
    option_name(arg).is_some_and(|name| adds_shader(&name) || name == "glsl-shaders-clr")
}

/// Options Bloom owns: a user profile setting them would break playback control or output.
pub fn is_bloom_managed(name: &str) -> bool {
    const NAMES: [&str; 19] = [
        "config-dir", "config", "input-conf", "include", "script", "script-opts", "scripts", "osc", "no-osc", "profile",
        "fullscreen", "wid", "input-ipc-server", "input-ipc-client", "idle", "vo", "hwdec", "gpu-context", "gpu-api",
    ];
    const PREFIXES: [&str; 6] = ["bloom-", "vulkan-", "d3d11-", "opengl-", "wayland-", "x11-"];
    let name = name.to_lowercase();
    NAMES.contains(&name.as_str()) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Unquotes the value and spells every shader option as an append. `None` drops the argument.
pub fn sanitize(arg: &str) -> Option<String> {
    let arg = arg.trim();
    let Some(name) = option_name(arg) else { return (!arg.is_empty()).then(|| arg.to_owned()) };
    if name == "glsl-shaders-clr" { return None; }
    let Some((option, value)) = arg.split_once('=') else { return Some(arg.to_owned()) };
    let option = if adds_shader(&name) { "--glsl-shaders-append" } else { option };
    Some(format!("{option}={}", unquote(value.trim())))
}

fn unquote(value: &str) -> &str {
    ['"', '\''].iter().find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote)).unwrap_or(value)
}

/// Replaces mpv's inherited shader list with the profile's: the first shader clears it.
pub fn expand_shader_lists(args: &[String]) -> Vec<String> {
    let mut result = Vec::with_capacity(args.len() + 1);
    let mut cleared = false;
    for arg in args {
        match option_name(arg).as_deref() {
            Some("glsl-shaders-clr") => {}
            Some(name) if adds_shader(name) => {
                if !std::mem::replace(&mut cleared, true) { result.push("--glsl-shaders-clr".to_owned()); }
                result.extend(sanitize(arg));
            }
            _ => result.push(arg.clone()),
        }
    }
    result
}

/// Embedded mpv takes shaders as one path list instead of append options.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShaderPartition { pub other_args: Vec<String>, pub shader_paths: Vec<String> }

pub fn partition_shaders(args: &[String]) -> ShaderPartition {
    let mut result = ShaderPartition::default();
    for arg in args {
        match option_name(arg).as_deref() {
            Some("glsl-shaders-clr") => {}
            Some(name) if adds_shader(name) => {
                let path = arg.split_once('=').map_or("", |(_, value)| unquote(value.trim()));
                if !path.is_empty() { result.shader_paths.push(path.to_owned()); }
            }
            _ => result.other_args.push(arg.clone()),
        }
    }
    result
}

/// Expands mpv's `~~/` prefix, which only its own config loader understands.
pub fn resolve_portable_path(path: &str, mpv_dir: &Path) -> String {
    let Some(rest) = path.strip_prefix("~~") else { return path.to_owned() };
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    if rest.is_empty() { return mpv_dir.display().to_string(); }
    // Joined by hand: `Path::join` would leave mixed separators on Windows.
    format!("{}{MAIN_SEPARATOR}{}", mpv_dir.display(), rest.replace('/', std::path::MAIN_SEPARATOR_STR))
}

pub fn join_path_list(paths: &[String]) -> String { paths.join(if cfg!(windows) { ";" } else { ":" }) }

/// Splits arguments into those a profile may set and those Bloom owns.
pub fn split_bloom_managed(args: Vec<String>) -> (Vec<String>, Vec<String>) {
    args.into_iter().partition(|arg| is_safe_builtin_profile(arg) || !option_name(arg).is_some_and(|name| is_bloom_managed(&name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> { list.iter().map(|arg| (*arg).to_owned()).collect() }

    #[test]
    fn embedded_shader_partition_preserves_order() {
        let parts = partition_shaders(&args(&[
            "--profile=high-quality", "--glsl-shaders-clr", "--glsl-shaders-append=~~/shaders/FSRCNNX_x2_8-0-4-1.glsl",
            "--scale=ewa_lanczos", "--glsl-shaders-append=~~/shaders/KrigBilateral.glsl",
            "--glsl-shaders-append=~~/shaders/SSimDownscaler.glsl",
        ]));
        assert_eq!(parts.other_args, ["--profile=high-quality", "--scale=ewa_lanczos"]);
        assert_eq!(parts.shader_paths, [
            "~~/shaders/FSRCNNX_x2_8-0-4-1.glsl", "~~/shaders/KrigBilateral.glsl", "~~/shaders/SSimDownscaler.glsl",
        ]);
    }

    #[test]
    fn portable_paths_expand_only_the_config_prefix() {
        let dir = Path::new("cfg").join("mpv");
        let expected = dir.join("shaders").join("Foo.glsl").display().to_string();
        assert_eq!(resolve_portable_path("~~/shaders/Foo.glsl", &dir), expected);
        assert_eq!(resolve_portable_path("~~", &dir), dir.display().to_string());
        assert_eq!(resolve_portable_path("C:\\filters\\ArtCNN.glsl", &dir), "C:\\filters\\ArtCNN.glsl");
    }

    #[test]
    fn path_lists_use_the_platform_separator() {
        let separator = if cfg!(windows) { ';' } else { ':' };
        assert_eq!(join_path_list(&args(&["/first.glsl", "/second.glsl"])), format!("/first.glsl{separator}/second.glsl"));
    }

    #[test]
    fn managed_options_are_split_out_but_builtin_profiles_stay() {
        let (kept, managed) = split_bloom_managed(args(&["--profile=Fast", "--profile=mine", "--VO=gpu", "--x11-name=a", "--scale=mitchell", "stray"]));
        assert_eq!(kept, ["--profile=Fast", "--scale=mitchell", "stray"]);
        assert_eq!(managed, ["--profile=mine", "--VO=gpu", "--x11-name=a"]);
    }

    #[test]
    fn shaders_replace_the_inherited_list_once() {
        let expanded = expand_shader_lists(&args(&["--a=1", "--glsl-shader='x y'", "--glsl-shaders-clr", "--glsl-shaders=z"]));
        assert_eq!(expanded, ["--a=1", "--glsl-shaders-clr", "--glsl-shaders-append=x y", "--glsl-shaders-append=z"]);
    }
}
