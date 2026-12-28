//! The TV's own keyboard, for whatever a pad has to type: names, addresses and passwords. It types
//! into the open dialog's field.

use super::Ui;
use crate::app::Bloom;
use crate::nav::Row;
use rune::{El, TextEdit, Tx, col, row};

/// What the keys give right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layer { #[default] Lower, Upper, Symbols }

const COLUMNS: usize = 10;
const LETTERS: &str = "1234567890qwertyuiopasdfghjkl-zxcvbnm.:/";
const SYMBOLS: &str = "!@#$%^&*()_+=?;:,.<>[]{}|\\~`'\"€£¥§°¿¡«»-";
const EDITS: [&str; 5] = ["cap-shift", "cap-symbols", "cap-space", "cap-delete", "cap-clear"];

/// Where typing starts.
pub const FIRST: &str = "cap-11";

pub fn rows() -> Vec<Row> { vec![Row::grid("caps", (0..LETTERS.len()).map(|i| format!("cap-{i}")), COLUMNS), Row::new("caps-edit", EDITS.map(String::from))] }

fn letters(layer: Layer) -> Vec<char> {
    match layer {
        Layer::Lower => LETTERS.chars().collect(),
        Layer::Upper => LETTERS.to_uppercase().chars().collect(),
        Layer::Symbols => SYMBOLS.chars().collect(),
    }
}

/// Adds to the open dialog's field.
pub fn type_text(s: &mut Bloom, text: &str) {
    edit(s, |typed| typed.push_str(text));
    // As on a phone, one capital at a time.
    if s.keys == Layer::Upper { s.keys = Layer::Lower; }
}

fn edit(s: &mut Bloom, change: impl FnOnce(&mut String)) {
    let Some((_, field)) = s.dialog.as_mut().and_then(|dialog| dialog.field.as_mut()) else { return };
    let mut text = field.text.clone();
    change(&mut text);
    *field = TextEdit::new(&text);
}

pub fn view(app: &Bloom, u: &Ui, width: f32) -> El {
    let (c, m) = (&u.c, &u.m);
    let gap = m.space_s;
    let size = ((width - (COLUMNS as f32 - 1.0) * gap) / COLUMNS as f32).floor();
    let cap = |key: String, name: &str, w: f32, face: El, lit: bool, press: Box<dyn Fn(&mut Bloom)>| {
        let on = app.focused == key;
        let watch = key.clone();
        let e = row().key(key).role("button").label(name).center().size(w, m.px(72.0)).radius(m.radius_control).fill(if on { c.primary } else if lit { c.selected } else { c.fill })
            .hover_fill(c.fill_hover).cursor(rune::Cursor::Pointer).child(face.color(if on { c.on_primary } else { c.text }));
        u.ring(e.focusable(true), m.radius_control).press_on_return().on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on)).on_press_tx(move |s: &mut Bloom, _: &mut Tx| press(s))
    };
    let mut board = col().key("caps").w_full().gap(gap).role("group").label("Keyboard");
    for (line, letters) in letters(app.keys).chunks(COLUMNS).enumerate() {
        board = board.child(row().key(format!("caps-{line}")).gap(gap).children(letters.iter().enumerate().map(|(at, letter)| {
            let text = letter.to_string();
            cap(format!("cap-{}", line * COLUMNS + at), &text, size, u.title(text.as_str()), false, Box::new({ let text = text.clone(); move |s| type_text(s, &text) }))
        })));
    }
    let wide = |n: f32| (size * n + gap * (n - 1.0)).round();
    let toggle = |layer: Layer| move |s: &mut Bloom| s.keys = if s.keys == layer { Layer::Lower } else { layer };
    board.child(row().key("caps-edit").gap(gap)
        .child(cap(EDITS[0].into(), "Capital letter", wide(2.0), u.strong("Shift"), app.keys == Layer::Upper, Box::new(toggle(Layer::Upper))))
        .child(cap(EDITS[1].into(), "Symbols", wide(2.0), u.strong("#+="), app.keys == Layer::Symbols, Box::new(toggle(Layer::Symbols))))
        .child(cap(EDITS[2].into(), "Space", wide(2.0), u.strong("Space"), false, Box::new(|s| type_text(s, " "))))
        .child(cap(EDITS[3].into(), "Delete", wide(2.0), u.strong("Delete"), false, Box::new(|s| edit(s, |text| { text.pop(); }))))
        .child(cap(EDITS[4].into(), "Clear", wide(2.0), u.strong("Clear"), false, Box::new(|s| edit(s, String::clear)))))
}
