//! Where Bloom keeps its files. The locations are the ones the Qt app used.

use std::env::var_os;
use std::path::{Path, PathBuf};

/// Every directory Bloom reads or writes. Tests build one with [`Paths::under`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    /// The user's config root, which also holds mpv's own config.
    pub config_home: PathBuf,
    pub data_home: PathBuf,
    pub cache_home: PathBuf,
    pub home: PathBuf,
    /// Qt's `CacheLocation`: images, trickplay, seek previews and mpv's cache.
    pub app_cache_dir: PathBuf,
    /// Qt's roaming location on Windows, whose nested directory held the settings once.
    pub legacy_config_dir: Option<PathBuf>,
}

impl Paths {
    /// `None` when the platform names no home directory.
    pub fn system() -> Option<Self> {
        let set = |name| var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
        if cfg!(windows) {
            let home = set("USERPROFILE")?;
            let roaming = set("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
            let local = set("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
            return Some(Self {
                cache_home: local.join("cache"),
                app_cache_dir: local.join("Bloom").join("Bloom").join("cache"),
                legacy_config_dir: Some(roaming.join("Bloom").join("Bloom")),
                config_home: roaming,
                data_home: local,
                home,
            });
        }
        let home = set("HOME")?;
        // The XDG spec, and Qt, ignore relative values.
        let xdg = |name, fallback: &str| set(name).filter(|path| path.is_absolute()).unwrap_or_else(|| home.join(fallback));
        let cache_home = xdg("XDG_CACHE_HOME", ".cache");
        Some(Self {
            config_home: xdg("XDG_CONFIG_HOME", ".config"),
            data_home: xdg("XDG_DATA_HOME", ".local/share"),
            app_cache_dir: cache_home.join("Bloom").join("Bloom"),
            cache_home,
            legacy_config_dir: None,
            home,
        })
    }

    /// The Linux layout below one directory.
    pub fn under(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        let cache_home = root.join(".cache");
        Self {
            config_home: root.join(".config"),
            data_home: root.join(".local/share"),
            app_cache_dir: cache_home.join("Bloom").join("Bloom"),
            cache_home,
            legacy_config_dir: None,
            home: root.to_owned(),
        }
    }

    pub fn config_dir(&self) -> PathBuf { self.config_home.join("Bloom") }
    pub fn app_json(&self) -> PathBuf { self.config_dir().join("app.json") }
    pub fn track_preferences(&self) -> PathBuf { self.config_dir().join("track_preferences.json") }
    pub fn sidebar_ini(&self) -> PathBuf { self.config_dir().join("Bloom.ini") }
    pub fn mpv_dir(&self) -> PathBuf { self.config_dir().join("mpv") }

    /// The user's `mpv.conf` for Bloom, if they made one.
    pub fn mpv_conf(&self) -> Option<PathBuf> { existing(self.mpv_dir().join("mpv.conf")) }
    pub fn mpv_input_conf(&self) -> Option<PathBuf> { existing(self.mpv_dir().join("input.conf")) }
    pub fn mpv_scripts_dir(&self) -> Option<PathBuf> { existing(self.mpv_dir().join("scripts")).filter(|path| path.is_dir()) }

    pub fn log_dir(&self) -> PathBuf { self.data_home.join("Bloom").join("logs") }

    /// The library database and the detail pages' JSON files.
    pub fn library_cache_dir(&self) -> PathBuf { self.cache_home.join("Bloom") }
    pub fn library_cache_db(&self) -> PathBuf { self.library_cache_dir().join("library_cache.db") }
}

fn existing(path: PathBuf) -> Option<PathBuf> { path.exists().then_some(path) }
