//! Keys and their saved names, which are the ones Qt gave them: `shift+i`, `esc`, `volume up`.

use std::fmt;

macro_rules! keys {
    ($($variant:ident = $name:literal),+ $(,)?) => {
        /// A key, named after what it produces rather than where it sits.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Key {
            /// A printable key, in lower case. Space is its own key.
            Char(char),
            /// F1 to F35.
            F(u8),
            $($variant),+
        }

        const NAMED: &[(Key, &str)] = &[$((Key::$variant, $name)),+];
    };
}

keys! {
    Escape = "Esc", Tab = "Tab", Backtab = "Backtab", Backspace = "Backspace", Return = "Return", Enter = "Enter", Space = "Space",
    Insert = "Ins", Delete = "Del", Pause = "Pause", Print = "Print", SysReq = "SysReq", Clear = "Clear",
    Home = "Home", End = "End", Left = "Left", Up = "Up", Right = "Right", Down = "Down", PageUp = "PgUp", PageDown = "PgDown",
    CapsLock = "CapsLock", NumLock = "NumLock", ScrollLock = "ScrollLock", Menu = "Menu", Help = "Help",
    // Remote controls and media keyboards.
    Back = "Back", Forward = "Forward", Stop = "Stop", Refresh = "Refresh",
    VolumeDown = "Volume Down", VolumeMute = "Volume Mute", VolumeUp = "Volume Up",
    MediaPlay = "Media Play", MediaStop = "Media Stop", MediaPrevious = "Media Previous", MediaNext = "Media Next",
    MediaRecord = "Media Record", MediaPause = "Media Pause", MediaPlayPause = "Toggle Media Play/Pause",
    MediaRewind = "Media Rewind", MediaFastForward = "Media Fast Forward",
    HomePage = "Home Page", Favorites = "Favorites", Search = "Search", Subtitle = "Subtitle", AudioCycleTrack = "Audio Cycle Track",
    MicrophoneMute = "Microphone Mute", TopMenu = "Top Menu", Guide = "Guide", Info = "Info", Settings = "Settings",
    ChannelUp = "Channel Up", ChannelDown = "Channel Down", Red = "Red", Green = "Green", Yellow = "Yellow", Blue = "Blue",
    Select = "Select", Yes = "Yes", No = "No", Play = "Play", Zoom = "Zoom", Exit = "Exit", Cancel = "Cancel",
    Open = "Open", Close = "Close", Copy = "Copy", Cut = "Cut", Paste = "Paste", Find = "Find", Undo = "Undo", Redo = "Redo",
}

/// One key as its text: `I`, `F10`, `Volume Up`.
impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Char(char) => write!(f, "{}", char.to_uppercase()),
            Self::F(number) => write!(f, "F{number}"),
            named => f.write_str(NAMED.iter().find(|(key, _)| key == named).map_or("", |(_, name)| name)),
        }
    }
}

impl Key {
    /// The key a character stands for.
    pub fn from_char(char: char) -> Self {
        match char { ' ' => Self::Space, char => Self::Char(char.to_lowercase().next().unwrap_or(char)) }
    }

    fn from_name(name: &str) -> Option<Self> {
        let mut chars = name.chars();
        if let (Some(char), None) = (chars.next(), chars.next()) { return Some(Self::from_char(char)); }
        if let Some(number) = name.strip_prefix(['f', 'F']).and_then(|number| number.parse().ok()) {
            return (1..=35).contains(&number).then_some(Self::F(number));
        }
        // Qt's long names, as someone editing the file by hand would write them.
        let name = match name.to_ascii_lowercase().as_str() {
            "escape" => "Esc", "insert" => "Ins", "delete" => "Del", "page up" => "PgUp", "page down" => "PgDown", _ => name,
        };
        NAMED.iter().find(|(_, known)| known.eq_ignore_ascii_case(name)).map(|(key, _)| *key)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers { pub ctrl: bool, pub alt: bool, pub shift: bool, pub meta: bool }

/// A key with what is held down beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyPress { pub key: Key, pub modifiers: Modifiers }

impl From<Key> for KeyPress {
    fn from(key: Key) -> Self { Self { key, modifiers: Modifiers::default() } }
}

impl KeyPress {
    pub fn new(key: Key, modifiers: Modifiers) -> Self { Self { key, modifiers } }

    pub fn shift(key: Key) -> Self { Self::new(key, Modifiers { shift: true, ..Modifiers::default() }) }

    /// Reads a saved name such as `ctrl+shift+f10` or `+`.
    pub fn from_name(name: &str) -> Option<Self> {
        let (mut rest, mut modifiers) = (name.trim(), Modifiers::default());
        while let Some((prefix, tail)) = rest.split_once('+').filter(|(prefix, _)| !prefix.is_empty()) {
            match prefix.to_ascii_lowercase().as_str() {
                "ctrl" => modifiers.ctrl = true,
                "alt" => modifiers.alt = true,
                "shift" => modifiers.shift = true,
                "meta" => modifiers.meta = true,
                _ => return None,
            }
            rest = tail;
        }
        Key::from_name(rest).map(|key| Self { key, modifiers })
    }

    /// The saved form.
    pub fn name(&self) -> String { self.held().chain([self.key.to_string().to_lowercase()]).collect::<Vec<_>>().join("+") }

    fn held(&self) -> impl Iterator<Item = String> + use<> {
        let Modifiers { ctrl, alt, shift, meta } = self.modifiers;
        [(ctrl, "ctrl"), (alt, "alt"), (shift, "shift"), (meta, "meta")].into_iter().filter(|(held, _)| *held).map(|(_, name)| name.to_owned())
    }
}

/// The usual way to write a shortcut: `Shift+I`.
impl fmt::Display for KeyPress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Modifiers { ctrl, alt, shift, meta } = self.modifiers;
        for (held, name) in [(meta, "Meta+"), (ctrl, "Ctrl+"), (alt, "Alt+"), (shift, "Shift+")] { if held { f.write_str(name)?; } }
        self.key.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_keeps_its_name() {
        let keys = NAMED.iter().map(|(key, _)| *key).chain([Key::Char('i'), Key::Char('+'), Key::Char('ä'), Key::F(10), Key::F(35)]);
        for key in keys {
            for press in [key.into(), KeyPress::shift(key), KeyPress::new(key, Modifiers { ctrl: true, alt: true, shift: true, meta: true })] {
                assert_eq!(KeyPress::from_name(&press.name()), Some(press), "{press}");
            }
        }
    }

    #[test]
    fn names_are_the_ones_qt_wrote() {
        let saved = |press: KeyPress| press.name();
        assert_eq!(saved(Key::Escape.into()), "esc");
        assert_eq!(saved(Key::VolumeUp.into()), "volume up");
        assert_eq!(saved(Key::PageDown.into()), "pgdown");
        assert_eq!(saved(KeyPress::shift(Key::F(10))), "shift+f10");
        assert_eq!(saved(Key::Char('+').into()), "+");
        assert_eq!(saved(KeyPress::new(Key::from_char('X'), Modifiers { ctrl: true, shift: true, ..Modifiers::default() })), "ctrl+shift+x");
        assert_eq!(KeyPress::from_name("Delete"), Some(Key::Delete.into()));
        assert_eq!(KeyPress::from_name("hyper+x"), None);
        assert_eq!(KeyPress::from_name("launch (0)"), None);
        assert_eq!(KeyPress::shift(Key::Char('i')).to_string(), "Shift+I");
    }
}
