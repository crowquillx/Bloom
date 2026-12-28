//! Which of a controller's numbered buttons and axes is which, in SDL's mapping format. SDL's
//! community list names what it covers; anything else that reports standard gamepad codes is
//! mapped by those.

use super::{Button, pushed};

/// Linux entries of <https://github.com/mdqinc/SDL_GameControllerDB>.
const KNOWN: &str = include_str!("../../../assets/gamepads/linux.txt");

const BTN_JOYSTICK: u16 = 0x120;
const BTN_SOUTH: u16 = 0x130;
const BTN_EAST: u16 = 0x131;
const BTN_NORTH: u16 = 0x133;
const BTN_WEST: u16 = 0x134;
const BTN_TL: u16 = 0x136;
const BTN_TL2: u16 = 0x138;
const BTN_SELECT: u16 = 0x13a;
const BTN_START: u16 = 0x13b;
const BTN_THUMBL: u16 = 0x13d;
const BTN_DPAD_UP: u16 = 0x220;
const ABS_X: u16 = 0;
const ABS_Z: u16 = 2;
const ABS_RY: u16 = 4;
const ABS_RZ: u16 = 5;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT3Y: u16 = 0x17;
const SONY: u16 = 0x054c;

/// What a device says about itself.
#[derive(Clone, Debug, Default)]
pub(super) struct Identity { pub bus: u16, pub vendor: u16, pub product: u16, pub version: u16, pub name: String }

impl Identity {
    /// SDL's id of the device, as hex.
    fn guid(&self) -> String {
        let mut bytes = [0; 16];
        bytes[..2].copy_from_slice(&self.bus.to_le_bytes());
        if self.vendor != 0 && self.product != 0 {
            for (at, value) in [(4, self.vendor), (8, self.product), (12, self.version)] { bytes[at..at + 2].copy_from_slice(&value.to_le_bytes()); }
        } else {
            // Without numbers the name has to do, cut to fit with a zero at the end.
            for (byte, letter) in bytes[4..15].iter_mut().zip(self.name.bytes()) { *byte = letter; }
        }
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// The codes a device reports, in the order SDL numbers them.
#[derive(Clone, Debug, Default)]
pub(super) struct Layout { pub buttons: Vec<u16>, pub axes: Vec<u16>, pub hats: Vec<u16> }

impl Layout {
    pub(super) fn new(keys: impl Iterator<Item = u16>, axes: impl Iterator<Item = u16>) -> Self {
        let mut keys: Vec<u16> = keys.collect();
        keys.sort_unstable();
        // The joystick range comes first, then keyboard-like keys some pads also have.
        let (low, high): (Vec<u16>, Vec<u16>) = keys.into_iter().partition(|&key| key < BTN_JOYSTICK);
        let mut axes: Vec<u16> = axes.collect();
        axes.sort_unstable();
        let (mut hats, axes): (Vec<u16>, Vec<u16>) = axes.into_iter().partition(|axis| (ABS_HAT0X..=ABS_HAT3Y).contains(axis));
        for hat in &mut hats { *hat &= !1; }
        hats.dedup();
        Self { buttons: high.into_iter().chain(low).collect(), axes, hats }
    }

    /// Mice, keyboards and motion sensors have neither of these.
    pub(super) fn is_gamepad(&self) -> bool { self.buttons.contains(&BTN_SOUTH) }
}

/// What is held on the device: whether a key is down, and where an axis is, from -1 to 1.
pub(super) trait Reading {
    fn key(&self, code: u16) -> bool;
    fn axis(&self, code: u16) -> f32;
}

/// Where a value comes from. Axes cover the part between `from` and `to`; hats a direction.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source { Key(u16), Axis { code: u16, from: f32, to: f32 }, Hat { code: u16, sign: f32 } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis { LeftX, LeftY, RightY, LeftTrigger, RightTrigger }

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target { Button(Button), Axis { axis: Axis, from: f32, to: f32 } }

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mapping(Vec<(Target, Source)>);

impl Mapping {
    /// The user's own mappings (one per line, from SDL's environment variable) come first.
    pub(super) fn find(identity: &Identity, layout: &Layout, own: &str) -> Option<Self> {
        let guid = identity.guid();
        // Newer lists put a checksum of the name in the second group. It only tells apart
        // devices that share their numbers.
        let same = |entry: &str, length: usize| entry.len() == 32 && entry.is_ascii() && entry[..4] == guid[..4] && entry[8..length].eq_ignore_ascii_case(&guid[8..length]);
        let find = |length: usize| own.lines().chain(KNOWN.lines()).find_map(|line| {
            let (entry, rest) = line.trim().split_once(',')?;
            same(entry, length).then(|| Self::parse(rest, layout))
        });
        // Then the same product in another version.
        let numbered = identity.vendor != 0 && identity.product != 0;
        find(32).or_else(|| if numbered { find(24) } else { None }).or_else(|| layout.is_gamepad().then(|| Self::standard(identity, layout)))
    }

    /// `name,a:b0,dpup:h0.1,lefttrigger:+a3,platform:Linux`. Parts the device does not have are
    /// left out.
    fn parse(text: &str, layout: &Layout) -> Self {
        Self(text.split(',').skip(1).filter_map(|part| {
            let (target, source) = part.split_once(':')?;
            Some((target_of(target)?, source_of(source, layout)?))
        }).collect())
    }

    /// By the kernel's gamepad codes.
    fn standard(identity: &Identity, layout: &Layout) -> Self {
        let has_axis = |code| layout.axes.contains(&code);
        // Sony's driver is the one that names them by position. Everyone else's X says north.
        let (x, y) = if identity.vendor == SONY { (BTN_WEST, BTN_NORTH) } else { (BTN_NORTH, BTN_WEST) };
        let keys = [
            (BTN_SOUTH, Button::A), (BTN_EAST, Button::B), (x, Button::X), (y, Button::Y), (BTN_SELECT, Button::Back), (BTN_START, Button::Start),
            (BTN_TL, Button::LeftShoulder), (BTN_TL + 1, Button::RightShoulder), (BTN_THUMBL, Button::LeftStickButton), (BTN_THUMBL + 1, Button::RightStickButton),
            (BTN_DPAD_UP, Button::DpadUp), (BTN_DPAD_UP + 1, Button::DpadDown), (BTN_DPAD_UP + 2, Button::DpadLeft), (BTN_DPAD_UP + 3, Button::DpadRight),
        ];
        let mut map: Vec<_> = keys.into_iter().filter(|(code, _)| layout.buttons.contains(code)).map(|(code, button)| (Target::Button(button), Source::Key(code))).collect();
        if layout.hats.contains(&ABS_HAT0X) {
            let hat = |button, code, sign| (Target::Button(button), Source::Hat { code, sign });
            map.extend([hat(Button::DpadUp, ABS_HAT0X + 1, -1.0), hat(Button::DpadDown, ABS_HAT0X + 1, 1.0), hat(Button::DpadLeft, ABS_HAT0X, -1.0), hat(Button::DpadRight, ABS_HAT0X, 1.0)]);
        }
        let full = |axis, code| (Target::Axis { axis, from: -1.0, to: 1.0 }, Source::Axis { code, from: -1.0, to: 1.0 });
        // Without ABS_RY the second stick is on Z and RZ, and the triggers are keys.
        let right_y = if has_axis(ABS_RY) { ABS_RY } else { ABS_RZ };
        for (axis, code) in [(Axis::LeftX, ABS_X), (Axis::LeftY, ABS_X + 1), (Axis::RightY, right_y)] { if has_axis(code) { map.push(full(axis, code)); } }
        for (axis, key, code) in [(Axis::LeftTrigger, BTN_TL2, ABS_Z), (Axis::RightTrigger, BTN_TL2 + 1, ABS_RZ)] {
            let target = Target::Axis { axis, from: 0.0, to: 1.0 };
            if has_axis(ABS_RY) && has_axis(code) { map.push((target, Source::Axis { code, from: -1.0, to: 1.0 })); }
            else if layout.buttons.contains(&key) { map.push((target, Source::Key(key))); }
        }
        Self(map)
    }

    pub(super) fn held(&self, reading: &impl Reading) -> Vec<Button> {
        let mut held = Vec::new();
        let mut axes = [0.0_f32; 5];
        for (target, source) in &self.0 {
            // How far the source is from rest, 0 to 1. `None` when an axis is on its other half.
            let amount = match *source {
                Source::Key(code) => f32::from(u8::from(reading.key(code))),
                Source::Hat { code, sign } => f32::from(u8::from(reading.axis(code) * sign > 0.5)),
                Source::Axis { code, from, to } => {
                    let amount = (reading.axis(code) - from) / (to - from);
                    if amount < 0.0 { continue; }
                    amount.min(1.0)
                }
            };
            match *target {
                Target::Button(button) => if amount >= 0.5 && !held.contains(&button) { held.push(button); },
                Target::Axis { axis, from, to } => {
                    let (value, slot) = (from + amount * (to - from), &mut axes[axis as usize]);
                    // Two sources may each drive half of an axis.
                    if value.abs() > slot.abs() { *slot = value; }
                }
            }
        }
        let [left_x, left_y, right_y, left_trigger, right_trigger] = axes;
        held.extend(pushed((left_x, left_y), right_y, (left_trigger, right_trigger)));
        held
    }
}

fn target_of(name: &str) -> Option<Target> {
    let (name, half) = match name.as_bytes().first()? { b'+' => (&name[1..], Some(1.0)), b'-' => (&name[1..], Some(-1.0)), _ => (name, None) };
    let button = |button| Some(Target::Button(button));
    let axis = |axis| Some(Target::Axis { axis, from: if half.is_some() { 0.0 } else { -1.0 }, to: half.unwrap_or(1.0) });
    let trigger = |axis| Some(Target::Axis { axis, from: 0.0, to: 1.0 });
    match name {
        "a" => button(Button::A), "b" => button(Button::B), "x" => button(Button::X), "y" => button(Button::Y),
        "back" => button(Button::Back), "start" => button(Button::Start),
        "leftshoulder" => button(Button::LeftShoulder), "rightshoulder" => button(Button::RightShoulder),
        "leftstick" => button(Button::LeftStickButton), "rightstick" => button(Button::RightStickButton),
        "dpup" => button(Button::DpadUp), "dpdown" => button(Button::DpadDown), "dpleft" => button(Button::DpadLeft), "dpright" => button(Button::DpadRight),
        "leftx" => axis(Axis::LeftX), "lefty" => axis(Axis::LeftY), "righty" => axis(Axis::RightY),
        "lefttrigger" => trigger(Axis::LeftTrigger), "righttrigger" => trigger(Axis::RightTrigger),
        _ => None,
    }
}

/// `b3`, `a2`, `+a2`, `-a2`, `a2~` (the other way round) or `h0.4`.
fn source_of(text: &str, layout: &Layout) -> Option<Source> {
    let (text, half) = match text.as_bytes().first()? { b'+' => (&text[1..], Some(1.0)), b'-' => (&text[1..], Some(-1.0)), _ => (text, None) };
    let (kind, number) = text.split_at_checked(1)?;
    match kind {
        "b" => layout.buttons.get(number.parse::<usize>().ok()?).map(|code| Source::Key(*code)),
        "a" => {
            let code = *layout.axes.get(number.trim_end_matches('~').parse::<usize>().ok()?)?;
            let (from, to) = (if half.is_some() { 0.0 } else { -1.0 }, half.unwrap_or(1.0));
            Some(if number.ends_with('~') { Source::Axis { code, from: to, to: from } } else { Source::Axis { code, from, to } })
        }
        "h" => {
            let (hat, direction) = number.split_once('.')?;
            let code = *layout.hats.get(hat.parse::<usize>().ok()?)?;
            let (code, sign) = match direction { "1" => (code + 1, -1.0), "2" => (code, 1.0), "4" => (code + 1, 1.0), "8" => (code, -1.0), _ => return None };
            Some(Source::Hat { code, sign })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake { keys: Vec<u16>, axes: HashMap<u16, f32> }

    impl Reading for Fake {
        fn key(&self, code: u16) -> bool { self.keys.contains(&code) }
        fn axis(&self, code: u16) -> f32 {
            // Analog triggers rest at the end of their range.
            self.axes.get(&code).copied().unwrap_or(if [ABS_Z, ABS_RZ].contains(&code) { -1.0 } else { 0.0 })
        }
    }

    fn held(mapping: &Mapping, keys: &[u16], axes: &[(u16, f32)]) -> Vec<Button> {
        mapping.held(&Fake { keys: keys.to_vec(), axes: axes.iter().copied().collect() })
    }

    /// An Xbox 360 pad as the kernel's xpad driver reports it.
    fn xbox() -> (Identity, Layout) {
        let keys = [0x130, 0x131, 0x133, 0x134, 0x136, 0x137, 0x13a, 0x13b, 0x13c, 0x13d, 0x13e];
        let layout = Layout::new(keys.into_iter(), [0, 1, 2, 3, 4, 5, 0x10, 0x11].into_iter());
        (Identity { bus: 3, vendor: 0x045e, product: 0x028e, version: 0x0114, name: "Microsoft X-Box 360 pad".into() }, layout)
    }

    #[test]
    fn a_listed_controller_is_found_by_its_numbers() {
        let (identity, layout) = xbox();
        assert_eq!(identity.guid(), "030000005e0400008e02000014010000");
        assert!(KNOWN.lines().any(|line| line.starts_with(&identity.guid())));
        let mapping = Mapping::find(&identity, &layout, "").unwrap();
        // It agrees with the kernel's codes here, so both ways must read the same.
        for mapping in [mapping, Mapping::standard(&identity, &layout)] {
            assert_eq!(held(&mapping, &[], &[]), []);
            assert_eq!(held(&mapping, &[0x130], &[]), [Button::A]);
            assert_eq!(held(&mapping, &[0x133], &[]), [Button::X]);
            assert_eq!(held(&mapping, &[0x134], &[]), [Button::Y]);
            assert_eq!(held(&mapping, &[0x13a], &[]), [Button::Back]);
            assert_eq!(held(&mapping, &[0x13b], &[]), [Button::Start]);
            assert_eq!(held(&mapping, &[0x136], &[]), [Button::LeftShoulder]);
            assert_eq!(held(&mapping, &[0x13e], &[]), [Button::RightStickButton]);
            assert_eq!(held(&mapping, &[], &[(0x11, -1.0)]), [Button::DpadUp]);
            assert_eq!(held(&mapping, &[], &[(0x10, 1.0)]), [Button::DpadRight]);
            assert_eq!(held(&mapping, &[], &[(0, -0.6), (1, 0.6)]), [Button::LeftStickLeft, Button::LeftStickDown]);
            assert_eq!(held(&mapping, &[], &[(0, -0.5), (1, 0.5)]), []);
            assert_eq!(held(&mapping, &[], &[(4, -1.0)]), [Button::RightStickUp]);
            assert_eq!(held(&mapping, &[], &[(2, 0.0)]), []);
            assert_eq!(held(&mapping, &[], &[(2, 1.0), (5, 0.2)]), [Button::LeftTrigger, Button::RightTrigger]);
        }
    }

    #[test]
    fn every_listed_mapping_is_understood() {
        let layout = Layout::new((0x100..0x300).chain(1..0x100), 0..0x40);
        // One entry is for SDL's own XInput driver and names no device.
        for line in KNOWN.lines().filter(|line| !line.starts_with("xinput")) {
            let (guid, rest) = line.split_once(',').unwrap();
            assert_eq!(guid.len(), 32, "{line}");
            for part in rest.split(',').skip(1).filter(|part| !part.is_empty() && !part.starts_with("platform:")) {
                let (_, source) = part.split_once(':').unwrap_or_else(|| panic!("{line}"));
                assert!(source_of(source, &layout).is_some(), "{part} in {line}");
            }
            assert!(!Mapping::parse(rest, &layout).0.is_empty(), "{line}");
        }
    }

    #[test]
    fn halves_reversed_axes_and_own_mappings() {
        let layout = Layout::new([0x130, 0x131, 0x132, 30].into_iter(), 0..6);
        assert_eq!(layout.buttons, [0x130, 0x131, 0x132, 30]);
        let identity = Identity { bus: 5, name: "Odd Remote With A Long Name".into(), ..Identity::default() };
        assert_eq!(identity.guid(), "050000004f64642052656d6f74652000");
        let own = format!("{},Odd,a:b3,b:-a5,x:+a5,lefttrigger:a2~,-lefty:b1,+lefty:b2,leftx:a0~,rightx:a3,platform:Linux", identity.guid());
        let mapping = Mapping::find(&identity, &layout, &own).unwrap();
        assert_eq!(held(&mapping, &[30], &[(5, 0.0), (2, 1.0)]), [Button::A]);
        assert_eq!(held(&mapping, &[], &[(5, -0.7), (2, 1.0)]), [Button::B]);
        assert_eq!(held(&mapping, &[], &[(5, 0.7), (2, -1.0)]), [Button::X, Button::LeftTrigger]);
        assert_eq!(held(&mapping, &[0x131], &[(5, 0.0), (2, 1.0)]), [Button::LeftStickUp]);
        assert_eq!(held(&mapping, &[0x132], &[(5, 0.0), (2, 1.0), (0, 1.0)]), [Button::LeftStickLeft, Button::LeftStickDown]);
    }

    #[test]
    fn unlisted_devices_need_gamepad_codes() {
        let unknown = Identity { bus: 3, vendor: 0xfff0, product: 0xfff1, version: 1, name: "New".into() };
        assert_eq!(Mapping::find(&unknown, &Layout::new([0x110, 0x111].into_iter(), [0, 1].into_iter()), ""), None);
        // An older style: d-pad and triggers as keys, second stick on Z and RZ.
        let layout = Layout::new((0x130..0x13f).chain(0x220..0x224), [0, 1, 2, 5].into_iter());
        let mapping = Mapping::find(&unknown, &layout, "").unwrap();
        assert_eq!(held(&mapping, &[0x138, 0x221], &[(5, 0.0), (2, 0.0)]), [Button::DpadDown, Button::LeftTrigger]);
        assert_eq!(held(&mapping, &[], &[(5, -1.0), (2, 0.0)]), [Button::RightStickUp]);
        let sony = Identity { vendor: SONY, ..unknown };
        assert_eq!(held(&Mapping::standard(&sony, &layout), &[0x134], &[(5, 0.0)]), [Button::X]);
    }
}
