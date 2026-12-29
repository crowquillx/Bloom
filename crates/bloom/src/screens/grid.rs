//! A library, or every library of one kind: its titles with every sort and filter, its own shelves,
//! and its collections.

use super::{actions, title_card};
use crate::app::{Bloom, Page};
use crate::icons;
use crate::library::{self, Kind, Library, sort_name};
use crate::nav::Row;
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::dialog::Dialog;
use crate::ui::form::{Control, Form};
use crate::ui::menu::{At, Item, Menu};
use crate::ui::page;
use bloom_models::provider::{ProviderCatalogTriState as TriState, ProviderLibraryQueryCapabilities, ResolutionFilter, SeriesStatusFilter};
use bloom_models::{LibraryFilter, LibrarySort};
use rune::{El, Tx, col, el, row};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

const SORTS: [(LibrarySort, &str); 10] = [
    (LibrarySort::LibraryOrder, "Library order"), (LibrarySort::Title, "Title"), (LibrarySort::ReleaseDate, "Release date"), (LibrarySort::DateAdded, "Date added"),
    (LibrarySort::Rating, "Rating"), (LibrarySort::Year, "Year"), (LibrarySort::DatePlayed, "Last watched"), (LibrarySort::Runtime, "Runtime"),
    (LibrarySort::RecentlyUpdated, "New episodes"), (LibrarySort::Random, "Random"),
];

fn sort_label(sort: LibrarySort) -> &'static str { SORTS.iter().find(|known| known.0 == sort).map_or("", |known| known.1) }

/// The filters that are lists of the library's own words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Facet { Genres, Tags, Studios }

impl Facet {
    const ALL: [(Self, &str, &str); 3] = [(Self::Genres, "Genres", "filter-genres"), (Self::Tags, "Tags", "filter-tags"), (Self::Studios, "Studios", "filter-studios")];
    /// A series comes from a network rather than a studio.
    fn label(self, kind: Kind) -> &'static str { if self == Self::Studios && kind == Kind::Series { "Networks" } else { Self::ALL[self as usize].1 } }
}

/// What a library page asks for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    pub search: String,
    pub sort: LibrarySort,
    /// Unset follows the sort: newest and highest first, titles A to Z.
    pub descending: Option<bool>,
    pub watched: TriState, pub favorite: TriState,
    pub added_days: Option<i64>,
    pub status: Option<SeriesStatusFilter>, pub resolution: Option<ResolutionFilter>,
    /// First and last year.
    pub years: Option<(i32, i32)>,
    /// Lowest rating, in half points out of 10.
    pub rating: i32,
    /// By [`Facet`].
    pub picked: [BTreeSet<String>; 3],
}

impl Query {
    pub fn is_descending(&self) -> bool {
        self.descending.unwrap_or(matches!(self.sort, LibrarySort::ReleaseDate | LibrarySort::DateAdded | LibrarySort::Rating | LibrarySort::Year | LibrarySort::DatePlayed | LibrarySort::RecentlyUpdated))
    }

    /// How many filters are on. The sort and the search have controls of their own.
    pub fn filters(&self) -> usize {
        [self.watched != TriState::Any, self.favorite != TriState::Any, self.added_days.is_some(), self.status.is_some(), self.resolution.is_some(), self.years.is_some(), self.rating > 0]
            .into_iter().filter(|on| *on).count() + self.picked.iter().map(BTreeSet::len).sum::<usize>()
    }

    fn unfiltered(&self) -> Self { Self { sort: self.sort, descending: self.descending, ..Self::default() } }
}

/// What the server answered. A place that has not been read yet is `None`.
#[derive(Default)]
pub struct Found {
    pub items: Vec<Option<usize>>,
    /// Where each letter starts, in title order.
    pub letters: Vec<(char, usize)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look { #[default] Titles, Shelves, Collections }

/// The filters panel, or one of its lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel { Filters, List(Facet) }

#[derive(Default)]
pub struct Grid {
    pub query: Query, pub found: Found, pub look: Look, pub panel: Option<Panel>,
    /// The words of the library, by [`Facet`].
    pub words: [Vec<String>; 3],
    pub shelves: Vec<library::Row>,
    /// The shelves the server has more titles for, and whether they are on their way at all.
    pub more: BTreeSet<String>, pub shelves_busy: bool,
    /// The shelves whose other titles could not be read. Each ends in a button to ask again.
    pub broken: BTreeSet<String>,
    /// Into [`Library::collections`].
    pub collections: Vec<usize>,
    /// They are the whole server's, as it cannot say which touch this library; and why they could not be read.
    pub server_wide: bool, pub no_collections: Option<String>,
    /// The sorts and filters the server has.
    pub can: ProviderLibraryQueryCapabilities,
    /// The parts of the list that were asked for, and a place on screen that was not.
    pub asked: BTreeSet<usize>, pub missing: Cell<Option<usize>>,
    /// Letters that came before the titles did, and how many titles they are for.
    pub early: Option<(usize, Vec<(char, usize)>)>,
    /// Several libraries as one list, and whether more of it is on its way.
    pub combined: Option<crate::live::pages::Combined>, pub reading_on: bool,
    /// Which list this is, by [`Bloom::next_list`]; 0 before there is one. Parts of it that come later
    /// belong to it alone, and focus does not remember a card of an earlier one.
    pub answer: u32,
    /// After a failure, when to go on reading.
    pub hold_until: f64,
}

/// The page's name, how many titles it has, the kind of them, and whether it is one library.
struct Place { name: String, total: usize, kind: Kind, single: bool }

fn place(library: &Library, page: Page) -> Place {
    let views = views(library, page);
    let kind = views.first().map_or(if page == Page::Series { Kind::Series } else { Kind::Movie }, |&at| library.views[at].kind);
    let name = match page { Page::Library(at) => library.views.get(at).map_or("", |view| view.name.as_str()), _ if kind == Kind::Movie => "Movies", _ => "Series" };
    Place { name: name.into(), total: views.iter().map(|&at| library.views[at].total).sum(), kind, single: views.len() == 1 }
}

/// The libraries a page shows. They always are on one server.
pub fn views(library: &Library, page: Page) -> Vec<usize> {
    let first = |kind| library.views.iter().position(|view| view.kind == kind);
    let first = match page { Page::Library(at) => return (at < library.views.len()).then_some(at).into_iter().collect(), Page::Combined(at) => Some(at), Page::Movies => first(Kind::Movie), _ => first(Kind::Series) };
    let Some(first) = first.and_then(|at| library.views.get(at)) else { return Vec::new() };
    (0..library.views.len()).filter(|&at| library.views[at].kind == first.kind && library.views[at].connection == first.connection).collect()
}

/// The sorts that make sense here: only series gain episodes.
fn sorts(app: &Bloom, place: &Place) -> Vec<(LibrarySort, &'static str)> {
    let can = &app.grid.can;
    SORTS.into_iter().filter(|(sort, _)| (*sort == LibrarySort::LibraryOrder || can.sorts.contains(sort)) && (*sort != LibrarySort::RecentlyUpdated || place.kind == Kind::Series && place.single)
        && !(place.kind == Kind::Series && can.series_excluded_sorts.contains(sort))).collect()
}

/// Asks for the page anew, after it opened or its query changed.
pub fn read(s: &mut Bloom) {
    if s.live.is_some() { return crate::live::pages::library(s); }
    let place = place(&s.library, s.page);
    s.grid.found = local(&s.library, s.page, &s.grid.query);
    s.grid.answer = s.next_list();
    let members = members(&s.library, s.page);
    let words = |of: &dyn Fn(usize) -> Vec<String>| members.iter().flat_map(|&at| of(at)).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
    s.grid.words = [words(&|at| s.library.details.get(&at).map(|d| d.genres.clone()).unwrap_or_default()), Vec::new(), Vec::new()];
    // A saved library has no shelves of its own, so they are made from its genres.
    s.grid.shelves = if place.single { s.grid.words[0].iter().filter_map(|genre| {
        let items: Vec<usize> = members.iter().copied().filter(|at| s.library.details.get(at).is_some_and(|d| d.genres.contains(genre))).collect();
        (items.len() > 2).then(|| library::Row { id: genre.to_lowercase().replace(' ', "-"), title: genre.clone(), landscape: false, items })
    }).collect() } else { Vec::new() };
    s.grid.collections = if place.single { (0..s.library.collections.len()).collect() } else { Vec::new() };
}

/// Runs the query again and shows its best answer first.
fn change(s: &mut Bloom, edit: impl FnOnce(&mut Query)) { edit(&mut s.grid.query); read(s); }

fn members(library: &Library, page: Page) -> Vec<usize> {
    let views = views(library, page);
    if let [only] = views[..] { return library.views[only].items.clone(); }
    let mut items: Vec<usize> = views.into_iter().flat_map(|at| library.views[at].items.iter().copied()).collect();
    items.sort_unstable();
    items.dedup();
    items
}

/// Answers a query from what is at hand, for a saved library.
fn local(library: &Library, page: Page, query: &Query) -> Found {
    let titles = &library.titles;
    let year = |at: usize| titles[at].years.get(..4).and_then(|year| year.parse::<i32>().ok());
    let score = |at: usize| titles[at].score.parse::<f32>().unwrap_or(0.0);
    let is = |wanted: TriState, on: bool| match wanted { TriState::Any => true, TriState::Yes => on, TriState::No => !on };
    let needle = query.search.to_lowercase();
    let mut items = members(library, page);
    items.retain(|&at| {
        let t = &titles[at];
        t.name.to_lowercase().contains(&needle) && is(query.watched, t.watched) && is(query.favorite, t.favorite) && score(at) >= query.rating as f32 / 2.0
            && query.years.is_none_or(|(from, to)| year(at).is_some_and(|year| (from..=to).contains(&year)))
            && query.resolution.is_none_or(|wanted| t.quality.iter().any(|q| q == "4K" || wanted == ResolutionFilter::Hd && q.contains("1080")))
            && query.status.is_none_or(|wanted| t.years.ends_with("Present") == (wanted == SeriesStatusFilter::Continuing))
            && (query.picked[0].is_empty() || library.details.get(&at).is_some_and(|d| d.genres.iter().any(|genre| query.picked[0].contains(genre))))
    });
    match query.sort {
        LibrarySort::Year | LibrarySort::ReleaseDate => items.sort_by_key(|&at| year(at)),
        LibrarySort::Rating => items.sort_by(|&a, &b| score(a).total_cmp(&score(b))),
        LibrarySort::Random => items.sort_by_key(|&at| at.wrapping_mul(2_654_435_761) % 1009),
        _ => items.sort_by_cached_key(|&at| sort_name(&titles[at].name)),
    }
    if query.is_descending() { items.reverse(); }
    let mut letters: Vec<(char, usize)> = Vec::new();
    if matches!(query.sort, LibrarySort::Title | LibrarySort::LibraryOrder) {
        for (at, &item) in items.iter().enumerate() {
            let letter = sort_name(&titles[item].name).chars().next().filter(char::is_ascii_alphabetic).map_or('#', |c| c.to_ascii_uppercase());
            if !letters.iter().any(|known| known.0 == letter) { letters.push((letter, at)); }
        }
    }
    Found { items: items.into_iter().map(Some).collect(), letters }
}

fn key(at: usize) -> String { format!("grid-{at}") }

/// The place in the grid of a card, by its key.
fn index(key: &str) -> Option<usize> { key.strip_prefix("grid-")?.parse().ok() }

/// Where any card of this page's grids is.
fn slot(key: &str) -> Option<usize> { index(key).or_else(|| key.strip_prefix("libcollection-")?.parse().ok()) }

/// The title of the card with this key.
pub(crate) fn title_at(app: &Bloom, key: &str) -> Option<usize> { *app.grid.found.items.get(index(key)?)? }

/// The rail is for title order, where a letter is a place in the list.
fn has_rail(app: &Bloom) -> bool { app.grid.look == Look::Titles && app.grid.found.items.len() > 20 && !app.grid.found.letters.is_empty() }

fn retry_key(shelf: &str) -> String { format!("libshelf-{shelf}-retry") }

/// Asks for the rest of a shelf again. The button goes away, so focus moves to the last title.
fn retry_shelf(s: &mut Bloom, shelf: &str, tx: &mut Tx) {
    s.grid.broken.remove(shelf);
    let last = s.grid.shelves.iter().find(|row| row.id == shelf).and_then(|row| Some(shelf_key(s, row, *row.items.last()?)));
    match last { Some(key) => s.focus(key, tx), None => s.enter_page(tx) }
    crate::live::pages::whole_shelf(s, shelf.to_owned());
}

/// Stands where the next titles of a shelf would be, as large as one of them.
fn retry_card(u: &Ui, shelf: &str) -> El {
    let (key, name) = (retry_key(shelf), shelf.to_owned());
    let watch = key.clone();
    col().size(u.m.poster_w, u.m.poster_h()).justify_center().items_center().gap(u.m.space_m).child(u.body("Couldn't load the rest").color(u.c.text_2).wrap()).child(Button::new(&key, "Try again").icon(icons::REFRESH).build(u, move |s: &mut Bloom, tx: &mut Tx| retry_shelf(s, &name, tx)).on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on)))
}

/// The titles of this page's shelves, with what their cards' keys start with.
pub fn shelved(app: &Bloom) -> impl Iterator<Item = (String, &[usize])> { app.grid.shelves.iter().map(|shelf| (format!("libshelf-{}", shelf.id), &shelf.items[..])) }

fn shelf_key(app: &Bloom, shelf: &library::Row, at: usize) -> String { format!("libshelf-{}-{}", shelf.id, app.library.titles[at].id) }

/// The ways to look at this library. The server's shelves and collections belong to one library.
fn looks(app: &Bloom, place: &Place) -> Vec<(Look, &'static str)> {
    let (shelves, collections) = (place.single && !app.grid.shelves.is_empty(), place.single && (!app.grid.collections.is_empty() || app.grid.no_collections.is_some()));
    let shelves = shelves || app.grid.look == Look::Shelves;
    [(Look::Titles, "All titles", true), (Look::Shelves, "Shelves", shelves), (Look::Collections, "Collections", collections)].into_iter().filter(|look| look.2).map(|look| (look.0, look.1)).collect()
}

/// Another way to look at the library. Its own shelves are remembered for the next time.
fn show(s: &mut Bloom, look: Look) {
    s.grid.look = look;
    let views = views(&s.library, s.page);
    if let [only] = views[..] && look != Look::Collections { s.config.set_library_shelves_shown(&s.library.views[only].id, look == Look::Shelves); }
}

/// The shelf whose end is near, by its focused card or, with a mouse, by how far it was moved.
pub fn ending(app: &Bloom) -> Option<String> {
    let grid = &app.grid;
    if grid.look != Look::Shelves || grid.more.is_empty() { return None; }
    grid.shelves.iter().filter(|shelf| grid.more.contains(&shelf.id) && !grid.broken.contains(&shelf.id)).find(|shelf| {
        shelf.items.iter().rev().take(5).any(|&at| app.focused == shelf_key(app, shelf, at)) || app.is_desktop() && app.shelf_offsets.borrow().get(&format!("libshelf-{}-track", shelf.id)).is_some_and(|x| *x > 0.0)
    }).map(|shelf| shelf.id.clone())
}

fn collection_key(at: usize) -> String { format!("libcollection-{at}") }

fn tools(app: &Bloom, place: &Place) -> Vec<String> {
    let titles = app.grid.look == Look::Titles;
    let mut keys = Vec::new();
    if looks(app, place).len() > 1 { keys.push("grid-look"); }
    if titles { keys.extend(["grid-sort", "grid-order", "grid-filters", "grid-search"]); }
    // A shuffle is of one library.
    let can = views(&app.library, app.page).first().is_none_or(|&at| app.can_on(&app.library.views[at].connection).shuffle.library);
    if titles && (app.live.is_none() || place.single && can && !app.grid.found.items.is_empty()) { keys.push("grid-shuffle"); }
    keys.into_iter().map(String::from).collect()
}

pub fn rows(app: &Bloom, u: &Ui, page: Page) -> Vec<Row> {
    let grid = &app.grid;
    let place = place(&app.library, page);
    let tools = Row::new("grid-tools", tools(app, &place));
    let mut rows = vec![tools];
    match grid.look {
        Look::Titles => {
            let clear = (grid.found.items.is_empty() && narrowed(&grid.query)).then(|| "grid-clear".to_owned());
            rows.push(Row::grid(format!("grid-{page:?}-{}", grid.answer), (0..grid.found.items.len()).map(key).chain(clear), u.m.grid_columns));
        }
        Look::Shelves => rows.extend(grid.shelves.iter().map(|shelf| Row::new(format!("libshelf-{}", shelf.id), shelf.items.iter().map(|&at| shelf_key(app, shelf, at)).chain(grid.broken.contains(&shelf.id).then(|| retry_key(&shelf.id)))))),
        Look::Collections => rows.push(Row::grid("libcollections", (0..app.grid.collections.len()).map(collection_key).chain(grid.no_collections.is_some().then(|| "libcollections-retry".to_owned())), u.m.grid_columns)),
    }
    rows
}

fn narrowed(query: &Query) -> bool { query.filters() > 0 || !query.search.is_empty() }

/// The letters, as a column of their own beside the grid.
pub fn rail(app: &Bloom) -> Vec<String> {
    if !has_rail(app) { return Vec::new(); }
    app.grid.found.letters.iter().map(|(letter, _)| format!("letter-{letter}")).collect()
}

/// The letter of a card, to enter the rail beside it.
pub fn letter_key(app: &Bloom, card: &str) -> Option<String> {
    let at = index(card)?;
    app.grid.found.letters.iter().rev().find(|(_, from)| *from <= at).map(|(letter, _)| format!("letter-{letter}"))
}

/// Moves focus to the first title under a letter.
fn jump(s: &mut Bloom, letter_key: &str, tx: &mut Tx) {
    let place = letter_key.chars().last().and_then(|wanted| s.grid.found.letters.iter().find(|(letter, _)| *letter == wanted)).map(|found| found.1);
    if let Some(at) = place { s.focus(key(at), tx); }
}

/// What the scroller has to look for to show a card that may not be built yet.
pub fn path(app: &Bloom, key: &str) -> Option<String> {
    let at = slot(key)?;
    Some(page::card_path(at / app.ui(app.window.get()).m.grid_columns.max(1), key))
}

fn count(n: usize) -> String { if n == 1 { "1 title".into() } else { format!("{n} titles") } }

pub fn view(app: &Bloom, u: &Ui, page: Page) -> El {
    let m = &u.m;
    let place = place(&app.library, page);
    let grid = &app.grid;
    let (query, items) = (&grid.query, &grid.found.items);
    let found = items.len();
    let narrowed = narrowed(query);
    let detail = match grid.look {
        Look::Titles if narrowed => format!("{found} of {}", count(place.total)),
        Look::Collections if grid.collections.is_empty() => String::new(),
        Look::Collections => format!("{}{}", if grid.collections.len() == 1 { "1 collection".into() } else { format!("{} collections", grid.collections.len()) }, if grid.server_wide { " on this server" } else { "" }),
        // Counted once the titles were read.
        _ if place.total == 0 && found > 0 => count(found),
        _ if place.total == 0 => String::new(),
        _ => count(place.total),
    };
    // In a merged space, whose library it is.
    let source = views(&app.library, app.page).first().and_then(|&at| app.sources.get(&app.library.views[at].connection)).map(String::as_str);
    let detail = source.into_iter().chain([detail.as_str()]).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("  ·  ");
    let header = page::header(u, &place.name, &detail, Some(toolbar(app, u, &place)));
    // The titles before a change stay until the new ones are here.
    let busy = matches!(app.reading.get(&app.page), Some(page::Reading::Busy));
    if (!busy || items.is_empty()) && let Some(waiting) = page::waiting(app, u, "Loading titles…", "Couldn't load this library") { return page::plain(u, None, header, waiting); }
    let art = |at: Option<usize>| at.map(|at| &app.library.titles[at]).map(|t| (t.id.as_str(), &t.backdrop));
    if grid.look == Look::Shelves && grid.shelves.is_empty() { return page::plain(u, None, header, page::busy(u, "Loading shelves…")); }
    if grid.look == Look::Shelves {
        let shown = grid.shelves.iter().flat_map(|shelf| shelf.items.iter().map(move |&at| (shelf, at)));
        let focused = shown.clone().find(|(shelf, at)| app.focused == shelf_key(app, shelf, *at)).or_else(|| shown.clone().next()).map(|(_, at)| at);
        let list = page::scroller(u, "grid-shelves").scroll_margin(m.header * 2.0).scroll_edge_fade(m.shelf_room).pt(m.space_l).gap(m.section_gap - m.shelf_room).children(grid.shelves.iter().map(|shelf| {
            // The whole of one may be hundreds of titles.
            let (id, name) = (format!("libshelf-{}", shelf.id), shelf.id.clone());
            let find = move |s: &Bloom, place: usize| { let shelf = s.grid.shelves.iter().find(|shelf| shelf.id == name)?; let at = *shelf.items.get(place)?; Some((shelf_key(s, shelf, at), at)) };
            let (named, u) = (find.clone(), *u);
            // One more than there are titles where the rest could not be read.
            let (again, other) = (shelf.id.clone(), shelf.id.clone());
            let track = page::long_track(&u, app, &format!("{id}-track"), shelf.items.len() + usize::from(grid.broken.contains(&shelf.id)), m.poster_w,
                move |s, place| named(s, place).map_or_else(|| retry_key(&again), |found| found.0).into(), move |s, place| find(s, place).map_or_else(|| retry_card(&u, &other), |(key, at)| title_card(s, &u, key, at, false, None)));
            page::shelf_over(&u, &id, &shelf.title, "", format!("{id}-track"), track)
        }));
        return page::plain(u, art(focused), header, list);
    }
    if grid.look == Look::Collections && let (true, Some(why)) = (grid.collections.is_empty(), &grid.no_collections) {
        let again = Button::new("libcollections-retry", "Try again").build(u, |s: &mut Bloom, tx: &mut Tx| { s.grid.no_collections = None; s.grid.look = Look::Titles; crate::live::pages::around(s); s.enter_page(tx); }).on_focus_change(|s: &mut Bloom, on, _| s.on_focus("libcollections-retry", on));
        return page::plain(u, None, header, col().w_full().h_full().justify_center().child(u.state_message(icons::ERROR, "Couldn't load the collections", why, Some(again))));
    }
    if grid.look == Look::Collections {
        let list = page::card_grid(u, "grid-collections", grid.collections.len(), |app, u, at, width| super::collection::card_sized(app, u, collection_key(at), app.grid.collections[at], Some(width)));
        let focused = app.focused.strip_prefix("libcollection-").and_then(|at| grid.collections.get(at.parse::<usize>().ok()?)).or(grid.collections.first()).map(|&at| &app.library.collections[at]);
        return page::plain(u, focused.map(|collection| (collection.id.as_str(), &collection.backdrop)), header, list);
    }
    if items.is_empty() {
        let clear = Button::new("grid-clear", "Show everything").build(u, |s: &mut Bloom, tx: &mut Tx| { change(s, |query| *query = query.unfiltered()); s.enter_page(tx); });
        let message = if narrowed { u.state_message(icons::MOVIE, "Nothing matches", "No title in this library fits what you asked for.", Some(clear)) }
            else { u.state_message(icons::MOVIE, "Nothing here yet", "Titles show up here as soon as your server adds some.", None) };
        return page::plain(u, None, header, col().w_full().h_full().justify_center().child(message));
    }
    let list = page::card_grid(u, "grid-scroll", items.len(), |app, u, at, width| match app.grid.found.items.get(at).copied().flatten() {
        Some(title) => {
            // It is from the last time, so the server is asked about it as well.
            if app.live.is_some() && app.grid.combined.is_none() && !app.grid.asked.contains(&(at / crate::live::pages::PAGE)) { app.grid.missing.set(Some(at)); }
            title_card(app, u, key(at), title, false, Some(width))
        }
        None => { app.grid.missing.set(Some(at)); empty_card(u, at, width) }
    });
    let mut body = el().w_full().h_full().child(list);
    if has_rail(app) { body = body.child(rail_view(app, u)); }
    page::plain(u, art(title_at(app, &app.focused).or_else(|| items.iter().copied().flatten().next())), header, body)
}

/// A place whose title is still on its way. It takes focus, so the arrows never stop.
fn empty_card(u: &Ui, at: usize, width: f32) -> El {
    let art = u.ring(el().size(width, (width * 1.5).round()).radius(u.m.radius_art).fill(u.c.placeholder), u.m.radius_art);
    let watch = key(at);
    col().key(key(at)).label("Loading").w(width).focusable(true).no_focus_ring().on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on))
        .child(art.focus_ring_for(key(at), u.m.ring_w, u.m.ring_gap, u.c.ring))
}

fn toolbar(app: &Bloom, u: &Ui, place: &Place) -> El {
    let query = &app.grid.query;
    let descending = query.is_descending();
    let sorts = sorts(app, place);
    let filters = query.filters();
    let label = |key: &str| -> (String, &'static str) { match key {
        "grid-look" => (match app.grid.look { Look::Titles => "All titles", Look::Shelves => "Shelves", Look::Collections => "Collections" }.into(), icons::VIEW_LIST),
        "grid-sort" => (sort_label(query.sort).into(), icons::SWAP_VERT),
        "grid-order" => (if descending { "Descending" } else { "Ascending" }.into(), if descending { icons::ARROW_DOWN } else { icons::ARROW_UP }),
        "grid-filters" => (if filters > 0 { format!("Filters · {filters}") } else { "Filters".into() }, icons::TUNE),
        "grid-search" => (if query.search.is_empty() { "Search".into() } else { format!("“{}”", query.search) }, icons::SEARCH),
        _ => ("Shuffle".into(), icons::SHUFFLE),
    } };
    row().center_y().gap(u.m.control_gap).children(tools(app, place).into_iter().map(|key| {
        let (name, glyph) = label(&key);
        let watch = key.clone();
        let button = if key == "grid-order" { Button::icon_only(key.clone(), glyph, &name) } else { Button::new(key.clone(), &name).icon(glyph) };
        let button = button.selected(key == "grid-filters" && filters > 0 || key == "grid-search" && !query.search.is_empty());
        match key.as_str() {
            "grid-look" => button.build(u, |s: &mut Bloom, tx: &mut Tx| {
                let items = looks(s, &self::place(&s.library, s.page)).into_iter().map(|(look, label)| Item::new(label, move |s: &mut Bloom, _: &mut Tx| show(s, look)).checked(s.grid.look == look)).collect();
                s.open_menu(Menu { title: "Show".into(), at: At::Below("grid-look".into()), items, opener: "grid-look".into() }, tx);
            }),
            "grid-sort" => button.build(u, { let sorts = sorts.clone(); move |s: &mut Bloom, tx: &mut Tx| {
                let now = s.grid.query.sort;
                let items = sorts.iter().map(|&(sort, label)| Item::new(label, move |s: &mut Bloom, _: &mut Tx| change(s, |query| (query.sort, query.descending) = (sort, None))).checked(now == sort)).collect();
                s.open_menu(Menu { title: "Sort by".into(), at: At::Below("grid-sort".into()), items, opener: "grid-sort".into() }, tx);
            } }),
            "grid-order" => button.build(u, |s: &mut Bloom, _: &mut Tx| change(s, |query| query.descending = Some(!query.is_descending()))),
            "grid-filters" => button.build(u, |s: &mut Bloom, tx: &mut Tx| open_panel(s, Panel::Filters, None, tx)),
            "grid-search" => button.build(u, |s: &mut Bloom, tx: &mut Tx| {
                let text = s.grid.query.search.clone();
                s.open_dialog(Dialog::prompt("Search this library", "Title", &text, "Search", "grid-search", |s, text, _| { let text = text.to_owned(); change(s, |query| query.search = text); }).may_be_empty(), tx);
            }),
            _ => button.build(u, shuffle),
        }.on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on))
    }))
}

/// Plays the titles that are shown, in a random order.
fn shuffle(s: &mut Bloom, tx: &mut Tx) {
    if s.live.is_some() {
        // A kind with one library is that library.
        let views = &s.library.views;
        let kind = match s.page { Page::Movies => Some(Kind::Movie), Page::Series => Some(Kind::Series), _ => None };
        let at = match s.page { Page::Library(at) => Some(at), _ => views.iter().position(|view| Some(view.kind) == kind) };
        if let Some(at) = at { actions::shuffle(s, actions::Pool::Library(at), tx); }
        return;
    }
    let seed = (s.clock * 1000.0) as usize;
    let items: Vec<usize> = s.grid.found.items.iter().copied().flatten().collect();
    if let Some(&first) = items.get(seed % items.len().max(1)) { s.play(first, tx); }
}

fn rail_view(app: &Bloom, u: &Ui) -> El {
    let (c, m) = (&u.c, &u.m);
    let here = letter_key(app, &app.focused);
    let size = (m.caption * 1.7).round();
    let letters = rail(app).into_iter().map(|key| {
        let on = here.as_ref() == Some(&key) || app.focused == key;
        let label = key.chars().last().unwrap_or('#').to_string();
        let (target, watched) = (key.clone(), key.clone());
        let e = row().key(key).role("button").label(format!("Jump to {label}")).size(size, size).center().radius(size / 2.0).hover_fill(c.fill_hover)
            .cursor(rune::Cursor::Pointer).child(u.caption(label).color(if on { c.accent } else { c.text_3 }));
        u.ring(e.focusable(true), size / 2.0).press_on_return().on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watched, on))
            .on_press_tx(move |s: &mut Bloom, tx: &mut Tx| jump(s, &target, tx))
    });
    let inset = ((m.page_x - size) / 2.0).max(0.0);
    col().key("rail").pin(None, Some(0.0), Some(inset), Some(0.0)).justify_center().role("navigation").label("Letters").children(letters)
}

// The filters panel.

pub fn open_panel(s: &mut Bloom, panel: Panel, focus: Option<&str>, tx: &mut Tx) {
    s.grid.panel = Some(panel);
    let first = focus.map(str::to_owned).or_else(|| panel_rows(s).first().and_then(|row| row.keys.first().cloned())).unwrap_or_default();
    s.focus(first, tx);
}

/// Back from a list to the filters, and from those to the page.
pub fn close_panel(s: &mut Bloom, tx: &mut Tx) {
    match s.grid.panel.take() {
        Some(Panel::List(facet)) => open_panel(s, Panel::Filters, Some(Facet::ALL[facet as usize].2), tx),
        Some(Panel::Filters) => s.focus("grid-filters".into(), tx),
        None => {}
    }
}

/// A row of a few choices, the first of which is no filter.
fn choice<T: Copy + PartialEq + 'static>(form: &mut Form, id: &str, title: &str, options: &[(&str, T)], now: T, set: fn(&mut Query, T)) {
    let values: Vec<T> = options.iter().map(|option| option.1).collect();
    let at = values.iter().position(|value| *value == now);
    form.add(id, title, "", Control::Choice { options: options.iter().map(|option| option.0.to_owned()).collect(), at, set: Rc::new(move |s, at, _| { let value = values[at]; change(s, |query| set(query, value)); }) });
}

fn filters(app: &Bloom) -> Form<'_> {
    let mut form = Form::new(&app.config);
    let (grid, kind) = (&app.grid, place(&app.library, app.page).kind);
    let query = &grid.query;
    let can = |filter: LibraryFilter| grid.can.filters.contains(&filter);
    if can(LibraryFilter::Watched) { choice(&mut form, "filter-watched", "Watched", &[("Any", TriState::Any), ("Unwatched", TriState::No), ("Watched", TriState::Yes)], query.watched, |query, on| query.watched = on); }
    if can(LibraryFilter::Favorite) { choice(&mut form, "filter-favorite", "Favorites", &[("Any", TriState::Any), ("Favorites only", TriState::Yes), ("Not favorites", TriState::No)], query.favorite, |query, on| query.favorite = on); }
    for (facet, _, id) in Facet::ALL {
        let title = facet.label(kind);
        if grid.words[facet as usize].is_empty() || !can([LibraryFilter::Genres, LibraryFilter::Tags, LibraryFilter::Studios][facet as usize]) { continue; }
        let picked: Vec<&str> = query.picked[facet as usize].iter().map(String::as_str).collect();
        let label = match picked.as_slice() { [] => "Any".to_owned(), [one] => (*one).to_owned(), [one, rest @ ..] => format!("{one} +{}", rest.len()) };
        form.button(id, title, "", label, move |s: &mut Bloom, tx: &mut Tx| open_panel(s, Panel::List(facet), None, tx));
    }
    let this_year = i32::from(library::today().year());
    let decade = |from: i32| (from, from + 9);
    let mut decades: Vec<(String, Option<(i32, i32)>)> = vec![("Any".into(), None)];
    decades.extend((1920..=this_year / 10 * 10).rev().step_by(10).map(|from| (format!("{from}s"), Some(decade(from)))));
    let at = decades.iter().position(|known| known.1 == query.years);
    decades.push(("From … to …".into(), Some((this_year - 10, this_year))));
    let custom = at.is_none();
    let years: Vec<_> = decades.iter().map(|known| known.1).collect();
    if can(LibraryFilter::Years) { form.add("filter-years", "Years", "", Control::Choice { at: at.or(Some(years.len() - 1)), options: decades.into_iter().map(|known| known.0).collect(), set: Rc::new(move |s, at, _| { let value = years[at]; change(s, |query| query.years = value); }) }); }
    if custom && let Some((from, to)) = query.years {
        for (id, title, value, set) in [("filter-from", "From", from, (|years, value| { years.0 = value; years.1 = years.1.max(value); }) as fn(&mut (i32, i32), i32)), ("filter-to", "To", to, |years, value| { years.1 = value; years.0 = years.0.min(value); })] {
            form.add(id, title, "", Control::Number { value, min: 1900, max: this_year + 1, step: 1, shown: value.to_string(), set: Rc::new(move |s, value, _| change(s, |query| if let Some(years) = &mut query.years { set(years, value); })) });
        }
    }
    let shown = if query.rating == 0 { "Any".to_owned() } else { format!("{}+", f64::from(query.rating) / 2.0) };
    if can(LibraryFilter::Rating) { form.add("filter-rating", "Rating", "", Control::Number { value: query.rating, min: 0, max: 20, step: 1, shown, set: Rc::new(|s, value, _| change(s, |query| query.rating = value)) }); }
    if can(LibraryFilter::AddedSince) { choice(&mut form, "filter-added", "Added", &[("Any time", None), ("Last 7 days", Some(7)), ("Last 30 days", Some(30)), ("Last 90 days", Some(90)), ("Last year", Some(365))], query.added_days, |query, days| query.added_days = days); }
    if kind == Kind::Series && can(LibraryFilter::SeriesStatus) { choice(&mut form, "filter-status", "Status", &[("Any", None), ("Continuing", Some(SeriesStatusFilter::Continuing)), ("Ended", Some(SeriesStatusFilter::Ended))], query.status, |query, status| query.status = status); }
    if kind == Kind::Movie && can(LibraryFilter::Resolution) { choice(&mut form, "filter-resolution", "Resolution", &[("Any", None), ("4K", Some(ResolutionFilter::Uhd)), ("HD and up", Some(ResolutionFilter::Hd))], query.resolution, |query, size| query.resolution = size); }
    form
}

fn list(app: &Bloom, facet: Facet) -> Form<'_> {
    let mut form = Form::new(&app.config);
    for (at, word) in app.grid.words[facet as usize].iter().enumerate() {
        let name = word.clone();
        form.add(format!("word-{at}"), word.as_str(), "", Control::Toggle { on: app.grid.query.picked[facet as usize].contains(word), set: Rc::new(move |s, on, _| {
            let name = name.clone();
            change(s, |query| { let picked = &mut query.picked[facet as usize]; if on { picked.insert(name); } else { picked.remove(&name); } });
        }) });
    }
    form
}

/// The panel's rows, also for the setting that Left and Right change.
pub fn form(app: &Bloom) -> Form<'_> { match app.grid.panel { Some(Panel::List(facet)) => list(app, facet), _ => filters(app) } }

fn can_clear(app: &Bloom) -> bool { match app.grid.panel { Some(Panel::List(facet)) => !app.grid.query.picked[facet as usize].is_empty(), _ => app.grid.query.filters() > 0 } }

pub fn panel_rows(app: &Bloom) -> Vec<Row> {
    let mut rows = form(app).rows();
    rows.push(Row::new("panel-actions", can_clear(app).then_some("panel-clear").into_iter().chain(["panel-done"]).map(String::from)));
    rows
}

/// Beside the titles, which change as filters do.
pub fn panel_view(app: &Bloom, u: &Ui, panel: Panel) -> El {
    let (c, m) = (&u.c, &u.m);
    let title = match panel { Panel::Filters => "Filters", Panel::List(facet) => facet.label(place(&app.library, app.page).kind) };
    let clear = |s: &mut Bloom, tx: &mut Tx| {
        match s.grid.panel { Some(Panel::List(facet)) => change(s, |query| query.picked[facet as usize].clear()), _ => change(s, |query| *query = Query { search: std::mem::take(&mut query.search), ..query.unfiltered() }) }
        s.focus("panel-done".into(), tx);
    };
    let found = app.grid.found.items.len();
    let head = row().w_full().items_end().justify_between().px(m.space_m).child(u.header(title)).child(u.small(count(found)));
    let watch = |key: &'static str| move |s: &mut Bloom, on: bool, _: &mut Tx| s.on_focus(key, on);
    let mut actions = row().w_full().gap(m.control_gap).justify_end();
    if can_clear(app) { actions = actions.child(Button::new("panel-clear", "Clear").build(u, clear).on_focus_change(watch("panel-clear"))); }
    let actions = actions.child(Button::new("panel-done", if panel == Panel::Filters { "Done" } else { "Back" }).primary().build(u, close_panel).on_focus_change(watch("panel-done")));
    let inset = m.nav_inset;
    let side = col().key("filters").role("dialog").label(title).hit().w(m.px(if m.is_desktop() { 400.0 } else { 760.0 })).px(m.space_l).py(m.space_l).gap(m.space_m)
        .fill(c.dialog).border(1.0, c.border).shadow(m.px(12.0), m.px(48.0), c.shadow).radius(m.radius_panel)
        .pin(None, Some(inset), Some(inset), Some(inset)).child(head)
        .child(el().w_full().grow(1.0).min_h(0.0).child(page::scroller(u, format!("panel-{title}").as_str()).scroll_margin(m.button_l).scroll_edge_fade(m.space_l).px(m.ring_gap + m.ring_w).py(m.space_s).child(form(app).view(app, u)))).child(actions);
    el().key("filters-veil").absolute(0.0, 0.0).w_full().h_full().hit().on_press_tx(|s: &mut Bloom, tx: &mut Tx| { s.grid.panel = None; s.focus("grid-filters".into(), tx); }).child(side)
}
