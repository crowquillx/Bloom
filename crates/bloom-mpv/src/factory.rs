//! Chooses the backend for this platform and session.

use std::sync::Arc;

use crate::backend::{BackendOptions, PlayerBackend};
#[cfg(not(windows))]
use crate::external::ExternalMpvBackend;

/// mpv as a separate process, controlled over JSON IPC.
pub const EXTERNAL: &str = "external-mpv-ipc";
/// Experimental embedded libmpv on Linux. The name predates its software renderer and is what
/// existing settings hold.
pub const LINUX_LIBMPV: &str = "linux-libmpv-opengl";
/// Embedded libmpv in a child window on Windows.
pub const WINDOWS_LIBMPV: &str = "win-libmpv";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind { External, LinuxLibmpv, WindowsLibmpv }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform { Linux, Windows, Other }

impl Platform {
    pub const CURRENT: Self = if cfg!(windows) { Self::Windows } else if cfg!(target_os = "linux") { Self::Linux } else { Self::Other };
}

/// The environment variables that influence the choice.
#[derive(Clone, Debug, Default)]
pub struct Overrides {
    /// `BLOOM_PLAYER_BACKEND`: a backend name that wins over the setting.
    pub backend: Option<String>,
    /// `BLOOM_ENABLE_WAYLAND_LIBMPV=1`: embedded libmpv becomes the Linux default.
    pub embedded_opt_in: bool,
}

impl Overrides {
    pub fn from_env() -> Self {
        let var = |key: &str| std::env::var(key).ok().filter(|value| !value.is_empty());
        Self {
            backend: var("BLOOM_PLAYER_BACKEND"),
            embedded_opt_in: var("BLOOM_ENABLE_WAYLAND_LIBMPV").is_some_and(|value| value.trim() == "1"),
        }
    }
}

/// Picks a backend: the environment first, then the setting, then the platform default. Windows
/// always embeds. Names that are unknown or belong to another platform mean the external player.
pub fn select(platform: Platform, overrides: &Overrides, preference: Option<&str>) -> BackendKind {
    let preference = preference.map(str::trim).filter(|name| !name.is_empty());
    let requested = overrides.backend.as_deref().or(preference);
    if platform == Platform::Windows {
        if let Some(name) = requested.filter(|name| !name.eq_ignore_ascii_case(WINDOWS_LIBMPV)) {
            log::warn!("Ignoring requested backend on Windows: {name} - forcing {WINDOWS_LIBMPV}");
        }
        return BackendKind::WindowsLibmpv;
    }
    match requested {
        None if platform == Platform::Linux && overrides.embedded_opt_in => BackendKind::LinuxLibmpv,
        None => BackendKind::External,
        Some(name) if platform == Platform::Linux && name.eq_ignore_ascii_case(LINUX_LIBMPV) => BackendKind::LinuxLibmpv,
        Some(name) => {
            if !name.eq_ignore_ascii_case(EXTERNAL) { log::warn!("Unknown or unsupported backend requested: {name} - falling back to {EXTERNAL}"); }
            BackendKind::External
        }
    }
}

/// Creates the backend [`select`] picks for this process.
pub fn create(preference: Option<&str>, options: BackendOptions) -> Arc<dyn PlayerBackend> {
    create_kind(select(Platform::CURRENT, &Overrides::from_env(), preference), options)
}

/// Creates a backend, falling back to the external player where an embedded one cannot run.
#[cfg(not(windows))]
pub fn create_kind(kind: BackendKind, options: BackendOptions) -> Arc<dyn PlayerBackend> {
    #[cfg(target_os = "linux")]
    if kind == BackendKind::LinuxLibmpv {
        match crate::linux::LinuxMpvBackend::new(options.clone()) {
            Ok(backend) => return Arc::new(backend),
            Err(reason) => log::warn!("Embedded libmpv cannot run here ({reason}) - falling back to {EXTERNAL}"),
        }
    }
    let _ = kind;
    Arc::new(ExternalMpvBackend::new(options))
}

#[cfg(windows)]
pub fn create_kind(_: BackendKind, options: BackendOptions) -> Arc<dyn PlayerBackend> {
    match crate::windows::WindowsMpvBackend::new(options) {
        Ok(backend) => Arc::new(backend),
        Err(reason) => {
            log::error!("cannot load libmpv: {reason}");
            Arc::new(crate::windows::MissingBackend::new(reason))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(platform: Platform, env: Option<&str>, opt_in: bool, preference: Option<&str>) -> BackendKind {
        select(platform, &Overrides { backend: env.map(str::to_owned), embedded_opt_in: opt_in }, preference)
    }

    #[test]
    fn linux_embedding_is_opt_in() {
        use BackendKind::*;
        let linux = |env, opt_in, preference| pick(Platform::Linux, env, opt_in, preference);
        assert_eq!(linux(None, false, None), External);
        assert_eq!(linux(None, false, Some("  ")), External);
        assert_eq!(linux(None, true, None), LinuxLibmpv);
        assert_eq!(linux(None, true, Some(EXTERNAL)), External);
        assert_eq!(linux(None, false, Some("Linux-LibMPV-OpenGL")), LinuxLibmpv);
        assert_eq!(linux(Some(LINUX_LIBMPV), false, None), LinuxLibmpv);
    }

    #[test]
    fn environment_wins_over_the_setting() {
        assert_eq!(pick(Platform::Linux, Some(EXTERNAL), true, Some(LINUX_LIBMPV)), BackendKind::External);
        assert_eq!(pick(Platform::Linux, Some(LINUX_LIBMPV), false, Some(EXTERNAL)), BackendKind::LinuxLibmpv);
    }

    #[test]
    fn unknown_and_foreign_names_mean_external() {
        for name in ["unknown-backend", WINDOWS_LIBMPV] {
            assert_eq!(pick(Platform::Linux, Some(name), true, None), BackendKind::External);
            assert_eq!(pick(Platform::Linux, None, false, Some(name)), BackendKind::External);
        }
        assert_eq!(pick(Platform::Other, None, true, Some(LINUX_LIBMPV)), BackendKind::External);
    }

    #[test]
    fn windows_always_embeds() {
        for name in [None, Some(EXTERNAL), Some(LINUX_LIBMPV), Some(WINDOWS_LIBMPV), Some("unknown-backend")] {
            assert_eq!(pick(Platform::Windows, name, false, None), BackendKind::WindowsLibmpv);
            assert_eq!(pick(Platform::Windows, None, false, name), BackendKind::WindowsLibmpv);
        }
    }
}
