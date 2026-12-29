//! Search: movies, shows and people in the library, and titles the server can be asked for.
//!
//! A TV has its own keyboard beside the results, so a pad alone is enough. Typing on a real keyboard
//! works from anywhere on the page.

use super::title::person_card;
use super::title_card;
use crate::app::Bloom;
use crate::icons;
use crate::library::Kind;
use crate::nav::{Dir, Move, Row};
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::page;
use rune::{El, TextEdit, Tx, col, el, row, text_input};

pub const FIELD: &str = "search-field";
const COLUMNS: usize = 6;
const LETTERS: &str = "abcdefghijklmnopqrstuvwxyz1234567890";

#[derive(Default)]
pub struct Search {
    pub query: TextEdit, pub found: Found,
    /// Where focus was when it crossed from the keyboard to the results, and back.
    left: [Option<String>; 2],
}

/// What the current query matches. Empty queries show suggestions instead.
#[derive(Default)]
pub struct Found { pub shows: Vec<usize>, pub movies: Vec<usize>, pub people: Vec<usize>, pub offers: Vec<usize> }

impl Found {
    fn is_empty(&self) -> bool { self.shows.is_empty() && self.movies.is_empty() && self.people.is_empty() && self.offers.is_empty() }
}

impl Search { fn term(&self) -> &str { self.query.text.trim() } }

/// Runs after every change to the query.
pub fn run(s: &mut Bloom) {
    if s.live.is_some() {
        let term = s.search.term().to_owned();
        if term.is_empty() { s.search.found = Found::default(); }
        return crate::live::pages::search(s, term);
    }
    let words: Vec<String> = s.search.term().to_lowercase().split_whitespace().map(str::to_owned).collect();
    let library = &s.library;
    let matches = |name: &str| { let name = name.to_lowercase(); !words.is_empty() && words.iter().all(|word| name.contains(word.as_str())) };
    let titles = |keep: &dyn Fn(&crate::library::Title) -> bool| library.titles.iter().enumerate().filter(|(_, t)| keep(t) && matches(&t.name)).map(|(at, _)| at).collect();
    s.search.found = Found {
        shows: titles(&|t| t.offer.is_none() && t.kind == Kind::Series), movies: titles(&|t| t.offer.is_none() && t.kind == Kind::Movie),
        offers: titles(&|t| t.offer.is_some()), people: (0..library.people.len()).filter(|&at| matches(&library.people[at].name)).collect(),
    };
}

/// Typing anywhere on the page, or on the keyboard on screen.
pub fn type_text(s: &mut Bloom, text: &str) {
    let mut query = std::mem::take(&mut s.search.query.text);
    query.push_str(text);
    set(s, &query);
}

fn erase(s: &mut Bloom) {
    let mut query = std::mem::take(&mut s.search.query.text);
    query.pop();
    set(s, &query);
}

fn set(s: &mut Bloom, query: &str) {
    // New results start at the best one.
    s.search.left[0] = None;
    s.search.query = TextEdit::new(query);
    run(s);
}

enum Shelf { Titles(Vec<usize>), People(Vec<usize>) }

fn shelves(app: &Bloom) -> Vec<(&'static str, String, Shelf)> {
    let found = &app.search.found;
    if app.search.term().is_empty() {
        // A stride through the library: varied, and the same while the page is open.
        let own: Vec<usize> = if app.live.is_some() { app.library.picks.clone() } else { (0..app.library.titles.len()).collect() }.into_iter().filter(|&at| app.library.titles[at].offer.is_none() && app.library.titles[at].poster.is_some()).collect();
        let picks: Vec<usize> = (0..own.len().min(12)).map(|i| own[i * 7 % own.len()]).fold(Vec::new(), |mut all, at| { if !all.contains(&at) { all.push(at); } all });
        return if picks.is_empty() { Vec::new() } else { vec![("suggested", "Suggestions".into(), Shelf::Titles(picks))] };
    }
    [("shows", "Shows", Shelf::Titles(found.shows.clone())), ("movies", "Movies", Shelf::Titles(found.movies.clone())),
        ("people", "People", Shelf::People(found.people.clone())), ("offers", "Not in your library", Shelf::Titles(found.offers.clone()))]
        .into_iter().filter(|(_, _, shelf)| match shelf { Shelf::Titles(list) | Shelf::People(list) => !list.is_empty() })
        .map(|(id, title, shelf)| (id, title.to_owned(), shelf)).collect()
}

/// The titles on each shelf.
pub fn titles(app: &Bloom) -> Vec<(&'static str, Vec<usize>)> { shelves(app).into_iter().filter_map(|(id, _, shelf)| match shelf { Shelf::Titles(list) => Some((id, list)), Shelf::People(_) => None }).collect() }

fn key(app: &Bloom, id: &str, shelf: &Shelf, at: usize) -> String {
    format!("search-{id}-{}", if matches!(shelf, Shelf::People(_)) { &app.library.people[at].id } else { &app.library.titles[at].id })
}

fn result_rows(app: &Bloom) -> Vec<Row> {
    shelves(app).iter().map(|(id, _, shelf)| {
        let (Shelf::Titles(list) | Shelf::People(list)) = shelf;
        Row::new(format!("search-{id}"), list.iter().map(|&at| key(app, id, shelf, at)))
    }).collect()
}

fn keyboard_rows() -> Vec<Row> {
    vec![
        Row::new("search-top", [FIELD.to_owned()]),
        Row::grid("search-keys", LETTERS.chars().map(|c| format!("key-{c}")), COLUMNS),
        Row::new("search-edit", ["key-space", "key-delete", "key-clear"].map(String::from)),
    ]
}

/// The TV opens on the keyboard; a desk in the field.
pub fn first(desktop: bool) -> String { if desktop { FIELD } else { "key-a" }.into() }

pub fn rows(app: &Bloom) -> Vec<Row> {
    let mut rows = if app.is_desktop() { vec![Row::new("search-top", [FIELD.to_owned()])] } else { keyboard_rows() };
    rows.extend(result_rows(app));
    rows
}

/// The TV's keyboard and results are side by side. `None` leaves the page through its edge.
pub fn arrow(s: &mut Bloom, focused: &str, dir: Dir) -> Option<String> {
    let (keys, results) = (keyboard_rows(), result_rows(s));
    let on_keys = keys.iter().any(|row| row.keys.iter().any(|key| key == focused));
    let (here, there) = if on_keys { (&keys, &results) } else { (&results, &keys) };
    match s.memory.step(here, focused, dir) {
        Move::To(key) => Some(key),
        _ if dir == (if on_keys { Dir::Right } else { Dir::Left }) => {
            s.search.left[usize::from(on_keys)] = Some(focused.to_owned());
            let back = s.search.left[usize::from(!on_keys)].take().filter(|key| s.memory.knows(there, key));
            // Otherwise the letters, not the field above them.
            Some(back.or_else(|| s.memory.enter(there.get(usize::from(!on_keys))?)).unwrap_or_else(|| focused.to_owned()))
        }
        _ if dir == Dir::Up => None,
        _ => Some(focused.to_owned()),
    }
}

pub fn view(app: &Bloom, u: &Ui) -> El {
    let (m, term) = (&u.m, app.search.term());
    let focused = super::title_of(app, &app.focused).map(|at| &app.library.titles[at]);
    let art = focused.map(|t| (t.id.as_str(), &t.backdrop));
    if m.is_desktop() {
        let header = page::header(u, "Search", &detail(app), None);
        let body = col().absolute(0.0, 0.0).w_full().h_full().gap(m.space_m).pt(m.space_m).child(row().px(m.page_x).child(field(app, u, m.px(560.0))))
            .child(el().w_full().grow(1.0).min_h(0.0).child(results(app, u, term)));
        return page::plain(u, art, header, body);
    }
    let side = m.px(570.0);
    let left = col().key("search-side").w(side).h_full().gap(m.space_l).child(field(app, u, side)).child(keyboard(app, u, side)).child(u.small(detail(app)).color(u.c.text_3).wrap().w_full());
    // The results are a page of their own, beside the keyboard.
    let mut right = *u;
    (right.m.page_x, right.m.sidebar_w) = (m.space_xl, m.page_x + side);
    let body = row().absolute(0.0, 0.0).w_full().h_full().pl(m.page_x).child(left.pt(m.shelf_room))
        .child(el().key("search-results").grow(1.0).min_w(0.0).h_full().clip_soft(m.space_l).child(results(app, &right, term)));
    page::plain(u, art, page::header(u, "Search", "", None), body)
}

fn detail(app: &Bloom) -> String {
    let found = &app.search.found;
    match (app.search.term().is_empty(), found.shows.len() + found.movies.len()) {
        (true, _) => "Movies, shows and people in your libraries".into(),
        (_, 1) => "1 title in your libraries".into(),
        (_, n) => format!("{n} titles in your libraries"),
    }
}

fn results(app: &Bloom, u: &Ui, term: &str) -> El {
    let m = &u.m;
    let message = |glyph, title: &str, text: &str| col().w_full().h_full().justify_center().px(m.page_x).child(u.state_message(glyph, title, text, None));
    // The last answer stays on screen while someone types on.
    if app.search.found.is_empty() | matches!(app.reading.get(&app.page), Some(page::Reading::Failed(_))) && let Some(waiting) = page::waiting(app, u, "Searching…", "Search failed") { return waiting; }
    if !term.is_empty() && app.search.found.is_empty() { return message(icons::SEARCH, "No results", &format!("Nothing in your libraries matches “{term}”.")); }
    let shelves = shelves(app);
    if shelves.is_empty() { return message(icons::SEARCH, "Find something to watch", "Type a title or a name."); }
    page::scroller(u, "search-scroll").scroll_margin(m.header * 2.0).pt(if m.is_desktop() { 0.0 } else { m.space_l }).gap(m.section_gap - m.shelf_room).children(shelves.iter().map(|(id, title, shelf)| {
        let cards = match shelf {
            Shelf::Titles(list) => list.iter().map(|&at| title_card(app, u, key(app, id, shelf, at), at, false, None)).collect(),
            Shelf::People(list) => list.iter().map(|&at| person_card(app, u, key(app, id, shelf, at), at, app.sources.get(&app.library.people[at].connection).map_or("", String::as_str))).collect(),
        };
        page::shelf(u, app, &format!("search-{id}"), title, "", cards)
    }))
}

fn field(app: &Bloom, u: &Ui, width: f32) -> El {
    let (c, m) = (&u.c, &u.m);
    let edit = &app.search.query;
    let on = app.focused == FIELD;
    let input = text_input(edit, u.body_style()).key(FIELD).label("Search movies, shows and people").single_line().grow(1.0).color(c.text).caret(c.accent, c.selected)
        .placeholder(if m.is_desktop() { "Search movies, shows and people" } else { "Titles and people" }, c.text_3).no_focus_ring()
        .on_edit(|s: &mut Bloom| &mut s.search.query).on_input_change(|s: &mut Bloom, _: &mut Tx| run(s))
        // Enter goes to the first result.
        .on_submit(|s: &mut Bloom, tx: &mut Tx| if let Some(key) = result_rows(s).first().and_then(|row| s.memory.enter(row)) { s.focus(key, tx); })
        .on_focus_change(|s: &mut Bloom, on, _| s.on_focus(FIELD, on));
    let mut line = row().key("search-box").w(width).h(m.button_l).center_y().gap(m.space_m).px(m.space_m).radius(m.radius_control).fill(c.fill)
        .border(if on { m.ring_w * 0.7 } else { 1.0 }, if on { c.ring } else { c.border_strong }).child(u.icon(icons::SEARCH, m.icon, c.text_3)).child(input);
    if m.is_desktop() && !edit.text.is_empty() {
        line = line.child(Button::icon_only("search-clear", icons::CLOSE, "Clear search").ghost().height(m.button_s).build(u, |s: &mut Bloom, tx: &mut Tx| { set(s, ""); s.focus(FIELD.into(), tx); }));
    }
    line
}

fn keyboard(app: &Bloom, u: &Ui, width: f32) -> El {
    let (c, m) = (&u.c, &u.m);
    let gap = m.space_s;
    let size = |n: f32| ((width - (n - 1.0) * gap) / n).floor();
    let letters: Vec<char> = LETTERS.chars().collect();
    let cap = |key: String, name: &str, w: f32, face: El, press: Box<dyn Fn(&mut Bloom)>| {
        let on = app.focused == key;
        let watch = key.clone();
        let e = row().key(key).role("button").label(name).center().size(w, m.px(72.0)).radius(m.radius_control).fill(if on { c.primary } else { c.fill }).hover_fill(if on { c.primary } else { c.fill_hover })
            .cursor(rune::Cursor::Pointer).child(face.color(if on { c.on_primary } else { c.text }));
        u.ring(e.focusable(true), m.radius_control).press_on_return().on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on)).on_press_tx(move |s: &mut Bloom, _: &mut Tx| press(s))
    };
    let mut board = col().key("keyboard").w_full().gap(gap).role("group").label("Keyboard");
    for (i, line) in letters.chunks(COLUMNS).enumerate() {
        board = board.child(row().key(format!("keys-{i}")).gap(gap).children(line.iter().map(|&letter| {
            let text = letter.to_string();
            cap(format!("key-{letter}"), &text, size(COLUMNS as f32), u.title(text.to_uppercase()), Box::new({ let text = text.clone(); move |s| type_text(s, &text) }))
        })));
    }
    board.child(row().key("keys-edit").gap(gap)
        .child(cap("key-space".into(), "Space", size(3.0), u.strong("Space"), Box::new(|s| type_text(s, " "))))
        .child(cap("key-delete".into(), "Delete", size(3.0), u.strong("Delete"), Box::new(erase)))
        .child(cap("key-clear".into(), "Clear", size(3.0), u.strong("Clear"), Box::new(|s| set(s, "")))))
}
