//! One person: who they are, and the library's movies and shows with them.

use super::title::hero;
use super::title_card;
use crate::app::Bloom;
use crate::icons;
use crate::library::{Kind, pixels};
use crate::nav::Row;
use crate::ui::Ui;
use crate::ui::page;
use rune::{El, SurfaceFit, col, row};
use std::rc::Rc;

/// Lines of the biography shown at first.
const LINES: usize = 3;

fn shelves(app: &Bloom, at: usize) -> Vec<(&'static str, &'static str, Vec<usize>)> {
    let of = |kind| app.library.people[at].titles.iter().copied().filter(|&title| app.library.titles[title].kind == kind).collect();
    [("person-movies", "Movies", of(Kind::Movie)), ("person-shows", "Shows", of(Kind::Series))].into_iter().filter(|(_, _, list): &(_, _, Vec<usize>)| !list.is_empty()).collect()
}

fn key(app: &Bloom, id: &str, title: usize) -> String { format!("{id}-{}", app.library.titles[title].id) }

pub fn rows(app: &Bloom, at: usize) -> Vec<Row> {
    let long = hero::is_long(&app.library.people[at].biography, LINES);
    long.then(|| Row::new(hero::READ, [hero::READ.to_owned()])).into_iter()
        .chain(shelves(app, at).into_iter().map(|(id, _, list)| Row::new(format!("{id}-{at}"), list.iter().map(|&title| key(app, id, title))))).collect()
}

pub fn view(app: &Bloom, u: &Ui, at: usize) -> El {
    let (c, m) = (&u.c, &u.m);
    let person = &app.library.people[at];
    let shelves = shelves(app, at);
    let art = shelves.iter().flat_map(|shelf| &shelf.2).map(|&title| &app.library.titles[title]);
    let art = super::title_of(app, &app.focused).map(|at| &app.library.titles[at]).or_else(|| art.clone().find(|t| t.backdrop.is_some()));

    let size = m.px(if m.is_desktop() { 150.0 } else { 300.0 });
    let photo = row().key("person-photo").size(size, size).radius(size / 2.0).fill(c.placeholder).border(1.0, c.border);
    let photo = match pixels(&person.photo) { Some(image) => photo.pixels_fit(image, SurfaceFit::Fill), None => photo.center().child(u.icon(icons::PERSON, m.display, c.placeholder_icon)) };
    let mut copy = col().grow(1.0).min_w(0.0).max_w(m.hero_copy_w * 1.4).gap(m.space_s).child(u.display(person.name.as_str()));
    if !person.life.is_empty() { copy = copy.child(u.body(person.life.as_str()).color(c.text_2)); }
    if !person.biography.is_empty() { copy = copy.child(hero::overview(app, u, &person.name, &person.biography, String::new(), LINES)); }
    let header = row().w_full().center_y().gap(m.space_xl).px(m.page_x).pb(m.space_l).child(photo).child(copy);
    let mut list = page::scroller(u, "person-scroll").scroll_margin(m.header * 2.0).pt(m.space_l).child(header);
    if let Some(waiting) = page::waiting(app, u, "Loading filmography…", "Couldn't load this person's titles") { list = list.child(waiting); }
    else if shelves.is_empty() { list = list.child(u.state_message(icons::MOVIE, "Nothing to watch yet", &format!("None of your movies or shows feature {}.", person.name), None)); }
    for (id, title, items) in shelves {
        let (items, u, track) = (Rc::new(items), *u, format!("{id}-track"));
        let named = items.clone();
        let cards = page::long_track(&u, app, &track, items.len(), m.poster_w, move |s, i| key(s, id, named[i]).into(), move |s, i| title_card(s, &u, key(s, id, items[i]), items[i], false, None));
        list = list.child(page::shelf_over(&u, id, title, "", track, cards));
    }
    page::plain(u, art.map(|t| (t.id.as_str(), &t.backdrop)), col(), list)
}
