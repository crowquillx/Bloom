//! Who is watching and what with: spaces, the choice of one library, and leaving.

use crate::app::{Bloom, Page};
use crate::icons;
use crate::library::Kind;
use crate::live::account;
use crate::screens::libraries;
use crate::ui::chrome;
use crate::ui::dialog::Dialog;
use crate::ui::menu::{At, Item, Menu};
use bloom_config::power::{self, PowerAction};
use rune::Tx;
use std::sync::atomic::{AtomicBool, Ordering};

/// Start again after the window has closed.
pub static RESTART: AtomicBool = AtomicBool::new(false);

/// One server account, or several browsed together.
#[derive(Default)]
pub struct Space { pub name: String, pub sources: String, /// How the settings know it.
    pub id: String }

/// Who is signed in, and where.
#[derive(Default)]
pub struct Account { pub name: String, pub server: String, pub kind: String }

pub fn demo() -> Vec<Space> {
    [("Living room", "Jellyfin and Silo"), ("Kids", "Jellyfin")].map(|(name, sources)| Space { name: name.into(), sources: sources.into(), ..Space::default() }).into()
}

fn below(key: &str) -> At { At::Below(key.to_owned()) }

/// Leaving has a button of its own on a TV. A desk has its window's, and the rest with the spaces.
fn power_key(s: &Bloom) -> &'static str { if s.is_desktop() { "nav-space" } else { "nav-power" } }

pub fn space_menu(s: &mut Bloom, tx: &mut Tx) {
    let spaces = s.spaces.iter().enumerate().map(|(at, space)| {
        Item::new(space.name.as_str(), move |s: &mut Bloom, tx: &mut Tx| if s.space != at { if s.live.is_some() { let to = s.spaces[at].id.clone(); return account::switch(s, to); } s.space = at; let said = format!("Switched to {}", s.spaces[at].name); s.toast(&said, tx); })
            .detail(space.sources.as_str()).icon(icons::GROUP).checked(s.space == at)
    });
    let items = spaces.chain([
        Item::new("Manage spaces", |s: &mut Bloom, tx: &mut Tx| { s.settings.section = crate::screens::settings::Section::Spaces; s.open(Page::Settings, tx); }).icon(icons::SETTINGS),
        Item::new("Add a server or account", |s: &mut Bloom, tx: &mut Tx| crate::screens::onboarding::add_server(s, tx)).icon(icons::ADD),
        Item::new("Sign out…", sign_out).icon(icons::LOGOUT),
    ]).chain(s.is_desktop().then(|| Item::new("Restart or shut down…", power_menu).icon(icons::POWER))).collect();
    s.open_menu(Menu { title: "Spaces".into(), at: below("nav-space"), items, opener: "nav-space".into() }, tx);
}

pub fn sign_out(s: &mut Bloom, tx: &mut Tx) {
    let dialog = Dialog::confirm("Sign out?", "You need your server address and password to sign in again.", "Sign out", &s.focused.clone(), |s: &mut Bloom, tx: &mut Tx| if s.live.is_some() { account::sign_out(s); } else { crate::screens::onboarding::add_server(s, tx); }).destructive();
    s.open_dialog(dialog, tx);
}

pub fn power_menu(s: &mut Bloom, tx: &mut Tx) {
    let ask = |action: PowerAction, title: &'static str, confirm: &'static str| move |s: &mut Bloom, tx: &mut Tx| {
        let dialog = Dialog::confirm(title, "Anything open in other programs is closed too.", confirm, power_key(s), move |s: &mut Bloom, _: &mut Tx| {
            let config = s.config.clone();
            // The system may take seconds to answer; the window stays alive until it does.
            s.ask("power", move |_| { config.flush(); Ok(power::run(action)) }, |s, tx, answer| if let Ok(Err(error)) = answer { log::warn!("{error}"); s.toast(&error.to_string(), tx); });
        }).destructive();
        s.open_dialog(dialog, tx);
    };
    let mut items = vec![
        Item::new("Quit Bloom", |s: &mut Bloom, tx: &mut Tx| { s.config.flush(); tx.quit(); }).icon(icons::CLOSE),
        Item::new("Restart Bloom", |s: &mut Bloom, tx: &mut Tx| { RESTART.store(true, Ordering::Relaxed); s.config.flush(); tx.quit(); }).icon(icons::REFRESH),
    ];
    if power::host_actions_available() {
        items.push(Item::new("Restart the computer…", ask(PowerAction::Restart, "Restart the computer?", "Restart")).icon(icons::REPLAY));
        items.push(Item::new("Shut down…", ask(PowerAction::ShutDown, "Shut down the computer?", "Shut down")).icon(icons::POWER));
    }
    s.open_menu(Menu { title: "Power".into(), at: below(power_key(s)), items, opener: power_key(s).into() }, tx);
}

/// With more than one library of a kind, its tab asks which one.
pub fn choose_library(s: &mut Bloom, page: Page, tx: &mut Tx) {
    let kind = match page { Page::Movies => Kind::Movie, Page::Series => Kind::Series, _ => return s.open(page, tx) };
    let views: Vec<usize> = (0..s.library.views.len()).filter(|&at| s.library.views[at].kind == kind).collect();
    if views.len() < 2 { return s.open(page, tx); }
    // A library is counted when it is first opened.
    let titles = |n: usize| match n { 0 => String::new(), 1 => "1 title".to_owned(), n => format!("{n} titles") };
    let icon = if kind == Kind::Movie { icons::MOVIE } else { icons::TV_SHOWS };
    let (current, opener) = (s.page, chrome::nav_key(page));
    let all = if kind == Kind::Movie { "All movies" } else { "All series" };
    let mut items = Vec::new();
    let mut from: Option<&str> = None;
    for &at in &views {
        let view = &s.library.views[at];
        if from != Some(&view.connection) {
            from = Some(&view.connection);
            let own: Vec<usize> = views.iter().copied().filter(|&at| s.library.views[at].connection == view.connection).collect();
            // Servers stay apart: each has its own list of everything.
            let (page, source) = if s.workspace.merged { (Page::Combined(at), s.sources.get(&view.connection).cloned().unwrap_or_default()) } else { (page, String::new()) };
            let total = own.iter().map(|&at| s.library.views[at].total).collect::<Vec<_>>();
            let detail = [source, if total.contains(&0) { String::new() } else { titles(total.iter().sum()) }].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
            if own.len() > 1 { items.push(Item::new(all, move |s: &mut Bloom, tx: &mut Tx| s.open(page, tx)).detail(detail).icon(icon).checked(current == page)); }
        }
        let detail = match s.sources.get(&view.connection) { Some(source) if view.total == 0 => source.clone(), Some(source) => format!("{source} · {}", titles(view.total)), None => titles(view.total) };
        items.push(Item::new(view.name.as_str(), move |s: &mut Bloom, tx: &mut Tx| s.open(Page::Library(at), tx)).detail(detail).icon(icon).checked(current == Page::Library(at)));
    }
    if !s.is_desktop() && libraries::can_arrange(s) {
        let opener = opener.clone();
        items.push(Item::new("Change the order…", move |s: &mut Bloom, tx: &mut Tx| libraries::arrange(s, &views, At::Below(opener.clone()), opener.clone(), tx)).icon(icons::SWAP_VERT));
    }
    s.open_menu(Menu { title: if kind == Kind::Movie { "Movies".into() } else { "Series".into() }, at: At::Below(opener.clone()), items, opener }, tx);
}
