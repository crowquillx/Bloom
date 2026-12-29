//! Navigation: a floating top bar on a TV, a sidebar on a desk. Same destinations in both.

use super::Ui;
use super::button::Button;
use crate::app::{Bloom, Page};
use crate::icons;
use crate::library::{Kind, View};
use crate::screens::{libraries, session};
use crate::ui::menu::At;
use rune::{El, Tx, col, el, row, spacer};
use std::f32::consts::PI;

pub struct Destination { pub page: Page, pub icon: &'static str, pub label: &'static str }

pub const DESTINATIONS: &[Destination] = &[
    Destination { page: Page::Home, icon: icons::HOME, label: "Home" },
    Destination { page: Page::Movies, icon: icons::MOVIE, label: "Movies" },
    Destination { page: Page::Series, icon: icons::TV_SHOWS, label: "Series" },
    Destination { page: Page::Upcoming, icon: icons::CALENDAR_MONTH, label: "Upcoming" },
    Destination { page: Page::Discover, icon: icons::EXPLORE, label: "Discover" },
    Destination { page: Page::Search, icon: icons::SEARCH, label: "Search" },
];

/// The ones this server has something for.
fn destinations(app: &Bloom) -> impl Iterator<Item = &'static Destination> {
    let (upcoming, discover) = (app.can.upcoming, app.offers.backend.is_some());
    // Until the libraries are known, they may be of either kind.
    let has = |kind| app.library.views.is_empty() || app.library.views.iter().any(|view| view.kind == kind);
    let (movies, series) = (has(Kind::Movie), has(Kind::Series));
    DESTINATIONS.iter().filter(move |d| match d.page { Page::Movies => movies, Page::Series => series, Page::Upcoming => upcoming, Page::Discover => discover, _ => true })
}

pub fn nav_key(page: Page) -> String { format!("nav-{page:?}") }

fn go(page: Page) -> impl Fn(&mut Bloom, &mut Tx) + 'static { move |s, tx| s.open(page, tx) }

fn brand(u: &Ui) -> El {
    let size = u.m.icon_nav * 1.15;
    row().center_y().gap(u.m.space_s * 1.5)
        .child(row().center().size(size, size).radius(size * 0.32).linear_gradient(PI * 0.75, [(0.0, u.c.accent), (1.0, u.c.accent_2)])
            .child(u.icon_filled(icons::PLAY_ARROW, size * 0.78, u.c.base)))
        .child(u.title("bloom"))
}

const UPDATE: &str = "nav-update";

/// A new version waits. The notice about it shows only once.
fn has_update(app: &Bloom) -> bool { app.update.as_ref().is_some_and(|update| update.found().is_some()) }

fn open_updates(s: &mut Bloom, tx: &mut Tx) { s.settings.section = crate::screens::settings::Section::About; s.open(Page::Settings, tx); }

/// Every focusable entry of the bar or sidebar, in order.
pub fn bar_keys(app: &Bloom) -> Vec<String> {
    let desktop = app.is_desktop();
    let mut keys: Vec<String> = destinations(app).map(|d| nav_key(d.page)).collect();
    if desktop { keys.extend(app.library.views.iter().map(library_key)); }
    if has_update(app) { keys.push(UPDATE.into()); }
    keys.push(nav_key(Page::Settings));
    keys.push("nav-space".into());
    // A desktop window is closed like any other.
    if !desktop { keys.push("nav-power".into()); }
    keys
}

/// Two servers may have libraries of the same name, and two accounts on one the same libraries.
pub fn library_key(view: &View) -> String { if view.connection.is_empty() { format!("nav-lib-{}", view.name) } else { format!("nav-lib-{}-{}", view.connection, view.id) } }

fn nav_icon(u: &Ui, glyph: &str, on: bool) -> El {
    if on { u.icon_filled(glyph, u.m.icon_nav, u.c.accent) } else { u.icon(glyph, u.m.icon_nav, u.c.text_2) }
}

/// `over_art` shades the hero behind the bar. Other pages start below it.
pub fn top_bar(u: &Ui, app: &Bloom, over_art: bool) -> El {
    // One library counts as its kind.
    let (current, here) = (app.section(), app.nav_key());
    let (c, m) = (&u.c, &u.m);
    let tabs = destinations(app).map(|d| {
        let on = nav_key(d.page) == here;
        let mut tab = row().key(nav_key(d.page)).role("tab").label(d.label).checked(on).center_y().h(m.nav_item_h).px(m.space_m)
            .gap(m.space_s * 1.5).radius(m.radius_control).hover_fill(c.fill_hover)
            .child(nav_icon(u, d.icon, on))
            .child(u.medium(d.label).color(if on { c.text } else { c.text_2 }));
        if on { tab = tab.fill(c.selected).border(1.0, c.indicator.alpha(0.55)); }
        u.ring(tab.focusable(true), m.radius_control).press_on_return().cursor(rune::Cursor::Pointer).on_press_tx(move |s: &mut Bloom, tx: &mut Tx| session::choose_library(s, d.page, tx))
    });
    let tools = row().center_y().gap(m.space_s)
        .children(has_update(app).then(|| Button::new(UPDATE, "Update").icon(icons::DOWNLOAD).ghost().height(m.nav_item_h).build(u, open_updates)))
        .child(Button::icon_only(nav_key(Page::Settings), icons::SETTINGS, "Settings").ghost().height(m.nav_item_h)
            .selected(current == Page::Settings).build(u, go(Page::Settings)))
        .child(u.ring(row().key("nav-space").role("button").label("Spaces and account").center().size(m.nav_item_h, m.nav_item_h)
            .radius(m.nav_item_h / 2.0).hover_fill(c.fill_hover).focusable(true), m.nav_item_h / 2.0).press_on_return()
            .on_press_tx(session::space_menu).child(avatar(u, app, m.nav_item_h * 0.72)))
        .child(Button::icon_only("nav-power", icons::POWER, "Power").ghost().height(m.nav_item_h).build(u, session::power_menu));
    let mut shade = el().absolute(0.0, 0.0).w_full().h(m.px(260.0));
    if over_art { shade = shade.linear_gradient(PI, [(0.0, c.base.alpha(0.86)), (0.45, c.base.alpha(0.5)), (1.0, c.base.alpha(0.0))]); }
    shade
        .child(row().key("nav-bar").role("tablist").absolute(m.page_x, m.nav_inset).w(m.window.0 - 2.0 * m.page_x).h(m.nav_h).center_y()
            .gap(m.space_l).hit().child(brand(u)).child(row().center_y().gap(m.space_xs).children(tabs)).child(spacer()).child(tools))
}

fn avatar(u: &Ui, app: &Bloom, size: f32) -> El {
    let initial = app.spaces.get(app.space).and_then(|space| space.name.chars().next()).unwrap_or('B').to_uppercase().to_string();
    row().center().size(size, size).radius(size / 2.0).linear_gradient(PI * 0.75, [(0.0, u.c.accent), (1.0, u.c.accent_2)])
        .child(u.strong(initial).color(u.c.base))
}

pub fn sidebar(u: &Ui, app: &Bloom) -> El {
    let (shown, current) = (&app.library, app.section());
    let space = app.spaces.get(app.space);
    let (c, m) = (&u.c, &u.m);
    let entry = |page: Page, glyph: &str, label: &str| {
        let on = page == current;
        let mut e = row().key(nav_key(page)).role("tab").label(label).checked(on).w_full().center_y().h(m.nav_item_h).px(m.space_m)
            .gap(m.space_m).radius(m.radius_control).hover_fill(c.fill).press_fill(c.fill_press)
            .child(nav_icon(u, glyph, on))
            .child(u.strong(label).color(if on { c.text } else { c.text_2 }));
        if on { e = e.fill(c.selected); }
        u.ring(e.focusable(true), m.radius_control).press_on_return().cursor(rune::Cursor::Pointer).on_press_tx(move |s: &mut Bloom, tx: &mut Tx| if s.workspace.merged { session::choose_library(s, page, tx) } else { s.open(page, tx) })
    };
    let mut list = col().w_full().gap(2.0);
    for d in destinations(app) { list = list.child(entry(d.page, d.icon, d.label)); }
    let mut library = col().w_full().gap(2.0).child(u.caption("Libraries").color(c.text_3).px(m.space_m).pb(m.space_xs));
    let mut from = "";
    for (at, view) in shown.views.iter().enumerate() {
        let View { name, kind, connection, .. } = view;
        if from != connection && let Some(source) = app.sources.get(connection) {
            from = connection;
            library = library.child(u.caption(source.as_str()).color(c.text_3).truncate().px(m.space_m).pt(m.space_s));
        }
        let page = Page::Library(at);
        let on = page == current;
        library = library.child(u.ring(row().key(library_key(view)).focusable(true), m.radius_control).press_on_return().role("button").label(name.as_str()).w_full().center_y().h(m.button_s + 2.0).px(m.space_m).gap(m.space_m)
            .radius(m.radius_control).hover_fill(c.fill).cursor(rune::Cursor::Pointer).on_press_tx(go(page))
            .on_secondary_press(move |s: &mut Bloom, point: rune::PointerPress, tx: &mut Tx| {
                let opener = library_key(&s.library.views[at]);
                if let Some(menu) = libraries::library_menu(s, at, At::Pointer(point.x, point.y), &opener) { s.open_menu(menu, tx); }
            })
            .fill(if on { c.selected } else { c.fill.alpha(0.0) })
            .child(u.icon(if *kind == Kind::Movie { icons::MOVIE } else { icons::TV_SHOWS }, m.icon, if on { c.accent } else { c.text_3 }))
            .child(u.body(name.as_str()).color(if on { c.text } else { c.text_2 }).truncate()));
    }
    col().key("sidebar").role("navigation").w(m.sidebar_w).h_full().fill(crate::theme::mix(c.base, c.deep, 0.6)).border_sides([0.0, 1.0, 0.0, 0.0], c.border)
        .px(m.space_m).py(m.space_l).gap(m.space_xl)
        .child(row().px(m.space_s).child(brand(u))).child(list).child(library).child(spacer())
        .child(col().w_full().gap(m.space_s).children(has_update(app).then(|| u.ring(row().key(UPDATE).focusable(true), m.radius_control).press_on_return().role("button").label("Update Bloom").w_full().center_y().h(m.nav_item_h).px(m.space_m).gap(m.space_m).radius(m.radius_control)
                .hover_fill(c.fill).cursor(rune::Cursor::Pointer).on_press_tx(open_updates).child(u.icon(icons::DOWNLOAD, m.icon_nav, c.accent)).child(u.strong("Update Bloom").color(c.text))))
            .child(entry(Page::Settings, icons::SETTINGS, "Settings"))
            .child(u.ring(row().key("nav-space").focusable(true), m.radius_control).press_on_return().role("button").label("Spaces and account").w_full().center_y().gap(m.space_m).px(m.space_s).py(m.space_s).radius(m.radius_control)
                .hover_fill(c.fill).cursor(rune::Cursor::Pointer).on_press_tx(session::space_menu)
                .child(avatar(u, app, m.button_s)).child(col().shrink().min_w(0.0).child(u.strong(space.map_or("Bloom", |space| space.name.as_str())).truncate()).child(u.caption(space.map_or("", |space| space.sources.as_str())).color(c.text_3).truncate()))))
}
