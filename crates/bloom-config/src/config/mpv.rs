//! mpv profiles: named sets of mpv options, and the options every playback gets.

use super::connections::{LIBRARY_PROFILES, SERIES_PROFILES, scoped};
use super::{Config, HdrOutputMode, Save, Setting};
use crate::json::{at, map, object_mut, put, text};
use crate::logging::category;
use crate::mpv_args::{expand_shader_lists, sanitize, split_bloom_managed};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// Always offered, and neither renamed nor deleted.
pub const BUILT_IN_PROFILES: [&str; 7] = ["Low Quality", "Medium Quality", "High Quality", "ArtCNN", "ArtCNN-Deband", "nnedi3", "nnedi3-deband"];
pub(super) const ART_PROFILES: [&str; 4] = ["ArtCNN", "ArtCNN-Deband", "nnedi3", "nnedi3-deband"];
const FALLBACK: &str = "Medium Quality";

text_enum! {
    /// Windows only.
    RenderApi, default Auto { Auto = "auto", D3d11 = "d3d11", Vulkan = "vulkan" }
}

text_enum! {
    /// What an HDR display is told: its own limits, or the video's metadata.
    HdrMetadata, default Target { Target = "target", SourceDynamic = "source-dynamic" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MpvProfile {
    pub name: String,
    pub hwdec_enabled: bool,
    pub hwdec_method: String,
    pub deinterlace: bool,
    /// A lavfi filter.
    pub deinterlace_method: String,
    pub video_output: String,
    pub interpolation: bool,
    pub windows_render_api: RenderApi,
    pub hdr_metadata: HdrMetadata,
    pub windows_10bit_output: bool,
    pub extra_args: Vec<String>,
}

/// What importing an `mpv.conf` did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MpvImport {
    pub profile_name: String,
    pub imported_count: usize,
    /// Options left out because Bloom sets them itself.
    pub filtered_options: Vec<String>,
    /// `<line number>: <text>` of what is not an option.
    pub skipped_lines: Vec<String>,
}

impl MpvProfile {
    /// The starting point for a new profile.
    pub fn new(name: impl Into<String>) -> Self { Self::from_json(name, &Value::Null) }

    fn from_json(name: impl Into<String>, saved: &Value) -> Self {
        let flag = |key, default| at(saved, &[key]).as_bool().unwrap_or(default);
        let string = |key, default: &str| at(saved, &[key]).as_str().unwrap_or(default).to_owned();
        let extra = at(saved, &["extra_args"]);
        // One string with a line per option is an old form.
        let lines: Vec<&str> = extra.as_str().map_or_else(|| extra.as_array().into_iter().flatten().map(text).collect(), |all| all.lines().collect());
        Self {
            name: name.into(),
            hwdec_enabled: flag("hwdec_enabled", true),
            hwdec_method: string("hwdec_method", "auto"),
            deinterlace: flag("deinterlace", false),
            deinterlace_method: string("deinterlace_method", ""),
            video_output: string("video_output", "gpu-next"),
            interpolation: flag("interpolation", false),
            windows_render_api: RenderApi::or_default(text(at(saved, &["windows_render_api"]))),
            hdr_metadata: HdrMetadata::or_default(text(at(saved, &["hdr_metadata_mode"]))),
            windows_10bit_output: flag("windows_10bit_output", false),
            extra_args: lines.into_iter().filter_map(sanitize).collect(),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "hwdec_enabled": self.hwdec_enabled,
            "hwdec_method": self.hwdec_method,
            "deinterlace": self.deinterlace,
            "deinterlace_method": self.deinterlace_method,
            "video_output": self.video_output,
            "interpolation": self.interpolation,
            "windows_render_api": self.windows_render_api.as_str(),
            "hdr_metadata_mode": self.hdr_metadata.as_str(),
            "windows_10bit_output": self.windows_10bit_output,
            "extra_args": self.extra_args,
        })
    }

    /// The options in the order mpv gets them.
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if !self.video_output.is_empty() { args.push(format!("--vo={}", self.video_output)); }
        args.push(format!("--hwdec={}", if self.hwdec_enabled { &self.hwdec_method } else { "no" }));
        if self.deinterlace && !self.deinterlace_method.is_empty() {
            args.extend(["--deinterlace=yes".to_owned(), format!("--vf=lavfi=[{}]", self.deinterlace_method)]);
        }
        if self.interpolation { args.extend(["--interpolation=yes".to_owned(), "--video-sync=display-resample".to_owned()]); }
        args.extend(self.extra_args.iter().cloned());
        args
    }
}

impl Config {
    /// The built-in names the user has not saved, then the saved ones by name.
    pub fn mpv_profile_names(&self) -> Vec<String> {
        let mut saved: Vec<String> = self.read(|settings| map(at(settings, &["mpv_profiles"]))).into_iter().map(|(name, _)| name).collect();
        saved.sort_unstable();
        BUILT_IN_PROFILES.iter().filter(|name| !saved.iter().any(|saved| saved == *name)).map(|name| (*name).to_owned()).chain(saved.clone()).collect()
    }

    /// An unknown name gives "Medium Quality".
    pub fn mpv_profile(&self, name: &str) -> MpvProfile {
        if let Some(saved) = self.read(|settings| at(settings, &["mpv_profiles"]).get(name).cloned()) { return MpvProfile::from_json(name, &saved); }
        let name = if BUILT_IN_PROFILES.contains(&name) { name } else { FALLBACK };
        MpvProfile::from_json(name, &default_profiles()[name])
    }

    /// Saves under the profile's name. Options Bloom sets itself are dropped.
    pub fn set_mpv_profile(&self, profile: &MpvProfile) {
        let extra_args = profile.extra_args.iter().flat_map(|arg| arg.lines()).filter_map(sanitize).collect();
        let saved = MpvProfile { extra_args: split_bloom_managed(extra_args).0, ..profile.clone() }.to_json();
        self.edit(Save::Now, |settings| {
            if !at(settings, &["mpv_profiles"]).is_object() { put(settings, &["mpv_profiles"], default_profiles()); }
            object_mut(settings, &["mpv_profiles", &profile.name]).extend(map(&saved));
            vec![Setting::MpvProfiles]
        });
    }

    /// False for a built-in or unknown name, or when the new one is taken.
    pub fn rename_mpv_profile(&self, old: &str, new: &str) -> bool {
        let (old, new) = (old.trim(), new.trim());
        if old.is_empty() || new.is_empty() || BUILT_IN_PROFILES.contains(&old) || self.mpv_profile_names().iter().any(|name| name == new) { return false; }
        self.edit(Save::Now, |settings| {
            let profiles = object_mut(settings, &["mpv_profiles"]);
            let Some(profile) = profiles.remove(old) else { return Vec::new() };
            profiles.insert(new.to_owned(), profile);
            reassign(settings, old, Some(new))
        })
    }

    /// What used the profile goes back to the default. False for a built-in or unknown name.
    pub fn delete_mpv_profile(&self, name: &str) -> bool {
        if BUILT_IN_PROFILES.contains(&name.trim()) { return false; }
        self.edit(Save::Now, |settings| {
            if object_mut(settings, &["mpv_profiles"]).remove(name).is_none() { return Vec::new(); }
            reassign(settings, name, None)
        })
    }

    pub fn default_mpv_profile(&self) -> String {
        let name = self.read(|settings| text(at(settings, &["default_profile"])).trim().to_owned());
        if name.is_empty() { FALLBACK.to_owned() } else { name }
    }

    /// Ignores a name that is no profile.
    pub fn set_default_mpv_profile(&self, name: &str) {
        let name = name.trim();
        if name == self.default_mpv_profile() || !self.mpv_profile_names().iter().any(|known| known == name) { return; }
        self.edit(Save::Now, |settings| { put(settings, &["default_profile"], name.into()); vec![Setting::DefaultMpvProfile] });
    }

    /// The active connection's choice for a library.
    pub fn library_mpv_profile(&self, library: &str) -> Option<String> { self.assigned_profile(LIBRARY_PROFILES, library) }
    pub fn series_mpv_profile(&self, series: &str) -> Option<String> { self.assigned_profile(SERIES_PROFILES, series) }

    /// `None` goes back to the default.
    pub fn set_library_mpv_profile(&self, library: &str, name: Option<&str>) { self.assign_profile(LIBRARY_PROFILES, library, name, Setting::LibraryProfiles); }
    pub fn set_series_mpv_profile(&self, series: &str, name: Option<&str>) { self.assign_profile(SERIES_PROFILES, series, name, Setting::SeriesProfiles); }

    fn assigned_profile(&self, key: &str, id: &str) -> Option<String> {
        self.read(|settings| scoped(settings, key, id).map(|name| text(name).to_owned())).filter(|name| !name.is_empty())
    }

    fn assign_profile(&self, key: &str, id: &str, name: Option<&str>, setting: Setting) {
        self.assign(key, id, name.filter(|name| !name.is_empty()).map(Value::from), setting);
    }

    /// The series' profile, or its library's, or the default.
    pub fn mpv_profile_for(&self, library: &str, series: &str) -> String {
        self.series_mpv_profile(series).or_else(|| self.library_mpv_profile(library)).unwrap_or_else(|| self.default_mpv_profile())
    }

    /// The profile's options, changed where the video and the HDR settings need it.
    pub fn mpv_args_for_profile(&self, name: &str, is_hdr: bool, force_tone_map: bool) -> Vec<String> {
        let profile = self.mpv_profile(name);
        let mut args = expand_shader_lists(&profile.args());
        if !is_hdr { return args; }
        match args.iter_mut().find(|arg| arg.starts_with("--vo=")) {
            Some(output) => *output = "--vo=gpu-next".into(),
            None => args.insert(0, "--vo=gpu-next".into()),
        }
        let mut set = |name: &str, value: &str| {
            let prefix = format!("--{name}=");
            let arg = format!("{prefix}{value}");
            match args.iter_mut().find(|arg| arg.starts_with(&prefix)) { Some(known) => *known = arg, None => args.push(arg) }
        };
        if force_tone_map || !self.hdr_enabled() || self.hdr_output_mode() == HdrOutputMode::ToneMapToSdr {
            set("target-colorspace-hint", "no");
            set("tone-mapping", "auto");
            set("hdr-compute-peak", "auto");
        } else {
            set("target-colorspace-hint", "auto");
            set("target-colorspace-hint-mode", profile.hdr_metadata.as_str());
        }
        args
    }

    /// The options every playback gets, whatever its profile.
    pub fn mpv_base_args(&self) -> Vec<String> {
        // Bloom draws its own controls. Without the null fallback, playback would fail while no
        // audio device is there, such as before a Bluetooth headset connects.
        let mut args = vec!["--no-osc".to_owned(), "--audio-fallback-to-null=yes".to_owned()];
        let paths = self.paths();
        let dir = paths.mpv_dir();
        if dir.is_dir() { args.extend([format!("--config-dir={}", dir.display()), "--config=yes".to_owned()]); }
        if let Some(conf) = paths.mpv_conf() { args.push(format!("--include={}", conf.display())); }
        if let Some(conf) = paths.mpv_input_conf() { args.push(format!("--input-conf={}", conf.display())); }
        if let Some(dir) = paths.mpv_scripts_dir() { args.extend(scripts(&dir).iter().map(|script| format!("--script={}", script.display()))); }
        let cache = self.playback_cache_size_mb();
        args.extend([
            "--cache=yes".to_owned(),
            format!("--demuxer-max-bytes={cache}M"),
            format!("--demuxer-max-back-bytes={}M", (cache / 4).max(1)),
            "--stream-lavf-o=reconnect=1,reconnect_streamed=1,reconnect_delay_max=30".to_owned(),
        ]);
        args
    }

    /// The mpv program: a name to find on `PATH`, or a path. Set by hand in the settings file.
    /// Unless that names another one, the mpv a package put next to Bloom is used.
    pub fn mpv_executable(&self) -> String {
        let program = self.read(|settings| text(at(settings, &["mpv", "path"])).trim().to_owned());
        if !program.is_empty() && program != "mpv" { return program; }
        let bundled = std::env::current_exe().ok().and_then(|own| bundled_mpv(own.parent()?));
        bundled.unwrap_or_else(|| "mpv".into())
    }

    /// Existing `mpv.conf` files the user may want to import.
    pub fn mpv_import_candidates(&self) -> Vec<PathBuf> {
        let paths = self.paths();
        let mut found: Vec<PathBuf> = Vec::new();
        for path in [
            paths.mpv_dir().join("mpv.conf"), paths.config_home.join("mpv").join("mpv.conf"),
            paths.home.join(".mpv").join("config"), paths.home.join(".config").join("mpv").join("mpv.conf"),
        ] { if path.is_file() && !found.contains(&path) { found.push(path); } }
        found
    }

    /// Makes a profile from the options at the top of an `mpv.conf`, up to its first section. The
    /// error is a sentence for the user.
    pub fn import_mpv_conf(&self, path: &Path, name: &str) -> Result<MpvImport, &'static str> {
        let name = name.trim();
        if name.is_empty() { return Err("Profile name is required."); }
        if self.mpv_profile_names().iter().any(|known| known == name) { return Err("A profile with this name already exists."); }
        if path.as_os_str().is_empty() { return Err("mpv.conf path is required."); }
        if !path.exists() { return Err("mpv.conf file does not exist."); }
        let conf = std::fs::read(path).map_err(|_| "Could not read mpv.conf.")?;

        let mut result = MpvImport { profile_name: name.to_owned(), ..MpvImport::default() };
        let mut args = Vec::new();
        for (index, line) in String::from_utf8_lossy(&conf).lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') { continue; }
            if line.starts_with('[') && line.ends_with(']') { break; }
            match conf_line_to_arg(line) {
                Some(arg) => args.extend(sanitize(&arg)),
                None => result.skipped_lines.push(format!("{}: {line}", index + 1)),
            }
        }
        let (extra_args, filtered) = split_bloom_managed(args);
        (result.imported_count, result.filtered_options) = (extra_args.len(), filtered);
        self.set_mpv_profile(&MpvProfile { extra_args, ..MpvProfile::new(name) });
        Ok(result)
    }
}

/// Moves the default and every connection's assignments from one profile to another, or drops
/// them. Returns what changed.
fn reassign(settings: &mut Value, from: &str, to: Option<&str>) -> Vec<Setting> {
    let mut changed = vec![Setting::MpvProfiles];
    if text(at(settings, &["default_profile"])) == from {
        put(settings, &["default_profile"], to.unwrap_or(FALLBACK).into());
        changed.push(Setting::DefaultMpvProfile);
    }
    let scopes = object_mut(settings, &["connection_state", "scopes"]);
    for (key, setting) in [(LIBRARY_PROFILES, Setting::LibraryProfiles), (SERIES_PROFILES, Setting::SeriesProfiles)] {
        let mut touched = false;
        for scope in scopes.values_mut() {
            let Some(assignments) = scope.get_mut(key).and_then(Value::as_object_mut) else { continue };
            assignments.retain(|_, name| {
                if text(name) != from { return true; }
                touched = true;
                if let Some(to) = to { *name = to.into(); }
                to.is_some()
            });
        }
        if touched { changed.push(setting); }
    }
    changed
}

/// Scripts in the directory itself. A link to somewhere else is skipped.
fn scripts(dir: &Path) -> Vec<PathBuf> {
    let Ok(root) = canonical(dir) else { return Vec::new() };
    let mut scripts: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|kind| ["lua", "js", "so", "dll"].iter().any(|known| kind.eq_ignore_ascii_case(known))))
        .filter_map(|path| {
            let real = canonical(&path).ok().filter(|real| real.starts_with(&root));
            if real.is_none() { log::warn!(target: category::CONFIG, "Skipping mpv script outside the scripts directory: {}", path.display()); }
            real
        }).collect();
    scripts.sort_unstable();
    scripts
}

fn canonical(path: &Path) -> std::io::Result<PathBuf> {
    let real = std::fs::canonicalize(path)?;
    // Windows answers with a `\\?\` path, which mpv does not take everywhere.
    Ok(real.to_str().and_then(|text| text.strip_prefix(r"\\?\")).map(PathBuf::from).unwrap_or(real))
}

/// `name=value` or `name`, with or without leading dashes, as a command line option.
fn conf_line_to_arg(line: &str) -> Option<String> {
    let line = line.strip_prefix("--").unwrap_or(line);
    let (name, value) = match line.split_once('=') { Some((name, value)) => (name.trim(), Some(value.trim())), None => (line, None) };
    let valid = name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    valid.then(|| value.map_or_else(|| format!("--{name}"), |value| format!("--{name}={value}")))
}

/// The built-in profiles as `app.json` stores them.
pub(super) fn default_profiles() -> Value {
    const ART_CNN: &str = "~~/shaders/ArtCNN_C4F16.glsl";
    const NNEDI3: &str = "~~/shaders/nnedi3-nns32-win8x6.hook";
    let standard = |extra: &[&str]| MpvProfile { hwdec_method: "auto-safe".into(), extra_args: args(&["--fullscreen"], extra), ..MpvProfile::new("") }.to_json();
    json!({
        "Low Quality": standard(&["--profile=fast"]),
        "Medium Quality": standard(&["--profile=high-quality"]),
        "High Quality": standard(&[
            "--profile=high-quality",
            "--glsl-shaders-append=~~/shaders/FSRCNNX_x2_8-0-4-1.glsl",
            "--scale=ewa_lanczos",
            "--glsl-shaders-append=~~/shaders/KrigBilateral.glsl",
            "--cscale=ewa_lanczos",
            "--glsl-shaders-append=~~/shaders/SSimDownscaler.glsl",
            "--dscale=mitchell",
            "--linear-downscaling=no",
            "--correct-downscaling=yes",
        ]),
        "ArtCNN": art_profile(ART_CNN, false),
        "ArtCNN-Deband": art_profile(ART_CNN, true),
        "nnedi3": art_profile(NNEDI3, false),
        "nnedi3-deband": art_profile(NNEDI3, true),
    })
}

/// For drawn animation: a neural upscaler, and subtitles in Gandhi Sans.
fn art_profile(shader: &str, deband: bool) -> Value {
    const COMMON: [&str; 16] = [
        "--fullscreen",
        "--profile=high-quality",
        "--sub-fonts-dir=~~/fonts",
        "--sub-ass-override=no",
        "--sub-font=Gandhi Sans Bold",
        "--sub-font-size=48",
        "--sub-color=#FFFFFF",
        "--sub-border-size=2.4",
        "--sub-border-color=#FF000000",
        "--sub-shadow-color=#A0000000",
        "--sub-shadow-offset=0.75",
        "--sub-ass=yes",
        "--sub-bold=no",
        "--sub-ass-style-overrides=WrapStyle=0,Kerning=yes,Spacing=0,MarginL=200,MarginR=200,MarginV=74,Outline=3.6,Shadow=1.5",
        "--blend-subtitles=video",
        "--secondary-sub-ass-override=yes",
    ];
    let debanding: &[&str] = if deband {
        &["--deband=yes", "--deband-iterations=4", "--deband-threshold=48", "--deband-range=64", "--deband-grain=12"]
    } else { &["--deband=no"] };
    let mut extra_args = args(&COMMON, &[]);
    extra_args.push(format!("--glsl-shaders-append={shader}"));
    extra_args.extend(args(debanding, &[]));
    MpvProfile { hwdec_enabled: false, hwdec_method: "no".into(), windows_render_api: RenderApi::Vulkan, extra_args, ..MpvProfile::new("") }.to_json()
}

fn args(first: &[&str], rest: &[&str]) -> Vec<String> { first.iter().chain(rest).map(|arg| (*arg).to_owned()).collect() }

/// The two profiles from before version 21, to tell whether the user had changed them.
pub(super) fn legacy_profiles() -> Value {
    let profile = |extra: &[&str]| {
        let mut saved = MpvProfile { extra_args: args(&["--fullscreen"], extra), ..MpvProfile::new("") }.to_json();
        without_hdr_metadata(object_mut(&mut saved, &[]));
        saved
    };
    json!({ "Default": profile(&[]), "High Quality": profile(&["--profile=high-quality"]) })
}

/// The built-in profiles of version 22.
pub(super) fn v22_profiles() -> Map<String, Value> {
    let mut profiles = map(&default_profiles());
    for profile in profiles.values_mut() {
        let profile = object_mut(profile, &[]);
        without_hdr_metadata(profile);
        profile.insert("windows_render_api".into(), "auto".into());
    }
    profiles
}

fn without_hdr_metadata(profile: &mut Map<String, Value>) {
    profile.remove("hdr_metadata_mode");
    profile.remove("windows_10bit_output");
}

/// An mpv that can be started, in `dir`.
fn bundled_mpv(dir: &Path) -> Option<String> {
    let program = dir.join(format!("mpv{}", std::env::consts::EXE_SUFFIX));
    let about = program.metadata().ok()?;
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o111 == 0 { return None; }
    if about.is_file() { program.to_str().map(str::to_owned) } else { None }
}

#[cfg(all(test, unix))]
mod bundled_tests {
    use super::bundled_mpv;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_mpv_beside_bloom_counts_only_if_it_can_be_started() {
        let dir = std::env::temp_dir().join(format!("bloom-bundled-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(bundled_mpv(&dir), None);
        fs::write(dir.join("mpv"), "#!/bin/sh").unwrap();
        fs::set_permissions(dir.join("mpv"), fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(bundled_mpv(&dir), None);
        fs::set_permissions(dir.join("mpv"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(bundled_mpv(&dir), dir.join("mpv").to_str().map(str::to_owned));
        fs::remove_dir_all(&dir).unwrap();
    }
}
