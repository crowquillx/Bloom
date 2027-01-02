//! Reading controllers on each platform.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "linux", test))]
mod mapping;
#[cfg(windows)]
mod windows;

use super::Button;
use super::gamepad::Pads;

/// How far a stick or trigger must be pushed to count as pressed.
const PUSHED: f32 = 18000.0 / 32767.0;

#[cfg(target_os = "linux")]
pub(super) fn system() -> Result<linux::Evdev, String> { Ok(linux::Evdev::default()) }

#[cfg(windows)]
pub(super) fn system() -> Result<windows::Gilrs, String> { windows::Gilrs::new() }

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) fn system() -> Result<Nothing, String> { Err("not supported on this platform".into()) }

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) struct Nothing;

#[cfg(not(any(target_os = "linux", windows)))]
impl Pads for Nothing { fn poll(&mut self) -> Option<Vec<Button>> { None } }

/// The buttons stick and trigger positions stand for. Sticks run from -1 (left, up) to 1.
fn pushed(left: (f32, f32), right_y: f32, triggers: (f32, f32)) -> impl Iterator<Item = Button> {
    [
        (-left.0, Button::LeftStickLeft), (left.0, Button::LeftStickRight), (-left.1, Button::LeftStickUp), (left.1, Button::LeftStickDown),
        (-right_y, Button::RightStickUp), (right_y, Button::RightStickDown), (triggers.0, Button::LeftTrigger), (triggers.1, Button::RightTrigger),
    ].into_iter().filter(|(value, _)| *value > PUSHED).map(|(_, button)| button)
}
