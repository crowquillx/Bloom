//! One collection: titles that belong together, in the server's order or another.

use super::actions::{self, Pool};
use super::title::{hero, many};
use super::title_card;
use crate::app::{Bloom, Page};
use crate::icons;
use crate::id::Id;
use crate::keys;
use crate::library::{Collection, Title, pixels, sort_name};
use crate::nav::Row;
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::card::{Card, Shape};
use crate::ui::menu::{At, Item, Menu};
use crate::ui::page;
use rune::{El, PointerPress, Tx, col, row};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order { #[default] Collection, Released, Title }

impl Order {
    const ALL: [(Self, &str); 3] = [(Self::Collection, "Collection order"), (Self::Released, "Release date"), (Self::Title, "Title")];
    fn label(self) -> &'static str { Self::ALL.iter().find(|order| order.0 == self).map_or("", |order| order.1) }
}

fn items(app: &Bloom, at: Id<Collection>) -> Vec<Id<Title>> {
    let Some(collection) = app.library.collections.get(at) else { return Vec::new() };
    let (mut items, titles) = (collection.items.clone(), &app.library.titles);
    match app.titles.order {
        Order::Collection => {}
        // By the day where it is known, else by the year. Years run "2021 – 2024". Titles without either come last.
        Order::Released => items.sort_by_key(|&item| match titles[item].item.as_ref().map_or("", |item| item.premiere_date.as_str()) { "" if titles[item].years.is_empty() => "9999", "" => titles[item].years.as_str(), day => day }),
        Order::Title => items.sort_by_cached_key(|&item| sort_name(&titles[item].name)),
    }
    items
}

fn key(item: Id<Title>) -> String { keys::card("in-collection", item) }

const LINES: usize = 2;

fn can_shuffle(app: &Bloom, at: Id<Collection>) -> bool { app.library.collections.get(at).is_some_and(|one| app.can_on(one.id.connection()).shuffle.collections(one.kind)) }

pub fn rows(app: &Bloom, u: &Ui, at: Id<Collection>) -> Vec<Row> {
    let items = items(app, at);
    let tools = ["collection-sort", "collection-shuffle"].map(String::from).into_iter().take(if items.is_empty() { 0 } else if can_shuffle(app, at) { 2 } else { 1 });
    let long = app.library.collections.get(at).is_some_and(|collection| hero::is_long(&collection.overview, LINES));
    let mut rows = vec![Row::new("collection-tools", tools)];
    if long { rows.push(Row::new(hero::READ, [hero::READ.to_owned()])); }
    // With no title there is still a way on.
    if items.is_empty() { rows.push(Row::new("collection-empty", ["collection-back".to_owned()])); } else { rows.push(Row::grid(format!("collection-{at}"), items.into_iter().map(key), u.m.grid_columns)); }
    rows
}

pub fn view(app: &Bloom, u: &Ui, at: Id<Collection>) -> El {
    let m = &u.m;
    let Some(collection) = app.library.collections.get(at) else { return col() };
    let items = items(app, at);
    let order = app.titles.order;
    let tools = (!items.is_empty()).then(|| row().center_y().gap(m.control_gap)
        .child(Button::new("collection-sort", &format!("Sort: {}", order.label())).icon(icons::SWAP_VERT).build(u, |s: &mut Bloom, tx: &mut Tx| {
            let items = Order::ALL.iter().map(|&(order, label)| Item::new(label, move |s: &mut Bloom, _: &mut Tx| s.titles.order = order).checked(s.titles.order == order)).collect();
            s.open_menu(Menu { title: "Sort by".into(), at: At::Below("collection-sort".into()), items, opener: "collection-sort".into() }, tx);
        }).on_focus_change(|s: &mut Bloom, on, _| s.on_focus("collection-sort", on)))
        .children(can_shuffle(app, at).then(|| Button::new("collection-shuffle", "Shuffle").icon(icons::SHUFFLE).build(u, move |s: &mut Bloom, tx: &mut Tx| actions::shuffle(s, Pool::Collection(at), tx)).on_focus_change(|s: &mut Bloom, on, _| s.on_focus("collection-shuffle", on)))));
    let count = if items.is_empty() { String::new() } else { many(items.len(), "title") };
    let mut header = col().w_full().gap(m.space_s).child(u.eyebrow("Collection").px(m.page_x)).child(page::header(u, &collection.name, &count, tools));
    if !collection.overview.is_empty() { header = header.child(row().px(m.page_x).w_full().child(hero::overview(app, u, &collection.name, &collection.overview, String::new(), LINES).max_w(m.hero_copy_w * 1.4))); }
    let focused = items.iter().find(|&&item| app.focused == key(item)).map(|&item| &app.library.titles[item]);
    // The collection's own picture until a title has focus.
    let art = focused.filter(|title| title.backdrop.is_some()).map(|title| (title.id.tag(), &title.backdrop)).or(Some((collection.id.tag(), &collection.backdrop)));
    let body = if let Some(waiting) = page::waiting(app, u, "Loading collection…", "Couldn't load this collection") { waiting }
    else if items.is_empty() {
        let back = Button::new("collection-back", "Go back").build(u, |s: &mut Bloom, tx: &mut Tx| { s.go_back(tx); });
        col().w_full().h_full().justify_center().child(u.state_message(icons::MOVIE, "Nothing to watch here yet", "None of this collection's movies or shows are in your libraries.", Some(back)))
    } else {
        page::card_grid(u, "collection-scroll", items.len(), move |app, u, i, width| title_card(app, u, key(items[i]), items[i], false, Some(width)))
    };
    page::plain(u, art, header, body)
}

/// A collection on a shelf.
pub fn card(app: &Bloom, u: &Ui, key: String, at: Id<Collection>) -> El { card_sized(app, u, key, at, None) }

pub fn card_sized(app: &Bloom, u: &Ui, key: String, at: Id<Collection>, width: Option<f32>) -> El {
    let collection = &app.library.collections[at];
    let count = match collection.items.len().max(collection.count) { 0 => String::new(), n => many(n, "title") };
    let mut card = Card::new(u, key.clone(), Shape::Poster, &collection.name, &count);
    (card.art, card.focused) = (pixels(&collection.poster), app.focused == key);
    if let Some(width) = width { card.width = width; }
    let opener = key.clone();
    card.build(u, move |s: &mut Bloom, tx: &mut Tx| s.open(Page::Collection(at), tx), move |s: &mut Bloom, on, _| s.on_focus(&key, on),
        Some(Box::new(move |s: &mut Bloom, point: PointerPress, tx: &mut Tx| { let menu = menu(s, at, At::Pointer(point.x, point.y), &opener); s.open_menu(menu, tx); })))
}

pub fn menu(app: &Bloom, at: Id<Collection>, place: At, opener: &str) -> Menu {
    let mut items = vec![
        Item::new("Open", move |s: &mut Bloom, tx: &mut Tx| s.open(Page::Collection(at), tx)).icon(icons::VIDEO_LIBRARY),
        Item::new("Shuffle", move |s: &mut Bloom, tx: &mut Tx| actions::shuffle(s, Pool::Collection(at), tx)).icon(icons::SHUFFLE),
    ];
    if !can_shuffle(app, at) { items.pop(); }
    Menu { title: app.library.collections[at].name.clone(), at: place, items, opener: opener.to_owned() }
}
