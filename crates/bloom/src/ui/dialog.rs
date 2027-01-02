//! Questions that hold everything else until they are answered.

use super::Ui;
use super::button::{Button, Variant};
use crate::app::Bloom;
use crate::id::Id;
use crate::library::Title;
use crate::nav::Row;
use rune::{El, TextEdit, Tx, col, el, row, text_input};
use std::rc::Rc;

type Answer = Rc<dyn Fn(&mut Bloom, &str, &mut Tx)>;

/// What a dialog wants of the viewer.
#[allow(clippy::large_enum_variant, reason = "there is only ever one")]
pub enum Kind {
    /// Yes or no. Focus starts on `cancel`, which names the way out, where the answer cannot be taken back.
    Confirm { cancel: &'static str, destructive: bool },
    /// Some text. The answer gets it trimmed, and may be empty only where it is `optional`.
    Prompt { label: String, text: TextEdit, optional: bool, secret: bool },
    /// A title to rate. There is nothing to confirm; each choice counts at once.
    Rating(Id<Title>),
    /// Only something to read.
    Note,
}

pub struct Dialog {
    pub title: String,
    pub message: String,
    pub kind: Kind,
    /// The button that answers or, where nothing is asked, closes.
    pub confirm: String,
    pub answer: Answer,
    /// Takes focus back when the dialog closes.
    pub opener: String,
}

impl Dialog {
    pub fn confirm(title: impl Into<String>, message: impl Into<String>, confirm: impl Into<String>, opener: &str, answer: impl Fn(&mut Bloom, &mut Tx) + 'static) -> Self {
        Self { title: title.into(), message: message.into(), kind: Kind::Confirm { cancel: "Cancel", destructive: false }, confirm: confirm.into(), answer: Rc::new(move |s, _, tx| answer(s, tx)), opener: opener.into() }
    }

    pub fn prompt(title: impl Into<String>, label: impl Into<String>, text: &str, confirm: impl Into<String>, opener: &str, answer: impl Fn(&mut Bloom, &str, &mut Tx) + 'static) -> Self {
        Self { title: title.into(), message: String::new(), kind: Kind::Prompt { label: label.into(), text: TextEdit::new(text), optional: false, secret: false }, confirm: confirm.into(), answer: Rc::new(answer), opener: opener.into() }
    }

    pub fn rating(title: Id<Title>, opener: &str) -> Self { Self { kind: Kind::Rating(title), ..Self::confirm("Your rating", "", "Done", opener, |_, _| {}) } }

    /// Words that do not fit where they came from.
    pub fn note(title: impl Into<String>, message: impl Into<String>, opener: &str) -> Self { Self { kind: Kind::Note, ..Self::confirm(title, message, "Close", opener, |_, _| {}) } }

    /// Names the way out of a question.
    pub fn cancel(mut self, name: &'static str) -> Self { if let Kind::Confirm { cancel, .. } = &mut self.kind { *cancel = name; } self }
    pub fn destructive(mut self) -> Self { if let Kind::Confirm { destructive, .. } = &mut self.kind { *destructive = true; } self }
    pub fn may_be_empty(mut self) -> Self { if let Kind::Prompt { optional, .. } = &mut self.kind { *optional = true; } self }
    /// Hides what is typed.
    pub fn secret(mut self) -> Self { if let Kind::Prompt { secret, .. } = &mut self.kind { *secret = true; } self }

    /// The text being typed into a prompt.
    pub fn field(&mut self) -> Option<&mut TextEdit> { if let Kind::Prompt { text, .. } = &mut self.kind { Some(text) } else { None } }
    pub fn is_prompt(&self) -> bool { matches!(self.kind, Kind::Prompt { .. }) }
    pub fn is_note(&self) -> bool { matches!(self.kind, Kind::Note) }
    pub fn is_destructive(&self) -> bool { matches!(self.kind, Kind::Confirm { destructive: true, .. }) }

    fn ready(&self) -> bool { !matches!(&self.kind, Kind::Prompt { text, optional: false, .. } if text.text.trim().is_empty()) }

    pub fn rows(&self, app: &Bloom) -> Vec<Row> {
        let confirm = self.ready().then_some("dialog-confirm");
        let actions = |cancel: Option<&str>| Row::new("dialog-actions", confirm.into_iter().chain(cancel).map(str::to_owned));
        match self.kind {
            Kind::Confirm { .. } => vec![actions(Some("dialog-cancel"))],
            Kind::Prompt { .. } => {
                let board = if app.is_desktop() { Vec::new() } else { super::keyboard::rows() };
                std::iter::once(Row::new("dialog-field", ["dialog-field".to_owned()])).chain(board).chain([actions(Some("dialog-cancel"))]).collect()
            }
            Kind::Rating(title) => vec![Row::new("rating", super::rating::keys(app, title)), actions(None)],
            Kind::Note => vec![actions(None)],
        }
    }

    pub fn first(&self, app: &Bloom) -> String {
        match self.kind {
            Kind::Prompt { .. } => if app.is_desktop() { "dialog-field" } else { super::keyboard::FIRST },
            Kind::Rating(title) => return super::rating::first(app, title),
            Kind::Confirm { destructive: true, .. } => "dialog-cancel",
            Kind::Confirm { .. } | Kind::Note => "dialog-confirm",
        }.into()
    }

    pub fn view(&self, app: &Bloom, u: &Ui) -> El {
        let (c, m) = (&u.c, &u.m);
        let accept = |s: &mut Bloom, tx: &mut Tx| {
            let Some(dialog) = &s.dialog else { return };
            if !dialog.ready() { return; }
            let (answer, text) = (dialog.answer.clone(), if let Kind::Prompt { text, .. } = &dialog.kind { text.text.trim().to_owned() } else { String::new() });
            s.close_dialog(tx);
            answer(s, &text, tx);
        };
        let mut body = col().w_full().gap(m.space_m).child(u.header(self.title.as_str()).wrap().w_full());
        if self.is_note() {
            // Longer than the window, it scrolls.
            let offsets = app.shelf_offsets.clone();
            let room = m.window.1 - 2.0 * m.dialog_pad - m.header * 5.0 - m.button_m;
            body = body.child(col().key("dialog-note").w_full().max_h(room).scroll(rune::ScrollSpec::default()).on_scroll_offset(move |at| { offsets.borrow_mut().insert("dialog-note".into(), at.offset[1]); }).child(u.prose(self.message.as_str()).w_full()));
        } else if !self.message.is_empty() { body = body.child(u.prose(self.message.as_str()).w_full()); }
        let mut cancel = Some("Cancel");
        // On a desk, and on a couch, where a line is read from further away.
        let mut widths = (420.0, 900.0);
        match &self.kind {
            Kind::Confirm { cancel: name, .. } => cancel = Some(name),
            Kind::Prompt { label, text: edit, secret, .. } => {
                widths.1 = 1000.0;
                let mut input = text_input(edit, u.body_style()).key("dialog-field").label(label.as_str()).single_line().grow(1.0).color(c.text).caret(c.accent, c.selected)
                    .placeholder(label.as_str(), c.text_3).no_focus_ring().on_submit(accept).on_focus_change(|s: &mut Bloom, on, _| s.on_focus("dialog-field", on))
                    .on_edit(|s: &mut Bloom| match s.visit.dialog.as_mut().and_then(Self::field) {
                        Some(edit) => edit,
                        // An edit that arrives after the dialog closed.
                        None => s.visit.edits.entry("dialog-field".into()).or_insert_with(|| TextEdit::new("")),
                    });
                if *secret { input = input.secure(); }
                body = body.child(row().w_full().h(m.button_l).center_y().px(m.space_m).radius(m.radius_control).fill(c.fill)
                    .border(if edit.focused { m.ring_w * 0.7 } else { 1.0 }, if edit.focused { c.ring } else { c.border_strong }).child(input));
                if !m.is_desktop() { body = body.child(super::keyboard::view(app, u, m.px(widths.1) - 2.0 * m.dialog_pad)); }
            }
            Kind::Rating(title) => {
                cancel = None;
                body = body.child(u.body(app.library.titles[*title].name.as_str()).color(c.text_2)).child(super::rating::control(app, u, *title));
            }
            Kind::Note => (cancel, widths) = (None, (640.0, 1300.0)),
        }
        let confirm = Button::new("dialog-confirm", &self.confirm).variant(if self.is_destructive() { Variant::Destructive } else { Variant::Primary }).enabled(self.ready()).build(u, accept);
        let cancel = cancel.map(|name| Button::new("dialog-cancel", name).build(u, |s: &mut Bloom, tx: &mut Tx| s.close_dialog(tx)));
        let panel = col().key("dialog").role("dialog").label(self.title.as_str()).hit().w(m.px(if m.is_desktop() { widths.0 } else { widths.1 })).px(m.dialog_pad).py(m.dialog_pad)
            .gap(m.space_l).radius(m.radius_dialog).fill(c.dialog).border(1.0, c.border).shadow(m.px(12.0), m.px(48.0), c.shadow)
            .child(body).child(row().w_full().justify_end().gap(m.control_gap).child(confirm).children(cancel));
        row().key("dialog-veil").absolute(0.0, 0.0).w_full().h_full().center().fill(c.scrim).hit()
            .on_press_tx(|s: &mut Bloom, tx: &mut Tx| s.close_dialog(tx)).child(el().child(panel))
    }
}
