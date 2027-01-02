//! Everything that can be bound, where it applies, and what triggers it out of the box.

use super::{Button, Device, Binding, Key, KeyPress};

text_enum! {
    /// What the app is doing, which decides what a key means.
    InputContext, default Navigation { Navigation = "navigation" | "nav", Playback = "playback" | "advanced" }
}

impl InputContext {
    /// Playback, embedded or in mpv's own window, takes the controls unless something that
    /// navigates (the screensaver) is on top of it.
    pub fn current(playback_active: bool, navigation_modal: bool) -> Self {
        if playback_active && !navigation_modal { Self::Playback } else { Self::Navigation }
    }
}

text_enum! {
    /// How the settings screen groups actions.
    ActionGroup { Navigation = "navigation", Playback = "playback", Advanced = "advanced" }
}

impl ActionGroup {
    pub fn context(self) -> InputContext {
        match self { Self::Navigation => InputContext::Navigation, Self::Playback | Self::Advanced => InputContext::Playback }
    }
}

macro_rules! actions {
    ($($variant:ident = $id:literal, $group:ident, $label:literal, $description:literal, [$($key:expr),*], [$($button:ident),*];)+) => {
        text_enum! {
            /// Something a key or button can be bound to. Listed in the order the settings show
            /// them; when two share a binding, the first one wins.
            Action { $($variant = $id),+ }
        }

        impl Action {
            pub fn group(self) -> ActionGroup { match self { $(Self::$variant => ActionGroup::$group),+ } }
            pub fn label(self) -> &'static str { match self { $(Self::$variant => $label),+ } }
            pub fn description(self) -> &'static str { match self { $(Self::$variant => $description),+ } }

            pub fn default_bindings(self, device: Device) -> Vec<Binding> {
                match (self, device) {
                    $((Self::$variant, Device::Keyboard) => vec![$(Binding::Key(KeyPress::from($key))),*],
                      (Self::$variant, Device::Gamepad) => vec![$(Binding::Button(Button::$button)),*],)+
                }
            }
        }
    };
}

actions! {
    NavUp = "nav.up", Navigation, "Up", "Move focus up", [Key::Up], [DpadUp, LeftStickUp];
    NavDown = "nav.down", Navigation, "Down", "Move focus down", [Key::Down], [DpadDown, LeftStickDown];
    NavLeft = "nav.left", Navigation, "Left", "Move focus left", [Key::Left], [DpadLeft, LeftStickLeft];
    NavRight = "nav.right", Navigation, "Right", "Move focus right", [Key::Right], [DpadRight, LeftStickRight];
    NavSelect = "nav.select", Navigation, "Select", "Activate focused item", [Key::Return, Key::Enter, Key::Space], [A];
    NavBack = "nav.back", Navigation, "Back", "Dismiss or go back", [Key::Escape], [B];
    NavMenu = "nav.menu", Navigation, "Actions", "Open the focused card's actions menu", [Key::Menu, KeyPress::shift(Key::F(10))], [Start];

    NavigateUp = "playback.navigateUp", Playback, "Up", "Move playback focus up", [], [DpadUp, LeftStickUp];
    NavigateDown = "playback.navigateDown", Playback, "Down", "Move playback focus down", [], [DpadDown, LeftStickDown];
    NavigateLeft = "playback.navigateLeft", Playback, "Left", "Move playback focus left or seek backward", [], [DpadLeft, LeftStickLeft];
    NavigateRight = "playback.navigateRight", Playback, "Right", "Move playback focus right or seek forward", [], [DpadRight, LeftStickRight];
    Select = "playback.select", Playback, "Select", "Activate the focused playback control", [], [A];
    Back = "playback.back", Playback, "Back", "Dismiss playback controls or stop playback", [], [B];
    PlayPause = "playback.playPause", Playback, "Play/Pause", "Toggle playback pause", [Key::Space], [Start];
    SeekBack = "playback.seekBack", Playback, "Seek Back", "Seek backward 10 seconds", [Key::Char('j')], [LeftShoulder];
    SeekForward = "playback.seekForward", Playback, "Seek Forward", "Seek forward 10 seconds", [Key::Char('l')], [RightShoulder];
    PreviousChapter = "playback.previousChapter", Playback, "Previous Chapter", "Jump to previous chapter", [], [LeftTrigger];
    NextChapter = "playback.nextChapter", Playback, "Next Chapter", "Jump to next chapter", [], [RightTrigger];
    SkipSegment = "playback.skipSegment", Playback, "Skip Intro/Credits", "Skip the active media segment", [], [];
    VolumeUp = "playback.volumeUp", Playback, "Volume Up", "Raise playback volume", [Key::Char('+'), Key::Char('='), Key::VolumeUp], [RightStickUp];
    VolumeDown = "playback.volumeDown", Playback, "Volume Down", "Lower playback volume", [Key::Char('-'), Key::VolumeDown], [RightStickDown];
    Mute = "playback.mute", Playback, "Mute", "Toggle playback mute", [], [];
    VolumePanel = "playback.volumePanel", Playback, "Volume Panel", "Open playback volume controls", [Key::Char('v')], [Back];
    AudioSelector = "playback.audioSelector", Playback, "Audio Selector", "Open audio track selector", [Key::Char('a')], [Y];
    SubtitleSelector = "playback.subtitleSelector", Playback, "Subtitle Selector", "Open subtitle selector", [Key::Char('s'), Key::Char('t'), Key::Char('c')], [X];
    SleepTimer = "playback.sleepTimer", Playback, "Sleep Timer", "Open the sleep timer (cycles it under external mpv)", [], [];
    SubtitleOverride = "playback.subtitleOverride", Advanced, "Subtitle Style Override", "Toggle subtitle ASS override", [Key::Char('k')], [LeftStickButton];
    Deband = "playback.deband", Advanced, "Deband", "Toggle mpv debanding", [Key::Char('b')], [RightStickButton];
    Stats = "playback.stats", Advanced, "Stats", "Toggle mpv stats", [Key::Char('i')], [];
    StatsOnce = "playback.statsOnce", Advanced, "Stats Once", "Show mpv stats once", [KeyPress::shift(Key::Char('i'))], [];
    AudioCycle = "playback.audioCycle", Advanced, "Cycle Audio Track", "Cycle to the next audio track", [], [];
    SubtitleCycle = "playback.subtitleCycle", Advanced, "Cycle Subtitle Track", "Cycle to the next subtitle track", [], [];
}

impl Action {
    pub fn context(self) -> InputContext { self.group().context() }

    /// The key a navigation action stands for, so a controller drives the same focus handling.
    pub fn navigation_key(self) -> Option<Key> {
        Some(match self {
            Self::NavUp => Key::Up,
            Self::NavDown => Key::Down,
            Self::NavLeft => Key::Left,
            Self::NavRight => Key::Right,
            Self::NavSelect => Key::Return,
            Self::NavBack => Key::Escape,
            Self::NavMenu => Key::Menu,
            _ => return None,
        })
    }

    /// Moving, seeking and volume go on while a button is held. Toggles do not.
    pub fn repeats(self) -> bool {
        use Action::*;
        matches!(self, NavUp | NavDown | NavLeft | NavRight | NavigateUp | NavigateDown | NavigateLeft | NavigateRight | SeekBack | SeekForward | VolumeUp | VolumeDown)
    }
}
