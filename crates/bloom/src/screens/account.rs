//! What belongs to the signed-in account: what it watched, where it is signed in, and the titles it
//! says it likes.

use super::card_with;
use crate::app::Bloom;
use crate::icons;
use crate::library::Library;
use crate::live::{self, pages, writes};
use crate::nav::Row;
use crate::ui::Ui;
use crate::ui::button::{Button, Variant};
use crate::ui::dialog::Dialog;
use crate::ui::menu::{At, Item, Menu};
use crate::ui::page;
use rune::{El, Tx, col, el, row};
use std::cell::Cell;
use std::collections::BTreeSet;

/// One thing that was watched, newest first.
pub struct Watched {
    /// Into the library's titles: the movie, or the episode's series.
    pub title: usize,
    /// "S2 E4 · Low Water".
    pub episode: String,
}

#[derive(Default)]
pub struct History {
    pub items: Vec<Watched>,
    /// The server has older ones, from this place on.
    pub more: bool, pub cursor: String, pub read: i32,
    pub reading_on: bool,
    /// Older ones could not be read, so there is a button to ask again.
    pub stuck: bool,
    /// The last line is on screen.
    pub near_end: Cell<bool>,
    /// Silo lets a title leave the history; Jellyfin does not.
    pub removable: bool,
}

pub struct Device { pub id: String, pub name: String, pub detail: String, pub current: bool }

#[derive(Default)]
pub struct Devices {
    pub list: Vec<Device>,
    /// Jellyfin shows other devices to everyone, but only an administrator may sign them out.
    pub can_revoke: bool,
    /// Silo's are sign-ins; Jellyfin's are devices, and all others can go at once.
    pub all_at_once: bool,
    /// The list as the server gave it.
    pub known: Option<bloom_services::DeviceList>,
}

#[derive(Default)]
pub struct Taste {
    /// Titles that are favorites already count as picked.
    pub items: Vec<usize>, pub picked: BTreeSet<usize>,
    /// Where the server's list goes on.
    pub more: Option<String>, pub reading_on: bool, pub near_end: Cell<bool>,
    /// Opened from Settings rather than Home's invitation.
    pub from_settings: bool,
}

/// So many titles say enough about someone's taste.
pub const PICKS: usize = 3;
/// The server takes no more at once.
const MOST_PICKS: usize = 200;

impl Taste {
    fn liked(&self, library: &Library) -> usize { self.picked.len() + self.items.iter().filter(|&&at| library.titles[at].favorite && !self.picked.contains(&at)).count() }
}

/// A saved library has no history or devices of its own.
pub fn demo(s: &mut Bloom) {
    let owned: Vec<usize> = (0..s.library.titles.len()).filter(|&at| s.library.titles[at].offer.is_none() && s.library.titles[at].poster.is_some()).collect();
    let seen = |at: &&usize| { let t = &s.library.titles[**at]; t.watched || t.progress > 0.0 || !t.episode.is_empty() };
    let items = owned.iter().filter(seen).chain(owned.iter().skip(5).step_by(3)).take(40).map(|&title| Watched { title, episode: s.library.titles[title].episode.clone() }).collect();
    s.history = History { items, more: true, removable: true, ..History::default() };
    let device = |id: &str, name: &str, detail: &str, current| Device { id: id.into(), name: name.into(), detail: detail.into(), current };
    s.devices = Devices { can_revoke: true, all_at_once: true, known: None, list: vec![
        device("this", "Living room", "Bloom · Active now", true), device("phone", "Phone", "Silo for Android · Active 2 hours ago", false),
        device("web", "Firefox on Linux", "Silo web · Active yesterday", false), device("old", "Bedroom TV", "Bloom · Active 3 weeks ago", false),
    ] };
    s.spaces = super::session::demo();
    s.taste = Taste { items: owned, ..Taste::default() };
}

fn watch(key: &str) -> impl Fn(&mut Bloom, bool, &mut Tx) + 'static {
    let key = key.to_owned();
    move |s, on, _| s.on_focus(&key, on)
}

// History

fn history_key(at: usize) -> String { format!("history-{at}") }

fn history_at(key: &str) -> Option<usize> { key.strip_prefix("history-")?.parse().ok() }

/// The list goes on by itself, unless there is nothing to scroll or the server failed.
fn asks_for_more(history: &History) -> bool { history.more && (history.stuck || history.items.is_empty()) }

pub fn history_rows(app: &Bloom, u: &Ui) -> Vec<Row> {
    let more = asks_for_more(&app.history).then(|| Row::new("history-more-row", ["history-more".to_owned()]));
    let grid = (!app.history.items.is_empty()).then(|| Row::grid("history", (0..app.history.items.len()).map(history_key), u.m.grid_columns));
    grid.into_iter().chain(more).collect()
}

/// A card's actions. Taking a title out of the history also forgets where it stopped, so it asks.
pub fn history_menu(s: &Bloom, key: &str, at: At) -> Option<Menu> {
    let place = history_at(key)?;
    let watched = s.history.items.get(place)?;
    let (title, t) = (watched.title, &s.library.titles[watched.title]);
    let open = move |s: &mut Bloom, tx: &mut Tx| s.open_title(title, tx);
    let mut items = vec![Item::new(if watched.episode.is_empty() { "Go to details" } else { "Go to series" }, open).icon(icons::INFO)];
    if s.history.removable {
        let (name, opener) = (t.name.clone(), key.to_owned());
        items.push(Item::new("Remove from history…", move |s: &mut Bloom, tx: &mut Tx| {
            let dialog = Dialog::confirm("Remove from history?", format!("{name} will count as unwatched, and Bloom forgets where you stopped."), "Remove", &opener, move |s: &mut Bloom, tx: &mut Tx| {
                // The list may have been read again under the question. The server forgets a title as a
                // whole, so its other entries go too.
                let Some(place) = s.history.items.iter().position(|watched| watched.title == title) else { return };
                s.history.items.retain(|watched| watched.title != title);
                writes::remove_from_history(s, title);
                let next = place.min(s.history.items.len().saturating_sub(1));
                if s.history.items.is_empty() { s.enter_page(tx); } else { s.focus(history_key(next), tx); }
                s.toast("Removed from history", tx);
            }).destructive();
            s.open_dialog(dialog, tx);
        }).icon(icons::DELETE));
    }
    Some(Menu { title: t.name.clone(), at, items, opener: key.to_owned() })
}

pub fn history_view(app: &Bloom, u: &Ui) -> El {
    let items = &app.history.items;
    let header = page::header(u, "Watch history", &app.account.name, None);
    let first = app.history.items.is_empty() || !matches!(app.reading.get(&app.page), Some(page::Reading::Busy));
    if first && let Some(waiting) = page::waiting(app, u, "Loading your history…", "Couldn't load your history") { return page::plain(u, None, header, waiting); }
    let more = asks_for_more(&app.history).then(|| Button::new("history-more", if app.history.stuck { "Try again" } else { "Look further back" }).build(u, |s: &mut Bloom, _: &mut Tx| if s.live.is_some() { pages::history(s, true); }).on_focus_change(watch("history-more")));
    if items.is_empty() {
        let text = if app.history.more { "The latest things you watched aren't movies or series. Older ones may be." } else { "Movies and episodes you watch show up here." };
        return page::plain(u, None, header, col().w_full().h_full().justify_center().child(u.state_message(icons::HISTORY, "Nothing here yet", text, more)));
    }
    let focused = history_at(&app.focused).and_then(|at| items.get(at)).or(items.first()).map(|watched| &app.library.titles[watched.title]);
    let grid = page::card_grid(u, "history-scroll", items.len(), |app, u, at, width| {
        let Some(watched) = app.history.items.get(at) else { return el() };
        if at + 1 == app.history.items.len() { app.history.near_end.set(true); }
        let subtitle = if watched.episode.is_empty() { app.library.titles[watched.title].years.clone() } else { watched.episode.clone() };
        card_with(app, u, history_key(at), watched.title, false, Some(width), Some(subtitle))
    });
    let body = col().absolute(0.0, 0.0).w_full().h_full().child(el().w_full().grow(1.0).min_h(0.0).child(grid)).children(more.map(|more| row().w_full().justify_center().pt(u.m.space_s).pb(u.m.page_bottom).child(more)));
    page::plain(u, focused.map(|t| (t.id.as_str(), &t.backdrop)), header, body)
}

// Devices

fn others(app: &Bloom) -> usize { app.devices.list.iter().filter(|device| !device.current).count() }

fn device_key(device: &Device) -> String { format!("device-{}", device.id) }

pub fn device_rows(app: &Bloom) -> Vec<Row> {
    let all = app.devices.can_revoke && app.devices.all_at_once && others(app) > 0;
    let tools = Row::new("device-tools", ["device-refresh"].into_iter().chain(all.then_some("device-all")).map(String::from));
    std::iter::once(tools).chain(app.devices.list.iter().map(|device| Row::new(device_key(device), [device_key(device)]))).collect()
}

fn ask_sign_out(s: &mut Bloom, id: String, tx: &mut Tx) {
    let Some(device) = s.devices.list.iter().find(|device| device.id == id) else { return };
    let opener = device_key(device);
    if device.current { return super::session::sign_out(s, tx); }
    if !s.devices.can_revoke { return s.toast("Only a server administrator can sign out other devices", tx); }
    let dialog = Dialog::confirm(format!("Sign out {}?", device.name), "It has to sign in again to use this account.", "Sign out", &opener, move |s: &mut Bloom, tx: &mut Tx| {
        let at = s.devices.list.iter().position(|device| device.id == id).unwrap_or(0);
        s.devices.list.retain(|device| device.id != id);
        live::account::revoke(s, Some(id.clone()));
        let next = s.devices.list.get(at.min(s.devices.list.len().saturating_sub(1))).map(device_key);
        match next { Some(key) => s.focus(key, tx), None => s.enter_page(tx) }
    }).destructive();
    s.open_dialog(dialog, tx);
}

pub fn device_view(app: &Bloom, u: &Ui) -> El {
    let (c, m) = (&u.c, &u.m);
    let mut tools = row().gap(m.control_gap).child(Button::new("device-refresh", "Refresh").icon(icons::REFRESH).build(u, |s: &mut Bloom, tx: &mut Tx| s.load(s.page, tx)).on_focus_change(watch("device-refresh")));
    if app.devices.can_revoke && app.devices.all_at_once && others(app) > 0 {
        tools = tools.child(Button::new("device-all", "Sign out all others").icon(icons::LOGOUT).variant(Variant::Destructive).build(u, |s: &mut Bloom, tx: &mut Tx| {
            let dialog = Dialog::confirm("Sign out all other devices?", "Each has to sign in again to use this account.", "Sign out all", "device-all", |s: &mut Bloom, tx: &mut Tx| {
                s.devices.list.retain(|device| device.current);
                live::account::revoke(s, None);
                s.enter_page(tx);
            }).destructive();
            s.open_dialog(dialog, tx);
        }).on_focus_change(watch("device-all")));
    }
    let header = page::header(u, "Signed-in devices", "", Some(tools));
    if let Some(waiting) = page::waiting(app, u, "Loading devices…", "Couldn't load your devices") { return page::plain(u, None, header, waiting); }
    if app.devices.list.is_empty() { return page::plain(u, None, header, col().w_full().h_full().justify_center().child(u.state_message(icons::MONITOR, "No devices", "The server lists none for this account.", None))); }
    let line = |device: &Device| {
        let key = device_key(device);
        let lower = format!("{} {}", device.name, device.detail).to_lowercase();
        let glyph = if ["phone", "android", "ios"].iter().any(|word| lower.contains(word)) { icons::SMARTPHONE } else if ["web", "firefox", "chrome", "safari"].iter().any(|word| lower.contains(word)) { icons::LANGUAGE }
            else if lower.contains("tv") || lower.contains("living") { icons::TV } else { icons::DESKTOP };
        let size = m.px(if m.is_desktop() { 40.0 } else { 80.0 });
        let badge = row().center().size(size, size).radius(m.radius_control).fill(c.fill).child(u.icon(glyph, m.icon_nav, c.text_2));
        let id = device.id.clone();
        let e = row().key(key.clone()).role("button").label(format!("{}, {}", device.name, device.detail)).w_full().center_y().gap(m.space_l).px(m.space_m).py(m.space_m).radius(m.radius_control)
            .hover_fill(c.fill).fill(if app.focused == key && !m.is_desktop() { c.fill } else { c.fill.alpha(0.0) }).cursor(rune::Cursor::Pointer).child(badge)
            .child(col().grow(1.0).min_w(0.0).gap(2.0).child(row().center_y().gap(m.space_m).child(u.strong(device.name.as_str()).truncate()).children(device.current.then(|| u.chip("This device"))))
                .child(u.small(device.detail.as_str()).color(c.text_3).truncate()))
            .children((device.current || app.devices.can_revoke).then(|| u.body("Sign out").color(if device.current { c.text_2 } else { c.error })));
        u.ring(e.focusable(true), m.radius_control).press_on_return().on_focus_change(watch(&key)).on_press_tx(move |s: &mut Bloom, tx: &mut Tx| ask_sign_out(s, id.clone(), tx))
    };
    let note = (!app.devices.can_revoke).then(|| row().center_y().gap(m.space_m).px(m.space_m).pb(m.space_m).child(u.icon(icons::INFO, m.icon, c.text_3)).child(u.small("Only a server administrator can sign out other devices.").color(c.text_3)));
    let list = page::scroller(u, "device-scroll").scroll_margin(m.button_l).scroll_edge_fade(m.shelf_room).pt(m.shelf_room).px(m.page_x - m.space_m)
        .child(col().w_full().max_w(m.px(if m.is_desktop() { 760.0 } else { 1400.0 })).gap(m.space_xs).children(note).children(app.devices.list.iter().map(line)));
    page::plain(u, None, header, list)
}

// Taste

/// Said when Home's invitation is put off.
pub const LATER: &str = "You can pick titles later in Settings, under About";

fn taste_key(at: usize) -> String { format!("taste-{at}") }

pub fn taste_rows(app: &Bloom, u: &Ui) -> Vec<Row> {
    vec![Row::new("taste-tools", ["taste-done", "taste-skip"].map(String::from)), Row::grid("taste", (0..app.taste.items.len()).map(taste_key), u.m.grid_columns)]
}

fn taste_done(s: &mut Bloom, tx: &mut Tx) {
    let need = PICKS.saturating_sub(s.taste.liked(&s.library));
    if need > 0 { return s.toast(&format!("Pick {need} more first"), tx); }
    let count = s.taste.picked.len();
    let picked: Vec<usize> = s.taste.picked.iter().copied().collect();
    let new: Vec<usize> = picked.iter().copied().filter(|&at| !std::mem::replace(&mut s.library.titles[at].favorite, true)).collect();
    // Favorites from before need no sending; Home still has its answer.
    if picked.is_empty() { writes::taste_later(s); } else { writes::taste(s, &picked, new); }
    s.taste.picked.clear();
    s.invite = false;
    s.go_back(tx);
    s.toast(&if count == 0 { "These are your favorites already".to_owned() } else { format!("Added {count} favorites. Your recommendations follow soon.") }, tx);
}

pub fn taste_view(app: &Bloom, u: &Ui) -> El {
    let m = &u.m;
    let (picked, minimum) = (app.taste.liked(&app.library), PICKS);
    let detail = if picked == 0 { format!("Pick at least {minimum} titles you like") } else if picked < minimum { format!("{picked} of {minimum} picked") } else { format!("{picked} picked") };
    let tools = row().gap(m.control_gap)
        .child(Button::new("taste-done", "Done").primary().build(u, taste_done).on_focus_change(watch("taste-done")))
        .child(Button::new("taste-skip", if app.taste.from_settings { "Cancel" } else { "Skip" }).build(u, |s: &mut Bloom, tx: &mut Tx| {
            s.taste.picked.clear();
            if !s.taste.from_settings { writes::taste_later(s); }
            s.go_back(tx);
            if !s.taste.from_settings { s.toast(LATER, tx); }
        }).on_focus_change(watch("taste-skip")));
    let header = page::header(u, "Pick a few you like", &detail, Some(tools));
    if let Some(waiting) = page::waiting(app, u, "Loading…", "Couldn't load titles to pick from") { return page::plain(u, None, header, waiting); }
    if app.taste.items.is_empty() {
        return page::plain(u, None, header, col().w_full().h_full().justify_center().child(u.state_message(icons::FAVORITE_BORDER, "Nothing to pick from", "Popular titles in your libraries show up here once the server has matched them.", None)));
    }
    let grid = page::card_grid(u, "taste-scroll", app.taste.items.len(), |app, u, at, width| {
        let Some(&title) = app.taste.items.get(at) else { return el() };
        let t = &app.library.titles[title];
        if at + 1 == app.taste.items.len() { app.taste.near_end.set(true); }
        // Bloom adds favorites here, but takes none away.
        let (key, liked) = (taste_key(at), t.favorite);
        let on = liked || app.taste.picked.contains(&title);
        let mut card = crate::ui::card::Card::new(u, key.clone(), crate::ui::card::Shape::Poster, &t.name, if t.favorite { "Already a favorite" } else { &t.years });
        (card.art, card.focused, card.width, card.picked) = (crate::library::pixels(&t.poster), app.focused == key, width, Some(on));
        card.build(u, move |s: &mut Bloom, _| if !liked && !s.taste.picked.remove(&title) && s.taste.picked.len() < MOST_PICKS { s.taste.picked.insert(title); }, move |s: &mut Bloom, on, _| s.on_focus(&key, on), None).checked(on)
    });
    page::plain(u, None, header, grid)
}
