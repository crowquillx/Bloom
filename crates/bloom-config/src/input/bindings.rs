//! Which keys and buttons run which action: the defaults, and the user's changes to them in
//! `settings.input_bindings`.

use super::{Action, ActionGroup, Button, InputContext, KeyPress};
use crate::config::Config;
use crate::json::{at, map};
use serde_json::{Map, Value, json};
use std::fmt;

text_enum! { Device { Keyboard = "keyboard", Gamepad = "gamepad" } }

/// A key or button something is bound to, saved as `key:shift+i` or `gamepad:dpad_up`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Binding { Key(KeyPress), Button(Button) }

impl From<KeyPress> for Binding { fn from(press: KeyPress) -> Self { Self::Key(press) } }
impl From<Button> for Binding { fn from(button: Button) -> Self { Self::Button(button) } }

impl fmt::Display for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self { Self::Key(press) => write!(f, "key:{}", press.name()), Self::Button(button) => write!(f, "gamepad:{button}") }
    }
}

impl Binding {
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim();
        match name.split_once(':')? {
            (device, key) if device.eq_ignore_ascii_case("key") => KeyPress::from_name(key).map(Self::Key),
            (device, button) if device.eq_ignore_ascii_case("gamepad") => Button::from_name(button).map(Self::Button),
            _ => None,
        }
    }

    pub fn device(&self) -> Device { match self { Self::Key(_) => Device::Keyboard, Self::Button(_) => Device::Gamepad } }

    /// For people: `Shift + I`, `Left stick button`.
    pub fn label(&self) -> String {
        let name = match self { Self::Key(press) => press.name(), Self::Button(button) => button.as_str().replace('_', " ") };
        let mut parts = Vec::new();
        let mut rest = name.as_str();
        while let Some((prefix, tail)) = rest.split_once('+').filter(|(prefix, _)| ["ctrl", "alt", "shift", "meta"].contains(prefix)) {
            parts.push(capitalized(prefix));
            rest = tail;
        }
        parts.push(capitalized(rest));
        parts.join(" + ")
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// The bindings in effect. Reads the settings each time, so a change applies at once;
/// [`crate::Setting::InputBindings`] says when. Two actions may share a binding when one is for
/// navigation and the other for playback.
#[derive(Clone)]
pub struct InputBindings { config: Config }

impl InputBindings {
    pub fn new(config: Config) -> Self { Self { config } }

    /// The action for a key. A key pressed with Shift alone also runs what the plain key runs,
    /// unless it has a meaning of its own.
    pub fn action_for_key(&self, press: KeyPress, context: InputContext) -> Option<Action> {
        let saved = self.saved(Device::Keyboard);
        action_for(&saved, press.into(), context).or_else(|| {
            let held = press.modifiers;
            if !held.shift || held.ctrl || held.alt || held.meta { return None; }
            action_for(&saved, KeyPress::from(press.key).into(), context)
        })
    }

    pub fn action_for_button(&self, button: Button, context: InputContext) -> Option<Action> {
        action_for(&self.saved(Device::Gamepad), button.into(), context)
    }

    /// Every key that does something in a context, once each, with the action it runs. For
    /// shortcuts that work wherever the focus is.
    pub fn shortcuts(&self, context: InputContext) -> Vec<(KeyPress, Action)> {
        let saved = self.saved(Device::Keyboard);
        let mut shortcuts: Vec<(KeyPress, Action)> = Vec::new();
        for (action, binding) in in_context(context).flat_map(|action| effective(&saved, action, Device::Keyboard).into_iter().map(move |binding| (action, binding))) {
            if let Some(Binding::Key(press)) = Binding::from_name(&binding) && !shortcuts.iter().any(|(known, _)| *known == press) {
                shortcuts.push((press, action));
            }
        }
        shortcuts
    }

    /// What an action is bound to, without entries this Bloom does not know.
    pub fn for_action(&self, device: Device, action: Action) -> Vec<Binding> {
        effective(&self.saved(device), action, device).iter().filter_map(|name| Binding::from_name(name)).collect()
    }

    /// The other actions a binding already runs in the same context as `action`.
    pub fn conflicts(&self, action: Action, binding: Binding) -> Vec<Action> {
        let saved = self.saved(binding.device());
        in_context(action.context()).filter(|other| *other != action && has(&saved, *other, binding)).collect()
    }

    /// Binds an action to exactly these, taking them from other actions of the same context. An
    /// empty list leaves the action unassigned. Bindings of another device are ignored.
    pub fn set(&self, device: Device, action: Action, bindings: &[Binding]) {
        let mut names = Vec::new();
        for binding in bindings.iter().filter(|binding| binding.device() == device) {
            let name = binding.to_string();
            if !names.contains(&name) { names.push(name); }
        }
        self.edit(device, |saved| {
            for other in in_context(action.context()).filter(|other| *other != action) {
                let before = effective(saved, other, device);
                let kept: Vec<_> = before.iter().filter(|name| Binding::from_name(name).is_none_or(|binding| !bindings.contains(&binding))).cloned().collect();
                if kept.len() != before.len() { saved.insert(other.as_str().to_owned(), kept.into()); }
            }
            saved.insert(action.as_str().to_owned(), names.into());
        });
    }

    /// Back to the default. Another action may have been given that binding meanwhile.
    pub fn reset(&self, device: Device, action: Action) { self.edit(device, |saved| { saved.remove(action.as_str()); }); }

    pub fn reset_group(&self, device: Device, group: ActionGroup) {
        self.edit(device, |saved| for action in Action::ALL.iter().filter(|action| action.group() == group) { saved.remove(action.as_str()); });
    }

    pub fn reset_all(&self) { self.config.set_input_bindings(json!({ "schema": 1, "keyboard": {}, "gamepad": {} })); }

    fn saved(&self, device: Device) -> Map<String, Value> { map(at(&self.config.input_bindings(), &[device.as_str()])) }

    fn edit(&self, device: Device, change: impl FnOnce(&mut Map<String, Value>)) {
        let mut all = self.config.input_bindings();
        let mut saved = map(at(&all, &[device.as_str()]));
        change(&mut saved);
        all[device.as_str()] = saved.into();
        self.config.set_input_bindings(all);
    }
}

fn in_context(context: InputContext) -> impl Iterator<Item = Action> { Action::ALL.iter().copied().filter(move |action| action.context() == context) }

/// The saved names of an action's bindings, unknown ones included so that a change keeps them.
fn effective(saved: &Map<String, Value>, action: Action, device: Device) -> Vec<String> {
    match saved.get(action.as_str()) {
        Some(names) => names.as_array().into_iter().flatten().filter_map(Value::as_str).map(|name| name.trim().to_lowercase()).filter(|name| !name.is_empty()).collect(),
        None => action.default_bindings(device).iter().map(Binding::to_string).collect(),
    }
}

fn has(saved: &Map<String, Value>, action: Action, binding: Binding) -> bool {
    effective(saved, action, binding.device()).iter().any(|name| Binding::from_name(name) == Some(binding))
}

fn action_for(saved: &Map<String, Value>, binding: Binding, context: InputContext) -> Option<Action> {
    in_context(context).find(|action| has(saved, *action, binding))
}

#[cfg(test)]
mod tests;
