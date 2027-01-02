//! Discover: titles the server can be asked for, and the genres, studios and networks to browse
//! them by.

use super::title_card;
use crate::app::{Bloom, Page};
use crate::icons;
use crate::id::Id;
use crate::keys;
use crate::library::{Art, Brand, Discovery, Kind, Title};
use crate::live::requests;
use crate::nav::Row;
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::page::{self, Section, Staged};
use bloom_models::requests::{BrowseSort, DiscoverRow, RequestBackend};
use rune::{El, SurfaceFit, Tx, col, el, row};
use std::cell::Cell;

/// How far a list of titles was read that comes page by page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paging { next: i32, more: bool, reading: Option<i32>, repeats: u8 }

impl Paging {
    pub fn start() -> Self { Self { next: 1, more: true, ..Self::default() } }

    /// Of a list whose first titles came with the page around it.
    pub fn after(row: &DiscoverRow) -> Self { let mut paging = Self { reading: Some(row.page), ..Self::default() }; paging.read(1, row); paging }

    /// The page to read now, unless one is on its way or there are no more.
    pub fn begin(&mut self) -> Option<i32> {
        if !self.more || self.reading.is_some() || self.next < 1 { return None; }
        self.reading = Some(self.next);
        self.reading
    }

    /// Takes in a page that had `new` titles. Lists shift between two reads, so a page may hold
    /// nothing new; then the next one is due at once, for a few times. True if so.
    pub fn read(&mut self, new: usize, row: &DiscoverRow) -> bool {
        let page = self.reading.take().unwrap_or(row.page);
        self.next = if row.next_page > 0 { row.next_page } else { page + 1 };
        self.repeats = if new > 0 { 0 } else { self.repeats + 1 };
        self.more = row.has_more && self.next > page && self.repeats < 3;
        new == 0 && self.more
    }

    pub fn failed(&mut self) { (self.reading, self.more) = (None, false); }
}

/// The next titles are read when focus or the window comes this close to the last ones.
const AHEAD: usize = 6;

pub fn poll(s: &mut Bloom) {
    match s.page {
        Page::Browse(..) => if s.browse.near.take() { requests::browse(s, true); },
        Page::Discover => {
            let m = s.ui(s.window.get()).m;
            let near = |shelf: &Discovery| {
                let last = shelf.items.len().saturating_sub(AHEAD);
                if shelf.items[last..].iter().any(|&at| s.focused == card_key(shelf, at)) { return true; }
                let moved = s.shelf_offsets.borrow().get(&format!("{}-track", shelf_id(shelf))).copied().unwrap_or(0.0);
                moved > 0.0 && moved + m.content_w() > last as f32 * (m.poster_w + m.card_gap)
            };
            let due: Vec<Id<Discovery>> = s.library.discover.iter().filter(|shelf| shelf.paging.more && shelf.paging.reading.is_none() && !shelf.items.is_empty() && near(shelf)).map(|shelf| shelf.id).collect();
            for shelf in due { requests::more(s, shelf); }
        }
        _ => {}
    }
}

fn shelf_id(shelf: &Discovery) -> String { format!("discover-{}", shelf.id) }
fn card_key(shelf: &Discovery, title: Id<Title>) -> String { keys::card(&shelf_id(shelf), title) }
fn brand_key(shelf: &Discovery, brand: &Brand) -> String { format!("brand-{}-{}", shelf.id, brand.id) }

fn section<'a>(app: &'a Bloom, u: &'a Ui, shelf: &'a Discovery) -> Section<'a> {
    let m = &u.m;
    let id = shelf_id(shelf);
    let keys: Vec<String> = shelf.items.iter().map(|&title| card_key(shelf, title)).chain(shelf.brands.iter().map(|brand| brand_key(shelf, brand))).collect();
    Section {
        rows: vec![Row::new(&id, keys)],
        height: page::shelf_h(m, if shelf.brands.is_empty() { m.poster_h() + m.caption_h } else { brand_h(u) }),
        build: Box::new(move || {
            let titles = shelf.items.iter().map(|&title| title_card(app, u, card_key(shelf, title), title, false, None));
            let brands = shelf.brands.iter().map(|brand| brand_card(app, u, brand_key(shelf, brand), brand, Page::Browse(shelf.id, brand.id)));
            page::shelf(u, app, &id, &shelf.title, "", titles.chain(brands).collect())
        }),
    }
}

/// The shelves with something on them.
fn shown(app: &Bloom) -> impl Iterator<Item = &Discovery> { app.library.discover.iter().filter(|shelf| !shelf.items.is_empty() || !shelf.brands.is_empty()) }

fn page<'a>(app: &'a Bloom, u: &'a Ui) -> Option<Staged<'a>> {
    let shelves = &app.library.discover;
    let first = shelves.iter().find_map(|shelf| shelf.items.first().copied());
    // A server may have categories and no titles.
    let title = app.spot.or(first).and_then(|at| app.library.titles.get(at));
    shown(app).next()?;
    Some(Staged {
        id: title.map_or("discover", |title| title.id.tag()), art: title.and_then(|title| title.backdrop.as_ref()), hero_rows: Vec::new(),
        sections: shown(app).map(|shelf| section(app, u, shelf)).collect(),
        hero: Box::new(move || spotlight(u, title, page::brief_h(&u.m))), brief: Box::new(move |height| spotlight(u, title, height)),
    })
}

pub fn rows(app: &Bloom, u: &Ui) -> Vec<Row> { shown(app).flat_map(|shelf| section(app, u, shelf).rows).collect() }

/// TV: what the focused card is, or the page itself when there are no titles.
fn spotlight(u: &Ui, t: Option<&Title>, height: f32) -> El {
    let Some(t) = t else { return page::hero_frame(u, "discover-spot", height, col().child(u.hero("Discover")).child(u.prose("Pick a category to see what you can request.").color(u.c.text.alpha(0.86)).max_lines(2)), None) };
    let status = t.offer.as_ref().map(|offer| offer.status.as_str()).filter(|status| !status.is_empty());
    let kind = if t.kind == Kind::Movie { "Movie" } else { "Series" };
    let copy = col().child(u.eyebrow("Discover")).child(u.hero(t.name.as_str()))
        .child(row().center_y().gap(u.m.space_l).child(u.metadata(&[kind.into(), t.years.clone()])).children(status.map(|status| u.chip(status))))
        .child(u.prose(t.overview.as_str()).color(u.c.text.alpha(0.86)).max_lines(2));
    page::hero_frame(u, "discover-spot", height, copy, None)
}

pub fn view(app: &Bloom, u: &Ui) -> El {
    let m = &u.m;
    let header = page::header(u, "Discover", match app.offers.backend { Some(RequestBackend::Seerr) => "Popular and upcoming titles to request through Seerr", Some(RequestBackend::Silo) => "Popular and upcoming titles to request from your Silo server", None => "Popular and upcoming titles to request" }, None);
    if let Some(waiting) = page::waiting(app, u, "Loading…", "Discover couldn't load") { return page::plain(u, None, header, waiting); }
    let Some(staged) = page(app, u) else {
        return page::plain(u, None, header, col().w_full().h_full().justify_center().child(u.state_message(icons::EXPLORE, "Nothing to discover", "The server has no discovery rows right now.", None)));
    };
    if !m.is_desktop() { return staged.view(app, u); }
    let art = app.spot.and_then(|at| app.library.titles.get(at)).map(|t| (t.id.tag(), &t.backdrop));
    let list = page::scroller(u, "discover-scroll").pt(m.space_m).scroll_margin(m.header * 2.0).gap(m.section_gap - m.shelf_room).children(staged.sections.iter().map(|section| (section.build)()));
    page::plain(u, art, header, list)
}

fn brand_w(u: &Ui) -> f32 { (u.m.landscape_w * 0.8).round() }
fn brand_h(u: &Ui) -> f32 { (brand_w(u) * 0.5).round() }

fn brand_card(app: &Bloom, u: &Ui, key: String, brand: &Brand, to: Page) -> El {
    let (c, m) = (&u.c, &u.m);
    let (w, h, focused) = (brand_w(u), brand_h(u), app.focused == key);
    let mut face = row().key("face").size(w, h).center().radius(m.radius_art).border(1.0, if focused { c.border_strong } else { c.border }).hover_border(c.border_strong);
    face = match brand.colors { Some([from, to]) => face.gradient(crate::theme::hex(from), crate::theme::hex(to)), None => face.fill(c.fill) };
    face = match brand.logo.as_ref().and_then(Art::get) {
        Some((logo, (lw, lh))) => { let scale = (w * 0.6 / lw).min(h * 0.4 / lh); face.child(el().size((lw * scale).round(), (lh * scale).round()).pixels_fit(logo, SurfaceFit::Fit)) }
        None => face.child(u.title(brand.name.as_str()).color(if brand.colors.is_some() { c.on_art } else { c.text })),
    };
    face = u.ring(face, m.radius_art).focus_ring_for(key.clone(), m.ring_w, m.ring_gap, c.ring);
    if focused { face = face.scale(m.focus_scale).raise(); }
    if u.animate { face = face.motion(rune::Spring::new(0.22, 0.0)); }
    let watch = key.clone();
    el().key(key).role("button").label(format!("Browse {}", brand.name)).size(w, h).focusable(true).no_focus_ring().press_on_return().cursor(rune::Cursor::Pointer)
        .on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on)).on_press_tx(move |s: &mut Bloom, tx: &mut Tx| s.open(to, tx)).child(face)
}

/// What a category page shows.
#[derive(Default)]
pub struct Browse {
    pub series: bool, pub sort: BrowseSort,
    pub items: Vec<Id<Title>>, pub paging: Paging,
    /// The window came close to the last title.
    pub near: Cell<bool>,
}

fn browsed(app: &Bloom, shelf: Id<Discovery>, brand: Id<Brand>) -> Option<(&Discovery, &Brand, bool, bool)> {
    let shelf = app.library.discover.iter().find(|one| one.id == shelf)?;
    // Studios make movies and networks air series; a genre has both.
    let brand = shelf.brands.iter().find(|one| one.id == brand)?;
    Some((shelf, brand, brand.movies.is_some(), brand.series.is_some()))
}

/// The titles the page of a brand shows.
pub fn browsing(app: &Bloom, shelf: Id<Discovery>, brand: Id<Brand>) -> Vec<Id<Title>> { browsed(app, shelf, brand).map(|_| app.browse.items.clone()).unwrap_or_default() }

fn browse_key(title: Id<Title>) -> String { keys::card("browse", title) }

const KINDS: [(&str, &str, bool); 2] = [("browse-movies", "Movies", false), ("browse-shows", "Shows", true)];
const SORTS: [(&str, &str, BrowseSort); 3] = [("browse-popular", "Popular", BrowseSort::Popularity), ("browse-rated", "Top rated", BrowseSort::VoteAverage), ("browse-newest", "Newest", BrowseSort::ReleaseDate)];

pub fn browse_rows(app: &Bloom, u: &Ui, shelf: Id<Discovery>, brand: Id<Brand>) -> Vec<Row> {
    let Some((_, _, movies, series)) = browsed(app, shelf, brand) else { return Vec::new() };
    let kinds = KINDS.iter().filter(|_| movies && series).map(|kind| kind.0.to_owned());
    vec![
        Row::new("browse-tools", kinds.chain(SORTS.iter().map(|sort| sort.0.to_owned()))),
        Row::grid(format!("browse-{shelf}-{brand}"), app.browse.items.iter().copied().map(browse_key), u.m.grid_columns),
    ]
}

pub fn browse_view(app: &Bloom, u: &Ui, shelf: Id<Discovery>, brand: Id<Brand>) -> El {
    let m = &u.m;
    let Some((group, brand, movies, series)) = browsed(app, shelf, brand) else { return el() };
    let mut tools = row().center_y().gap(m.control_gap);
    if movies && series {
        tools = tools.children(KINDS.map(|(id, label, wanted)| Button::new(id, label).selected(app.browse.series == wanted).build(u, move |s: &mut Bloom, tx: &mut Tx| { s.browse.series = wanted; s.load(s.page, tx); })
            .on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(id, on)))).child(el().w(m.space_l));
    }
    tools = tools.children(SORTS.map(|(id, label, sort)| Button::new(id, label).selected(app.browse.sort == sort).build(u, move |s: &mut Bloom, tx: &mut Tx| { s.browse.sort = sort; s.load(s.page, tx); })
        .on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(id, on))));
    let header = page::header(u, &brand.name, group.title.trim_end_matches('s'), Some(tools));
    if let Some(waiting) = page::waiting(app, u, "Loading…", "Couldn't load titles") { return page::plain(u, None, header, waiting); }
    let items = app.browse.items.clone();
    if items.is_empty() {
        return page::plain(u, None, header, col().w_full().h_full().justify_center().child(u.state_message(icons::EXPLORE, "Nothing here yet", "There are no titles to show for this choice.", None)));
    }
    let art = items.iter().find(|&&at| app.focused == browse_key(at)).or(items.first()).map(|&at| &app.library.titles[at]).map(|t| (t.id.tag(), &t.backdrop));
    page::plain(u, art, header, page::card_grid(u, "browse-scroll", items.len(), move |app, u, i, width| {
        if i + 2 * u.m.grid_columns >= items.len() && app.browse.paging.more && app.browse.paging.reading.is_none() && !app.browse.near.replace(true) { crate::live::WAKE.notify(); }
        title_card(app, u, browse_key(items[i]), items[i], false, Some(width))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(page: i32, next_page: i32, has_more: bool) -> DiscoverRow { DiscoverRow { page, next_page, has_more, ..DiscoverRow::default() } }

    #[test]
    fn pages_follow_the_server_and_one_is_read_at_a_time() {
        let mut paging = Paging::after(&row(1, 4, true));
        assert_eq!((paging.begin(), paging.begin()), (Some(4), None));
        assert!(!paging.read(20, &row(4, 0, true)));
        assert_eq!(paging.begin(), Some(5));
        assert!(!paging.read(3, &row(5, 0, false)));
        assert_eq!(paging.begin(), None, "that was the last page");
    }

    #[test]
    fn pages_with_nothing_new_are_read_past_but_not_forever() {
        let mut paging = Paging::start();
        paging.begin();
        assert!(paging.read(0, &row(1, 0, true)));
        paging.begin();
        assert!(paging.read(0, &row(2, 0, true)));
        paging.begin();
        assert!(!paging.read(0, &row(3, 0, true)));
        assert_eq!(paging.begin(), None);
    }

    #[test]
    fn a_page_that_does_not_advance_or_fails_ends_the_list() {
        let mut stuck = Paging::after(&row(2, 2, true));
        assert_eq!(stuck.begin(), None);
        let mut failed = Paging::start();
        failed.begin();
        failed.failed();
        assert_eq!(failed.begin(), None);
    }
}
