//! Ports `tests/InputBindingManagerTest.cpp`.

use super::super::Key;
use super::*;
use crate::{Paths, Setting};
use bloom_rt::Timers;
use std::ops::Deref;
use std::sync::{Arc, Mutex};

struct Fixture { bindings: InputBindings, _dir: tempfile::TempDir }

impl Deref for Fixture { type Target = InputBindings; fn deref(&self) -> &InputBindings { &self.bindings } }

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    Fixture { bindings: InputBindings::new(Config::open(Paths::under(dir.path()), Timers::manual())), _dir: dir }
}

const NAV: InputContext = InputContext::Navigation;
const PLAY: InputContext = InputContext::Playback;

fn key(char: char) -> KeyPress { KeyPress::from(Key::Char(char)) }

#[test]
fn default_keyboard_resolution_is_context_aware() {
    let bindings = fixture();
    assert_eq!(bindings.action_for_key(Key::Space.into(), NAV), Some(Action::NavSelect));
    assert_eq!(bindings.action_for_key(Key::Space.into(), PLAY), Some(Action::PlayPause));
    assert_eq!(bindings.action_for_key(KeyPress::shift(Key::Char('i')), PLAY), Some(Action::StatsOnce));
    // Shift alone falls back to the plain key, other modifiers do not.
    assert_eq!(bindings.action_for_key(KeyPress::shift(Key::Char('+')), PLAY), Some(Action::VolumeUp));
    let ctrl = crate::input::Modifiers { ctrl: true, ..Default::default() };
    assert_eq!(bindings.action_for_key(KeyPress::new(Key::Char('i'), ctrl), PLAY), None);
}

#[test]
fn keyboard_shortcuts_follow_playback_bindings() {
    let bindings = fixture();
    let shortcut = |text: &str| bindings.shortcuts(PLAY).into_iter().find(|(press, _)| press.to_string() == text).map(|(_, action)| action);

    // S and K belong to the subtitle actions, not stop and pause.
    assert_eq!(shortcut("S"), Some(Action::SubtitleSelector));
    assert_eq!(shortcut("K"), Some(Action::SubtitleOverride));
    assert_eq!(shortcut("Space"), Some(Action::PlayPause));
    assert_eq!(shortcut("J"), Some(Action::SeekBack));
    assert_eq!(shortcut("L"), Some(Action::SeekForward));
    assert_eq!(shortcut("I"), Some(Action::Stats));
    assert_eq!(shortcut("Shift+I"), Some(Action::StatsOnce));
    assert_eq!(shortcut("+"), Some(Action::VolumeUp));
    assert_eq!(shortcut("Esc"), None);

    // Rebinding moves the shortcut; an unassigned action has none.
    bindings.set(Device::Keyboard, Action::PlayPause, &[key('p').into()]);
    bindings.set(Device::Keyboard, Action::SubtitleOverride, &[]);
    assert_eq!(shortcut("P"), Some(Action::PlayPause));
    assert_eq!(shortcut("Space"), None);
    assert_eq!(shortcut("K"), None);
    assert_eq!(bindings.action_for_key(key('p'), PLAY), Some(Action::PlayPause));
}

#[test]
fn default_controller_playback_navigation_bindings() {
    let bindings = fixture();
    for (action, button) in [
        (Action::NavigateUp, Button::DpadUp), (Action::NavigateUp, Button::LeftStickUp), (Action::NavigateDown, Button::DpadDown),
        (Action::NavigateLeft, Button::DpadLeft), (Action::NavigateRight, Button::DpadRight), (Action::Select, Button::A), (Action::Back, Button::B),
    ] {
        assert!(bindings.for_action(Device::Gamepad, action).contains(&button.into()), "{action} misses {button}");
    }
}

#[test]
fn controller_navigation_and_playback_bindings_do_not_conflict() {
    let bindings = fixture();
    for (action, button) in [
        (Action::Select, Button::A), (Action::Back, Button::B), (Action::NavigateLeft, Button::DpadLeft), (Action::NavSelect, Button::A), (Action::NavBack, Button::B),
    ] {
        assert_eq!(bindings.conflicts(action, button.into()), []);
    }
}

#[test]
fn cross_context_bindings_do_not_conflict() {
    assert_eq!(fixture().conflicts(Action::PlayPause, KeyPress::from(Key::Space).into()), []);
}

#[test]
fn no_default_is_used_twice_in_a_context() {
    let bindings = fixture();
    for &action in Action::ALL {
        for &device in Device::ALL {
            for binding in action.default_bindings(device) { assert_eq!(bindings.conflicts(action, binding), [], "{action} {binding}"); }
        }
    }
}

#[test]
fn menu_action_defaults() {
    let bindings = fixture();
    // The context-menu key and Shift+F10 open a card's actions; the controller's Start button
    // does in navigation and stays play/pause during playback.
    assert_eq!(bindings.action_for_key(Key::Menu.into(), NAV), Some(Action::NavMenu));
    assert_eq!(bindings.action_for_key(KeyPress::shift(Key::F(10)), NAV), Some(Action::NavMenu));
    assert_eq!(bindings.action_for_key(Key::F(10).into(), NAV), None);
    assert!(bindings.for_action(Device::Gamepad, Action::NavMenu).contains(&Button::Start.into()));
    assert_eq!(bindings.conflicts(Action::NavMenu, Button::Start.into()), []);
    assert_eq!(bindings.conflicts(Action::NavMenu, KeyPress::from(Key::Menu).into()), []);
}

#[test]
fn controller_start_follows_any_playback() {
    let bindings = fixture();
    // The same for embedded and external mpv, so Start never opens the card menu on the page
    // behind the player. The screensaver over paused playback navigates.
    assert_eq!(InputContext::current(true, false), PLAY);
    assert_eq!(InputContext::current(false, false), NAV);
    assert_eq!(InputContext::current(true, true), NAV);
    assert_eq!(bindings.action_for_button(Button::Start, PLAY), Some(Action::PlayPause));
    assert_eq!(bindings.action_for_button(Button::DpadUp, PLAY), Some(Action::NavigateUp));
    assert_eq!(bindings.action_for_button(Button::Start, NAV), Some(Action::NavMenu));
}

#[test]
fn setting_a_binding_takes_it_from_others_in_the_same_context() {
    let bindings = fixture();
    assert!(bindings.for_action(Device::Keyboard, Action::SubtitleSelector).contains(&key('s').into()));
    assert_eq!(bindings.conflicts(Action::AudioSelector, key('s').into()), [Action::SubtitleSelector]);

    bindings.set(Device::Keyboard, Action::AudioSelector, &[key('s').into()]);
    assert_eq!(bindings.for_action(Device::Keyboard, Action::SubtitleSelector), [key('t').into(), key('c').into()]);
    assert_eq!(bindings.for_action(Device::Keyboard, Action::AudioSelector), [key('s').into()]);

    bindings.set(Device::Keyboard, Action::AudioSelector, &[key('s').into(), KeyPress::from(Key::Space).into()]);
    assert_eq!(bindings.action_for_key(key('s'), PLAY), Some(Action::AudioSelector));
    assert_eq!(bindings.action_for_key(Key::Space.into(), PLAY), Some(Action::AudioSelector));
    assert_eq!(bindings.action_for_key(Key::Space.into(), NAV), Some(Action::NavSelect));
}

#[test]
fn an_empty_list_unassigns_and_reset_restores() {
    let bindings = fixture();
    let bound = || bindings.for_action(Device::Gamepad, Action::PlayPause);
    bindings.set(Device::Gamepad, Action::PlayPause, &[]);
    assert_eq!(bound(), []);
    bindings.reset(Device::Gamepad, Action::PlayPause);
    assert_eq!(bound(), [Button::Start.into()]);

    bindings.set(Device::Gamepad, Action::PlayPause, &[]);
    bindings.set(Device::Gamepad, Action::Deband, &[]);
    bindings.reset_group(Device::Gamepad, ActionGroup::Playback);
    assert_eq!(bound(), [Button::Start.into()]);
    assert_eq!(bindings.for_action(Device::Gamepad, Action::Deband), []);
    bindings.reset_all();
    assert_eq!(bindings.for_action(Device::Gamepad, Action::Deband), [Button::RightStickButton.into()]);
}

#[test]
fn bindings_of_another_device_and_unknown_names_are_rejected() {
    let bindings = fixture();
    bindings.set(Device::Keyboard, Action::PlayPause, &[Button::A.into()]);
    assert_eq!(bindings.for_action(Device::Keyboard, Action::PlayPause), []);
    assert_eq!(Device::from_name("mouse"), None);
    assert_eq!(Action::from_name("missing.action"), None);
    assert_eq!(Binding::from_name("mouse:left"), None);
}

#[test]
fn saved_overrides_survive_a_restart_and_a_newer_blooms_entries_stay() {
    let dir = tempfile::tempdir().unwrap();
    let open = || InputBindings::new(Config::open(Paths::under(dir.path()), Timers::manual()));
    let bindings = open();
    let changes = Arc::new(Mutex::new(Vec::new()));
    bindings.config.changes().subscribe({ let changes = changes.clone(); move |setting: &Setting| changes.lock().unwrap().push(setting.clone()) }).forever();
    bindings.config.set_input_bindings(json!({
        "schema": 1, "future": 1, "keyboard": { "playback.warp": ["key:w"], "playback.mute": [" KEY:M ", "key:launch (0)"] }, "gamepad": {},
    }));
    assert_eq!(bindings.for_action(Device::Keyboard, Action::Mute), [key('m').into()]);
    bindings.set(Device::Keyboard, Action::Stats, &[key('m').into()]);
    assert_eq!(*changes.lock().unwrap(), [Setting::InputBindings, Setting::InputBindings]);
    drop(bindings);

    let saved = open().config.input_bindings();
    assert_eq!(saved["future"], 1);
    assert_eq!(saved["keyboard"], json!({ "playback.warp": ["key:w"], "playback.mute": ["key:launch (0)"], "playback.stats": ["key:m"] }));
}

#[test]
fn labels_are_for_people() {
    let label = |name: &str| Binding::from_name(name).unwrap().label();
    assert_eq!(label("key:shift+i"), "Shift + I");
    assert_eq!(label("key:ctrl++"), "Ctrl + +");
    assert_eq!(label("key:+"), "+");
    assert_eq!(label("key:volume up"), "Volume up");
    assert_eq!(label("gamepad:left_stick_button"), "Left stick button");
}
