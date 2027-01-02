//! Page shapes shared by every screen, in both layouts.

use super::Ui;
use super::button::Button;
use super::stage::{Stage, backdrop};
use crate::app::Bloom;
use crate::icons;
use crate::library::{Art, behind};
use crate::metrics::Metrics;
use crate::nav::Row;
use std::cell::RefCell;
use rune::{El, ScrollSpec, Tx, col, el, row};

/// One block under a hero: a shelf, or a few rows that move together.
pub struct Section<'a> {
    pub rows: Vec<Row>,
    pub height: f32,
    pub build: Box<dyn Fn() -> El + 'a>,
}

/// A page with a hero: Home, and a title's own page.
pub struct Staged<'a> {
    pub id: &'a str,
    pub art: Option<&'a Art>,
    pub hero_rows: Vec<Row>,
    /// The whole hero. Its height is up to it, from [`Metrics::hero_h`].
    pub hero: Box<dyn Fn() -> El + 'a>,
    /// TV: what stays above the shelves while they are being browsed, at the given height.
    pub brief: Box<dyn Fn(f32) -> El + 'a>,
    pub sections: Vec<Section<'a>>,
}

impl Staged<'_> {
    pub fn rows(self) -> Vec<Row> { self.hero_rows.into_iter().chain(self.sections.into_iter().flat_map(|section| section.rows)).collect() }

    pub fn view(&self, app: &Bloom, u: &Ui) -> El {
        let m = &u.m;
        let art = self.art.and_then(Art::get).map(|(pixels, _)| (self.id, pixels));
        let gap = m.section_gap - m.shelf_room;
        let stage = backdrop(u, art, Stage::Hero);
        if m.is_desktop() {
            let list = col().w_full().gap(gap).children(self.sections.iter().map(|section| (section.build)()));
            return el().w_full().h_full().child(stage)
                .child(scroller(u, "page-scroll").child((self.hero)()).child(list));
        }
        // On a TV the page does not scroll. The focused section always sits in the same place, under
        // a hero that describes what is focused, so eyes stay put while the shelves move.
        let top = self.sections.iter().position(|section| app.memory.current(&section.rows).is_some());
        // The first shelf shares the screen with the whole hero.
        let browsing = top.is_some_and(|top| top > 0);
        let top = top.unwrap_or(0);
        let above: f32 = self.sections[..top].iter().map(|section| section.height + gap).sum();
        let mut list = col().key("sections").w_full().gap(gap).offset(0.0, -above);
        if u.animate { list = list.offset_motion(rune::Spring::new(0.34, 0.0)); }
        for (i, section) in self.sections.iter().enumerate() {
            // Only what can be seen, or seen after one key press, is built.
            let near = i + 1 >= top && i <= top + 2;
            let slot = col().key(format!("section-{i}")).w_full().h(section.height);
            list = list.child(if near { slot.child((section.build)()) } else { slot });
        }
        let hero = if browsing { (self.brief)(brief_h(m)) } else { (self.hero)() };
        el().w_full().h_full().child(stage).child(col().w_full().h_full().child(hero)
            .child(el().key("section-window").w_full().grow(1.0).min_h(0.0).clip_soft(0.0).child(list)))
    }
}

pub fn brief_h(m: &Metrics) -> f32 { (m.window.1 * 0.47).round() }

/// Hero copy, anchored to the bottom of the hero so buttons stay in one place.
pub fn hero_frame(u: &Ui, key: &str, height: f32, copy: El, trailing: Option<El>) -> El {
    let m = &u.m;
    let copy = copy.key("hero-copy").max_w(m.hero_copy_w).gap(m.space_m);
    let mut line = row().w_full().items_end().justify_between().child(copy);
    if let Some(trailing) = trailing { line = line.child(trailing); }
    col().key(key).w_full().h(height).justify_end().px(m.page_x).pb(m.space_l).child(line)
}

pub fn hero_h(m: &Metrics) -> f32 { m.hero_h + if m.is_desktop() { m.page_top } else { 0.0 } }

/// Eyebrow, title and detail line of a page without a hero, with room for a toolbar.
pub fn header(u: &Ui, title: &str, detail: &str, trailing: Option<El>) -> El {
    let mut copy = row().items_end().gap(u.m.space_m).child(u.display(title));
    if !detail.is_empty() { copy = copy.child(u.small(detail).pb(u.m.space_s)); }
    let mut line = row().w_full().items_end().justify_between().px(u.m.page_x).child(copy);
    if let Some(trailing) = trailing { line = line.child(trailing); }
    line
}

thread_local! { /// The artwork last shown behind a page.
    static BEHIND: RefCell<Option<(String, rune::Pixels)>> = const { RefCell::new(None) }; }

/// Quiet artwork behind a whole page.
pub fn ambient(u: &Ui, art: Option<(&str, &Option<Art>)>) -> El {
    // While the focus runs through a page, every title it passes would start a fade of its own.
    if !u.resting && let Some(last) = art.and_then(|_| BEHIND.with_borrow(Clone::clone)) { return backdrop(u, Some((&last.0, &last.1)), Stage::Ambient); }
    let found = art.and_then(|(id, art)| Some((id, behind(art)?)));
    BEHIND.set(found.map(|(id, pixels)| (id.to_owned(), pixels.clone())));
    backdrop(u, found, Stage::Ambient)
}

/// A page without a hero. The header stays put and the body scrolls under its own edge, so nothing
/// slides behind the TV's floating bar.
pub fn plain(u: &Ui, art: Option<(&str, &Option<Art>)>, header: El, body: El) -> El {
    el().w_full().h_full().child(ambient(u, art))
        .child(col().w_full().h_full().pt(u.m.page_top).gap(u.m.space_s).child(header).child(el().w_full().grow(1.0).min_h(0.0).child(body)))
}

/// How the reading of a page is going.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reading { Busy, Failed(String) }

/// Something is on its way.
pub fn busy(u: &Ui, said: &str) -> El {
    let mut ring = u.icon(icons::REFRESH, u.m.display, u.c.text_3).key("page-wait");
    if u.animate { ring = ring.looping(rune::LoopSpec::rotation(1.0)); }
    col().w_full().h_full().justify_center().child(col().items_center().self_center().gap(u.m.space_m).child(ring).child(u.body(said).color(u.c.text_2)))
}

/// What stands in for a page's contents until the server has answered.
pub fn waiting(app: &Bloom, u: &Ui, busy: &str, failed: &str) -> Option<El> {
    let message = match app.reading.get(&app.page)? {
        Reading::Busy => return Some(self::busy(u, busy)),
        Reading::Failed(reason) => u.state_message(icons::ERROR, failed, reason, Some(Button::new("page-retry", "Try again").build(u, |s: &mut Bloom, tx: &mut Tx| s.try_again(tx)).on_focus_change(|s: &mut Bloom, on, _| s.on_focus("page-retry", on)))),
    };
    Some(col().w_full().h_full().justify_center().child(message))
}

/// Height of one line of [`card_grid`], without the gap below it.
fn line_h(m: &Metrics) -> f32 { (m.grid_card_w() * 1.5).round() + m.caption_h }

/// Where a card of a grid is, for the scroller: lines away from the screen are not built.
pub fn card_path(line: usize, key: &str) -> String { format!("line-{line}/{key}") }

/// `count` poster cards in the page's columns. Only the lines near the screen are built, so a
/// library of thousands costs no more than a small one.
pub fn card_grid(u: &Ui, key: &str, count: usize, card: impl Fn(&Bloom, &Ui, usize, f32) -> El + 'static) -> El {
    let (u, m) = (*u, u.m);
    let (width, columns, height) = (m.grid_card_w(), m.grid_columns, line_h(&m));
    let lines = col().key("lines").w_full().gap(m.space_l).growth(rune::GrowthSpec::default())
        .virtual_rows(count.div_ceil(columns), height, |_: &Bloom, line| format!("line-{line}").into(), move |s: &Bloom, line| {
            let from = line * columns;
            row().w_full().h(height).gap(m.card_gap).children((from..count.min(from + columns)).map(|at| card(s, &u, at, width)))
        })
        .virtual_row_heights(move |_: &Bloom, _| height).virtual_overscan(1.0, 0.5);
    scroller(&u, key).scroll_margin(m.shelf_room).scroll_edge_fade(m.shelf_room).px(m.page_x).pt(m.shelf_room).child(lines)
}

/// The scrolling body of a page.
pub fn scroller(u: &Ui, key: &str) -> El {
    col().key(key).absolute(0.0, 0.0).w_full().h_full().min_h(0.0).scroll(ScrollSpec::default()).pb(u.m.page_bottom)
}

/// Height of a shelf of cards `card_h` tall.
pub fn shelf_h(m: &Metrics, card_h: f32) -> f32 {
    (m.header * 1.3).round() + (m.section_title_gap - m.shelf_room).max(0.0) + 2.0 * m.shelf_room + card_h
}

/// A header over a horizontal row of cards. On a desk, paddles page it with the mouse.
pub fn shelf(u: &Ui, app: &Bloom, id: &str, title: &str, detail: &str, cards: Vec<El>) -> El {
    let track = format!("{id}-track");
    shelf_over(u, id, title, detail, track.clone(), self::track(u, app, &track, cards))
}

/// The same over a [`track`] or [`long_track`] of its own, called `track`.
pub fn shelf_over(u: &Ui, id: &str, title: &str, detail: &str, track: String, cards: El) -> El {
    let m = &u.m;
    let mut head = row().w_full().px(m.page_x).justify_between().items_end().child(u.section_header(title, detail));
    if m.is_desktop() {
        let paddle = |glyph: &'static str, label: &'static str, direction: f32| {
            let (track, step) = (track.clone(), direction * m.content_w() * 0.8);
            Button::icon_only(format!("{id}-{label}"), glyph, label).ghost().height(m.button_s).build(u, move |s: &mut Bloom, tx: &mut Tx| {
                let x = s.shelf_offsets.borrow().get(&track).copied().unwrap_or(0.0);
                tx.scroll_to_x(track.clone(), (x + step).max(0.0));
            })
        };
        head = head.child(row().gap(m.space_xs).group_opacity(0.0, 1.0)
            .child(paddle(icons::CHEVRON_LEFT, "Back", -1.0)).child(paddle(icons::CHEVRON_RIGHT, "More", 1.0)));
    }
    col().key(id).w_full().hover_group().gap((m.section_title_gap - m.shelf_room).max(0.0)).child(head).child(cards)
}

/// The scrolling row of a shelf, without a header.
pub fn track(u: &Ui, app: &Bloom, key: &str, cards: Vec<El>) -> El { rail(u, app, key).children(cards) }

/// A track that may hold hundreds of cards, all `width` wide: only those near the screen are built.
pub fn long_track(u: &Ui, app: &Bloom, key: &str, count: usize, width: f32, name: impl for<'a> Fn(&'a Bloom, usize) -> std::borrow::Cow<'a, str> + 'static, card: impl Fn(&Bloom, usize) -> El + 'static) -> El {
    rail(u, app, key).child(row().key("cards").gap(u.m.card_gap).virtual_cols(count, width, name, card).virtual_overscan(1.0, 0.5))
}

fn rail(u: &Ui, app: &Bloom, key: &str) -> El {
    let m = &u.m;
    let (offsets, name) = (app.shelf_offsets.clone(), key.to_owned());
    row().key(key).w_full().scroll_x().scroll_margin(m.page_x).on_scroll_offset(move |at| { offsets.borrow_mut().insert(name.clone(), at.offset[0]); })
        .px(m.page_x).py(m.shelf_room).gap(m.card_gap)
}
