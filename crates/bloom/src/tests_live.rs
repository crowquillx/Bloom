//! What happens when answers come late, in another order, or not at all: the real views and the
//! real services over servers that answer when a test lets them.

pub(crate) mod rig;

use crate::app::{Bloom, Page};
use crate::id::Id;
use crate::keys;
use crate::library::{Target, Title};
use crate::live;
use crate::screens::actions::{self, From};
use crate::screens::after::{self, After, Ending};
use crate::screens::onboarding::{Gate, Step};
use crate::ui::dialog::Dialog;
use crate::ui::menu::{At, Item, Menu};
use rig::{Rig, Servers, opening, start};
use rune::{Key, TextEdit, Tx};

fn films() -> Page { Page::Library(Id::new("alice", "films")) }
fn extras() -> Page { Page::Library(Id::new("alice", "extras")) }

fn film(rig: &Rig, id: &str) -> Target { Target { title: rig.title(id), episode: None } }

fn play(rig: &mut Rig, what: Target) { rig.rt.update(|s, tx| actions::start(s, what, From::Start, None, tx)); rig.frame(); }

fn favorite(rig: &mut Rig, title: Id<Title>, on: bool) { rig.rt.update(|s, tx| actions::set_favorite(s, title, on, tx)); rig.frame(); }

/// A library on its second part of 100 titles, which the server keeps back.
fn far_down(rig: &mut Rig) -> rig::Held {
    let held = rig.servers.hold("GET /Items? ParentId=films& StartIndex=100&");
    rig.go(films());
    rig.quiet();
    rig.put_focus("grid-120");
    rig.until("the second part to be asked for", |s| s.grid.asked.contains(&1));
    held
}

fn switch_to(rig: &mut Rig, account: &str) {
    let spaces = rig.rt.state.live.as_ref().expect("servers").reader.workspace.spaces().clone();
    let space = spaces.spaces().into_iter().find(|space| space.member_of(account).is_some()).map_or_else(|| spaces.create(account, bloom_profiles::SpaceMode::Single, &[account]).expect("a space"), |space| space.id);
    rig.rt.update(|s, tx| live::account::switch(s, space, tx));
    rig.until("the other account", |s| s.workspace.active_connection_id == account && !s.library.rows.is_empty());
    rig.quiet();
}

#[test]
fn pages_come_from_the_servers() {
    let mut rig = start("alice");
    assert_eq!((rig.rt.state.library.views.len(), rig.one_focus().as_str()), (3, "hero-play"));
    rig.go(films());
    rig.quiet();
    assert_eq!((rig.rt.state.grid.found.items.len(), rig.one_focus().as_str()), (250, "grid-0"));
    let harbor = rig.title("show-0");
    rig.go(Page::Title(harbor));
    rig.quiet();
    let seasons = &rig.rt.state.library.details[&harbor].seasons;
    assert_eq!(seasons.iter().map(|season| season.episodes.len()).collect::<Vec<_>>(), [3, 3]);
    let mut rig = start("erin");
    assert_eq!(rig.rt.state.library.rows[0].items.len(), 3, "Silo's Continue Watching");
    rig.go(Page::History);
    rig.quiet();
    assert_eq!((rig.rt.state.history.items.len(), rig.one_focus().as_str()), (4, "history-0"));
}

// Another account

#[test]
fn another_account_closes_what_was_open_and_stops_playback() {
    let mut rig = start("alice");
    // A menu that led to another one, and a question over it.
    let menu = |name: &str, opener: &str| Menu { title: name.into(), at: At::Below("hero-play".into()), items: vec![Item::new("One", |_: &mut Bloom, _: &mut Tx| {})], opener: opener.into() };
    rig.rt.update(|s, tx| { s.open_menu(menu("First", "hero-play"), tx); s.menu_trail.push((menu("Before", "hero-play"), "menu-0".into())); s.open_dialog(Dialog::confirm("Sure?", "", "Yes", "menu-0", |_, _| {}), tx); });
    rig.frame();
    switch_to(&mut rig, "bob");
    let s = &rig.rt.state;
    assert!(s.menu.is_none() && s.menu_trail.is_empty() && s.dialog.is_none(), "something of the last account is still open");
    assert_eq!(rig.one_focus(), "hero-play");

    switch_to(&mut rig, "alice");
    let what = film(&rig, "films-000");
    play(&mut rig, what);
    assert_eq!(rig.rt.state.page, Page::Player);
    switch_to(&mut rig, "bob");
    assert!(rig.rt.state.player.is_none() && rig.rt.state.page == Page::Home);
    rig.until("mpv to stop", |_| true);
    assert!(!rig.is_playing(), "the last account's film plays on");
    rig.one_focus();
}

#[test]
fn another_account_leaves_the_page_after_playback() {
    let mut rig = start("alice");
    let harbor = rig.title("show-0");
    rig.go(Page::Title(harbor));
    rig.quiet();
    rig.rt.update(|s, tx| after::show(s, After { title: harbor, what: Ending::CaughtUp, shuffle: false, asks: false, attempt: None, counting: None }, tx));
    rig.quiet();
    assert_eq!(rig.rt.state.page, Page::After);
    switch_to(&mut rig, "bob");
    assert!(rig.rt.state.after.is_none());
    assert_eq!(rig.one_focus(), "hero-play");
}

// The player

#[test]
fn what_to_play_is_forgotten_with_its_page() {
    let mut rig = start("alice");
    // Nobody looked at its episodes, so the server is asked which one is next.
    let next = rig.servers.hold("GET /Items? ParentId=show-1& IncludeItemTypes=Episode&");
    let lantern = film(&rig, "show-1");
    play(&mut rig, lantern);
    rig.until("the question", |_| next.came() > 0);
    rig.press(&[Key::Escape]);
    assert_eq!(rig.rt.state.page, Page::Home);
    let what = film(&rig, "films-000");
    play(&mut rig, what);
    next.release();
    rig.quiet();
    let s = &rig.rt.state;
    assert_eq!((s.page, s.player.as_ref().map(|player| player.playing.title)), (Page::Player, Some(what.title)), "the series took over");
}

// Libraries

#[test]
fn a_part_of_a_library_arrives_behind_the_page_it_led_to() {
    let mut rig = start("alice");
    let held = far_down(&mut rig);
    let title = rig.title("films-000");
    rig.go(Page::Title(title));
    held.release();
    rig.quiet();
    rig.press(&[Key::Escape]);
    rig.quiet();
    assert_eq!(rig.rt.state.page, films());
    assert!(rig.rt.state.grid.found.items[120].is_some(), "the part is lost and never asked for again");
    assert_eq!(rig.one_focus(), "grid-120");
}

#[test]
fn one_librarys_titles_never_show_in_another() {
    let mut rig = start("alice");
    let held = far_down(&mut rig);
    rig.go(extras());
    rig.quiet();
    held.release();
    rig.quiet();
    let s = &rig.rt.state;
    let of = |items: &[Option<Id<Title>>]| items.iter().flatten().map(|title| title.id()[..5].to_owned()).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(of(&s.grid.found.items), ["extra".to_owned()].into());
    assert_eq!(of(&s.back[1].grid.found.items), ["films".to_owned()].into());
    assert!(s.back[1].grid.found.items[120].is_some());
}

#[test]
fn a_library_that_was_left_early_is_there_on_the_way_back() {
    let mut rig = start("alice");
    let held = rig.servers.hold("GET /Items? ParentId=films& StartIndex=0&");
    rig.go(films());
    rig.go(extras());
    rig.until("the second library", |s| s.grid.found.items.len() == 250);
    held.release();
    rig.quiet();
    rig.press(&[Key::Escape]);
    rig.quiet();
    let s = &rig.rt.state;
    assert_eq!((s.page, s.grid.found.items.len(), s.reading.get(&films())), (films(), 250, None));
    assert_eq!(rig.one_focus(), "grid-0");
}

#[test]
fn a_shelf_that_could_not_be_read_can_be_asked_for_again() {
    let mut rig = start("erin");
    rig.servers.fail("GET /sections/crime/items", 500);
    rig.go(Page::Library(rig.rt.state.library.views[0].id));
    rig.quiet();
    rig.rt.state.grid.look = crate::screens::grid::Look::Shelves;
    rig.frame();
    rig.rt.update(|s, tx| s.enter_page(tx));
    rig.press(&[Key::Down]);
    rig.press(&[const { Key::Right }; 18]);
    rig.quiet();
    rig.press(&[Key::Right, Key::Right]);
    assert_eq!(rig.one_focus(), "libshelf-crime-retry");
    rig.servers.recover();
    rig.press(&[Key::Enter]);
    rig.quiet();
    assert_eq!(rig.rt.state.grid.shelves[0].items.len(), 30);
    assert_eq!(rig.one_focus(), keys::card("libshelf-crime", Id::new("erin", "crime-19")));
    rig.press(&[Key::Right]);
    assert_eq!(rig.one_focus(), keys::card("libshelf-crime", Id::new("erin", "crime-20")));
}

// A title

#[test]
fn seasons_that_could_not_be_read_can_be_asked_for_again() {
    let mut rig = start("alice");
    rig.servers.fail("GET /Items? ParentId=show-1& IncludeItemTypes=Season&", 500);
    rig.servers.fail("GET /Shows/show-1/Seasons", 500);
    let lantern = rig.title("show-1");
    rig.go(Page::Title(lantern));
    rig.quiet();
    rig.press(&[Key::Down]);
    assert_eq!(rig.one_focus(), "seasons-retry");
    rig.press(&[Key::Enter]);
    rig.quiet();
    assert_eq!(rig.one_focus(), "seasons-retry", "it failed again");
    rig.servers.recover();
    rig.press(&[Key::Enter]);
    rig.quiet();
    assert_eq!(rig.rt.state.library.details[&lantern].seasons.len(), 2);
    assert!(rig.one_focus().starts_with("season-"));
}

#[test]
fn the_menu_key_is_about_the_card_that_has_focus() {
    let mut rig = start("alice");
    // The end of a card's id is another title's whole id, and two servers have the same id in one row.
    let s = &mut rig.rt.state;
    let made = [("alice", "7", "Wrong end"), ("bob", "a-7", "Theirs"), ("alice", "a-7", "Ours")].map(|(connection, id, name)| s.library.titles.insert(Title { id: Id::new(connection, id), name: name.into(), ..Default::default() }));
    s.library.rows[0].items = made[1..].to_vec();
    let shelf = s.library.rows[0].id.clone();
    for (title, name) in [(made[1], "Theirs"), (made[2], "Ours")] {
        rig.put_focus(&keys::card(&shelf, title));
        rig.one_focus();
        rig.press(&[Key::ContextMenu]);
        assert_eq!(rig.rt.state.menu.as_ref().map(|menu| menu.title.as_str()), Some(name));
        rig.press(&[Key::Escape, Key::Enter]);
        assert_eq!(rig.rt.state.page, Page::Title(title));
        rig.press(&[Key::Escape]);
        assert_eq!(rig.one_focus(), keys::card(&shelf, title));
    }
}

// What the viewer changes

#[test]
fn the_server_ends_with_the_last_choice() {
    let mut rig = start("alice");
    let title = rig.title("films-000");
    let held = rig.servers.hold("POST /UserFavoriteItems/films-000");
    favorite(&mut rig, title, true);
    rig.until("the first change", |_| held.came() > 0);
    for on in [false, true, false] { favorite(&mut rig, title, on); }
    rig.quiet();
    assert_eq!(rig.servers.asked("/UserFavoriteItems/").len(), 1, "a change overtook another");
    held.release();
    rig.quiet();
    assert!(!rig.servers.likes("films-000") && !rig.rt.state.library.titles[title].favorite);
    assert_eq!(rig.servers.asked("/UserFavoriteItems/").len(), 2, "only the last one was still wanted");
}

#[test]
fn a_change_from_before_a_switch_is_not_overtaken_after_switching_back() {
    let mut rig = start("alice");
    let title = rig.title("films-000");
    let held = rig.servers.hold("POST /UserFavoriteItems/films-000");
    favorite(&mut rig, title, true);
    rig.until("the change to go out", |_| held.came() == 1);
    switch_to(&mut rig, "bob");
    switch_to(&mut rig, "alice");
    let title = rig.title("films-000");
    favorite(&mut rig, title, false);
    rig.quiet();
    assert_eq!(rig.servers.asked("/UserFavoriteItems/").len(), 1, "a change overtook another");
    held.release();
    rig.quiet();
    assert!(!rig.servers.likes("films-000"), "the last wish was lost");
    assert!(!rig.rt.state.library.titles[title].favorite);
    // The next one goes out at once again.
    favorite(&mut rig, title, true);
    rig.quiet();
    assert!(rig.servers.likes("films-000") && rig.rt.state.library.titles[title].favorite);
}

#[test]
fn a_change_from_before_a_switch_says_nothing_to_the_next_account() {
    let mut rig = start("alice");
    let title = rig.title("films-000");
    rig.servers.fail("POST /UserFavoriteItems/films-000", 403);
    let held = rig.servers.hold("POST /UserFavoriteItems/films-000");
    favorite(&mut rig, title, true);
    rig.until("the change to go out", |_| held.came() == 1);
    switch_to(&mut rig, "bob");
    held.release();
    rig.quiet();
    assert_eq!(rig.rt.state.toast.as_ref().map(|toast| toast.0.clone()), Some("Switched to bob".to_owned()), "someone else's change was told of");
    // Nor does it hold up the same change later.
    switch_to(&mut rig, "alice");
    rig.servers.recover();
    let title = rig.title("films-000");
    favorite(&mut rig, title, true);
    rig.quiet();
    assert!(rig.servers.likes("films-000") && rig.rt.state.library.titles[title].favorite);
}

#[test]
fn a_change_that_failed_shows_what_the_server_has() {
    let mut rig = start("alice");
    let title = rig.title("films-000");
    rig.servers.fail("DELETE /UserFavoriteItems/", 403);
    let held = rig.servers.hold("POST /UserFavoriteItems/films-000");
    favorite(&mut rig, title, true);
    favorite(&mut rig, title, false);
    held.release();
    rig.quiet();
    assert!(rig.servers.likes("films-000") && rig.rt.state.library.titles[title].favorite, "the screen shows what was refused");
    // The first fails and the second never has to be sent.
    let other = rig.title("films-001");
    rig.servers.fail("POST /UserFavoriteItems/films-001", 403);
    let held = rig.servers.hold("POST /UserFavoriteItems/films-001");
    favorite(&mut rig, other, true);
    favorite(&mut rig, other, false);
    held.release();
    rig.quiet();
    assert!(!rig.rt.state.library.titles[other].favorite);
}

fn cards(rig: &Rig) -> Vec<&str> { rig.rt.state.library.rows.iter().filter(|row| row.id == "continue").flat_map(|row| &row.items).map(|&at| at.id()).collect() }

fn take_off(rig: &mut Rig, id: &str) {
    let title = rig.title(id);
    let key = keys::card("continue", title);
    rig.put_focus(&key);
    rig.rt.update(|s, tx| { let items = crate::screens::home::extras(s, title, &key); (items[0].action)(s, tx); });
    rig.frame();
}

#[test]
fn a_removal_that_failed_brings_back_only_its_own_card() {
    let mut rig = start("erin");
    assert_eq!(cards(&rig), ["alpha", "bravo", "charlie"]);
    rig.servers.fail("PUT /continue_watching/alpha", 403);
    let held = rig.servers.hold("PUT /continue_watching/alpha");
    // Home is not read again, which would hide what the screen did by itself.
    let home = rig.servers.hold("GET /api/v2/home/sections");
    take_off(&mut rig, "alpha");
    take_off(&mut rig, "bravo");
    assert_eq!(cards(&rig), ["charlie"]);
    held.release();
    rig.until("the refusal", |s| s.library.rows.iter().any(|row| row.id == "continue" && row.items.len() > 1));
    assert_eq!(cards(&rig), ["alpha", "charlie"]);
    // And the other one can still be taken back.
    rig.rt.update(crate::screens::home::undo);
    assert_eq!(cards(&rig), ["alpha", "bravo", "charlie"]);
    rig.one_focus();
    home.release();
    rig.quiet();
    assert_eq!(cards(&rig), ["alpha", "bravo", "charlie"]);
}

#[test]
fn a_question_about_the_history_is_about_its_own_entry() {
    let mut rig = start("erin");
    rig.go(Page::History);
    rig.quiet();
    rig.put_focus("history-1");
    rig.press(&[Key::ContextMenu, Key::Down, Key::Enter]);
    assert!(rig.rt.state.dialog.is_some());
    // The list changes under the question.
    rig.rt.state.history.items.remove(0);
    rig.press(&[Key::Left]);
    if rig.focus() != "dialog-confirm" { rig.press(&[Key::Right]); }
    assert_eq!(rig.focus(), "dialog-confirm");
    rig.press(&[Key::Enter]);
    let s = &rig.rt.state;
    assert_eq!(s.history.items.iter().map(|watched| watched.title.id()).collect::<Vec<_>>(), ["three", "four"]);
    rig.one_focus();
}

#[test]
fn picks_the_server_refused_are_no_favorites() {
    let mut rig = start("erin");
    assert!(rig.rt.state.invite);
    rig.servers.fail("POST /api/v2/recommendations/taste-seed", 403);
    rig.go(Page::Taste);
    rig.quiet();
    for at in 0..3 { rig.put_focus(&format!("taste-{at}")); rig.press(&[Key::Enter]); }
    rig.put_focus("taste-done");
    rig.press(&[Key::Enter]);
    rig.quiet();
    let s = &rig.rt.state;
    assert_eq!(s.page, Page::Home);
    assert!(s.invite, "Home does not ask again");
    assert!(!s.library.titles.iter().any(|title| title.favorite), "the picks stayed favorites");
}

// Settings and the sign-in at the start

#[test]
fn settings_that_cannot_be_saved_are_told_of_once_and_stay_in_view() {
    let mut rig = start("alice");
    let (config, file) = (rig.rt.state.config.clone(), rig.rt.state.config.paths().app_json());
    let _ = std::fs::remove_file(&file);
    std::fs::create_dir_all(&file).unwrap();
    assert!(!config.save());
    rig.quiet();
    assert!(rig.rt.state.toast.take().is_some_and(|(said, _)| said.starts_with("Your settings can't be saved.")));
    assert!(!config.save());
    rig.quiet();
    assert!(rig.rt.state.toast.is_none(), "said twice");
    rig.go(Page::Settings);
    assert!(rig.rt.find("settings-unsaved").is_some());
    rig.one_focus();
    rig.press(&[Key::Down]);
    assert!(rig.rt.find("settings-unsaved").is_some(), "every section has it");
    std::fs::remove_dir(&file).unwrap();
    assert!(config.save());
    rig.quiet();
    assert!(rig.rt.find("settings-unsaved").is_none());
}

#[test]
fn a_start_the_server_refused_says_why_and_can_be_tried_again() {
    let mut rig = opening("alice", |servers| servers.fail("GET /Users/", 403));
    rig.quiet();
    let s = &rig.rt.state;
    assert!(s.onboarding.is_none(), "the saved sign-in is still good");
    assert!(matches!(s.reading.get(&Page::Home), Some(crate::ui::page::Reading::Failed(why)) if !why.is_empty()));
    assert_eq!(rig.one_focus(), "page-retry");
    rig.servers.recover();
    rig.press(&[Key::Enter]);
    rig.quiet();
    assert_eq!((rig.rt.state.library.views.len(), rig.one_focus().as_str()), (3, "hero-play"));
}

// Signing in

#[test]
fn an_address_that_answers_late_does_not_move_setup_on() {
    let mut rig = opening("", |_| {});
    let held = rig.servers.hold("GET /QuickConnect/Enabled");
    rig.rt.update(|s, tx| {
        let setup = s.onboarding.as_mut().expect("setup");
        (setup.step, setup.address) = (Step::Address, TextEdit::new("https://media.test"));
        live::account::check_address(s, tx);
        s.enter_page(tx);
    });
    rig.until("the question", |_| held.came() > 0);
    rig.press(&[Key::Escape]);
    let step = |rig: &Rig| rig.rt.state.onboarding.as_ref().map(|setup| (setup.step, setup.busy));
    assert_eq!(step(&rig), Some((Step::Server, false)));
    held.release();
    rig.quiet();
    assert_eq!(step(&rig), Some((Step::Server, false)));
    rig.one_focus();
}

#[test]
fn back_during_a_sign_in_abandons_it() {
    let mut rig = opening("", |_| {});
    let held = rig.servers.hold("POST /Users/AuthenticateByName");
    rig.rt.update(|s, tx| {
        let setup = s.onboarding.as_mut().expect("setup");
        (setup.step, setup.gate, setup.address) = (Step::SignIn, Gate::Password, TextEdit::new("https://media.test"));
        (setup.username, setup.password) = (TextEdit::new("alice"), TextEdit::new("secret"));
        live::account::sign_in(s, tx);
        s.enter_page(tx);
    });
    rig.until("the sign-in", |_| held.came() > 0);
    let step = |rig: &Rig| rig.rt.state.onboarding.as_ref().map(|setup| (setup.step, setup.busy));
    assert_eq!(step(&rig), Some((Step::SignIn, true)));
    rig.press(&[Key::Escape]);
    assert_eq!(step(&rig), Some((Step::Address, false)));
    rig.quiet();
    held.release();
    rig.quiet();
    assert_eq!(step(&rig), Some((Step::Address, false)), "the late answer led on");
    let auth = rig.rt.state.live.as_ref().expect("servers").reader.auth.clone();
    assert!(!auth.is_authenticated() && rig.rt.state.config.connections().is_empty(), "signed in after all");
    rig.one_focus();
    // The same can be tried again.
    rig.rt.update(|s, tx| { s.onboarding.as_mut().expect("setup").step = Step::SignIn; live::account::sign_in(s, tx); });
    rig.until("the second sign-in", |_| auth.is_authenticated());
}

#[test]
fn a_wrong_password_is_told_and_can_be_corrected() {
    let mut rig = opening("", |servers| servers.fail("POST /Users/AuthenticateByName", 401));
    rig.rt.update(|s, tx| {
        let setup = s.onboarding.as_mut().expect("setup");
        (setup.step, setup.gate, setup.address) = (Step::SignIn, Gate::Password, TextEdit::new("https://media.test"));
        (setup.username, setup.password) = (TextEdit::new("alice"), TextEdit::new("wrong"));
        live::account::sign_in(s, tx);
    });
    rig.quiet();
    let setup = rig.rt.state.onboarding.as_ref().expect("setup");
    assert_eq!((setup.step, setup.busy, setup.problem.as_str()), (Step::SignIn, false, "Invalid username or password"));
    rig.servers.recover();
    rig.rt.update(live::account::sign_in);
    rig.quiet();
    assert!(rig.rt.state.live.as_ref().expect("servers").reader.auth.is_authenticated());
}

#[test]
fn back_after_the_profiles_could_not_be_read_leaves_nobody_signed_in() {
    let mut rig = opening("", |servers| servers.fail("GET /api/v2/profiles", 503));
    rig.rt.update(|s, tx| {
        let setup = s.onboarding.as_mut().expect("setup");
        (setup.step, setup.gate, setup.address) = (Step::SignIn, Gate::Password, TextEdit::new("https://silo.test"));
        (setup.username, setup.password) = (TextEdit::new("erin"), TextEdit::new("secret"));
        s.live.as_ref().expect("servers").reader.auth.set_provider_choice(Some(bloom_models::provider::ProviderKind::Silo));
        live::account::sign_in(s, tx);
        s.enter_page(tx);
    });
    rig.quiet();
    let problem = rig.rt.state.onboarding.as_ref().map(|setup| (setup.busy, setup.problem.is_empty()));
    assert_eq!(problem, Some((false, false)));
    assert!(rig.rt.state.config.active_connection().is_some(), "the password was right");
    rig.press(&[Key::Escape]);
    rig.until("the account is left", |s| s.config.active_connection().is_none());
}

#[test]
fn a_restore_that_fails_during_setup_can_be_tried_again() {
    let mut rig = opening("alice", |servers| servers.fail("GET /Users/", 503));
    rig.rt.update(|s, tx| { s.onboarding = Some(crate::screens::onboarding::Onboarding::default()); s.enter_page(tx); });
    rig.quiet();
    assert!(matches!(rig.rt.state.reading.get(&Page::Home), Some(crate::ui::page::Reading::Failed(_))));
}

#[test]
fn the_only_profile_can_have_a_pin() {
    let mut rig = opening("erin", Servers::ask_for_a_pin);
    rig.quiet();
    let setup = rig.rt.state.onboarding.as_ref().expect("the PIN is asked for");
    assert_eq!(setup.gate, Gate::Pin("p-1".into()));
    assert_eq!(setup.profiles.len(), 1, "Back leads to the profiles");
    rig.one_focus();
}

#[test]
fn back_after_a_sign_in_is_done_comes_too_late() {
    let mut rig = opening("", |_| {});
    rig.rt.update(|s, tx| {
        let setup = s.onboarding.as_mut().expect("setup");
        (setup.step, setup.gate, setup.address) = (Step::SignIn, Gate::Password, TextEdit::new("https://media.test"));
        (setup.username, setup.password) = (TextEdit::new("alice"), TextEdit::new("secret"));
        live::account::sign_in(s, tx);
        // The screen has yet to hear of it.
        let auth = s.live.as_ref().expect("servers").reader.auth.clone();
        for _ in 0..500 { if auth.is_authenticated() { break; } std::thread::sleep(std::time::Duration::from_millis(10)); }
        assert!(auth.is_authenticated());
        assert!(live::account::step_back(s), "Back left the page as well");
    });
    rig.quiet();
    assert!(rig.rt.state.live.as_ref().expect("servers").reader.auth.is_authenticated());
    assert!(rig.rt.state.onboarding.as_ref().is_none_or(|setup| setup.step != Step::SignIn && !setup.busy));
}

/// Nothing that is asked for gets a worker until what this returns is dropped.
fn keep_workers_busy(rig: &mut Rig) -> std::sync::mpsc::Sender<()> {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Arc::new(std::sync::Mutex::new(held));
    // More than there are workers.
    rig.rt.update(|s, _| for n in 0..16 {
        let held = held.clone();
        s.ask(format!("held-{n}"), move |_| { let _ = held.lock().unwrap().recv(); Ok(()) }, |_, _, _: live::Result<()>| {});
    });
    release
}

#[test]
fn a_sign_in_left_before_a_worker_took_it_on_never_begins() {
    let mut rig = opening("", |_| {});
    let release = keep_workers_busy(&mut rig);
    rig.rt.update(|s, tx| {
        let setup = s.onboarding.as_mut().expect("setup");
        (setup.step, setup.gate, setup.address) = (Step::SignIn, Gate::Password, TextEdit::new("https://media.test"));
        (setup.username, setup.password) = (TextEdit::new("alice"), TextEdit::new("secret"));
        live::account::sign_in(s, tx);
        live::account::step_back(s);
    });
    // Time for whatever Back left to a thread.
    std::thread::sleep(std::time::Duration::from_millis(100));
    drop(release);
    rig.quiet();
    let auth = rig.rt.state.live.as_ref().expect("servers").reader.auth.clone();
    assert!(!auth.is_authenticated());
    rig.rt.update(live::account::sign_in);
    rig.until("the next sign-in", |_| auth.is_authenticated());
}

#[test]
fn back_from_a_code_says_nothing_of_it_later() {
    let mut rig = opening("", |_| {});
    let release = keep_workers_busy(&mut rig);
    rig.rt.update(|s, tx| {
        let setup = s.onboarding.as_mut().expect("setup");
        (setup.step, setup.address) = (Step::SignIn, TextEdit::new("https://media.test"));
        live::account::start_code(s);
        s.enter_page(tx);
    });
    rig.press(&[Key::Escape]);
    drop(release);
    rig.quiet();
    let setup = rig.rt.state.onboarding.as_ref().expect("setup");
    assert_eq!((setup.step, &setup.gate, setup.problem.as_str()), (Step::SignIn, &Gate::Password, ""));
    rig.one_focus();
}

#[test]
fn back_from_the_profiles_asks_for_no_password_where_there_are_none() {
    let mut rig = opening("erin", Servers::ask_for_a_pin);
    rig.quiet();
    rig.rt.update(|s, _| s.onboarding.as_mut().expect("setup").password_allowed = false);
    rig.press(&[Key::Escape]);
    assert_eq!(rig.rt.state.onboarding.as_ref().map(|setup| setup.gate.clone()), Some(Gate::Profiles));
    rig.press(&[Key::Escape]);
    assert_eq!(rig.rt.state.onboarding.as_ref().map(|setup| setup.step), Some(Step::Address));
    rig.quiet();
    rig.one_focus();
}

// Search and menus

#[test]
fn a_search_that_failed_leaves_the_keyboard_and_can_be_tried_again() {
    let mut rig = start("alice");
    rig.go(Page::Search);
    rig.servers.fail("GET /Items?", 500);
    rig.rt.update(|s, _| crate::screens::search::type_text(s, "film"));
    rig.quiet();
    assert!(matches!(rig.rt.state.reading.get(&Page::Search), Some(crate::ui::page::Reading::Failed(_))));
    assert_eq!(rig.one_focus(), "key-a");
    rig.press(&[Key::Down]);
    assert_eq!(rig.one_focus(), "key-g");
    for _ in 0..6 { rig.press(&[Key::Right]); }
    assert_eq!(rig.one_focus(), "page-retry");
    rig.press(&[Key::Left]);
    assert!(rig.one_focus().starts_with("key-"));
    rig.press(&[Key::Right]);
    assert_eq!(rig.one_focus(), "page-retry");
    rig.servers.recover();
    rig.press(&[Key::Enter]);
    rig.one_focus();
    rig.quiet();
    assert!(!rig.rt.state.reading.contains_key(&Page::Search));
    rig.one_focus();
}

#[test]
fn a_menu_without_a_choice_does_not_open() {
    let mut rig = start("alice");
    let before = rig.one_focus();
    rig.rt.update(|s, tx| s.open_menu(Menu { title: "Audio".into(), at: At::Below("hero-play".into()), items: Vec::new(), opener: "hero-play".into() }, tx));
    rig.frame();
    assert!(rig.rt.state.menu.is_none());
    assert_eq!(rig.one_focus(), before);
}

#[test]
fn home_asks_again_whether_titles_can_be_requested() {
    const STATUS: &str = "GET /api/v2/requests/status";
    let mut rig = start("erin");
    let before = rig.servers.asked(STATUS).len();
    assert!(before > 0 && rig.rt.state.offers.backend.is_none(), "this server did not say so");
    rig.rt.update(|s, _| crate::live::pages::home(s));
    rig.quiet();
    assert!(rig.servers.asked(STATUS).len() > before);
}

#[test]
fn an_answer_for_a_page_that_was_left_does_not_move_focus() {
    let mut rig = start("alice");
    rig.press(&[Key::Down, Key::Down]);
    let card = rig.one_focus();
    assert!(!card.starts_with("hero-") && !card.starts_with("nav-"), "{card}");
    let held = rig.servers.hold("GET /Items? ParentId=films& StartIndex=0&");
    rig.go(films());
    rig.press(&[Key::Escape]);
    assert_eq!((rig.rt.state.page, rig.one_focus()), (Page::Home, card.clone()));
    held.release();
    rig.quiet();
    assert_eq!(rig.one_focus(), card);
}

#[test]
fn a_backend_that_went_away_leaves_no_way_back_to_discover() {
    let mut rig = start("alice");
    let browse = Page::Browse(Id::new("", "genres"), Id::new("", "mystery"));
    let title = Page::Title(rig.title("show-0"));
    for page in [Page::Discover, browse, title] { rig.go(page); }
    rig.rt.update(live::requests::changed);
    rig.quiet();
    rig.press(&[Key::Escape]);
    assert_eq!(rig.rt.state.page, Page::Home);
    rig.one_focus();
    for page in [Page::Discover, browse] { rig.go(page); }
    rig.rt.update(live::requests::changed);
    rig.quiet();
    assert!(rig.rt.state.page == Page::Home && rig.rt.state.back.is_empty());
    rig.one_focus();
}

// Lists that go on

fn history(rig: &Rig) -> Vec<&str> { rig.rt.state.history.items.iter().map(|watched| watched.title.id()).collect() }

fn read_on(rig: &mut Rig) { rig.rt.update(|s, _| live::pages::history(s, true)); rig.quiet(); }

#[test]
fn the_histories_of_several_libraries_make_one_in_order() {
    let mut rig = start("alice");
    rig.go(Page::History);
    rig.quiet();
    while rig.rt.state.history.more { let before = history(&rig).len(); read_on(&mut rig); assert!(history(&rig).len() > before, "it goes on"); }
    let expected: Vec<String> = (0..50).flat_map(|at| [format!("films-{at:03}"), format!("extras-{at:03}")]).chain((50..70).map(|at| format!("films-{at:03}"))).collect();
    assert_eq!(history(&rig), expected, "each once, and none newer than the one before");
    rig.one_focus();
}

#[test]
fn one_librarys_history_that_fails_leaves_the_others() {
    let mut rig = start("alice");
    rig.servers.fail("GET /Items? ParentId=extras& IsPlayed=true", 500);
    rig.go(Page::History);
    rig.quiet();
    assert!(!history(&rig).is_empty() && history(&rig).iter().all(|id| id.starts_with("films-")));
    assert_eq!(rig.rt.state.toast.as_ref().map(|toast| toast.0.as_str()), Some("Couldn't read the history of Extras"));
    // A part that fails later loses nothing either.
    let shown = history(&rig).len();
    rig.servers.fail("GET /Items? ParentId=films& IsPlayed=true", 500);
    while !rig.rt.state.history.stuck { assert!(rig.rt.state.history.more); read_on(&mut rig); }
    rig.servers.recover();
    rig.put_focus("history-more");
    rig.press(&[Key::Enter]);
    rig.quiet();
    while rig.rt.state.history.more { read_on(&mut rig); }
    assert!(shown <= 70);
    assert_eq!(history(&rig), (0..70).map(|at| format!("films-{at:03}")).collect::<Vec<_>>());
    rig.one_focus();

    let mut rig = start("alice");
    rig.servers.fail("GET /Items? IsPlayed=true", 500);
    rig.go(Page::History);
    rig.quiet();
    assert!(matches!(rig.rt.state.reading.get(&Page::History), Some(crate::ui::page::Reading::Failed(..))), "nothing could be read");
}

#[test]
fn a_part_of_the_history_without_titles_is_passed_over() {
    let mut rig = start("erin");
    rig.servers.answer_in_parts();
    rig.go(Page::History);
    rig.quiet();
    assert!(history(&rig).starts_with(&["one"]), "{:?}", history(&rig));
    if rig.rt.state.history.more { read_on(&mut rig); }
    assert_eq!(history(&rig), ["one", "two"]);
    rig.one_focus();
}

#[test]
fn titles_to_pick_from_can_be_asked_for_again() {
    let mut rig = start("erin");
    rig.servers.answer_in_parts();
    rig.servers.fail("GET /api/v2/recommendations/taste-seed/items cursor=b", 500);
    rig.go(Page::Taste);
    rig.quiet();
    rig.put_focus("taste-5");
    rig.quiet();
    assert_eq!(rig.rt.state.taste.items.len(), 6);
    rig.press(&[Key::Down]);
    assert_eq!(rig.one_focus(), "taste-more");
    let asked = rig.servers.asked("taste-seed/items cursor=b").len();
    rig.quiet();
    assert_eq!(rig.servers.asked("taste-seed/items cursor=b").len(), asked, "only when somebody wants it");
    rig.servers.recover();
    rig.press(&[Key::Enter]);
    rig.quiet();
    assert_eq!((rig.rt.state.taste.items.len(), rig.one_focus().as_str()), (12, "taste-6"));
}

#[test]
fn new_favorites_ask_for_recommendations_at_once_and_when_the_server_has_learned() {
    let mut rig = start("erin");
    let asked = |rig: &Rig| rig.servers.asked("GET /api/v2/recommendations/watch-tonight").len();
    rig.go(Page::Taste);
    rig.quiet();
    for at in 0..3 { rig.put_focus(&format!("taste-{at}")); rig.press(&[Key::Enter]); }
    let before = asked(&rig);
    rig.put_focus("taste-done");
    rig.press(&[Key::Enter]);
    rig.quiet();
    let at_once = asked(&rig);
    assert!(at_once > before);
    for _ in 0..10 { rig.rt.frame(1.0); }
    rig.quiet();
    assert_eq!(asked(&rig), at_once, "it has not learned yet");
    for _ in 0..10 { rig.rt.frame(1.0); }
    rig.quiet();
    assert!(asked(&rig) > at_once);
    let done = asked(&rig);
    for _ in 0..30 { rig.rt.frame(1.0); }
    rig.quiet();
    assert_eq!(asked(&rig), done, "once is enough");
}

#[test]
fn some_extras_are_shown_when_the_rest_cannot_be_read() {
    let mut rig = start("alice");
    rig.go(films());
    rig.quiet();
    rig.servers.fail("GET /Items/films-000/LocalTrailers", 500);
    let title = rig.title("films-000");
    rig.go(Page::Title(title));
    rig.quiet();
    assert_eq!(rig.rt.state.library.details[&title].extras.len(), 1);
}

#[test]
fn a_new_day_is_another_calendar() {
    let mut rig = start("alice");
    rig.go(Page::Upcoming);
    rig.quiet();
    let today = rig.rt.state.calendar_day.expect("the day it was read on");
    rig.rt.update(|s, tx| { s.calendar_day = today.yesterday().ok(); tx.wake_at(s.clock + 0.5); });
    // Whether the server is asked is up to the service, which keeps a day's answer for a while.
    rig.until("the calendar to be read again", |s| s.calendar_day.is_some_and(|day| day >= today));
    rig.quiet();
    rig.one_focus();
}

#[test]
fn trying_a_page_again_takes_the_focus_along() {
    let mut rig = start("alice");
    rig.servers.fail("GET /Items? IsPlayed=true", 500);
    rig.go(Page::History);
    rig.quiet();
    for _ in 0..3 {
        assert_eq!(rig.one_focus(), "page-retry");
        rig.press(&[Key::Enter]);
        rig.quiet();
    }
    rig.servers.recover();
    rig.press(&[Key::Enter]);
    rig.quiet();
    assert_eq!(rig.one_focus(), "history-0");
}

#[test]
fn what_is_done_with_a_mouse_counts_as_being_there() {
    let mut rig = start("alice");
    rig.rt.state.config.set_layout_mode(bloom_config::config::LayoutMode::Desktop);
    rig.go(films());
    rig.quiet();
    let idle = |rig: &mut Rig| { rig.rt.update(crate::screens::saver::open); rig.frame(); assert!(rig.rt.state.saver.is_some()); };
    idle(&mut rig);
    let page = rig.rt.state.page;
    rig.rt.wheel_xy(900.0, 500.0, 0.0, -40.0);
    rig.frame();
    assert!(rig.rt.state.saver.is_none());
    idle(&mut rig);
    rig.rt.pointer_down(900.0, 500.0);
    rig.rt.pointer_up(900.0, 500.0);
    rig.frame();
    assert!(rig.rt.state.saver.is_none() && rig.rt.state.page == page, "a press only ends the screensaver");
}
