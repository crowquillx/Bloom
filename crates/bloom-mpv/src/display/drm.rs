//! The refresh rate of the screen, from the kernel. Rune does not say it, and neither X11 nor
//! Wayland has to be asked this way.

use drm::Device;
use drm::control::{Device as ControlDevice, Mode};
use std::fs::File;
use std::os::fd::{AsFd, BorrowedFd};

struct Card(File);
impl AsFd for Card { fn as_fd(&self) -> BorrowedFd<'_> { self.0.as_fd() } }
impl Device for Card {}
impl ControlDevice for Card {}

/// The rate all lit screens share. With screens that differ nobody can say which one Bloom is on.
pub(super) fn refresh_rate() -> Option<f64> {
    let cards = std::fs::read_dir("/dev/dri").ok()?.flatten().filter(|entry| entry.file_name().to_string_lossy().starts_with("card"));
    let rates: Vec<f64> = cards.filter_map(|entry| File::open(entry.path()).ok()).flat_map(|file| lit(&Card(file))).collect();
    let first = *rates.first()?;
    rates.iter().all(|rate| (rate - first).abs() < 0.01).then_some(first)
}

fn lit(card: &Card) -> Vec<f64> {
    let Ok(resources) = card.resource_handles() else { return Vec::new() };
    resources.crtcs().iter().filter_map(|crtc| card.get_crtc(*crtc).ok()?.mode()).filter_map(|mode| rate(&mode)).collect()
}

fn rate(mode: &Mode) -> Option<f64> {
    let (_, _, across) = mode.hsync();
    let (_, _, down) = mode.vsync();
    precise(mode.clock(), across, down, mode.vrefresh())
}

/// The rounded rate cannot tell 23.976 from 24 Hz, but the pixel clock (in kHz) can.
fn precise(clock: u32, across: u16, down: u16, rounded: u32) -> Option<f64> {
    let exact = f64::from(clock) * 1000.0 / (f64::from(across) * f64::from(down));
    // Interlaced and doubled modes count differently; the rounded rate already allows for that.
    if exact.is_finite() && (exact - f64::from(rounded)).abs() < 1.0 { Some(exact) } else { (rounded > 0).then(|| f64::from(rounded)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_film_rates_apart() {
        let shown = |rate: Option<f64>| rate.map(|rate| (rate * 1000.0).round() / 1000.0);
        assert_eq!(shown(precise(296_703, 5500, 2250, 24)), Some(23.976));
        assert_eq!(shown(precise(297_000, 5500, 2250, 24)), Some(24.0));
        assert_eq!(shown(precise(148_500, 2200, 1125, 60)), Some(60.0));
        assert_eq!(shown(precise(74_250, 2200, 1125, 60)), Some(60.0), "interlaced");
        assert_eq!(precise(0, 0, 0, 0), None);
    }

    #[test]
    #[ignore = "prints this computer's own rate"]
    fn this_screen() { println!("{:?}", refresh_rate()); }
}
