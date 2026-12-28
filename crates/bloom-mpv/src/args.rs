//! mpv command line handling: which options Bloom manages itself, and how shader lists are fed to an
//! embedded player.

use std::path::Path;

/// Splits `args` into plain options and the shader files they name.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ShaderArgs { pub other: Vec<String>, pub shaders: Vec<String> }

fn unquote(value: &str) -> &str {
    let bytes = value.as_bytes();
    match (bytes.first(), bytes.last()) {
        (Some(b'"'), Some(b'"')) | (Some(b'\''), Some(b'\'')) if bytes.len() >= 2 => &value[1..value.len() - 1],
        _ => value,
    }
}

/// Drops the quotes a user put around a `--key="value"` argument; mpv would take them literally.
pub fn strip_value_quotes(arg: &str) -> String {
    match arg.split_once('=') {
        Some((key, value)) => format!("{key}={}", unquote(value)),
        None => arg.to_owned(),
    }
}

/// Lower-case option name of a `--name[=value]` argument.
pub fn option_name(arg: &str) -> Option<String> {
    let option = arg.strip_prefix("--")?;
    Some(option.split('=').next().unwrap_or(option).to_lowercase())
}

/// mpv's own profiles that only tune quality, so they are safe to pass through.
pub fn is_safe_builtin_profile(arg: &str) -> bool {
    let Some((key, value)) = arg.trim().split_once('=') else { return false };
    option_name(key).as_deref() == Some("profile")
        && matches!(value.trim().to_lowercase().as_str(), "fast" | "high-quality")
}

fn names_shader_file(name: &str) -> bool {
    matches!(name, "glsl-shader" | "glsl-shader-append" | "glsl-shaders" | "glsl-shaders-append")
}

/// Options Bloom sets itself. User arguments must not override them.
pub fn is_bloom_managed(name: &str) -> bool {
    const NAMES: [&str; 19] = [
        "config-dir", "config", "input-conf", "include", "script", "script-opts", "scripts", "osc", "no-osc",
        "profile", "fullscreen", "wid", "input-ipc-server", "input-ipc-client", "idle", "vo", "hwdec",
        "gpu-context", "gpu-api",
    ];
    const PREFIXES: [&str; 6] = ["bloom-", "vulkan-", "d3d11-", "opengl-", "wayland-", "x11-"];
    let name = name.to_lowercase();
    NAMES.contains(&name.as_str()) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Unquotes the value and normalizes every shader option to an append. `None` drops the argument.
pub fn sanitize(arg: &str) -> Option<String> {
    let arg = arg.trim();
    let Some(name) = option_name(arg) else { return (!arg.is_empty()).then(|| arg.to_owned()) };
    if name == "glsl-shaders-clr" { return None; }
    let Some((key, value)) = arg.split_once('=') else { return Some(arg.to_owned()) };
    let key = if names_shader_file(&name) { "--glsl-shaders-append" } else { key };
    Some(format!("{key}={}", unquote(value.trim())))
}

pub fn sanitize_all(args: &[String]) -> Vec<String> { args.iter().filter_map(|arg| sanitize(arg)).collect() }

/// Prepends one `--glsl-shaders-clr` to the first shader so repeated launches never pile up shaders.
pub fn expand_shader_lists(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 1);
    let mut cleared = false;
    for arg in args {
        match option_name(arg).as_deref() {
            Some("glsl-shaders-clr") => {}
            Some(name) if names_shader_file(name) => {
                if !std::mem::replace(&mut cleared, true) { out.push("--glsl-shaders-clr".to_owned()); }
                out.extend(sanitize(arg));
            }
            _ => out.push(arg.clone()),
        }
    }
    out
}

pub fn partition_shaders(args: &[String]) -> ShaderArgs {
    let mut out = ShaderArgs::default();
    for arg in args {
        match option_name(arg).as_deref() {
            Some("glsl-shaders-clr") => {}
            Some(name) if names_shader_file(name) => {
                let path = arg.split_once('=').map_or("", |(_, value)| unquote(value.trim()));
                if !path.is_empty() { out.shaders.push(path.to_owned()); }
            }
            _ => out.other.push(arg.clone()),
        }
    }
    out
}

/// Resolves mpv's `~~/` (its config directory) for a core that runs without one.
pub fn resolve_portable_path(path: &str, config_dir: &Path) -> String {
    let Some(rest) = path.strip_prefix("~~") else { return path.to_owned() };
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    if rest.is_empty() { config_dir.display().to_string() } else { config_dir.join(rest).display().to_string() }
}

/// Splits user arguments into those Bloom accepts and those it manages itself.
pub fn filter_managed(args: &[String]) -> (Vec<String>, Vec<String>) {
    args.iter().cloned().partition(|arg| match option_name(arg) {
        Some(name) if name == "profile" => is_safe_builtin_profile(arg),
        Some(name) => !is_bloom_managed(&name),
        None => true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(args: &[&str]) -> Vec<String> { args.iter().map(|arg| arg.to_string()).collect() }

    #[test]
    fn quoted_values_lose_only_a_matching_pair() {
        assert_eq!(strip_value_quotes("--sub-font=\"Noto Sans\""), "--sub-font=Noto Sans");
        assert_eq!(strip_value_quotes("--title='a\""), "--title='a\"");
        assert_eq!(strip_value_quotes("--fullscreen"), "--fullscreen");
    }

    #[test]
    fn managed_options_are_dropped_except_safe_profiles() {
        let (kept, dropped) = filter_managed(&list(&["--profile=high-quality", "--profile=mine", "--vo=gpu", "--D3D11-x=1", "--deband=yes", "plain"]));
        assert_eq!(kept, ["--profile=high-quality", "--deband=yes", "plain"]);
        assert_eq!(dropped, ["--profile=mine", "--vo=gpu", "--D3D11-x=1"]);
    }

    #[test]
    fn shader_lists_are_cleared_once_and_split() {
        let args = list(&["--glsl-shaders='~~/a.glsl'", "--deband=yes", "--glsl-shader=b.glsl", "--glsl-shaders-clr"]);
        assert_eq!(expand_shader_lists(&args), ["--glsl-shaders-clr", "--glsl-shaders-append=~~/a.glsl", "--deband=yes", "--glsl-shaders-append=b.glsl"]);
        let split = partition_shaders(&args);
        assert_eq!((split.other, split.shaders), (list(&["--deband=yes"]), list(&["~~/a.glsl", "b.glsl"])));
        assert_eq!(resolve_portable_path("~~/a.glsl", Path::new("/cfg/mpv")), Path::new("/cfg/mpv").join("a.glsl").display().to_string());
        assert_eq!(resolve_portable_path("/abs/b.glsl", Path::new("/cfg/mpv")), "/abs/b.glsl");
    }
}
