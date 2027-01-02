use super::{Ui, stretch};
use crate::icons;
use bloom_models::poster_badges::{PosterBadge, PosterBadgeCorner as Corner};
use rune::{El, Pixels, PointerPress, Tx, col, el, row};
use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// 2:3 with a caption below.
    Poster,
    /// 16:9 with the title inside the art.
    Landscape,
}

/// The one card for media artwork, on every shelf and grid.
pub struct Card<'a> {
    pub key: String,
    pub shape: Shape,
    pub art: Option<&'a Pixels>,
    pub title: &'a str,
    pub subtitle: &'a str,
    /// Stands in for missing artwork.
    pub placeholder: &'static str,
    /// The library lacks it, so it can only be asked for.
    pub missing: bool,
    /// 0 to 1; drawn when above 0.
    pub progress: f32,
    pub unwatched: u32,
    pub watched: bool,
    /// In a choice of several titles: whether this one is in it.
    pub picked: Option<bool>,
    /// The owning server, in merged spaces.
    pub source: &'a str,
    /// What the server's profile wants to know about a poster.
    pub badges: Vec<PosterBadge>,
    /// The keyboard is on this card.
    pub focused: bool,
    pub width: f32,
}

impl<'a> Card<'a> {
    pub fn new(u: &Ui, key: impl Into<String>, shape: Shape, title: &'a str, subtitle: &'a str) -> Self {
        let width = if shape == Shape::Poster { u.m.poster_w } else { u.m.landscape_w };
        Self { key: key.into(), shape, art: None, title, subtitle, progress: 0.0, unwatched: 0, watched: false, picked: None, source: "", badges: Vec::new(), focused: false, missing: false, placeholder: icons::MOVIE, width }
    }

    /// `on_open` runs on click, Enter and a pad's A; `on_menu` on right-click.
    pub fn build<S: 'static>(
        self, u: &Ui, on_open: impl Fn(&mut S, &mut Tx) + 'static, on_focus: impl Fn(&mut S, bool, &mut Tx) + 'static,
        on_menu: Option<Box<dyn Fn(&mut S, PointerPress, &mut Tx)>>,
    ) -> El {
        let (c, m) = (&u.c, &u.m);
        let poster = self.shape == Shape::Poster;
        let art_h = if poster { (self.width * 1.5).round() } else { (self.width * 9.0 / 16.0).round() };
        let border = if self.focused { c.border_strong } else { c.border };
        let frame = el().key("art").size(self.width, art_h).radius(m.radius_art);
        let mut frame = match self.art {
            Some(art) => frame.child(stretch::artwork(art, m.radius_art, border)),
            None => frame.fill(c.placeholder).border(1.0, border).group_border(c.border_strong).center().child(u.icon(self.placeholder, m.display, c.placeholder_icon)),
        };
        if self.focused { frame = frame.shadow(m.px(8.0), m.px(26.0), c.shadow); }
        if !poster { frame = frame.child(self.landscape_copy(u, art_h)); }
        if self.progress > 0.0 { frame = frame.child(self.progress_bar(u)); }
        if let Some(badge) = self.watch_badge(u) { frame = frame.child(badge.pin(None, Some(m.space_s), Some(m.space_s), None)); }
        if !self.source.is_empty() { frame = frame.child(art_label(u, self.source).absolute(m.space_s, m.space_s)); }
        for corner in [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight] {
            let badges: Vec<El> = self.badges.iter().filter(|badge| badge.corner == corner).map(|badge| chosen_badge(u, badge, (self.width / 2.0 - m.space_s * 1.5).round())).collect();
            if badges.is_empty() { continue; }
            // Below what already is in that corner.
            let taken = match corner { Corner::TopLeft => !self.source.is_empty(), Corner::TopRight => self.unwatched > 0 || self.watched || self.picked.is_some(), _ => false };
            let top = m.space_s + if taken { (m.caption * 1.75).round() + m.space_xs } else { 0.0 };
            let (left, right) = if matches!(corner, Corner::TopLeft | Corner::BottomLeft) { (Some(m.space_s), None) } else { (None, Some(m.space_s)) };
            let stack = col().gap(m.space_xs).children(badges);
            let stack = if right.is_some() { stack.items_end() } else { stack.items_start() };
            let bottom = m.space_s + if self.progress > 0.0 { m.progress_h + m.space_m } else { 0.0 };
            frame = frame.child(if matches!(corner, Corner::TopLeft | Corner::TopRight) { stack.pin(left, Some(top), right, None) } else { stack.pin(left, None, right, Some(bottom)) });
        }
        // Hover on a desk: a play hint. Focus on a couch: the card lifts.
        if m.is_desktop() {
            let hint = m.px(44.0);
            frame = frame.child(row().absolute(0.0, 0.0).w_full().h_full().center().radius(m.radius_art).group_opacity(0.0, 1.0)
                .fill(c.art_scrim.alpha(0.35))
                .child(row().center().size(hint, hint).radius(hint / 2.0).fill(c.on_art)
                    .child(u.icon_filled(if self.missing { crate::icons::ADD } else { crate::icons::PLAY_ARROW }, m.px(26.0), crate::theme::ink()))));
        }
        frame = u.ring(frame, m.radius_art).focus_ring_for(self.key.clone(), m.ring_w, m.ring_gap, c.ring);
        if self.focused { frame = frame.scale(m.focus_scale).raise(); }
        if u.animate { frame = frame.motion(rune::Spring::new(0.22, 0.0)); }

        let name = if self.subtitle.is_empty() { self.title.to_owned() } else { format!("{}, {}", self.title, self.subtitle) };
        let mut card = col().key(self.key).role("button").label(name).w(self.width).hover_group()
            .focusable(true).no_focus_ring().press_on_return().cursor(rune::Cursor::Pointer).child(frame);
        if poster {
            card = card.child(col().h(m.caption_h).pt(m.space_m).gap(m.px(4.0).min(4.0)).w_full()
                .child(u.small(self.title).color(if self.focused { c.text } else { c.text.alpha(0.88) }).truncate().w_full())
                .child(u.caption(self.subtitle).truncate().w_full()));
        }
        card = card.on_press_tx(on_open).on_focus_change(on_focus);
        if let Some(menu) = on_menu { card = card.on_secondary_press(menu); }
        card
    }

    fn landscape_copy(&self, u: &Ui, art_h: f32) -> El {
        let (c, m) = (&u.c, &u.m);
        let pad = m.space_m;
        let bottom = if self.progress > 0.0 { pad + m.progress_h + m.space_s } else { pad };
        col().absolute(0.0, (art_h * 0.36).round()).w_full().h((art_h * 0.64).round()).justify_end().px(pad).pb(bottom).gap(2.0)
            .corners([0.0, 0.0, m.radius_art, m.radius_art])
            .linear_gradient(PI, [(0.0, c.art_scrim.alpha(0.0)), (0.5, c.art_scrim.alpha(0.52)), (1.0, c.art_scrim.alpha(0.86))])
            .child(u.strong(self.title).color(c.on_art).truncate().w_full())
            .child(u.caption(self.subtitle).color(c.on_art.alpha(0.80)).truncate().w_full())
    }

    fn progress_bar(&self, u: &Ui) -> El {
        let (c, m) = (&u.c, &u.m);
        let radius = m.progress_h / 2.0;
        el().pin(Some(m.space_m), None, Some(m.space_m), Some(m.space_m)).h(m.progress_h).radius(radius).fill(c.track_on_art)
            .child(el().h_full().w_frac(self.progress.clamp(0.02, 1.0)).radius(radius).fill(c.indicator))
    }

    fn watch_badge(&self, u: &Ui) -> Option<El> {
        if self.unwatched > 0 { return Some(art_label(u, &self.unwatched.to_string())); }
        if let Some(on) = self.picked {
            let size = (u.m.caption * 2.4).round();
            let (fill, ink) = if on { (u.c.accent, u.c.base) } else { (u.c.art_scrim.alpha(0.45), u.c.on_art.alpha(0.0)) };
            return Some(row().center().size(size, size).radius(size / 2.0).fill(fill).border(2.0, if on { u.c.accent } else { u.c.on_art.alpha(0.8) }).child(u.icon(crate::icons::CHECK, u.m.body, ink)));
        }
        let size = (u.m.caption * 1.75).round();
        self.watched.then(|| row().center().size(size, size).radius(size / 2.0).fill(u.c.art_scrim).border(1.0, u.c.art_border)
            .child(u.icon(crate::icons::CHECK, u.m.caption, u.c.on_art)))
    }
}

/// The glyph for an icon of the server's badge layout.
fn badge_glyph(icon: &str) -> Option<&'static str> {
    Some(match icon {
        "monitor" => icons::MONITOR, "hdr" => icons::HDR_ON, "audio" => icons::VOLUME_UP, "surround" => icons::SURROUND_SOUND, "film" => icons::MOVIE,
        "aspectRatio" => icons::ASPECT_RATIO, "languages" => icons::TRANSLATE, "subtitles" => icons::SUBTITLES, "shield" => icons::SHIELD, "group" => icons::GROUP,
        "clock" => icons::SCHEDULE, "globe" => icons::LANGUAGE, "business" => icons::BUSINESS, "tv" => icons::TV_SHOWS, "calendar" => icons::CALENDAR_MONTH,
        _ => return None,
    })
}

/// `room` is the widest it may be: long studio and edition names are cut there.
fn chosen_badge(u: &Ui, badge: &PosterBadge, room: f32) -> El {
    let (c, m) = (&u.c, &u.m);
    // On a TV the caption is as small as anything may be.
    let size = if m.is_desktop() { (m.caption * 0.82).round() } else { m.caption };
    // A mark already names its source.
    let logo = badge.rating_source.zip(badge.score.as_ref()).and_then(|(source, score)| super::score::Score::new(source, score.clone(), number(score)).logo((size * 1.1).round()));
    let text = match &badge.score { Some(score) if logo.is_some() => score, _ => &badge.text };
    let lead = logo.or_else(|| badge.icon.and_then(badge_glyph).map(|glyph| u.icon(glyph, size, c.on_art)));
    row().center().max_w(room).gap(m.space_xs).h((size * 1.8).round()).px(m.space_s).radius(m.radius_s).fill(c.art_scrim).border(1.0, c.art_border).label(badge.text.as_str())
        .children(lead).child(rune::text(text.as_str()).font(u.style(size, crate::ui::MEDIUM)).color(c.on_art).truncate().shrink().min_w(0.0))
}

/// "91%" is 91.
fn number(score: &str) -> f64 { score.trim_end_matches('%').trim().parse().unwrap_or_default() }

fn art_label(u: &Ui, label: &str) -> El {
    let h = (u.m.caption * 1.75).round();
    row().center().h(h).min_w(h).px(u.m.space_s).radius(h / 2.0).fill(u.c.art_scrim).border(1.0, u.c.art_border)
        .child(u.caption(label).color(u.c.on_art))
}
