//! Which desktop this is, and how to switch its screens.
//!
//! | Desktop | Modes | HDR |
//! | --- | --- | --- |
//! | KDE Plasma | `kde_output_management_v2` | the same |
//! | GNOME, Pantheon | Mutter on D-Bus | the same, from GNOME 48 |
//! | Cinnamon on Wayland | Muffin on D-Bus | none |
//! | Sway, Hyprland, Mango, Umbriel | `wlr-output-management` | their own IPC |
//! | Jay | its program | the same |
//! | COSMIC, niri, labwc, Wayfire, river, … | `wlr-output-management` | none at runtime |
//! | gamescope | `gamescope_control` | its X11 properties |
//! | X11 | RandR | none |

mod edid;
mod gamescope;
mod ipc;
mod jay;
mod kde;
mod mutter;
mod wayland;
mod wlr;
mod x11;

use std::env::var_os;
use std::sync::{Arc, Mutex};

use super::desktop::{Desktop, Mode, Screen};

/// The desktop Bloom runs on, found when it is first asked for something.
pub struct SystemDesktop(Mutex<Option<Arc<dyn Desktop>>>);

impl SystemDesktop {
    #[expect(clippy::new_without_default, reason = "it stands for the real desktop, which nobody should get by accident")]
    pub fn new() -> Self { Self(Mutex::new(None)) }

    fn found(&self) -> Result<Arc<dyn Desktop>, String> {
        let mut found = self.0.lock().unwrap();
        if let Some(desktop) = &*found { return Ok(desktop.clone()); }
        // Failing is not remembered: the session may still be starting.
        let desktop = detect()?;
        log::info!("switching displays through {}", desktop.name());
        *found = Some(desktop.clone());
        Ok(desktop)
    }
}

impl Desktop for SystemDesktop {
    fn name(&self) -> String { self.found().map_or_else(|error| error, |desktop| desktop.name()) }
    fn screens(&self) -> Result<Vec<Screen>, String> { self.found()?.screens() }
    fn set_hdr(&self, screen: &str, on: bool) -> Result<(), String> { self.found()?.set_hdr(screen, on) }
    fn set_mode(&self, screen: &str, mode: &Mode) -> Result<(), String> { self.found()?.set_mode(screen, mode) }
    fn announces_hdr(&self) -> bool { self.found().map_or(true, |desktop| desktop.announces_hdr()) }
}

fn has(name: &str) -> bool { var_os(name).is_some_and(|value| !value.is_empty()) }

/// Asks the session rather than trusting its name: `XDG_CURRENT_DESKTOP` is often unset or wrong.
fn detect() -> Result<Arc<dyn Desktop>, String> {
    // Its windows see an X11 server, or a nested Wayland one that manages nothing.
    if has("GAMESCOPE_WAYLAND_DISPLAY") { return Ok(Arc::new(gamescope::Gamescope::default())); }
    if has("WAYLAND_DISPLAY") || has("WAYLAND_SOCKET") {
        let globals = wayland::global_names()?;
        let offers = |name: &str| globals.iter().any(|global| global == name);
        if offers("kde_output_management_v2") { return Ok(Arc::new(kde::Kde::default())); }
        if jay::Jay::is_running() { return Ok(Arc::new(jay::Jay::default())); }
        if offers("zwlr_output_manager_v1") { return Ok(Arc::new(wlr::Wlr::new(ipc::find()))); }
        return mutter::Mutter::find().map(|mutter| Arc::new(mutter) as Arc<dyn Desktop>)
            .ok_or_else(|| "this Wayland desktop offers no way to switch displays".into());
    }
    if has("DISPLAY") { return Ok(Arc::new(x11::X11)); }
    Err("no desktop session".into())
}
