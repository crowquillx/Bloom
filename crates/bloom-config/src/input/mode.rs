//! Whether the user is pointing or navigating, which decides if the cursor shows.

use super::Key;
use bloom_rt::{Notifier, Observable};

/// What the UI sounds react to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyCue { Navigate, Select, Back }

impl KeyCue {
    pub fn for_key(key: Key) -> Option<Self> {
        match key {
            Key::Left | Key::Right | Key::Up | Key::Down => Some(Self::Navigate),
            Key::Return | Key::Enter | Key::Space => Some(Self::Select),
            Key::Escape => Some(Self::Back),
            _ => None,
        }
    }
}

/// Pointing until a key is pressed, and again once the mouse, a pen or a finger moves.
#[derive(Clone)]
pub struct InputMode { pointer_active: Observable<bool> }

impl InputMode {
    pub fn new(notifier: Notifier) -> Self { Self { pointer_active: Observable::new(true, notifier) } }

    /// The cursor shows exactly while this is true.
    pub fn pointer_active(&self) -> &Observable<bool> { &self.pointer_active }

    pub fn set_pointer_active(&self, active: bool) { self.pointer_active.update_if(|value| std::mem::replace(value, active) != active); }

    /// Call on every key press, controller navigation included. Held keys repeat without a cue.
    pub fn key_pressed(&self, key: Key, repeat: bool) -> Option<KeyCue> {
        self.set_pointer_active(false);
        KeyCue::for_key(key).filter(|_| !repeat)
    }

    /// Call on pointer movement, clicks, wheel and touch.
    pub fn pointer_used(&self) { self.set_pointer_active(true); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_hide_the_pointer_and_moving_it_brings_it_back() {
        let mode = InputMode::new(Notifier::new());
        let active = || mode.pointer_active().read(|active| *active);
        assert!(active());
        assert_eq!(mode.key_pressed(Key::Left, false), Some(KeyCue::Navigate));
        assert!(!active());
        assert_eq!(mode.key_pressed(Key::Left, true), None);
        assert_eq!(mode.key_pressed(Key::Char('x'), false), None);
        assert_eq!(mode.pointer_active().version(), 1);
        mode.pointer_used();
        assert!(active());
    }
}
