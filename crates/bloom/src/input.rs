//! Between the window's keys and the ones Bloom saves in its key bindings.

use bloom_config::input::{InputBindings, InputContext, Key as Saved, KeyPress, Modifiers};
use rune::{Key, KeyEvent};

/// `None` for a lone modifier and for keys that cannot be bound.
pub fn from_window(ev: &KeyEvent) -> Option<KeyPress> {
    let mut modifiers = Modifiers { ctrl: ev.mods.ctrl || ev.mods.cmd, alt: ev.mods.alt, shift: ev.mods.shift, meta: ev.mods.logo };
    let key = match &ev.key {
        Key::Text(text) => {
            let mut chars = text.chars();
            let (Some(char), None) = (chars.next(), chars.next()) else { return None };
            // Shift made a symbol of its own, such as "+".
            if !char.is_alphabetic() { modifiers.shift = false; }
            Saved::from_char(char)
        }
        Key::Command(char) => { modifiers.ctrl = true; Saved::from_char(*char) }
        Key::Function(number) => Saved::F(*number),
        other => PAIRS.iter().find(|(window, _)| window == other).map(|(_, saved)| *saved)?,
    };
    Some(KeyPress::new(key, modifiers))
}

/// The key that a rebound one stands for while browsing. `None` where it is that key itself.
pub fn meant(config: &bloom_config::Config, ev: &KeyEvent) -> Option<KeyEvent> {
    let press = from_window(ev)?;
    let action = InputBindings::new(config.clone()).action_for_key(press, InputContext::Navigation)?;
    let key = action.navigation_key().and_then(to_window)?;
    // The window's own way to press Return, which it also does for Space.
    let same = key == ev.key || key == Key::Enter && matches!(press.key, Saved::Space | Saved::Return);
    (!same).then(|| KeyEvent { key, mods: rune::Mods::default() })
}

pub fn to_window(key: Saved) -> Option<Key> {
    if key == Saved::Return { return Some(Key::Enter); }
    PAIRS.iter().find(|(_, saved)| *saved == key).map(|(window, _)| window.clone())
}

const PAIRS: &[(Key, Saved)] = &[
    (Key::Enter, Saved::Enter), (Key::Escape, Saved::Escape), (Key::Backspace, Saved::Backspace), (Key::Delete, Saved::Delete), (Key::Tab, Saved::Tab),
    (Key::Left, Saved::Left), (Key::Right, Saved::Right), (Key::Up, Saved::Up), (Key::Down, Saved::Down), (Key::Home, Saved::Home), (Key::End, Saved::End),
    (Key::PageUp, Saved::PageUp), (Key::PageDown, Saved::PageDown), (Key::ContextMenu, Saved::Menu),
];

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    #[test]
    fn a_shifted_symbol_is_its_own_key_and_a_letter_keeps_shift() {
        let shift = Mods { shift: true, ..Mods::default() };
        let read = |text: &str, mods| from_window(&KeyEvent { key: Key::Text(text.into()), mods }).map(|press| press.name());
        assert_eq!(read("+", shift).as_deref(), Some("+"));
        assert_eq!(read("I", shift).as_deref(), Some("shift+i"));
        assert_eq!(read(" ", Mods::default()).as_deref(), Some("space"));
    }
}
