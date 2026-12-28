//! Shared building blocks. Every screen is made from these in both layouts.

pub mod baked;
pub mod stretch;
pub mod button;
pub mod card;
pub mod chrome;
pub mod dialog;
pub mod form;
pub mod keyboard;
pub mod menu;
pub mod page;
pub mod rating;
pub mod score;
pub mod stage;

use crate::metrics::Metrics;
use crate::theme::Colors;
use rune::{Color, El, Family, TextStyle, col, text};

/// What a view needs to draw: colours, sizes and motion. Cheap to copy.
#[derive(Clone, Copy)]
pub struct Ui { pub c: Colors, pub m: Metrics, pub animate: bool, /// The focus is not on its way through a page.
    pub resting: bool }

const REGULAR: f32 = 400.0;
pub const MEDIUM: f32 = 500.0;
const STRONG: f32 = 600.0;
const HEAVY: f32 = 700.0;
const DISPLAY: Family = Family::Named("Inter Display");
const ICONS: Family = Family::Named("Bloom Icons");
const ICONS_FILLED: Family = Family::Named("Bloom Icons Filled");

impl Ui {
    pub fn style(&self, size: f32, weight: f32) -> TextStyle { TextStyle::new(size, weight).lh((size * 1.3).round()) }

    /// A hero title, when the item has no logo.
    pub fn hero(&self, s: impl Into<String>) -> El {
        let size = self.m.hero;
        text(s).font(TextStyle::new(size, HEAVY).family(DISPLAY).lh((size * 1.02).round()).tracking(size * -0.007)).color(self.c.text).max_lines(2)
    }
    /// A page title.
    pub fn display(&self, s: impl Into<String>) -> El {
        let size = self.m.display;
        text(s).font(TextStyle::new(size, HEAVY).family(DISPLAY).lh((size * 1.12).round()).tracking(size * -0.01)).color(self.c.text)
    }
    pub fn header(&self, s: impl Into<String>) -> El { text(s).font(self.style(self.m.header, HEAVY)).color(self.c.text).role("heading") }
    pub fn title(&self, s: impl Into<String>) -> El { text(s).font(self.style(self.m.title, STRONG)).color(self.c.text) }
    pub fn medium(&self, s: impl Into<String>) -> El { text(s).font(self.style(self.m.medium, STRONG)).color(self.c.text) }
    pub fn body(&self, s: impl Into<String>) -> El { text(s).font(self.style(self.m.body, REGULAR)).color(self.c.text) }
    pub fn strong(&self, s: impl Into<String>) -> El { text(s).font(self.style(self.m.body, STRONG)).color(self.c.text) }
    pub fn small(&self, s: impl Into<String>) -> El { text(s).font(self.style(self.m.small, MEDIUM)).color(self.c.text_2) }
    pub fn caption(&self, s: impl Into<String>) -> El { text(s).font(self.style(self.m.caption, MEDIUM)).color(self.c.text_2) }
    pub fn eyebrow(&self, s: &str) -> El {
        let size = self.m.caption;
        text(s.to_uppercase()).font(TextStyle::new(size, HEAVY).tracking(size * 0.12)).color(self.c.accent)
    }
    /// Running text: wrapped, with a comfortable line height.
    pub fn prose(&self, s: impl Into<String>) -> El {
        let size = self.m.body;
        text(s).font(TextStyle::new(size, REGULAR).lh((size * 1.45).round())).color(self.c.text_2).wrap()
    }
    pub fn body_style(&self) -> TextStyle { self.style(self.m.body, REGULAR) }

    /// A glyph from [`crate::icons`], hidden from screen readers.
    pub fn icon(&self, glyph: &str, size: f32, color: Color) -> El { self.glyph(ICONS, glyph, size, color) }
    /// The solid form: play controls, and anything switched on.
    pub fn icon_filled(&self, glyph: &str, size: f32, color: Color) -> El { self.glyph(ICONS_FILLED, glyph, size, color) }
    fn glyph(&self, family: Family, glyph: &str, size: f32, color: Color) -> El {
        text(glyph).font(TextStyle::new(size, REGULAR).family(family).lh(size)).color(color).a11y_hidden()
    }

    /// The keyboard focus ring. Rune draws it only while the keyboard has focus here.
    pub fn ring(&self, e: El, radius: f32) -> El {
        let (width, gap) = (self.m.ring_w, self.m.ring_gap);
        e.focus_ring(width, gap, self.c.ring).focus_ring_radius(radius + gap + width)
    }

    pub fn section_header(&self, title: &str, detail: &str) -> El {
        let mut line = rune::row().items_end().gap(self.m.space_m).child(self.header(title));
        if !detail.is_empty() { line = line.child(self.caption(detail).color(self.c.text_3).pb(self.m.space_xs * 0.5)); }
        line
    }

    /// A small label: quality, status or a rating.
    pub fn chip(&self, label: &str) -> El {
        rune::row().center().px(self.m.space_s * 1.5).h((self.m.caption * 1.8).round()).radius(self.m.radius_s)
            .fill(self.c.fill).border(1.0, self.c.border)
            .child(self.caption(label).color(self.c.text))
    }

    /// Facts joined by hairlines: year, rating, runtime.
    pub fn metadata(&self, items: &[String]) -> El {
        let mut line = rune::row().center_y().gap(self.m.space_m);
        for (i, item) in items.iter().filter(|item| !item.is_empty()).enumerate() {
            if i > 0 { line = line.child(rune::el().size(1.0, (self.m.body * 0.8).round()).fill(self.c.border_strong)); }
            line = line.child(self.body(item.as_str()).color(self.c.text.alpha(0.86)));
        }
        line
    }

    /// Loading, empty and error states.
    pub fn state_message(&self, glyph: &str, title: &str, message: &str, action: Option<El>) -> El {
        let mut e = col().items_center().gap(self.m.space_m).max_w(self.m.hero_copy_w).self_center()
            .child(self.icon(glyph, self.m.display, self.c.text_3))
            .child(self.title(title))
            .child(self.prose(message).align(rune::Align::Center));
        if let Some(action) = action { e = e.child(action); }
        e
    }
}
