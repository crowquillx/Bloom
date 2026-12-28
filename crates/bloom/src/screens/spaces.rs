//! Settings, Spaces: which accounts are browsed together, and what each of them shows. The list
//! of spaces opens one, and one of its sources opens its libraries.

use super::onboarding;
use super::settings::Section;
use crate::app::{Bloom, Page};
use crate::icons;
use crate::live::account;
use crate::ui::dialog::Dialog;
use crate::ui::form::{Control, Form};
use crate::ui::menu::{At, Item, Menu};
use bloom_profiles::{ConnectionSummary, MemberSummary, Repository, SpaceError, SpaceMode, SpaceSummary};
use rune::Tx;
use std::rc::Rc;

#[derive(Clone, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    All,
    Space(String),
    /// A space and one of its sources.
    Libraries(String, String),
}

/// The libraries to choose from, or why there are none; `None` while they are read.
pub type Libraries = Option<Result<Vec<(String, String)>, String>>;

const CHOICES: [(&str, bool, bool); 4] = [("Browse and search", true, true), ("Browse only", true, false), ("Search only", false, true), ("Hidden", false, false)];

/// Tells the scroll places of the levels apart.
pub fn place(level: &Level) -> String { match level { Level::All => String::new(), Level::Space(id) => format!("-{id}"), Level::Libraries(_, member) => format!("-libraries-{member}") } }

fn space<'a>(app: &'a Bloom, id: &str) -> Option<&'a SpaceSummary> { app.workspace.spaces.iter().find(|space| space.id == id) }

fn source<'a>(app: &'a Bloom, space: &str, member: &str) -> Option<&'a MemberSummary> { self::space(app, space)?.members.iter().find(|source| source.member.id == member) }

/// Changes the spaces and says why if that is refused.
fn edit(s: &mut Bloom, tx: &mut Tx, change: impl FnOnce(&Repository) -> Result<(), SpaceError>) {
    let Some(live) = &s.live else { return };
    if let Err(error) = change(live.reader.workspace.spaces()) { s.toast(&error.to_string(), tx); }
}

pub fn form(app: &Bloom, form: &mut Form<'_>) {
    match &app.settings.level {
        Level::All => overview(app, form),
        Level::Space(id) => if let Some(space) = space(app, id) { detail(app, form, space); },
        Level::Libraries(id, member) => if let Some(source) = source(app, id, member) { libraries(app, form, id, source); },
    }
}

fn overview(app: &Bloom, form: &mut Form<'_>) {
    form.group("Spaces").note("A space is what Bloom shows you: one account, or several browsed together with each title saying where it comes from.");
    for space in &app.workspace.spaces {
        let id = space.id.clone();
        form.button(format!("space-{id}"), space.name.as_str(), space.detail.as_str(), if space.active { "Current" } else { "" }, move |s, tx| open(s, Level::Space(id.clone()), tx));
    }
    form.button("space-new", "New space", "", "Add", |s, tx| choose_account(s, None, "space-new", tx));
    if app.workspace.connections.is_empty() { return; }
    form.group("Saved accounts").note("Accounts Bloom can sign in to by itself. Two people on one server are two accounts.");
    for connection in &app.workspace.connections {
        let (id, label, live) = (connection.connection_id.clone(), connection.label.clone(), connection.live);
        form.button(format!("account-{id}"), connection.label.as_str(), format!("{}{}", whereabouts(connection), if live { " · In use" } else { "" }), "Remove", move |s, tx| {
            let what = if live { "You are signed in with this account. Bloom signs it out, forgets its saved sign-in and takes it out of every space." } else { "Bloom forgets its saved sign-in and takes it out of every space. Other accounts stay as they are." };
            let gone = id.clone();
            s.open_dialog(Dialog::confirm(format!("Remove {label}?"), what, "Remove", &format!("account-{id}"), move |s, _| account::remove(s, gone.clone())).destructive(), tx);
        });
    }
}

fn whereabouts(connection: &ConnectionSummary) -> String { format!("{} · {}", connection.provider_name, connection.base_url) }

fn count(n: usize, one: &str, many: &str) -> Option<String> { match n { 0 => None, 1 => Some(format!("1 {one}")), n => Some(format!("{n} {many}")) } }

fn about(source: &MemberSummary) -> String {
    let member = &source.member;
    [Some(whereabouts(&source.connection)), source.connection.live.then(|| "In use".to_owned()), count(member.hidden_library_ids.len(), "library hidden", "libraries hidden"), count(member.search_hidden_library_ids.len(), "not searched", "not searched")].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

fn detail(app: &Bloom, form: &mut Form<'_>, space: &SpaceSummary) {
    form.group("").button("spaces-back", "All spaces", "", "Back", |s, tx| { back(s, tx); });
    let several = space.members.len() > 1;
    form.group(&space.name).note(&if several { format!("Browses {} accounts together. Each title says where it comes from.", space.members.len()) } else { "Shows one account. Add another to browse them together.".to_owned() });
    for source in &space.members {
        let state = if !source.member.enabled { "Hidden" } else if several && source.is_default { "Primary" } else { "Options" };
        let (space, member) = (space.id.clone(), source.member.id.clone());
        form.button(source_key(&member), source.label.as_str(), about(source), state, move |s, tx| source_menu(s, &space, &member, tx));
    }
    let id = space.id.clone();
    form.button("source-add", "Add a server or account", "", "Add", move |s, tx| choose_account(s, Some(id.clone()), "source-add", tx));

    let at = app.workspace.spaces.iter().position(|known| known.id == space.id).unwrap_or(0);
    let id = || space.id.clone();
    form.group("This space");
    if !space.active { let id = id(); form.button("space-switch", "Switch to this space", "", "Switch", move |s, _| account::switch(s, id.clone())); }
    let (own, name) = (id(), space.name.clone());
    form.button("space-rename", "Name", "", space.name.as_str(), move |s, tx| {
        let id = own.clone();
        s.open_dialog(Dialog::prompt("Rename space", "Name of the space", &name, "Rename", "space-rename", move |s, text, tx| edit(s, tx, |spaces| spaces.rename(&id, text))), tx);
    });
    for (key, title, by, on) in [("space-up", "Move up", -1, at > 0), ("space-down", "Move down", 1, at + 1 < app.workspace.spaces.len())] {
        let id = id();
        if on { form.button(key, title, "", "Move", move |s, tx| edit(s, tx, |spaces| spaces.move_by(&id, by))); }
    }
    let (own, name) = (id(), space.name.clone());
    form.button("space-delete", "Delete this space", "Its accounts stay signed in.", "Delete", move |s, tx| {
        let id = own.clone();
        s.open_dialog(Dialog::confirm(format!("Delete “{name}”?"), "Only the space goes. Its accounts stay signed in, and other spaces stay as they are.", "Delete", "space-delete", move |s, tx| edit(s, tx, |spaces| spaces.remove(&id))).destructive(), tx);
    });
}

fn source_key(member: &str) -> String { format!("source-{member}") }

fn source_menu(s: &mut Bloom, space: &str, member: &str, tx: &mut Tx) {
    let (Some(shown), Some(source)) = (self::space(s, space), source(s, space, member)) else { return };
    let (at, last) = (shown.members.iter().position(|known| known.member.id == member).unwrap_or(0), shown.members.len() - 1);
    let (several, enabled, key) = (last > 0, source.member.enabled, source_key(member));
    let ids = || (space.to_owned(), member.to_owned());
    // One change to this source.
    let change = |run: fn(&Repository, &str, &str) -> Result<(), SpaceError>| { let (space, member) = ids(); move |s: &mut Bloom, tx: &mut Tx| edit(s, tx, |spaces| run(spaces, &space, &member)) };
    let mut items = Vec::new();
    if several && enabled { items.push(Item::new("Hide from this space", change(|spaces, space, member| spaces.set_member_enabled(space, member, false))).icon(icons::VISIBILITY_OFF)); }
    if several && !enabled { items.push(Item::new("Show in this space", change(|spaces, space, member| spaces.set_member_enabled(space, member, true))).icon(icons::VISIBILITY)); }
    if several && enabled && !source.is_default { items.push(Item::new("Make primary", change(Repository::set_default_member)).detail("Opens first, and gives Home its artwork").icon(icons::STAR_BORDER)); }
    let (to, own) = ids();
    items.push(Item::new("Choose libraries", move |s: &mut Bloom, tx: &mut Tx| open(s, Level::Libraries(to.clone(), own.clone()), tx)).icon(icons::VIDEO_LIBRARY));
    let (to, own) = ids();
    let (label, usual, opener) = (source.member.label_override.clone(), format!("Empty means “{}”", source.connection.label), key.clone());
    items.push(Item::new("Rename", move |s: &mut Bloom, tx: &mut Tx| {
        let (space, member) = (to.clone(), own.clone());
        s.open_dialog(Dialog::prompt("Rename source", usual.as_str(), &label, "Rename", &opener, move |s, text, tx| edit(s, tx, |spaces| spaces.set_member_label(&space, &member, text))).may_be_empty(), tx);
    }).icon(icons::EDIT));
    if at > 0 { items.push(Item::new("Move up", change(|spaces, space, member| spaces.move_member_by(space, member, -1))).icon(icons::EXPAND_LESS)); }
    if at < last { items.push(Item::new("Move down", change(|spaces, space, member| spaces.move_member_by(space, member, 1))).icon(icons::EXPAND_MORE)); }
    if several {
        let (to, own) = ids();
        let (question, opener) = (format!("Remove {} from “{}”?", source.label, shown.name), key.clone());
        items.push(Item::new("Remove from this space…", move |s: &mut Bloom, tx: &mut Tx| {
            let (space, member) = (to.clone(), own.clone());
            s.open_dialog(Dialog::confirm(question.as_str(), "The account stays signed in and keeps its place in other spaces.", "Remove", &opener, move |s, tx| edit(s, tx, |spaces| spaces.remove_member(&space, &member))).destructive(), tx);
        }).icon(icons::CLOSE));
    }
    let title = source.label.clone();
    s.open_menu(Menu { title, at: At::Below(key.clone()), items, opener: key }, tx);
}

/// An account that is saved already, or a new sign-in. It joins `space`, or gets one of its own.
fn choose_account(s: &mut Bloom, space: Option<String>, opener: &str, tx: &mut Tx) {
    let known: Vec<&str> = space.as_deref().and_then(|id| self::space(s, id)).map(|space| space.members.iter().map(|source| source.member.connection_id.as_str()).collect()).unwrap_or_default();
    let mut items: Vec<Item> = s.workspace.connections.iter().filter(|connection| !known.contains(&connection.connection_id.as_str())).map(|connection| {
        let (id, space) = (connection.connection_id.clone(), space.clone());
        Item::new(connection.label.as_str(), move |s: &mut Bloom, tx: &mut Tx| edit(s, tx, |spaces| match &space { Some(space) => spaces.add_member(space, &id), None => spaces.create("", SpaceMode::Single, &[&id]).map(drop) })).detail(whereabouts(connection)).icon(icons::PERSON)
    }).collect();
    if items.is_empty() { return onboarding::add_account(s, space, tx); }
    items.push(Item::new("Sign in to another account…", move |s: &mut Bloom, tx: &mut Tx| onboarding::add_account(s, space.clone(), tx)).detail("On this server or another. You stay signed in here").icon(icons::ADD));
    s.open_menu(Menu { title: "Which account?".into(), at: At::Below(opener.into()), items, opener: opener.into() }, tx);
}

// Libraries

fn libraries(app: &Bloom, form: &mut Form<'_>, space: &str, source: &MemberSummary) {
    form.group("").button("spaces-back", "Back to the space", "", "Back", |s, tx| { back(s, tx); });
    form.group(&format!("Libraries of {}", source.label)).note("Hidden libraries leave the menus and Home. New ones on the server are shown.");
    let list = match &app.settings.libraries {
        None => { form.info("libraries-busy", "Reading the libraries…", ""); return; }
        Some(Err(why)) => { form.button("libraries-again", "The libraries could not be read", why.as_str(), "Try again", |s, _| read(s)); return; }
        Some(Ok(list)) => list,
    };
    if list.is_empty() { form.info("libraries-none", "There are no movie or series libraries", ""); }
    for (id, name) in list {
        let now = (source.member.shows_library(id), source.member.searches_library(id));
        let (space, member, id) = (space.to_owned(), source.member.id.clone(), id.clone());
        form.add(format!("library-{id}"), name.as_str(), "", Control::Choice {
            options: CHOICES.map(|choice| choice.0.to_owned()).to_vec(), at: CHOICES.iter().position(|choice| (choice.1, choice.2) == now),
            set: Rc::new(move |s, at, tx| {
                let (_, browse, search) = CHOICES[at];
                let Some(own) = self::source(s, &space, &member).map(|source| source.member.clone()) else { return };
                // Libraries the server no longer has are forgotten here.
                let known: Vec<&str> = s.settings.libraries.iter().flatten().flatten().map(|library| library.0.as_str()).collect();
                let with = |ids: &[String], on: bool| ids.iter().map(String::as_str).filter(|known_id| *known_id != id && known.contains(known_id)).chain((!on).then_some(id.as_str())).map(str::to_owned).collect::<Vec<_>>();
                let (hidden, unsearched) = (with(&own.hidden_library_ids, browse), with(&own.search_hidden_library_ids, search));
                edit(s, tx, |spaces| spaces.set_member_libraries(&space, &member, &hidden, &unsearched));
            }),
        });
    }
}

fn read(s: &mut Bloom) {
    let Level::Libraries(space, member) = &s.settings.level else { return };
    let Some(connection) = source(s, space, member).map(|source| source.member.connection_id.clone()) else { return };
    s.settings.libraries = None;
    s.ask("space-libraries", move |reader| Ok(reader.merged.source_libraries(&connection)), |s, tx, result| {
        let Ok(result) = result else { return };
        s.settings.libraries = Some(result.map(|list| list.into_iter().map(|view| (view.library_id().to_owned(), view.name)).collect()).map_err(|error| error.user_message().to_owned()));
        follow(s, tx);
    });
}

// Moving between the levels

fn open(s: &mut Bloom, level: Level, tx: &mut Tx) {
    s.settings.level = level;
    read(s);
    s.enter_content(tx);
}

/// One level up. False at the top.
pub fn back(s: &mut Bloom, tx: &mut Tx) -> bool {
    let (up, key) = match std::mem::take(&mut s.settings.level) {
        Level::All => return false,
        Level::Space(id) => { let key = format!("space-{id}"); (Level::All, key) }
        Level::Libraries(space, member) => (Level::Space(space), source_key(&member)),
    };
    s.settings.level = up;
    s.focus(key, tx);
    true
}

/// The spaces changed: what is open may be gone, and a row that had focus as well.
pub fn follow(s: &mut Bloom, tx: &mut Tx) {
    let exists = match &s.settings.level { Level::All => true, Level::Space(id) => space(s, id).is_some(), Level::Libraries(id, member) => source(s, id, member).is_some() };
    if !exists { s.settings.level = match &s.settings.level { Level::Libraries(id, _) if space(s, id).is_some() => Level::Space(id.clone()), _ => Level::All }; }
    if s.page != Page::Settings || s.settings.section != Section::Spaces || !s.on_page() || super::settings::from_rail(&s.focused).is_some() { return; }
    let rows = s.rows();
    if !rows.iter().any(|row| row.keys.contains(&s.focused)) { s.enter_content(tx); }
}

/// Two servers in one space, and one of them alone in another.
pub fn demo() -> bloom_profiles::WorkspaceState {
    let account = |id: &str, name: &str, server: &str, kind: &'static str, live| ConnectionSummary {
        connection_id: id.into(), label: format!("{name} · {server}"), account_label: name.into(), server_label: server.into(), provider_name: kind, base_url: format!("https://{server}"), live,
    };
    let source = |id: &str, connection: &ConnectionSummary, is_default| MemberSummary { member: bloom_profiles::Member { id: id.into(), ..bloom_profiles::Member::new(connection.connection_id.as_str()) }, label: connection.label.clone(), is_default, connection: connection.clone() };
    let connections = vec![account("c1", "lina", "media.home.arpa", "Jellyfin", true), account("c2", "lina", "silo.home.arpa", "Silo", false), account("c3", "kids", "media.home.arpa", "Jellyfin", false)];
    let both = vec![source("m1", &connections[0], true), source("m2", &connections[1], false)];
    let one = vec![source("m3", &connections[2], true)];
    bloom_profiles::WorkspaceState {
        spaces: vec![
            SpaceSummary { id: "s1".into(), name: "Living room".into(), merged: true, active: true, members: both, summary: String::new(), detail: "2 sources: lina · media.home.arpa, lina · silo.home.arpa".into() },
            SpaceSummary { id: "s2".into(), name: "Kids".into(), merged: false, active: false, members: one, summary: String::new(), detail: "kids · media.home.arpa".into() },
        ],
        connections, active_space_id: "s1".into(), active_space_name: "Living room".into(), merged: false, active_connection_id: "c1".into(), switching: false, adding: false,
    }
}
