//! Controllers on Windows, through Windows.Gaming.Input.

use super::{Button, Pads, pushed};
use gilrs::{Axis, Button as Pad, GamepadId};

pub(in crate::input) struct Gilrs { gilrs: gilrs::Gilrs, current: Option<GamepadId> }

impl Gilrs {
    pub(super) fn new() -> Result<Self, String> { gilrs::Gilrs::new().map(|gilrs| Self { gilrs, current: None }).map_err(|error| error.to_string()) }
}

const BUTTONS: [(Pad, Button); 14] = [
    (Pad::South, Button::A), (Pad::East, Button::B), (Pad::West, Button::X), (Pad::North, Button::Y),
    (Pad::Select, Button::Back), (Pad::Start, Button::Start),
    (Pad::LeftTrigger, Button::LeftShoulder), (Pad::RightTrigger, Button::RightShoulder),
    (Pad::LeftThumb, Button::LeftStickButton), (Pad::RightThumb, Button::RightStickButton),
    (Pad::DPadUp, Button::DpadUp), (Pad::DPadDown, Button::DpadDown), (Pad::DPadLeft, Button::DpadLeft), (Pad::DPadRight, Button::DpadRight),
];

impl Pads for Gilrs {
    fn poll(&mut self) -> Option<Vec<Button>> {
        // Draining the events is what updates the state.
        while self.gilrs.next_event().is_some() {}
        let Some(pad) = self.current.and_then(|id| self.gilrs.connected_gamepad(id)) else {
            let first = self.gilrs.gamepads().next().map(|(id, _)| id);
            if std::mem::replace(&mut self.current, first).is_some() || first.is_none() { return None; }
            return self.poll();
        };
        let axis = |axis| pad.axis_data(axis).map_or(0.0, |data| data.value());
        let trigger = |button| pad.button_data(button).map_or(0.0, |data| data.value());
        let buttons = BUTTONS.iter().filter(|(button, _)| pad.is_pressed(*button)).map(|(_, button)| *button);
        // Up is positive here.
        let pushed = pushed((axis(Axis::LeftStickX), -axis(Axis::LeftStickY)), -axis(Axis::RightStickY), (trigger(Pad::LeftTrigger2), trigger(Pad::RightTrigger2)));
        Some(buttons.chain(pushed).collect())
    }
}
