//! The order of the libraries in the sidebar, the library menus and Home. It is this computer's own
//! and does not apply where several servers are merged, which keep the order of their sources.

use crate::app::{Bloom, Page, is_library};
use crate::icons;
use crate::library::View;
use crate::live;
use crate::screens::home;
use crate::ui::chrome;
use crate::ui::menu::{self, At, Item, Menu};
use bloom_config::sidebar;
use rune::Tx;

/// Shows these libraries. Pages know a library by its position, so they move with it.
pub fn set(s: &mut Bloom, views: Vec<View>) {
    let same = |a: &View, b: &View| (&a.connection, &a.id) == (&b.connection, &b.id);
    let places: Vec<Option<usize>> = s.library.views.iter().map(|old| views.iter().position(|new| same(old, new))).collect();
    s.library.views = views;
    if places.iter().enumerate().all(|(old, new)| *new == Some(old)) { return; }
    let map = |page: Page| match page {
        Page::Library(at) => places.get(at).copied().flatten().map(Page::Library),
        Page::Combined(at) => places.get(at).copied().flatten().map(Page::Combined),
        page => Some(page),
    };
    let before = s.page;
    // Without its library, a page has nothing to show.
    s.page = map(s.page).unwrap_or_default();
    s.back.retain_mut(|left| map(left.page).map(|page| left.page = page).is_some());
    s.reading = std::mem::take(&mut s.reading).into_iter().filter_map(|(page, reading)| Some((map(page)?, reading))).collect();
    s.stale = std::mem::take(&mut s.stale).into_iter().filter_map(map).collect();
    // An answer on its way is for the old position.
    if s.page != before && is_library(s.page) { live::pages::load(s, s.page); }
}

/// The library next to this one that it can change places with.
fn neighbour(s: &Bloom, at: usize, up: bool) -> Option<usize> {
    let views = &s.library.views;
    let kind = views.get(at)?.kind;
    if up { (0..at).rev().find(|&other| views[other].kind == kind) } else { (at + 1..views.len()).find(|&other| views[other].kind == kind) }
}

pub fn can_arrange(s: &Bloom) -> bool { !s.workspace.merged }

fn shift(s: &mut Bloom, at: usize, up: bool) -> usize {
    let Some(to) = neighbour(s, at, up).filter(|_| can_arrange(s)) else { return at };
    let mut views = s.library.views.clone();
    views.swap(at, to);
    let shown: Vec<String> = views.iter().map(|view| view.id.clone()).collect();
    set(s, views);
    s.sidebar.set_library_order(sidebar::with_moved_libraries(&s.sidebar.get().library_order, &shown));
    let place = |row: &crate::library::Row| shown.iter().position(|id| row.id == format!("latest-{id}"));
    s.shelves.latest.sort_by_key(place);
    home::arrange(s);
    to
}

/// What can be done with one library.
pub fn library_menu(s: &Bloom, id: usize, at: At, opener: &str) -> Option<Menu> {
    let view = s.library.views.get(id)?;
    let mut items = vec![Item::new("Open", move |s: &mut Bloom, tx: &mut Tx| s.open(Page::Library(id), tx)).icon(icons::PLAY_ARROW)];
    for (label, icon, up) in [("Move up", icons::ARROW_UP, true), ("Move down", icons::ARROW_DOWN, false)] {
        if !can_arrange(s) || neighbour(s, id, up).is_none() { continue; }
        let (at, opener) = (at.clone(), opener.to_owned());
        items.push(Item::new(label, move |s: &mut Bloom, tx: &mut Tx| {
            let to = shift(s, id, up);
            // Stays open, as a library often moves by more than one place.
            let Some(menu) = library_menu(s, to, at.clone(), &opener) else { return };
            let again = menu.items.iter().position(|item| item.label == label).unwrap_or(0);
            s.open_menu(menu, tx);
            s.focus(menu::key(again), tx);
        }).icon(icon));
    }
    Some(Menu { title: format!("{} · {}", view.name, place(s, id)), at, items, opener: opener.into() })
}

/// "2 of 3" among the libraries of its kind.
fn place(s: &Bloom, id: usize) -> String {
    let views = &s.library.views;
    let own: Vec<usize> = (0..views.len()).filter(|&at| views[at].kind == views[id].kind).collect();
    format!("{} of {}", own.iter().position(|&at| at == id).unwrap_or(0) + 1, own.len())
}

/// The library whose sidebar entry has focus.
pub fn focused_menu(s: &Bloom) -> Option<Menu> {
    let id = s.library.views.iter().position(|view| chrome::library_key(view) == s.focused)?;
    library_menu(s, id, At::Below(s.focused.clone()), &s.focused)
}

/// A TV's library menu ends with this.
pub fn arrange(s: &mut Bloom, views: &[usize], at: At, opener: String, tx: &mut Tx) {
    let items = views.iter().map(|&id| {
        let (at, opener) = (at.clone(), opener.clone());
        Item::new(s.library.views[id].name.as_str(), move |s: &mut Bloom, tx: &mut Tx| if let Some(menu) = library_menu(s, id, at.clone(), &opener) { s.open_menu(menu, tx) }).icon(icons::SWAP_VERT)
    }).collect();
    s.open_menu(Menu { title: "Which library should move?".into(), at, items, opener }, tx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Kind;

    fn bloom(names: &[(&str, Kind)]) -> Bloom {
        let mut s = crate::tests::start("home-tv", crate::tests::TV).state;
        s.library.views = names.iter().map(|(name, kind)| View { id: (*name).into(), connection: "c".into(), name: (*name).into(), kind: *kind, total: 0, items: Vec::new() }).collect();
        s
    }
    fn names(s: &Bloom) -> Vec<&str> { s.library.views.iter().map(|view| view.id.as_str()).collect() }

    #[test]
    fn a_library_passes_its_own_kind_and_open_pages_follow_it() {
        let mut s = bloom(&[("a", Kind::Movie), ("tv", Kind::Series), ("b", Kind::Movie)]);
        s.page = Page::Library(2);
        s.back = vec![crate::app::Left::page(Page::Library(0), ""), crate::app::Left::page(Page::Library(1), "")];
        s.sidebar.set_library_order(["a", "hidden", "tv", "b"].map(String::from).to_vec());
        assert_eq!(shift(&mut s, 2, true), 0);
        assert_eq!(names(&s), ["b", "tv", "a"]);
        assert_eq!(s.sidebar.get().library_order, ["b", "hidden", "tv", "a"]);
        assert!(s.page == Page::Library(0) && s.back[0].page == Page::Library(2) && s.back[1].page == Page::Library(1));
        assert_eq!(shift(&mut s, 0, true), 0, "already first");
        assert_eq!(shift(&mut s, 1, false), 1, "alone of its kind");
        // The server lost the one that is open.
        let left = s.library.views[1..].to_vec();
        set(&mut s, left);
        assert!(s.page == Page::Home && s.back.len() == 2);
        s.workspace.merged = true;
        s.library.views.swap(0, 1);
        assert_eq!(shift(&mut s, 0, false), 0, "merged spaces keep the order of their sources");
    }
}
