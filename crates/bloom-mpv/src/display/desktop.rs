//! What a desktop can do with its screens, whichever compositor it is. `linux` has the real ones.

use super::rates;

/// Calls block and run on the display thread only. An error is a sentence for the log.
pub trait Desktop: Send + Sync {
    fn name(&self) -> String;
    /// The screens that are on.
    fn screens(&self) -> Result<Vec<Screen>, String>;
    /// Asks for the switch. The caller looks at [`Desktop::screens`] to see whether it happened.
    fn set_hdr(&self, screen: &str, on: bool) -> Result<(), String>;
    /// `mode` is one of the screen's own.
    fn set_mode(&self, screen: &str, mode: &Mode) -> Result<(), String>;
    /// mpv hears from this desktop, before its first frame, that the screen is in HDR. Where it
    /// hears so late or never, it would show the film in SDR on it.
    fn announces_hdr(&self) -> bool { true }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Screen {
    /// The connector, such as `HDMI-A-1`. It is also what mpv calls the screen.
    pub name: String,
    /// Only those Bloom may pick from: no interlaced ones.
    pub modes: Vec<Mode>,
    pub mode: Option<Mode>,
    pub hdr: Hdr,
    /// The user works on this screen, so Bloom is here.
    pub focused: bool,
    pub primary: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    /// Thousandths of a hertz.
    pub refresh: u32,
    /// How the desktop names it, where that is not just its size and rate.
    pub id: String,
}

impl Mode {
    pub fn hz(&self) -> f64 { f64::from(self.refresh) / 1000.0 }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hdr {
    /// The screen, the desktop or its settings do not allow it.
    #[default]
    Unsupported,
    Off,
    On,
    /// The desktop switches by itself, once a full-screen window shows HDR. Its screens look like
    /// SDR until then, so mpv has to send HDR without being asked.
    Automatic,
}

/// The screen Bloom is on, as far as the desktop can tell.
pub(super) fn own_screen(screens: &[Screen]) -> Option<&Screen> {
    screens.iter().find(|screen| screen.focused).or_else(|| screens.iter().find(|screen| screen.primary)).or(screens.first())
}

/// The mode of the current size that shows `hz` best: the rate itself, then a whole multiple of it,
/// then the same two for the neighbouring rate, such as 24 for 23.976.
pub(super) fn mode_for(screen: &Screen, hz: f64) -> Option<&Mode> {
    let current = screen.mode.as_ref()?;
    let of_size = || screen.modes.iter().filter(|mode| (mode.width, mode.height) == (current.width, current.height));
    // Rates come rounded to thousandths, and some displays are a little off.
    let exact = |mode: &&Mode| (mode.hz() - hz).abs() < 0.01;
    let multiple = |mode: &&Mode| { let times = (mode.hz() / hz).round(); times >= 2.0 && (mode.hz() - times * hz).abs() < 0.01 * times };
    let near = |mode: &&Mode| (mode.hz() - hz).abs() < hz * 0.002;
    let slowest = |keep: &dyn Fn(&&Mode) -> bool| of_size().filter(keep).min_by_key(|mode| mode.refresh);
    let nearest = |keep: &dyn Fn(&&Mode) -> bool| of_size().filter(keep).min_by(|a, b| (a.hz() - hz).abs().total_cmp(&(b.hz() - hz).abs()));
    nearest(&exact).or_else(|| slowest(&multiple)).or_else(|| nearest(&near)).or_else(|| slowest(&|mode| rates::is_compatible_multiple(mode.hz(), hz)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(rates: &[u32]) -> Screen {
        let mode = |refresh| Mode { width: 3840, height: 2160, refresh, id: String::new() };
        let mut modes: Vec<Mode> = rates.iter().copied().map(mode).collect();
        modes.push(Mode { width: 1920, height: 1080, refresh: 23_976, id: String::new() });
        Screen { mode: Some(mode(60_000)), modes, ..Screen::default() }
    }

    #[test]
    fn picks_the_smoothest_mode_of_the_same_size() {
        for (rates, hz, expected) in [
            (&[60_000, 59_940, 24_000, 23_976][..], 23.976, Some(23_976)),
            (&[60_000, 24_000, 23_977], 24_000.0 / 1001.0, Some(23_977)),
            (&[60_000, 24_000, 23_976], 24.0, Some(24_000)),
            // Five times 23.976 beats 24, which drops a frame every 42 seconds.
            (&[60_000, 24_000, 119_880], 23.976, Some(119_880)),
            (&[60_000, 24_000], 23.976, Some(24_000)),
            (&[60_000, 143_856, 47_952], 23.976, Some(47_952)),
            (&[60_000, 50_000], 25.0, Some(50_000)),
            (&[60_000, 120_000], 23.976, Some(120_000)),
            (&[60_000], 24.0, None),
        ] {
            assert_eq!(mode_for(&screen(rates), hz).map(|mode| mode.refresh), expected, "{hz} from {rates:?}");
        }
        assert_eq!(mode_for(&Screen::default(), 24.0), None);
    }

    #[test]
    fn bloom_is_where_the_focus_is() {
        let screen = |name: &str, focused, primary| Screen { name: name.into(), focused, primary, ..Screen::default() };
        let name = |screens: &[Screen]| own_screen(screens).map(|screen| screen.name.clone());
        assert_eq!(name(&[screen("a", false, false), screen("b", false, true), screen("c", true, false)]).as_deref(), Some("c"));
        assert_eq!(name(&[screen("a", false, false), screen("b", false, true)]).as_deref(), Some("b"));
        assert_eq!(name(&[screen("a", false, false), screen("b", false, false)]).as_deref(), Some("a"));
        assert_eq!(name(&[]), None);
    }
}
