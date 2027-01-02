//! Menus: a sort list, a title's actions, a card's right-click menu. A panel on the right of a TV,
//! a popup beside the button or pointer on a desk.

use super::Ui;
use crate::app::Bloom;
use crate::icons;
use crate::nav::Row;
use rune::{Align, El, Side, Tx, col, el, row, spacer};
use std::rc::Rc;

pub type Action = Rc<dyn Fn(&mut Bloom, &mut Tx)>;

pub struct Item {
    pub label: String,
    /// A second, quieter line.
    pub detail: String,
    pub icon: Option<&'static str>, pub checked: bool, pub action: Action,
}

impl Item {
    pub fn new(label: impl Into<String>, action: impl Fn(&mut Bloom, &mut Tx) + 'static) -> Self {
        Self { label: label.into(), detail: String::new(), icon: None, checked: false, action: Rc::new(action) }
    }
    pub fn detail(mut self, detail: impl Into<String>) -> Self { self.detail = detail.into(); self }
    pub fn icon(mut self, icon: &'static str) -> Self { self.icon = Some(icon); self }
    pub fn checked(mut self, on: bool) -> Self { self.checked = on; self }
}

/// Where a desktop popup opens. A TV ignores it.
#[derive(Clone)]
pub enum At { Below(String), Pointer(f32, f32) }

pub struct Menu {
    pub title: String,
    pub at: At,
    pub items: Vec<Item>,
    /// Takes focus back when the menu closes.
    pub opener: String,
}

pub fn key(i: usize) -> String { format!("menu-{i}") }

fn item_h(u: &Ui, item: &Item) -> f32 {
    let m = &u.m;
    if m.is_desktop() { m.button_s + m.space_xs + if item.detail.is_empty() { 0.0 } else { m.caption * 1.3 } } else { m.button_l + if item.detail.is_empty() { 0.0 } else { m.space_m } }
}

impl Menu {
    pub fn rows(&self) -> Vec<Row> { (0..self.items.len()).map(|i| Row::new(key(i), [key(i)])).collect() }

    /// The checked item, so a choice opens on what is chosen.
    pub fn first(&self) -> String { key(self.items.iter().position(|item| item.checked).unwrap_or(0)) }

    pub fn view(&self, u: &Ui) -> El {
        let (c, m) = (&u.c, &u.m);
        let any_checked = self.items.iter().any(|item| item.checked);
        let line = |(i, item): (usize, &Item)| {
            let action = item.action.clone();
            let mut line = row().key(key(i)).role("menuitem").label(item.label.as_str()).checked(item.checked).w_full().center_y().gap(m.space_m)
                .h(item_h(u, item)).px(m.space_m).radius(m.radius_control)
                .hover_fill(c.fill_hover).press_fill(c.fill_press).cursor(rune::Cursor::Pointer);
            if let Some(icon) = item.icon { line = line.child(u.icon(icon, m.icon, c.text_2)); }
            let mut copy = col().shrink().min_w(0.0).child(u.body(item.label.as_str()).truncate());
            if !item.detail.is_empty() { copy = copy.child(u.caption(item.detail.as_str()).color(c.text_3).truncate()); }
            line = line.child(copy).child(spacer());
            if any_checked { line = line.child(u.icon(icons::CHECK, m.icon, if item.checked { c.accent } else { c.accent.alpha(0.0) })); }
            u.ring(line.focusable(true), m.radius_control).press_on_return().on_press_tx(move |s: &mut Bloom, tx: &mut Tx| s.choose(i, &action, tx))
        };
        // More than the window holds, and the lines scroll. The padding leaves the focus ring room inside the clip.
        let lines = |room: f32| col().key("menu-lines").w_full().max_h(room).scroll(rune::ScrollSpec::default()).children(self.items.iter().enumerate().map(line));
        let panel = col().key("menu").role("menu").label(self.title.as_str()).fill(c.dialog).border(1.0, c.border).shadow(m.px(12.0), m.px(48.0), c.shadow);
        let veil = el().key("menu-veil").absolute(0.0, 0.0).w_full().h_full().hit().on_press_tx(|s: &mut Bloom, tx: &mut Tx| s.close_menu(tx));
        if !m.is_desktop() {
            // Inside the safe area, and only as tall as it needs to be.
            let inset = m.nav_inset;
            let panel = panel.w(m.px(620.0)).max_h(m.window.1 - 2.0 * inset);
            // A menu of the bar drops down from it; others rise at the side, clear of what they are about.
            let panel = match &self.at {
                At::Below(key) if key.starts_with("nav-") => panel.anchored(key.clone(), Side::Bottom, Align::Start, m.space_m),
                _ => panel.pin(None, None, Some(inset), Some(inset)),
            };
            let ring = m.ring_w + m.ring_gap;
            let panel = panel.radius(m.radius_panel).py(m.space_l - ring)
                .child(u.title(self.title.as_str()).truncate().px(m.space_l + m.space_m).pb(m.space_s))
                .child(lines(m.window.1 - 2.0 * (inset + m.space_l) - m.title * 1.6 - m.space_s).px(m.space_l).py(ring).gap(m.space_s));
            return veil.fill(c.scrim).child(panel);
        }
        // Half the window always fits above or below what opened it.
        let room = match self.at { At::Below(_) => m.window.1 / 2.0 - m.button_l, At::Pointer(..) => m.window.1 - 2.0 * m.space_l };
        let panel = panel.min_w(m.px(200.0)).max_w(m.px(340.0)).radius(m.radius_l).child(lines(room).px(m.space_s).py(m.space_s).gap(1.0));
        veil.child(match &self.at {
            At::Below(key) => panel.anchored(key.clone(), Side::Bottom, Align::Start, m.space_s),
            At::Pointer(x, y) => {
                let height = self.items.iter().map(|item| item_h(u, item) + 1.0).sum::<f32>().min(m.window.1 - 2.0 * m.space_l) + 2.0 * m.space_s;
                panel.absolute(x.min(m.window.0 - m.px(220.0)).max(0.0), y.min(m.window.1 - height - m.space_s).max(0.0))
            }
        })
    }
}
