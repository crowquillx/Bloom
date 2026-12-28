//! Questions that hold everything else until they are answered.

use super::Ui;
use super::button::{Button, Variant};
use crate::app::Bloom;
use crate::nav::Row;
use rune::{El, TextEdit, Tx, col, el, row, text_input};
use std::rc::Rc;

type Answer = Rc<dyn Fn(&mut Bloom, &str, &mut Tx)>;

pub struct Dialog {
    pub title: String,
    pub message: String,
    /// A name to enter. The answer gets its text, trimmed.
    pub field: Option<(String, TextEdit)>,
    /// Empty text is an answer too.
    pub optional: bool,
    pub secret: bool,
    /// A title to rate. There is nothing to confirm; each choice counts at once.
    pub rates: Option<usize>,
    /// Only something to read.
    pub note: bool,
    pub confirm: String,
    pub cancel: &'static str,
    pub destructive: bool,
    pub answer: Answer,
    /// Takes focus back when the dialog closes.
    pub opener: String,
}

impl Dialog {
    pub fn confirm(title: impl Into<String>, message: impl Into<String>, confirm: impl Into<String>, opener: &str, answer: impl Fn(&mut Bloom, &mut Tx) + 'static) -> Self {
        Self { title: title.into(), message: message.into(), field: None, optional: false, secret: false, rates: None, note: false, confirm: confirm.into(), cancel: "Cancel", destructive: false,
            answer: Rc::new(move |s, _, tx| answer(s, tx)), opener: opener.into() }
    }

    pub fn prompt(title: impl Into<String>, label: impl Into<String>, text: &str, confirm: impl Into<String>, opener: &str, answer: impl Fn(&mut Bloom, &str, &mut Tx) + 'static) -> Self {
        Self { title: title.into(), message: String::new(), field: Some((label.into(), TextEdit::new(text))), optional: false, secret: false, rates: None, note: false, confirm: confirm.into(), cancel: "Cancel", destructive: false,
            answer: Rc::new(answer), opener: opener.into() }
    }

    pub fn rating(title: usize, opener: &str) -> Self { Self { rates: Some(title), ..Self::confirm("Your rating", "", "Done", opener, |_, _| {}) } }

    /// Words that do not fit where they came from.
    pub fn note(title: impl Into<String>, message: impl Into<String>, opener: &str) -> Self { Self { note: true, ..Self::confirm(title, message, "Close", opener, |_, _| {}) } }

    /// Names the way out.
    pub fn cancel(mut self, text: &'static str) -> Self { self.cancel = text; self }
    pub fn may_be_empty(mut self) -> Self { self.optional = true; self }
    /// Hides what is typed.
    pub fn secret(mut self) -> Self { self.secret = true; self }
    pub fn destructive(mut self) -> Self { self.destructive = true; self }

    fn ready(&self) -> bool { self.optional || self.field.as_ref().is_none_or(|(_, edit)| !edit.text.trim().is_empty()) }

    pub fn rows(&self, app: &Bloom) -> Vec<Row> {
        if let Some(title) = self.rates { return vec![Row::new("rating", super::rating::keys(app, title)), Row::new("dialog-actions", ["dialog-confirm".to_owned()])]; }
        let field = self.field.iter().map(|_| Row::new("dialog-field", ["dialog-field".to_owned()]));
        let confirm = self.ready().then(|| "dialog-confirm".to_owned());
        let board = if self.field.is_some() && !app.is_desktop() { super::keyboard::rows() } else { Vec::new() };
        field.chain(board).chain([Row::new("dialog-actions", confirm.into_iter().chain((!self.note).then(|| "dialog-cancel".to_owned())))]).collect()
    }

    /// Focus starts on Cancel where the answer cannot be taken back.
    pub fn first(&self, app: &Bloom) -> String {
        if let Some(title) = self.rates { return super::rating::first(app, title); }
        if self.field.is_some() { if app.is_desktop() { "dialog-field" } else { super::keyboard::FIRST } } else if self.destructive { "dialog-cancel" } else { "dialog-confirm" }.into()
    }

    pub fn view(&self, app: &Bloom, u: &Ui) -> El {
        let (c, m) = (&u.c, &u.m);
        let accept = |s: &mut Bloom, tx: &mut Tx| {
            let Some(dialog) = &s.dialog else { return };
            if !dialog.ready() { return; }
            let (answer, text) = (dialog.answer.clone(), dialog.field.as_ref().map(|(_, edit)| edit.text.trim().to_owned()).unwrap_or_default());
            s.close_dialog(tx);
            answer(s, &text, tx);
        };
        let mut body = col().w_full().gap(m.space_m).child(u.header(self.title.as_str()).wrap().w_full());
        if self.note {
            // Longer than the window, it scrolls.
            let offsets = app.shelf_offsets.clone();
            let room = m.window.1 - 2.0 * m.dialog_pad - m.header * 5.0 - m.button_m;
            body = body.child(col().key("dialog-note").w_full().max_h(room).scroll(rune::ScrollSpec::default()).on_scroll_offset(move |at| { offsets.borrow_mut().insert("dialog-note".into(), at.offset[1]); }).child(u.prose(self.message.as_str()).w_full()));
        } else if !self.message.is_empty() { body = body.child(u.prose(self.message.as_str()).w_full()); }
        if let Some((label, edit)) = &self.field {
            let mut input = text_input(edit, u.body_style()).key("dialog-field").label(label.as_str()).single_line().grow(1.0).color(c.text).caret(c.accent, c.selected)
                .placeholder(label.as_str(), c.text_3).no_focus_ring().on_submit(accept).on_focus_change(|s: &mut Bloom, on, _| s.on_focus("dialog-field", on))
                .on_edit(|s: &mut Bloom| match &mut s.dialog {
                    Some(Self { field: Some((_, edit)), .. }) => edit,
                    // An edit that arrives after the dialog closed.
                    _ => s.edits.entry("dialog-field".into()).or_insert_with(|| TextEdit::new("")),
                });
            if self.secret { input = input.secure(); }
            body = body.child(row().w_full().h(m.button_l).center_y().px(m.space_m).radius(m.radius_control).fill(c.fill)
                .border(if edit.focused { m.ring_w * 0.7 } else { 1.0 }, if edit.focused { c.ring } else { c.border_strong }).child(input));
        }
        if self.field.is_some() && !m.is_desktop() { body = body.child(super::keyboard::view(app, u, m.px(1000.0) - 2.0 * m.dialog_pad)); }
        if let Some(title) = self.rates {
            body = body.child(u.body(app.library.titles[title].name.as_str()).color(c.text_2)).child(super::rating::control(app, u, title));
        }
        let confirm = Button::new("dialog-confirm", &self.confirm).variant(if self.destructive { Variant::Destructive } else { Variant::Primary }).enabled(self.ready()).build(u, accept);
        let cancel = Button::new("dialog-cancel", self.cancel).build(u, |s: &mut Bloom, tx: &mut Tx| s.close_dialog(tx));
        let panel = col().key("dialog").role("dialog").label(self.title.as_str()).hit().w(m.px(if m.is_desktop() { if self.note { 640.0 } else { 420.0 } } else if self.note { 1300.0 } else if self.field.is_some() { 1000.0 } else { 900.0 })).px(m.dialog_pad).py(m.dialog_pad)
            .gap(m.space_l).radius(m.radius_dialog).fill(c.dialog).border(1.0, c.border).shadow(m.px(12.0), m.px(48.0), c.shadow)
            .child(body).child(row().w_full().justify_end().gap(m.control_gap).child(confirm).children((self.rates.is_none() && !self.note).then_some(cancel)));
        row().key("dialog-veil").absolute(0.0, 0.0).w_full().h_full().center().fill(c.scrim).hit()
            .on_press_tx(|s: &mut Bloom, tx: &mut Tx| s.close_dialog(tx)).child(el().child(panel))
    }
}
