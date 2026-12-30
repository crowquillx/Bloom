//! Settings rows: a name, what it does, and one control. Each row takes focus as a whole, so a pad
//! moves through a page one setting at a time.

use super::Ui;
use super::menu::{At, Item, Menu};
use crate::app::Bloom;
use crate::icons;
use crate::nav::Row;
use bloom_config::Config;
use rune::{Drag, El, Phase, TextEdit, Tx, col, el, row, spacer, text_input};
use std::rc::Rc;

/// Moves by milliseconds, so it gets faster while a key is held.
pub const DELAY: &str = "play-delay";

type Set<T> = Rc<dyn Fn(&mut Bloom, T, &mut Tx)>;

pub enum Control {
    Toggle { on: bool, set: Set<bool> },
    Choice { options: Vec<String>, at: Option<usize>, set: Set<usize> },
    /// A range. On a TV, Confirm starts adjusting and Left and Right change it.
    Number { value: i32, min: i32, max: i32, step: i32, shown: String, set: Set<i32> },
    Text { value: String, hint: &'static str, secret: bool, set: Set<String> },
    Button { label: String, run: Rc<dyn Fn(&mut Bloom, &mut Tx)> },
    /// Something to read; it takes no focus.
    Info(String),
}

pub struct Entry { pub id: String, pub title: String, pub help: String, pub control: Control, pub enabled: bool }

pub struct Group { pub title: String, pub note: String, pub entries: Vec<Entry> }

/// Builds a page from the current settings. It is rebuilt on every frame, so rows that depend on
/// another setting come and go by themselves.
pub struct Form<'a> { pub config: &'a Config, pub groups: Vec<Group> }

impl<'a> Form<'a> {
    pub fn new(config: &'a Config) -> Self { Self { config, groups: Vec::new() } }

    pub fn group(&mut self, title: &str) -> &mut Self {
        self.groups.push(Group { title: title.into(), note: String::new(), entries: Vec::new() });
        self
    }

    /// A line under the group's title.
    pub fn note(&mut self, note: &str) -> &mut Self {
        if let Some(group) = self.groups.last_mut() { group.note = note.into(); }
        self
    }

    pub fn add(&mut self, id: impl Into<String>, title: impl Into<String>, help: impl Into<String>, control: Control) -> &mut Self {
        if self.groups.is_empty() { self.group(""); }
        let entry = Entry { id: id.into(), title: title.into(), help: help.into(), control, enabled: true };
        if let Some(group) = self.groups.last_mut() { group.entries.push(entry); }
        self
    }

    /// Greys out the row just added.
    pub fn enabled(&mut self, on: bool) -> &mut Self {
        if let Some(entry) = self.groups.last_mut().and_then(|group| group.entries.last_mut()) { entry.enabled = on; }
        self
    }

    pub fn toggle(&mut self, id: &str, title: &str, help: &str, get: fn(&Config) -> bool, set: fn(&Config, bool)) -> &mut Self {
        let on = get(self.config);
        self.add(id, title, help, Control::Toggle { on, set: Rc::new(move |s, on, _| set(&s.config, on)) })
    }

    pub fn choice<T: PartialEq + Clone + 'static>(
        &mut self, id: impl Into<String>, title: &str, help: &str, options: Vec<(String, T)>, current: T, set: impl Fn(&Config, T) + 'static,
    ) -> &mut Self {
        let at = options.iter().position(|option| option.1 == current);
        let (options, values): (Vec<String>, Vec<T>) = options.into_iter().unzip();
        self.add(id, title, help, Control::Choice { options, at, set: Rc::new(move |s, at, _| set(&s.config, values[at].clone())) })
    }

    /// `unit` turns the value into its label.
    pub fn number(
        &mut self, id: &str, title: &str, help: &str, (min, max, step): (i32, i32, i32), value: i32, unit: impl Fn(i32) -> String,
        set: impl Fn(&Config, i32) + 'static,
    ) -> &mut Self {
        self.add(id, title, help, Control::Number { value, min, max, step, shown: unit(value), set: Rc::new(move |s, value, _| set(&s.config, value)) })
    }

    pub fn text(&mut self, id: &str, title: &str, help: &str, hint: &'static str, secret: bool, get: fn(&Config) -> String, set: fn(&Config, &str)) -> &mut Self {
        let value = get(self.config);
        self.add(id, title, help, Control::Text { value, hint, secret, set: Rc::new(move |s, text: String, _| set(&s.config, &text)) })
    }

    pub fn button(&mut self, id: impl Into<String>, title: impl Into<String>, help: impl Into<String>, label: impl Into<String>, run: impl Fn(&mut Bloom, &mut Tx) + 'static) -> &mut Self {
        self.add(id, title, help, Control::Button { label: label.into(), run: Rc::new(run) })
    }

    pub fn info(&mut self, id: &str, title: &str, value: impl Into<String>) -> &mut Self { self.add(id, title, "", Control::Info(value.into())) }

    pub fn len(&self) -> usize { self.groups.iter().map(|group| group.entries.len()).sum() }

    pub fn rows(&self) -> Vec<Row> {
        self.groups.iter().flat_map(|group| &group.entries).filter(|entry| entry.takes_focus()).map(|entry| Row::new(&entry.id, [entry.id.clone()])).collect()
    }

    /// The row being changed with Left and Right, moved one step.
    pub fn nudge(&self, id: &str, up: bool, steps: i32) -> Option<(Set<i32>, i32)> {
        self.groups.iter().flat_map(|group| &group.entries).find(|entry| entry.id == id).and_then(|entry| match &entry.control {
            Control::Number { value, min, max, step, set, .. } => {
                // Keys may take a delay further than its slider, which would be too coarse.
                let (min, max) = if id == DELAY { (-600_000, 600_000) } else { (*min, *max) };
                Some((set.clone(), (value + if up { step * steps } else { -step * steps }).clamp(min, max)))
            }
            _ => None,
        })
    }

    pub fn view(&self, app: &Bloom, u: &Ui) -> El {
        let m = &u.m;
        col().w_full().gap(m.space_xl).children(self.groups.iter().enumerate().map(|(i, group)| {
            let mut block = col().key(format!("group-{i}")).w_full().gap(m.space_s);
            if !group.title.is_empty() { block = block.child(u.title(group.title.as_str()).role("heading").px(m.space_m)); }
            if !group.note.is_empty() { block = block.child(u.small(group.note.as_str()).color(u.c.text_3).wrap().w_full().px(m.space_m).pb(m.space_s)); }
            block.children(group.entries.iter().map(|entry| entry.view(app, u)))
        }))
    }
}

impl Entry {
    fn takes_focus(&self) -> bool { self.enabled && !matches!(self.control, Control::Info(_)) }

    fn view(&self, app: &Bloom, u: &Ui) -> El {
        let (c, m) = (&u.c, &u.m);
        let id = self.id.clone();
        let focused = app.focused == id;
        let mut copy = col().grow(1.0).shrink().min_w(0.0).gap(m.px(4.0).min(4.0)).child(u.strong(self.title.as_str()));
        if !self.help.is_empty() { copy = copy.child(u.small(self.help.as_str()).color(c.text_3).wrap().w_full()); }
        let line = row().w_full().center_y().gap(m.space_l).min_h(m.button_l).px(m.space_m).py(m.space_m * 0.75).radius(m.radius_control).child(copy).child(self.control(app, u));
        if matches!(self.control, Control::Info(_)) { return line.key(id); }
        if let Control::Text { .. } = self.control { return line.fill(if focused { c.fill } else { c.fill.alpha(0.0) }); }

        let watch = id.clone();
        let mut line = line.key(id.clone()).label(self.title.as_str()).hover_fill(c.fill).fill(if focused && !m.is_desktop() { c.fill } else { c.fill.alpha(0.0) });
        // Rune opens a "combobox" on Down, which has to move to the next row here.
        line = match &self.control {
            Control::Toggle { on, .. } => line.role("switch").checked(*on),
            Control::Number { shown, .. } => line.role("slider").label(format!("{}, {shown}", self.title)),
            Control::Choice { options, at, .. } => line.role("button").label(format!("{}, {}", self.title, at.map_or("", |at| options[at].as_str()))),
            _ => line.role("button"),
        };
        line = u.ring(line.focusable(self.enabled), m.radius_control).press_on_return().on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on));
        if !self.enabled { return line.disabled(true).opacity(crate::theme::DISABLED_OPACITY); }
        // The player's settings, and the keys someone chooses in Settings.
        line = crate::input::hears_volume_keys(line.cursor(rune::Cursor::Pointer));
        match &self.control {
            Control::Toggle { on, set } => {
                let (on, set) = (*on, set.clone());
                line.on_press_tx(move |s: &mut Bloom, tx: &mut Tx| set(s, !on, tx))
            }
            Control::Choice { options, at, set } => {
                let (title, options, at, set) = (self.title.clone(), options.clone(), *at, set.clone());
                line.on_press_tx(move |s: &mut Bloom, tx: &mut Tx| {
                    let items = options.iter().enumerate().map(|(i, label)| {
                        let set = set.clone();
                        Item::new(label, move |s: &mut Bloom, tx: &mut Tx| set(s, i, tx)).checked(at == Some(i))
                    }).collect();
                    s.open_menu(Menu { title: title.clone(), at: At::Below(format!("{id}-value")), items, opener: id.clone() }, tx);
                })
            }
            Control::Number { .. } => line.on_press_tx(move |s: &mut Bloom, _: &mut Tx| s.adjusting = if s.adjusting.is_some() { None } else { Some(id.clone()) }),
            Control::Button { run, .. } => {
                let run = run.clone();
                line.on_press_tx(move |s: &mut Bloom, tx: &mut Tx| run(s, tx))
            }
            Control::Text { .. } | Control::Info(_) => line,
        }
    }

    fn control(&self, app: &Bloom, u: &Ui) -> El {
        let (c, m) = (&u.c, &u.m);
        let adjusting = app.adjusting.as_ref() == Some(&self.id);
        match &self.control {
            Control::Toggle { on, .. } => switch(u, *on),
            Control::Choice { options, at, .. } => row().key(format!("{}-value", self.id)).center_y().gap(m.space_s).max_w(m.px(if m.is_desktop() { 260.0 } else { 640.0 }))
                .child(u.body(at.map_or("Not set", |at| options[at].as_str())).color(c.text_2).truncate()).child(u.icon(icons::EXPAND_MORE, m.icon, c.text_3)),
            Control::Number { value, min, max, step, shown, set } => {
                let at = ((*value - min) as f32 / (max - min).max(1) as f32).clamp(0.0, 1.0);
                let arrow = |glyph, on: bool| u.icon(glyph, m.icon, if adjusting { if on { c.accent } else { c.text_disabled } } else { c.text.alpha(0.0) });
                row().center_y().gap(m.space_s).child(arrow(icons::CHEVRON_LEFT, value > min))
                    .child(slider(u, &self.id, at, adjusting, (*min, *max, *step), set.clone())).child(arrow(icons::CHEVRON_RIGHT, value < max))
                    .child(row().w(m.px(if m.is_desktop() { 76.0 } else { 150.0 })).justify_end().child(u.body(shown.as_str()).color(if adjusting { c.text } else { c.text_2 }).nowrap()))
            }
            Control::Text { value, hint, secret, set } => field(app, u, &self.id, &self.title, value, hint, *secret, set.clone()),
            Control::Button { label, .. } => row().center_y().gap(m.space_s).child(u.body(label.as_str()).color(c.accent).nowrap()).child(u.icon(icons::CHEVRON_RIGHT, m.icon, c.text_3)),
            Control::Info(value) => u.body(value.as_str()).color(c.text_2).selectable(true),
        }
    }
}

pub fn switch(u: &Ui, on: bool) -> El {
    let c = &u.c;
    let h = (u.m.body * 1.6).round();
    let w = (h * 1.75).round();
    let mut knob = el().key("knob").size(h - 6.0, h - 6.0).radius(h).fill(if on { c.base } else { c.text_2 }).absolute(if on { w - h + 3.0 } else { 3.0 }, 3.0);
    if u.animate { knob = knob.motion(rune::Spring::new(0.2, 0.0)); }
    el().size(w, h).radius(h / 2.0).fill(if on { c.accent } else { c.fill_press }).child(knob)
}

fn slider(u: &Ui, id: &str, at: f32, active: bool, (min, max, step): (i32, i32, i32), set: Set<i32>) -> El {
    let (c, m) = (&u.c, &u.m);
    let (w, h) = (m.px(if m.is_desktop() { 160.0 } else { 300.0 }), m.button_s);
    let (bar, knob) = (m.progress_h, (m.body * 0.8).round());
    let paint = if active { c.accent } else { c.text_2 };
    el().key(format!("{id}-slider")).size(w, h).cursor(rune::Cursor::Pointer)
        .child(el().absolute(0.0, (h - bar) / 2.0).size(w, bar).radius(bar).fill(c.track))
        .child(el().absolute(0.0, (h - bar) / 2.0).size((w * at).round(), bar).radius(bar).fill(paint))
        .child(el().absolute(((w - knob) * at).round(), (h - knob) / 2.0).size(knob, knob).radius(knob).fill(if active { c.accent } else { c.text }))
        .on_drag(move |s: &mut Bloom, drag: &mut Drag, tx: &mut Tx| {
            if drag.phase == Phase::Up { return; }
            let wanted = min as f32 + (drag.x / drag.w.max(1.0)).clamp(0.0, 1.0) * (max - min) as f32;
            set(s, (min + ((wanted - min as f32) / step as f32).round() as i32 * step).clamp(min, max), tx);
        })
}

/// Text on a TV: it shows what was entered, and Confirm opens a keyboard for it. `frame` is its box.
#[allow(clippy::too_many_arguments)]
pub fn typed(app: &Bloom, u: &Ui, id: &str, label: &str, value: &str, hint: &str, secret: bool, frame: El, set: impl Fn(&mut Bloom, &str, &mut Tx) + Clone + 'static) -> El {
    let (c, m) = (&u.c, &u.m);
    let shown = if secret { "•".repeat(value.chars().count().min(24)) } else { value.to_owned() };
    let text = if shown.is_empty() { u.body(hint).color(c.text_3) } else { u.body(shown) };
    let (key, watch, value, name) = (id.to_owned(), id.to_owned(), value.to_owned(), label.to_owned());
    let on = app.focused == id;
    u.ring(frame.key(id).role("button").label(label).focusable(true).border(1.0, if on { c.indicator } else { c.border_strong }).child(text.truncate()), m.radius_control).press_on_return()
        .cursor(rune::Cursor::Pointer).on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on)).on_press_tx(move |s: &mut Bloom, tx: &mut Tx| {
            let mut dialog = super::dialog::Dialog::prompt(name.as_str(), name.as_str(), &value, "Done", &key, set.clone()).may_be_empty();
            if secret { dialog = dialog.secret(); }
            s.open_dialog(dialog, tx);
        })
}

/// Saved when it is submitted and when focus leaves it.
#[allow(clippy::too_many_arguments)]
fn field(app: &Bloom, u: &Ui, id: &str, label: &str, value: &str, hint: &'static str, secret: bool, set: Set<String>) -> El {
    let (c, m) = (&u.c, &u.m);
    if !m.is_desktop() {
        let frame = row().w(m.px(760.0)).h(m.button_m).center_y().px(m.space_m).radius(m.radius_control).fill(c.fill);
        return typed(app, u, id, label, value, hint, secret, frame, move |s, text, tx| set(s, text.to_owned(), tx));
    }
    let saved = TextEdit::new(value);
    let edit = app.edits.get(id).unwrap_or(&saved);
    let (name, initial, watch, submit) = (id.to_owned(), value.to_owned(), id.to_owned(), id.to_owned());
    let store = set.clone();
    let mut input = text_input(edit, u.body_style()).key(id).label(label).single_line().grow(1.0).color(c.text).caret(c.accent, c.selected)
        .placeholder(hint, c.text_3).no_focus_ring()
        .on_edit(move |s: &mut Bloom| s.edits.entry(name.clone()).or_insert_with(|| TextEdit::new(&initial)))
        .on_submit(move |s: &mut Bloom, tx: &mut Tx| {
            if let Some(edit) = s.edits.get(&submit) { let text = edit.text.trim().to_owned(); set(s, text, tx); }
        })
        .on_focus_change(move |s: &mut Bloom, on, tx: &mut Tx| {
            s.on_focus(&watch, on);
            if !on && let Some(edit) = s.edits.remove(&watch) { store(s, edit.text.trim().to_owned(), tx); }
        });
    if secret { input = input.secure(); }
    let on = app.focused == id;
    row().w(m.px(if m.is_desktop() { 300.0 } else { 760.0 })).h(m.button_m).center_y().px(m.space_m).radius(m.radius_control).fill(c.fill)
        .border(if on { m.ring_w * 0.7 } else { 1.0 }, if on { c.ring } else { c.border_strong }).child(input).child(spacer().w(0.0))
}
