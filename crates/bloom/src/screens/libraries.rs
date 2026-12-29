//! The order of the libraries in the sidebar, the library menus and Home. It is this computer's own
//! and does not apply where several servers are merged, which keep the order of their sources.

use crate::app::{Bloom, Page};
use crate::icons;
use crate::id::Id;
use crate::library::View;
use crate::screens::home;
use crate::ui::chrome;
use crate::ui::menu::{self, At, Item, Menu};
use bloom_config::sidebar;
use rune::Tx;

/// Shows these libraries. Without its library, a page has nothing to show and goes away.
pub fn set(s: &mut Bloom, views: Vec<View>) {
    let gone: Vec<Id<View>> = s.library.views.iter().map(|old| old.id).filter(|old| !views.iter().any(|new| new.id == *old)).collect();
    s.library.views = views;
    let there = |page: Page| !matches!(page, Page::Library(id) | Page::Combined(id) if gone.contains(&id));
    // Home takes focus once what is being read is there.
    if !there(s.page) { (s.page, s.arriving) = (Page::Home, true); s.back.clear(); }
    s.back.retain(|left| there(left.page));
    s.reading.retain(|page, _| there(*page));
    s.stale.retain(|page| there(*page));
}

/// The places of this library and of the one next to it that it can change with.
fn neighbours(s: &Bloom, id: Id<View>, up: bool) -> Option<(usize, usize)> {
    let views = &s.library.views;
    let at = views.iter().position(|view| view.id == id)?;
    let kind = views[at].kind;
    if up { (0..at).rev().find(|&other| views[other].kind == kind) } else { (at + 1..views.len()).find(|&other| views[other].kind == kind) }.map(|other| (at, other))
}

pub fn can_arrange(s: &Bloom) -> bool { !s.workspace.merged }

fn shift(s: &mut Bloom, id: Id<View>, up: bool) {
    let Some((at, to)) = neighbours(s, id, up).filter(|_| can_arrange(s)) else { return };
    let mut views = s.library.views.clone();
    views.swap(at, to);
    let shown: Vec<String> = views.iter().map(|view| view.id.id().to_owned()).collect();
    set(s, views);
    s.sidebar.set_library_order(sidebar::with_moved_libraries(&s.sidebar.get().library_order, &shown));
    let place = |row: &crate::library::Row| shown.iter().position(|id| row.id == format!("latest-{id}"));
    s.shelves.latest.sort_by_key(place);
    home::arrange(s);
}

/// What can be done with one library.
pub fn library_menu(s: &Bloom, id: Id<View>, at: At, opener: &str) -> Option<Menu> {
    let view = s.library.view(id)?;
    let mut items = vec![Item::new("Open", move |s: &mut Bloom, tx: &mut Tx| s.visit_section(Page::Library(id), tx)).icon(icons::PLAY_ARROW)];
    for (label, icon, up) in [("Move up", icons::ARROW_UP, true), ("Move down", icons::ARROW_DOWN, false)] {
        if !can_arrange(s) || neighbours(s, id, up).is_none() { continue; }
        let (at, opener) = (at.clone(), opener.to_owned());
        items.push(Item::new(label, move |s: &mut Bloom, tx: &mut Tx| {
            shift(s, id, up);
            // Stays open, as a library often moves by more than one place.
            let Some(menu) = library_menu(s, id, at.clone(), &opener) else { return };
            let again = menu.items.iter().position(|item| item.label == label).unwrap_or(0);
            s.open_menu(menu, tx);
            s.focus(menu::key(again), tx);
        }).icon(icon));
    }
    Some(Menu { title: format!("{} · {}", view.name, place(s, view)), at, items, opener: opener.into() })
}

/// "2 of 3" among the libraries of its kind.
fn place(s: &Bloom, view: &View) -> String {
    let own: Vec<Id<View>> = s.library.views.iter().filter(|other| other.kind == view.kind).map(|other| other.id).collect();
    format!("{} of {}", own.iter().position(|&id| id == view.id).unwrap_or(0) + 1, own.len())
}

/// The library whose sidebar entry has focus.
pub fn focused_menu(s: &Bloom) -> Option<Menu> {
    let view = s.library.views.iter().find(|view| chrome::library_key(view) == s.focused)?;
    library_menu(s, view.id, At::Below(s.focused.clone()), &s.focused)
}

/// A TV's library menu ends with this.
pub fn arrange(s: &mut Bloom, views: &[Id<View>], at: At, opener: String, tx: &mut Tx) {
    let items = views.iter().filter_map(|&id| s.library.view(id)).map(|view| {
        let id = view.id;
        let (at, opener) = (at.clone(), opener.clone());
        Item::new(view.name.as_str(), move |s: &mut Bloom, tx: &mut Tx| if let Some(menu) = library_menu(s, id, at.clone(), &opener) { s.open_menu(menu, tx) }).icon(icons::SWAP_VERT)
    }).collect();
    s.open_menu(Menu { title: "Which library should move?".into(), at, items, opener }, tx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Kind;

    fn bloom(names: &[(&str, Kind)]) -> Bloom {
        let mut s = crate::tests::start("home-tv", crate::tests::TV).state;
        s.library.views = names.iter().map(|(name, kind)| View { id: id(name), name: (*name).into(), kind: *kind, total: 0, items: Vec::new() }).collect();
        s
    }
    fn id(name: &str) -> Id<View> { Id::new("c", name) }
    fn names(s: &Bloom) -> Vec<&str> { s.library.views.iter().map(|view| view.id.id()).collect() }

    #[test]
    fn a_library_passes_its_own_kind_and_open_pages_keep_it() {
        let mut s = bloom(&[("a", Kind::Movie), ("tv", Kind::Series), ("b", Kind::Movie)]);
        s.page = Page::Library(id("b"));
        s.back = vec![crate::app::Left::page(Page::Library(id("a")), ""), crate::app::Left::page(Page::Library(id("tv")), "")];
        s.sidebar.set_library_order(["a", "hidden", "tv", "b"].map(String::from).to_vec());
        shift(&mut s, id("b"), true);
        assert_eq!(names(&s), ["b", "tv", "a"]);
        assert_eq!(s.sidebar.get().library_order, ["b", "hidden", "tv", "a"]);
        assert!(s.page == Page::Library(id("b")) && s.back.len() == 2);
        // Already first, and alone of its kind.
        for (name, up) in [("b", true), ("tv", false)] { shift(&mut s, id(name), up); assert_eq!(names(&s), ["b", "tv", "a"]); }
        // The server lost the one that is open.
        let left = s.library.views[1..].to_vec();
        set(&mut s, left);
        assert!(s.page == Page::Home && s.arriving && s.back.is_empty());
        s.workspace.merged = true;
        s.library.views = bloom(&[("a", Kind::Movie), ("b", Kind::Movie)]).library.views.clone();
        shift(&mut s, id("a"), false);
        assert_eq!(names(&s), ["a", "b"], "merged spaces keep the order of their sources");
    }
}
