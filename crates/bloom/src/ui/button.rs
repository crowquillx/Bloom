use super::Ui;
use crate::theme::DISABLED_OPACITY;
use rune::{El, Tx, row};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Variant {
    /// The one main action on a screen: inverse fill, readable on any artwork.
    Primary,
    #[default]
    Secondary,
    /// No fill until hovered or focused.
    Ghost,
    Destructive,
}

/// Every button in Bloom. Enter, Space, a click and a pad's A all run `on_press`.
pub struct Button<'a> {
    key: String, label: &'a str, icon: Option<&'a str>, help: Option<&'a str>,
    variant: Variant, selected: bool, filled: bool, enabled: bool, busy: bool, height: Option<f32>, large: bool,
}

impl<'a> Button<'a> {
    pub fn new(key: impl Into<String>, label: &'a str) -> Self {
        Self { key: key.into(), label, icon: None, help: None, variant: Variant::default(), selected: false, filled: false,
            enabled: true, busy: false, height: None, large: false }
    }
    /// An icon-only button. `label` is still read out and shown as a tooltip.
    pub fn icon_only(key: impl Into<String>, icon: &'a str, label: &'a str) -> Self {
        Self { icon: Some(icon), help: Some(label), ..Self::new(key, "") }
    }
    pub fn icon(mut self, glyph: &'a str) -> Self { self.icon = Some(glyph); self }
    pub fn variant(mut self, variant: Variant) -> Self { self.variant = variant; self }
    pub fn primary(self) -> Self { self.variant(Variant::Primary) }
    pub fn ghost(self) -> Self { self.variant(Variant::Ghost) }
    pub fn selected(mut self, on: bool) -> Self { self.selected = on; self }
    /// The solid icon in the accent colour, for something switched on.
    pub fn filled(mut self, on: bool) -> Self { self.filled = on; self }
    pub fn enabled(mut self, on: bool) -> Self { self.enabled = on; self }
    /// Keeps the label and shows work in progress.
    pub fn busy(mut self, on: bool) -> Self { self.busy = on; self }
    pub fn height(mut self, h: f32) -> Self { self.height = Some(h); self }
    /// Hero size, with a larger label.
    pub fn hero(mut self) -> Self { self.large = true; self }

    pub fn build<S: 'static>(self, u: &Ui, on_press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
        let (c, m) = (&u.c, &u.m);
        let h = self.height.unwrap_or(if self.large { m.button_hero } else { m.button_m });
        let ink = match self.variant {
            Variant::Primary => c.on_primary,
            Variant::Destructive => c.error,
            _ => c.text,
        };
        let clear = c.fill.alpha(0.0);
        let (fill, hover, press) = match self.variant {
            Variant::Primary => (c.primary, c.primary_hover, c.primary_press),
            Variant::Destructive => (c.danger_fill, c.danger_hover, c.danger_hover),
            _ if self.selected => (c.selected, crate::theme::mix(c.selected, c.fill_hover, 0.5), c.fill_press),
            Variant::Ghost => (clear, c.fill_hover, c.fill_press),
            Variant::Secondary => (c.fill, c.fill_hover, c.fill_press),
        };
        let name = self.help.unwrap_or(self.label);
        let mut e = row().key(self.key).role("button").label(name).center().h(h).radius(m.radius_control)
            .gap((h * 0.18).round()).fill(fill).hover_fill(hover).press_fill(press);
        e = if self.label.is_empty() { e.w(h) } else { e.px(m.button_pad) };
        if self.selected { e = e.border(1.0, c.indicator); }
        else if self.variant == Variant::Secondary { e = e.border(1.0, c.border).hover_border(c.border_strong); }
        let glyph = if self.busy { Some(crate::icons::REFRESH) } else { self.icon };
        if let Some(glyph) = glyph {
            let size = if self.large { m.icon_nav } else { m.icon };
            let ink = if self.filled { c.accent } else { ink };
            let solid = self.selected || self.filled || glyph == crate::icons::PLAY_ARROW;
            let mut icon = if solid { u.icon_filled(glyph, size * 1.1, ink) } else { u.icon(glyph, size, ink) };
            if self.busy && u.animate { icon = icon.key("busy").looping(rune::LoopSpec::rotation(1.0)); }
            e = e.child(icon);
        }
        if !self.label.is_empty() {
            e = e.child(if self.large { u.medium(self.label) } else { u.strong(self.label) }.color(ink).nowrap());
        } else if let Some(help) = self.help {
            e = e.help(help);
        }
        e = u.ring(e.focusable(self.enabled), m.radius_control);
        if self.enabled { e.press_on_return().cursor(rune::Cursor::Pointer).on_press_tx(on_press) }
        else { e.disabled(true).opacity(DISABLED_OPACITY) }
    }
}
