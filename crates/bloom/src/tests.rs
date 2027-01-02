//! The layout rules in docs/rewrite/DESIGN.md, checked by driving the real views with keys.

use super::*;
use rune::{Env, Key, KeyEvent, Runtime};

pub(crate) const TV: (f32, f32) = (1920.0, 1080.0);
pub(crate) const DESK: (f32, f32) = (1280.0, 800.0);

pub(crate) fn start(scene: &str, size: (f32, f32)) -> Runtime<Bloom> {
    let mut rt = App::new(spec()).headless_runtime(size, Env::default());
    SCENES.iter().find(|s| s.0 == scene).expect("known scene").1(&mut rt.state);
    rt.update(|s, tx| s.enter_page(tx));
    settle(&mut rt);
    rt
}

/// Runs handlers and lands every animation, so positions are where things come to rest.
pub(crate) fn settle(rt: &mut Runtime<Bloom>) {
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
        rt.settle_all();
    }
    rt.frame(1.0 / 60.0);
}

pub(crate) fn press(rt: &mut Runtime<Bloom>, keys: &[Key]) {
    for key in keys {
        rt.key(KeyEvent { key: key.clone(), mods: rune::Mods::default() });
        settle(rt);
    }
}

pub(crate) fn focus(rt: &mut Runtime<Bloom>) -> String {
    let mut found = String::new();
    rt.update(|_, tx| found = tx.focused().and_then(|path| path.rsplit('/').next().map(str::to_owned)).unwrap_or_default());
    found
}

#[test]
fn tv_home_starts_with_focus_and_never_loses_it() {
    let mut rt = start("home-tv", TV);
    assert_eq!(focus(&mut rt), "hero-play");
    let walk = [Key::Down, Key::Right, Key::Right, Key::Down, Key::Down, Key::Down, Key::Down, Key::Left, Key::Up, Key::Up, Key::Up, Key::Up, Key::Up, Key::Up, Key::Left, Key::Right];
    for (i, key) in walk.into_iter().enumerate() {
        press(&mut rt, &[key]);
        let key = focus(&mut rt);
        assert!(!key.is_empty(), "step {i} lost focus");
        let (x, y) = rt.find(&key).unwrap_or_else(|| panic!("step {i}: {key} is not on the page"));
        assert!(x > 0.0 && x < TV.0 && y > 0.0 && y < TV.1, "step {i}: {key} is off screen at {x}, {y}");
    }
}

#[test]
fn tv_shelves_remember_their_card_and_up_reaches_the_bar() {
    let mut rt = start("home-tv", TV);
    press(&mut rt, &[Key::Down, Key::Right, Key::Right]);
    let card = focus(&mut rt);
    press(&mut rt, &[Key::Down, Key::Up]);
    assert_eq!(focus(&mut rt), card);
    press(&mut rt, &[Key::Up, Key::Up]);
    assert_eq!(focus(&mut rt), "nav-Home");
    press(&mut rt, &[Key::Down]);
    assert_eq!(focus(&mut rt), "hero-play");
}

#[test]
fn a_page_from_the_bar_takes_focus_and_back_returns_home() {
    let mut rt = start("home-tv", TV);
    press(&mut rt, &[Key::Up, Key::Right, Key::Right, Key::Right, Key::Enter]);
    assert_eq!((rt.state.page, focus(&mut rt).as_str()), (app::Page::Upcoming, "airing-airing-0-0"));
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.page, focus(&mut rt).is_empty()), (app::Page::Home, false));
}

#[test]
fn back_beside_a_page_returns_to_it() {
    let mut rt = start("home-tv", TV);
    press(&mut rt, &[Key::Up, Key::Right, Key::Escape]);
    assert!(rt.state.menu.is_none() && focus(&mut rt) == "hero-play");
    press(&mut rt, &[Key::Escape]);
    assert!(rt.state.menu.as_ref().is_some_and(|menu| menu.title == "Power"));

    let mut rt = start("library-tv", TV);
    rt.update(|s, tx| { let one = s.grid.found.items[0]; s.grid.found = screens::grid::Found { items: vec![one; 500], letters: vec![('A', 0), ('Q', 350)] }; s.enter_page(tx); });
    settle(&mut rt);
    let letter = |rt: &mut Runtime<Bloom>| focus(rt).starts_with("letter-");
    for _ in 0..12 { if letter(&mut rt) { break; } press(&mut rt, &[Key::Right]); }
    assert!(letter(&mut rt), "the letters are at the end of a line");
    press(&mut rt, &[Key::Escape]);
    assert!(rt.state.page == app::Page::Series && focus(&mut rt).starts_with("grid-"));
}

#[test]
fn desktop_sidebar_is_reached_with_left() {
    let mut rt = start("home-desk", DESK);
    press(&mut rt, &[Key::Left]);
    assert_eq!(focus(&mut rt), "nav-Home");
    press(&mut rt, &[Key::Down, Key::Up, Key::Right]);
    assert_eq!(focus(&mut rt), "hero-play");
}

#[test]
fn setup_can_be_finished_with_a_pad() {
    let mut rt = start("setup-layout", TV);
    assert_eq!(focus(&mut rt), "layout-tv");
    press(&mut rt, &[Key::Down, Key::Enter]); // Layout
    press(&mut rt, &[Key::Down, Key::Down, Key::Down, Key::Enter]); // Look
    press(&mut rt, &[Key::Left, Key::Left, Key::Enter, Key::Down, Key::Enter]); // Server: Jellyfin
    press(&mut rt, &[Key::Enter, Key::Down]); // Address: the first found server
    assert_eq!(focus(&mut rt), "address");
    press(&mut rt, &[Key::Down]);
    assert_eq!(focus(&mut rt), "setup-next", "arrows leave a text field");
    press(&mut rt, &[Key::Enter]);
    assert_eq!(rt.state.onboarding.as_ref().map(|o| o.step), Some(Step::SignIn));
    rt.state.onboarding.as_mut().unwrap().username = TextEdit::new("lina");
    press(&mut rt, &[Key::Down, Key::Down, Key::Down, Key::Enter]); // Sign in
    press(&mut rt, &[Key::Enter]);
    assert!(!rt.state.config.autoplay_next_episode(), "Confirm flips the first switch");
    press(&mut rt, &[Key::Escape]);
    assert_eq!(rt.state.onboarding.as_ref().map(|o| o.step), Some(Step::SignIn), "Back returns to the last step");
    press(&mut rt, &[Key::Down, Key::Down, Key::Down, Key::Enter]);
    press(&mut rt, &[Key::Down, Key::Down, Key::Down, Key::Down, Key::Enter, Key::Enter]);
    assert!(rt.state.onboarding.is_none());
    assert_eq!(focus(&mut rt), "hero-play");
}

#[test]
fn choosing_the_desktop_layout_keeps_focus_on_the_choice() {
    let mut rt = start("setup-layout", DESK);
    press(&mut rt, &[Key::Right, Key::Enter]);
    assert_eq!((rt.state.config.layout_mode(), focus(&mut rt).as_str()), (LayoutMode::Desktop, "layout-desk"));
}

#[test]
fn a_mouse_can_do_it_too() {
    let mut rt = start("home-desk", DESK);
    rt.click("nav-Series");
    settle(&mut rt);
    assert_eq!(rt.state.page, app::Page::Series);
}

#[test]
fn tv_shelves_come_to_the_focus_instead_of_the_other_way_round() {
    let mut rt = start("home-tv", TV);
    press(&mut rt, &[Key::Down, Key::Down]);
    let first = focus(&mut rt);
    let y = rt.find(&first).unwrap().1;
    press(&mut rt, &[Key::Down]);
    let second = focus(&mut rt);
    assert_ne!(first, second);
    assert!((rt.find(&second).unwrap().1 - y).abs() < 1.0, "the focused shelf keeps its place");
}

#[test]
fn a_group_is_entered_at_its_current_choice() {
    let mut rt = start("setup-look", TV);
    assert_eq!(focus(&mut rt), "theme-Bloom");
    press(&mut rt, &[Key::Right, Key::Right, Key::Right, Key::Enter, Key::Down]);
    assert_eq!(focus(&mut rt), "flavor-mocha");
    press(&mut rt, &[Key::Down]);
    assert_eq!(focus(&mut rt), "scheme-mauve");
}

#[test]
fn a_full_hero_stays_clear_of_the_bar() {
    let mut rt = start("home-tv", TV);
    // Everything a hero can hold, at its longest.
    let first = rt.state.library.titles.ids().next().unwrap();
    let title = &mut rt.state.library.titles[first];
    title.overview = "A long overview. ".repeat(40);
    title.logo = Some(library::Art::Ready(rune::Pixels::from_rgba(2, 1, vec![255; 8]), (400.0, 400.0)));
    rt.update(|_, _| {});
    rt.invalidate();
    settle(&mut rt);
    let copy = |rt: &Runtime<Bloom>| rt.elements().iter().find(|e| e.key.as_deref() == Some("hero-copy")).expect("hero copy").rect;
    let bar = rt.state.ui(TV).m.page_top;
    assert!(copy(&rt)[1] >= bar - 1.0, "hero copy starts at {} under a bar that ends at {bar}", copy(&rt)[1]);
    press(&mut rt, &[Key::Down, Key::Down]);
    assert!(copy(&rt)[1] >= bar - 1.0, "browsing copy starts at {}", copy(&rt)[1]);
}

#[test]
fn a_desktop_hero_is_not_squeezed_by_the_shelves_below() {
    let rt = start("home-desk", DESK);
    let copy = rt.elements().iter().find(|e| e.key.as_deref() == Some("hero-copy")).expect("hero copy").rect;
    assert!(copy[1] >= rt.state.ui(DESK).m.page_top, "hero copy starts at {}", copy[1]);
}

#[test]
fn a_title_opens_and_back_returns_to_its_card() {
    let mut rt = start("home-tv", TV);
    press(&mut rt, &[Key::Down, Key::Down, Key::Right, Key::Right]);
    let card = focus(&mut rt);
    press(&mut rt, &[Key::Enter]);
    assert!(matches!(rt.state.page, app::Page::Title(_)));
    assert_eq!(focus(&mut rt), "title-play");
    press(&mut rt, &[Key::Up]);
    assert_eq!(focus(&mut rt), "nav-Home", "the bar still marks where the title was opened from");
    press(&mut rt, &[Key::Escape]);
    assert_eq!(focus(&mut rt), "title-play", "Back out of the bar stays on the page");
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.page, focus(&mut rt)), (app::Page::Home, card));
}

#[test]
fn seasons_change_in_place_and_episodes_fit_the_screen() {
    let mut rt = start("title-tv", TV);
    press(&mut rt, &[Key::Down]);
    assert_eq!(focus(&mut rt), "season-0");
    press(&mut rt, &[Key::Right, Key::Enter]);
    let app::Page::Title(at) = rt.state.page else { panic!("a title page") };
    assert_eq!((rt.state.season, focus(&mut rt).as_str()), (Some(rt.state.library.details[&at].seasons[1].id), "season-1"));
    press(&mut rt, &[Key::Down, Key::Right]);
    let episode = focus(&mut rt);
    assert!(episode.starts_with("episode~"), "{episode}");
    let y = rt.find(&episode).unwrap().1;
    assert!(y > 0.0 && y < TV.1);
    press(&mut rt, &[Key::Up]);
    assert_eq!(focus(&mut rt), "season-1");
}

#[test]
fn a_library_moves_by_line_and_reaches_its_toolbar() {
    let mut rt = start("library-tv", TV);
    let first = focus(&mut rt);
    assert!(first.starts_with("grid-") && first != "grid-sort", "{first}");
    press(&mut rt, &[Key::Up]);
    assert_eq!(focus(&mut rt), "grid-look");
    press(&mut rt, &[Key::Up]);
    assert_eq!(focus(&mut rt), "nav-Series");
}

#[test]
fn a_menu_holds_focus_until_it_closes() {
    let mut rt = start("library-tv", TV);
    press(&mut rt, &[Key::Up, Key::Right, Key::Enter]);
    assert_eq!(focus(&mut rt), "menu-0");
    press(&mut rt, &[Key::Up, Key::Left, Key::Right]);
    assert_eq!(focus(&mut rt), "menu-0", "arrows cannot leave a menu");
    press(&mut rt, &[Key::Down, Key::Enter]);
    assert_eq!((rt.state.grid.query.sort, focus(&mut rt).as_str()), (bloom_models::LibrarySort::Title, "grid-sort"));
    press(&mut rt, &[Key::Enter, Key::Escape]);
    assert_eq!((rt.state.menu.is_none(), focus(&mut rt).as_str()), (true, "grid-sort"));
}

#[test]
fn the_menu_key_opens_the_focused_cards_actions() {
    let mut rt = start("home-tv", TV);
    press(&mut rt, &[Key::Down]);
    let card = focus(&mut rt);
    press(&mut rt, &[Key::ContextMenu]);
    assert!(rt.state.menu.is_some());
    press(&mut rt, &[Key::Escape]);
    assert_eq!(focus(&mut rt), card);
}

#[test]
fn filters_that_hide_everything_offer_a_way_back() {
    let mut rt = start("library-tv", TV);
    for title in rt.state.library.titles.iter_mut() { title.watched = true; }
    press(&mut rt, &[Key::Up, Key::Right, Key::Right, Key::Right, Key::Enter]);
    assert_eq!(focus(&mut rt), "filter-watched", "the panel opens on its first filter");
    press(&mut rt, &[Key::Enter, Key::Down, Key::Enter]);
    assert_eq!((rt.state.grid.query.filters(), focus(&mut rt).as_str()), (1, "filter-watched"));
    press(&mut rt, &[Key::Left, Key::Right]);
    assert_eq!(focus(&mut rt), "filter-watched", "arrows cannot leave the panel");
    press(&mut rt, &[Key::Escape, Key::Down]);
    assert_eq!(focus(&mut rt), "grid-clear");
    press(&mut rt, &[Key::Enter]);
    assert_eq!((rt.state.grid.query.filters(), focus(&mut rt).as_str()), (0, "grid-0"));
}

#[test]
fn a_genre_is_picked_in_a_list_of_its_own() {
    let mut rt = start("filters-tv", TV);
    press(&mut rt, &[Key::Down, Key::Down]);
    assert_eq!(focus(&mut rt), "filter-genres");
    press(&mut rt, &[Key::Enter, Key::Enter]);
    assert_eq!((rt.state.grid.query.filters(), focus(&mut rt).as_str()), (1, "word-0"));
    press(&mut rt, &[Key::Escape]);
    assert_eq!(focus(&mut rt), "filter-genres");
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.grid.panel, focus(&mut rt).as_str()), (None, "grid-filters"));
}

#[test]
fn a_library_keeps_its_filters_while_a_title_is_open() {
    let mut rt = start("library-tv", TV);
    rt.update(|s, _| { s.grid.query.rating = 1; screens::grid::read(s); });
    press(&mut rt, &[Key::Enter]);
    assert!(matches!(rt.state.page, app::Page::Title(_)));
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.grid.query.rating, focus(&mut rt).as_str()), (1, "grid-0"));
}

#[test]
fn a_huge_library_builds_only_what_is_near_the_screen_and_jumps_by_letter() {
    let mut rt = start("library-tv", TV);
    rt.update(|s, tx| {
        let one = s.grid.found.items[0];
        s.grid.found = screens::grid::Found { items: vec![one; 5000], letters: vec![('A', 0), ('Q', 3500)] };
        s.enter_page(tx);
    });
    settle(&mut rt);
    assert!(rt.find("grid-4000").is_none());
    press(&mut rt, &[Key::Right, Key::Right, Key::Right, Key::Right, Key::Right, Key::Right, Key::Right]);
    assert_eq!(focus(&mut rt), "letter-A");
    press(&mut rt, &[Key::Down, Key::Enter]);
    assert_eq!(focus(&mut rt), "grid-3500");
    let y = rt.find("grid-3500").expect("scrolled to it").1;
    assert!(y > 0.0 && y < TV.1);
    press(&mut rt, &[Key::Down, Key::Down, Key::Down]);
    assert_eq!(focus(&mut rt), "grid-3521");
}

#[test]
fn a_library_can_show_its_shelves_and_collections_instead() {
    let mut rt = start("library-tv", TV);
    press(&mut rt, &[Key::Up, Key::Enter, Key::Down, Key::Enter, Key::Down]);
    assert!(focus(&mut rt).starts_with("libshelf-"), "{}", focus(&mut rt));
    press(&mut rt, &[Key::Up, Key::Enter, Key::Down, Key::Enter, Key::Down, Key::Enter]);
    assert_eq!(Some(rt.state.page), rt.state.library.collections.ids().next().map(app::Page::Collection));
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.grid.look, focus(&mut rt).as_str()), (screens::grid::Look::Collections, "libcollection-0"));
}

#[test]
fn removing_from_continue_watching_can_be_undone_from_a_menu() {
    let mut rt = start("home-tv", TV);
    let cards = |rt: &Runtime<Bloom>| rt.state.library.rows.iter().find(|row| row.id == "continue").map(|row| row.items.clone()).unwrap();
    let before = cards(&rt);
    press(&mut rt, &[Key::Down]);
    let card = focus(&mut rt);
    let pick = |rt: &mut Runtime<Bloom>, label: &str| {
        press(rt, &[Key::ContextMenu]);
        let at = rt.state.menu.as_ref().unwrap().items.iter().position(|item| item.label == label).expect("in the menu");
        press(rt, &vec![Key::Down; at]);
        press(rt, &[Key::Enter]);
    };
    pick(&mut rt, "Remove from Continue Watching");
    assert_eq!(cards(&rt), before[1..]);
    assert!(rt.state.toast.as_ref().is_some_and(|toast| toast.0.ends_with("Menu has Undo.")), "{:?}", rt.state.toast);
    assert!(focus(&mut rt).starts_with("continue~") && focus(&mut rt) != card);
    pick(&mut rt, "Undo removal");
    assert_eq!((cards(&rt), focus(&mut rt)), (before, card));
}

#[test]
fn history_asks_before_it_forgets() {
    let mut rt = start("history-tv", TV);
    let count = rt.state.history.items.len();
    press(&mut rt, &[Key::Right, Key::ContextMenu, Key::Down, Key::Enter]);
    assert_eq!(focus(&mut rt), "dialog-cancel");
    press(&mut rt, &[Key::Enter]);
    assert_eq!((rt.state.history.items.len(), focus(&mut rt).as_str()), (count, "history-1"));
    press(&mut rt, &[Key::ContextMenu, Key::Down, Key::Enter, Key::Left, Key::Enter]);
    assert_eq!((rt.state.history.items.len(), focus(&mut rt).as_str()), (count - 1, "history-1"));
}

#[test]
fn other_devices_can_be_signed_out() {
    let mut rt = start("devices-tv", TV);
    assert_eq!(focus(&mut rt), "device-this");
    press(&mut rt, &[Key::Down, Key::Enter, Key::Left, Key::Enter]);
    assert_eq!((rt.state.devices.list.len(), focus(&mut rt).as_str()), (3, "device-web"));
}

#[test]
fn taste_needs_a_minimum_of_picks() {
    let mut rt = start("taste-tv", TV);
    rt.update(|s, _| { s.taste.picked.clear(); for title in s.library.titles.iter_mut() { title.favorite = false; } });
    press(&mut rt, &[Key::Enter, Key::Right, Key::Enter]);
    assert_eq!(rt.state.taste.picked.len(), 2);
    press(&mut rt, &[Key::Up, Key::Enter]);
    assert_eq!((rt.state.page, rt.state.taste.picked.len()), (app::Page::Taste, 2), "one is missing");
    // What is a favorite already counts, and stays one.
    let known = rt.state.taste.items[2];
    rt.update(|s, _| s.library.titles[known].favorite = true);
    press(&mut rt, &[Key::Down, Key::Right, Key::Enter]);
    assert!(rt.state.library.titles[known].favorite && rt.state.taste.picked.len() == 2);
    press(&mut rt, &[Key::Up, Key::Enter]);
    assert!(rt.state.taste.picked.is_empty() && rt.state.toast.as_ref().is_some_and(|toast| toast.0.starts_with("Added 2 favorites")));
}

#[test]
fn keys_given_to_moving_and_selecting_work_like_the_usual_ones() {
    use bloom_config::input::{Action, Binding, Device, InputBindings, Key as Saved, KeyPress};
    let mut rt = start("library-tv", TV);
    let bindings = InputBindings::new(rt.state.config.clone());
    for (action, letter) in [(Action::NavRight, 'd'), (Action::NavBack, 'x'), (Action::NavMenu, 'o')] { bindings.set(Device::Keyboard, action, &[Binding::Key(KeyPress::from(Saved::Char(letter)))]); }
    let letter = |text: &str| Key::Text(text.into());
    let first = focus(&mut rt);
    press(&mut rt, &[letter("d")]);
    let second = focus(&mut rt);
    assert_ne!(first, second);
    press(&mut rt, &[letter("o")]);
    assert!(rt.state.menu.is_some());
    press(&mut rt, &[letter("x")]);
    assert_eq!((rt.state.menu.is_none(), focus(&mut rt)), (true, second.clone()));
    // M goes to the bar and back.
    press(&mut rt, &[letter("m")]);
    assert_eq!(focus(&mut rt), "nav-Series");
    press(&mut rt, &[letter("m")]);
    assert_eq!(focus(&mut rt), second);
}

#[test]
fn select_and_back_can_trade_keys() {
    use bloom_config::input::{Action, Binding, Device, InputBindings, Key as Saved, KeyPress};
    let mut rt = start("home-tv", TV);
    let bindings = InputBindings::new(rt.state.config.clone());
    for (action, key) in [(Action::NavSelect, Saved::Escape), (Action::NavBack, Saved::Enter)] { bindings.set(Device::Keyboard, action, &[Binding::Key(KeyPress::from(key))]); }
    press(&mut rt, &[Key::Down, Key::Down, Key::Escape]);
    assert!(matches!(rt.state.page, app::Page::Title(_)), "Escape selects");
    press(&mut rt, &[Key::Enter]);
    assert_eq!(rt.state.page, app::Page::Home, "Return goes back, though a button has the focus");
    // A controller's buttons mean what they always did.
    rt.update(|s, tx| s.pad(GamepadEvent::Triggered { action: Action::NavSelect, repeat: false }, tx));
    settle(&mut rt);
    assert!(matches!(rt.state.page, app::Page::Title(_)));
    rt.update(|s, tx| s.pad(GamepadEvent::Triggered { action: Action::NavBack, repeat: false }, tx));
    settle(&mut rt);
    assert_eq!(rt.state.page, app::Page::Home);
}

fn volume(rt: &mut Runtime<Bloom>, key: rune::PhysicalKeyCode) {
    rt.physical_input(rune::PhysicalInput::Key { key, mods: Default::default(), pressed: true, repeat: false, text: None, consumed_mods: Default::default() });
    settle(rt);
}

#[test]
fn a_keyboards_volume_keys_work_wherever_the_focus_is() {
    use rune::PhysicalKeyCode::{AudioVolumeDown, AudioVolumeUp};
    for (scene, size) in [("player-tv", TV), ("player-hidden-tv", TV), ("player-panel-tv", TV), ("player-desk", DESK)] {
        let mut rt = start(scene, size);
        let level = |rt: &Runtime<Bloom>| rt.state.player.as_ref().unwrap().playing.volume;
        rt.state.player.as_mut().unwrap().playing.volume = 50;
        for key in [Key::Down, Key::Up, Key::Up] {
            let before = level(&rt);
            volume(&mut rt, AudioVolumeUp);
            let up = level(&rt);
            volume(&mut rt, AudioVolumeDown);
            assert!(up > before && level(&rt) == before, "{scene}, on {}: {before}, {up}", focus(&mut rt));
            press(&mut rt, &[key]);
        }
    }
}

#[test]
fn a_volume_key_can_be_given_to_something() {
    use bloom_config::input::{Action, Device, InputBindings};
    let mut rt = start("settings-tv", TV);
    (rt.state.settings.section, rt.state.settings.group) = (screens::settings::Section::Input, Some(bloom_config::input::ActionGroup::Playback));
    rt.update(|s, tx| s.enter_content(tx));
    settle(&mut rt);
    go_down_to(&mut rt, "bind-playback.mute");
    press(&mut rt, &[Key::Enter, Key::Enter]);
    assert!(rt.state.settings.capture.is_some());
    volume(&mut rt, rune::PhysicalKeyCode::AudioVolumeMute);
    assert!(rt.state.settings.capture.is_none());
    assert_eq!(InputBindings::new(rt.state.config.clone()).for_action(Device::Keyboard, Action::Mute).len(), 1);
}

#[test]
fn a_wheel_only_ends_the_screensaver() {
    let mut rt = start("library-desk", DESK);
    rt.update(screens::saver::open);
    settle(&mut rt);
    rt.wheel_xy(DESK.0 / 2.0, DESK.1 / 2.0, 0.0, -40.0);
    settle(&mut rt);
    assert!(rt.state.saver.is_none());
}

#[test]
fn a_desk_has_a_list_of_the_chapters() {
    let mut rt = start("player-desk", DESK);
    let starts: Vec<f64> = rt.state.player.as_ref().unwrap().playing.chapters.iter().map(|chapter| chapter.start).collect();
    rt.click("player-chapter-menu");
    settle(&mut rt);
    let menu = rt.state.menu.as_ref().expect("a menu");
    assert_eq!((menu.title.as_str(), menu.items.len()), ("Chapters", starts.len()));
    let now = menu.items.iter().position(|item| item.checked).expect("the current one is marked");
    let to = if now + 1 < starts.len() { press(&mut rt, &[Key::Down]); now + 1 } else { now };
    press(&mut rt, &[Key::Enter]);
    assert!((position(&rt) - starts[to]).abs() < 1.0);
    assert!(rt.state.menu.is_none());
    assert_eq!(start("player-tv", TV).find("player-chapter-menu"), None, "a TV has its row of pictures");
}

#[test]
fn homes_featured_titles_can_come_from_some_libraries() {
    use bloom_config::config::HeroSource;
    let mut rt = start("settings-tv", TV);
    rt.state.settings.section = screens::settings::Section::Home;
    let toggles = |rt: &Runtime<Bloom>| rt.state.rows().iter().flat_map(|row| row.keys.clone()).filter(|key| key.starts_with("hero-library-")).collect::<Vec<_>>();
    rt.state.config.set_hero_source(HeroSource::Library);
    rt.update(|s, tx| s.enter_content(tx));
    settle(&mut rt);
    let all = toggles(&rt);
    assert!(all.len() > 1, "{all:?}");
    go_down_to(&mut rt, &all[0]);
    press(&mut rt, &[Key::Enter]);
    let kept: Vec<String> = all[1..].iter().map(|key| key["hero-library-".len()..].to_owned()).collect();
    assert_eq!(rt.state.config.hero_library_ids(), kept);
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.config.hero_library_ids().is_empty(), "all of them, and new ones too");
    for key in &all { rt.update(|s, tx| s.focus(key.clone(), tx)); press(&mut rt, &[Key::Enter]); }
    assert_eq!(rt.state.config.hero_library_ids().len(), 1, "one has to stay");
}

#[test]
fn controls_push_subtitles_up_only_while_they_are_there() {
    let covered = |scene: &str, size: (f32, f32)| { let rt = start(scene, size); screens::player::covered(&rt.state, &rt.state.ui(size).m) };
    assert_eq!(covered("player-hidden-tv", TV), 0);
    assert_eq!(covered("player-panel-tv", TV), 0, "the look is judged by the subtitles where they will be");
    for (scene, size) in [("player-tv", TV), ("player-seek-tv", TV), ("player-desk", DESK)] {
        let percent = covered(scene, size);
        assert!((5..=70).contains(&percent), "{scene}: {percent}");
        let mut rt = start(scene, size);
        let line = rt.find("player-seek").expect("the seek bar").1;
        assert!(line > size.1 * (100 - percent) as f32 / 100.0, "{scene}: subtitles end above the bar at {line}");
        settle(&mut rt);
    }
}

#[test]
fn an_unknown_option_is_refused() {
    let of = |args: &[&str]| unknown_option(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>()).map(str::to_owned);
    assert_eq!(of(&["--verbos"]).as_deref(), Some("--verbos"));
    assert_eq!(of(&["-v", "--test-mode"]), None);
}

#[test]
fn a_pad_can_type_into_a_question() {
    let mut rt = start("library-tv", TV);
    press(&mut rt, &[Key::Up, Key::Right, Key::Right, Key::Right, Key::Right, Key::Enter]);
    assert_eq!(focus(&mut rt), "cap-11");
    press(&mut rt, &[Key::Enter, Key::Right, Key::Enter]);
    let typed = |rt: &mut Runtime<Bloom>| rt.state.dialog.as_mut().and_then(ui::dialog::Dialog::field).map(|field| field.text.clone());
    assert_eq!(typed(&mut rt).as_deref(), Some("we"));
    press(&mut rt, &[Key::Text("b".into())]);
    assert_eq!((typed(&mut rt).as_deref(), focus(&mut rt).as_str()), (Some("web"), "dialog-field"), "a real keyboard goes to the field");
    press(&mut rt, &[Key::Enter]);
    assert_eq!((rt.state.grid.query.search.as_str(), rt.state.dialog.is_none()), ("web", true));
}

#[test]
fn a_series_opens_on_the_season_to_continue_and_never_on_specials() {
    let mut rt = start("title-tv", TV);
    let app::Page::Title(at) = rt.state.page else { panic!("a title page") };
    let detail = rt.state.library.details.get_mut(&at).unwrap();
    detail.seasons[0].number = 0;
    let (specials, first) = (detail.seasons[0].id, detail.seasons[1].id);
    assert_eq!(detail.opening_season().map(|season| season.id), Some(first));
    for episode in &mut detail.seasons[1].episodes { episode.watched = true; }
    assert!(detail.next().is_none_or(|next| next.0.id != specials && next.0.id != first), "specials are not next");
}

/// Moves down a settings page until `key` has focus.
fn go_down_to(rt: &mut Runtime<Bloom>, key: &str) {
    for _ in 0..80 {
        if focus(rt) == key { return; }
        press(rt, &[Key::Down]);
    }
    panic!("{key} was not reached, focus is on {}", focus(rt));
}

#[test]
fn every_settings_section_works_with_a_pad() {
    let mut rt = start("settings-tv", TV);
    for (section, name, _) in screens::settings::SECTIONS {
        let rail = screens::settings::rail_key(section);
        assert_eq!(focus(&mut rt), rail, "{name}");
        assert_eq!(rt.state.settings.section, section, "moving to {name} shows it");
        let rows = screens::settings::form(&rt.state).rows();
        if !rows.is_empty() {
            press(&mut rt, &[Key::Right]);
            for row in &rows {
                assert_eq!(focus(&mut rt), row.keys[0], "{name}");
                let (x, y) = rt.find(&row.keys[0]).unwrap_or_else(|| panic!("{} is not drawn", row.id));
                assert!(x > 0.0 && x < TV.0 && y > 0.0 && y < TV.1, "{} is off screen at {x}, {y}", row.id);
                press(&mut rt, &[Key::Down]);
            }
            press(&mut rt, &[Key::Escape]);
            assert_eq!(focus(&mut rt), rail, "Back returns to the list of sections");
        }
        press(&mut rt, &[Key::Down]);
    }
}

#[test]
fn spaces_open_one_level_at_a_time_and_back_returns_the_same_way() {
    for (scene, size) in [("spaces-tv", TV), ("space-desk", DESK)] {
        let mut rt = start(scene, size);
        if scene == "space-desk" { rt.state.settings.level = Default::default(); }
        rt.update(|s, tx| s.focus("space-s1".into(), tx));
        settle(&mut rt);
        press(&mut rt, &[Key::Enter]);
        assert_eq!(focus(&mut rt), "spaces-back", "{scene}");
        go_down_to(&mut rt, "source-m2");
        press(&mut rt, &[Key::Enter]);
        assert!(rt.state.menu.as_ref().is_some_and(|menu| menu.items.len() == 6), "{scene}");
        press(&mut rt, &[Key::Escape]);
        assert_eq!(focus(&mut rt), "source-m2", "{scene}");
        press(&mut rt, &[Key::Escape]);
        assert_eq!(focus(&mut rt), "space-s1", "{scene}");
    }
}

#[test]
fn a_space_that_is_gone_closes_and_focus_stays_on_the_page() {
    let mut rt = start("space-tv", TV);
    press(&mut rt, &[Key::Right]);
    go_down_to(&mut rt, "space-delete");
    rt.update(|s, tx| { s.workspace.spaces.remove(0); screens::spaces::follow(s, tx); });
    settle(&mut rt);
    assert_eq!(focus(&mut rt), "space-s2");
}

#[test]
fn removing_a_space_or_an_account_asks_first() {
    let mut rt = start("space-tv", TV);
    press(&mut rt, &[Key::Right]);
    go_down_to(&mut rt, "space-delete");
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.dialog.as_ref().is_some_and(ui::dialog::Dialog::is_destructive));
    press(&mut rt, &[Key::Escape, Key::Escape]);
    go_down_to(&mut rt, "account-c2");
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.dialog.as_ref().is_some_and(|dialog| dialog.is_destructive() && dialog.title.contains("silo")));
}

#[test]
fn a_new_version_is_offered_once_and_not_over_something_else() {
    let mut rt = start("update-tv", TV);
    assert_eq!(focus(&mut rt), "dialog-confirm");
    assert!(rt.state.dialog.as_ref().is_some_and(|dialog| dialog.title.contains("2.0.0") && dialog.confirm == "Install"));
    press(&mut rt, &[Key::Right, Key::Enter]);
    assert!(rt.state.dialog.is_none());
    assert_eq!(focus(&mut rt), screens::settings::rail_key(rt.state.settings.section));

    let mut rt = start("player-tv", TV);
    rt.update(|s, _| s.update = Some(crate::demo::update()));
    settle(&mut rt);
    assert!(rt.state.dialog.is_none() && rt.state.update.as_ref().is_some_and(|update| update.show_startup_popup), "it waits until the film is over");
}

#[test]
fn a_new_version_can_be_read_about_and_installed_from_settings() {
    let mut rt = start("about-tv", TV);
    press(&mut rt, &[Key::Right]);
    go_down_to(&mut rt, "update-install");
    go_down_to(&mut rt, "update-notes");
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.dialog.as_ref().is_some_and(|dialog| dialog.is_note() && dialog.message == "Everything is new."));
    press(&mut rt, &[Key::Escape]);
    assert_eq!(focus(&mut rt), "update-notes");
    let ids = |rt: &Runtime<Bloom>| screens::settings::form(&rt.state).rows().into_iter().map(|row| row.id).collect::<Vec<_>>();
    if let Some(update) = &mut rt.state.update { update.eligibility = bloom_updates::InstallEligibility::PackageManaged("Run scoop update bloom.".into()); }
    assert!(!ids(&rt).iter().any(|id| id == "update-install") && ids(&rt).iter().any(|id| id == "update-page"));
}

#[test]
fn a_setting_changes_where_it_stands_and_is_saved() {
    let mut rt = start("settings-tv", TV);
    press(&mut rt, &[Key::Right, Key::Enter]);
    assert!(!rt.state.config.autoplay_next_episode());
    assert_eq!(focus(&mut rt), "autoplay-next");
    go_down_to(&mut rt, "watched-at");
    press(&mut rt, &[Key::Enter, Key::Right, Key::Right, Key::Left, Key::Enter]);
    assert_eq!((rt.state.config.completion_threshold(), focus(&mut rt).as_str()), (95, "watched-at"));
    press(&mut rt, &[Key::Left]);
    assert_eq!(rt.state.config.completion_threshold(), 95, "Left leaves the row once it is not being adjusted");
    let saved = Config::open(rt.state.config.paths().clone(), Timers::manual());
    rt.state.config.flush();
    assert!(!saved.autoplay_next_episode());
}

#[test]
fn a_choice_opens_on_the_current_value() {
    let mut rt = start("settings-tv", TV);
    press(&mut rt, &[Key::Right]);
    go_down_to(&mut rt, "version");
    press(&mut rt, &[Key::Enter]);
    assert_eq!(focus(&mut rt), "menu-0");
    press(&mut rt, &[Key::Down, Key::Down, Key::Enter]);
    assert_eq!(rt.state.config.version_preference(), bloom_config::config::VersionPreference::Ask);
    assert_eq!(focus(&mut rt), "version");
}

#[test]
fn a_key_moves_to_its_new_action() {
    use bloom_config::input::{Action, Device};
    let mut rt = start("settings-tv", TV);
    (rt.state.settings.section, rt.state.settings.group) = (screens::settings::Section::Input, Some(bloom_config::input::ActionGroup::Playback));
    rt.update(|s, tx| s.enter_content(tx));
    settle(&mut rt);
    go_down_to(&mut rt, "bind-playback.mute");
    press(&mut rt, &[Key::Enter, Key::Enter, Key::Text("j".into())]);
    let bindings = InputBindings::new(rt.state.config.clone());
    let names = |action| bindings.for_action(Device::Keyboard, action).iter().map(|b| b.label()).collect::<Vec<_>>();
    assert_eq!((names(Action::Mute), names(Action::SeekBack)), (vec!["J".to_owned()], Vec::new()));
    assert_eq!(rt.state.toast.as_ref().map(|t| t.0.as_str()), Some("Moved from Seek Back"));
    assert_eq!(focus(&mut rt), "bind-playback.mute");
    press(&mut rt, &[Key::Enter, Key::Enter, Key::Escape]);
    assert!(rt.state.settings.capture.is_none(), "Back stops waiting");
    assert_eq!(names(Action::Mute), ["J"]);
}

#[test]
fn deleting_a_profile_asks_first_and_starts_on_cancel() {
    let mut rt = start("settings-tv", TV);
    rt.state.config.set_mpv_profile(&bloom_config::config::MpvProfile::new("Mine"));
    (rt.state.settings.section, rt.state.settings.profile) = (screens::settings::Section::Mpv, Some("Mine".into()));
    rt.update(|s, tx| s.enter_content(tx));
    settle(&mut rt);
    go_down_to(&mut rt, "mpv-delete");
    press(&mut rt, &[Key::Enter]);
    assert_eq!(focus(&mut rt), "dialog-cancel");
    press(&mut rt, &[Key::Up, Key::Right, Key::Enter]);
    assert!(rt.state.config.mpv_profile_names().contains(&"Mine".to_owned()));
    assert_eq!(focus(&mut rt), "mpv-delete");
    press(&mut rt, &[Key::Enter, Key::Left, Key::Enter]);
    assert!(!rt.state.config.mpv_profile_names().contains(&"Mine".to_owned()));
    assert!(!focus(&mut rt).is_empty(), "the row that opened the dialog is gone, and focus is not");
}

#[test]
fn a_mouse_changes_settings_too() {
    let mut rt = start("settings-desk", DESK);
    rt.click("settings-Display");
    settle(&mut rt);
    rt.click("animations");
    settle(&mut rt);
    assert!(!rt.state.config.ui_animations_enabled());
    rt.click("scale-slider");
    settle(&mut rt);
    assert_eq!((rt.state.config.manual_dpi_scale() * 10.0).round(), 13.0, "a click halfway along the track");
}

fn position(rt: &Runtime<Bloom>) -> f64 { rt.state.player.as_ref().expect("a player").playing.position }

#[test]
fn a_remote_seeks_pauses_and_leaves_without_looking_for_a_button() {
    let mut rt = start("title-tv", TV);
    press(&mut rt, &[Key::Enter]);
    assert_eq!((rt.state.page, focus(&mut rt).as_str()), (app::Page::Player, "player-pause"));
    press(&mut rt, &[Key::Escape]);
    assert_eq!(focus(&mut rt), "player-surface", "Back first puts the controls away");
    let before = position(&rt);
    press(&mut rt, &[Key::Right, Key::Right, Key::Left]);
    assert_eq!(position(&rt) - before, 10.0);
    assert!(rt.find("player-pause").is_none(), "seeking shows only the seek bar");
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.player.as_ref().unwrap().playing.paused);
    assert_eq!(focus(&mut rt), "player-pause");
    press(&mut rt, &[Key::Enter, Key::Escape, Key::Escape]);
    assert!(rt.state.player.is_none());
    assert!(matches!(rt.state.page, app::Page::Title(_)));
    assert_eq!(focus(&mut rt), "title-play");
}

#[test]
fn every_player_control_is_reached_with_arrows() {
    let mut rt = start("player-tv", TV);
    press(&mut rt, &[Key::Up]);
    assert_eq!(focus(&mut rt), "player-seek");
    press(&mut rt, &[Key::Down, Key::Down]);
    assert_eq!(focus(&mut rt), "chapter-3", "chapters open on the one that is playing");
    press(&mut rt, &[Key::Right, Key::Enter]);
    assert_eq!(position(&rt), 1310.0);
    assert_eq!(focus(&mut rt), "player-skip", "credits have a Skip button");
    press(&mut rt, &[Key::Enter]);
    assert_eq!(position(&rt), 1400.0);
    assert!(!focus(&mut rt).is_empty());
}

#[test]
fn track_menus_and_the_panel_return_to_their_button() {
    let mut rt = start("player-tv", TV);
    press(&mut rt, &[Key::Text("s".into())]);
    assert_eq!(focus(&mut rt), "menu-1", "opens on the current subtitle");
    press(&mut rt, &[Key::Up, Key::Enter]);
    assert_eq!((rt.state.player.as_ref().unwrap().playing.subtitle_at, focus(&mut rt).as_str()), (None, "player-subtitles"));
    press(&mut rt, &[Key::Right, Key::Right, Key::Enter]);
    assert_eq!(focus(&mut rt), "play-version");
    press(&mut rt, &[Key::Down, Key::Enter, Key::Left, Key::Left, Key::Enter]);
    assert_eq!(rt.state.player.as_ref().unwrap().playing.volume, 90);
    press(&mut rt, &[Key::Escape]);
    assert_eq!(focus(&mut rt), "player-more");
}

#[test]
fn the_controls_go_away_by_themselves_unless_paused() {
    let mut rt = start("title-tv", TV);
    press(&mut rt, &[Key::Enter]);
    for _ in 0..300 { rt.frame(1.0 / 60.0); }
    assert_eq!(focus(&mut rt), "player-surface");
    press(&mut rt, &[Key::Enter]);
    for _ in 0..300 { rt.frame(1.0 / 60.0); }
    assert_eq!(focus(&mut rt), "player-pause", "a paused video keeps its controls");
}


#[test]
fn tv_search_needs_only_a_pad() {
    let mut rt = start("search-tv", TV);
    assert_eq!(focus(&mut rt), "key-a");
    press(&mut rt, &[Key::Enter]);
    assert_eq!(rt.state.search.query.text, "a");
    press(&mut rt, &[Key::Right]);
    assert_eq!(focus(&mut rt), "key-b");
    press(&mut rt, &[Key::Down, Key::Down, Key::Down, Key::Down, Key::Down, Key::Down, Key::Down]);
    assert_eq!(focus(&mut rt), "key-space", "the keyboard ends at its last row");
    press(&mut rt, &[Key::Right, Key::Enter]);
    assert_eq!(rt.state.search.query.text, "", "Delete takes the letter back");
    press(&mut rt, &[Key::Text("sal".into())]);
    assert_eq!(rt.state.search.query.text, "sal", "a real keyboard types from anywhere on the page");
    press(&mut rt, &[Key::Right, Key::Right]);
    assert_eq!(focus(&mut rt), "search-shows~salt");
    press(&mut rt, &[Key::Left]);
    assert_eq!(focus(&mut rt), "key-clear", "back to the key that was used");
    press(&mut rt, &[Key::Right, Key::Enter]);
    assert_eq!(rt.state.page, app::Page::Title(id::Id::new("", "salt")));
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.page, focus(&mut rt).as_str()), (app::Page::Search, "search-shows~salt"));
}

#[test]
fn every_page_is_reached_and_left_with_arrows() {
    for (scene, size) in [("search-tv", TV), ("upcoming-tv", TV), ("discover-tv", TV), ("person-tv", TV), ("search-desk", DESK), ("upcoming-desk", DESK), ("discover-desk", DESK), ("person-desk", DESK)] {
        let mut rt = start(scene, size);
        let first = focus(&mut rt);
        assert!(!first.is_empty(), "{scene} starts without focus");
        for key in [Key::Down, Key::Down, Key::Right, Key::Down, Key::Up, Key::Left] {
            press(&mut rt, &[key]);
            let now = focus(&mut rt);
            let (x, y) = rt.find(&now).unwrap_or_else(|| panic!("{scene}: {now:?} is not on the page"));
            assert!(x > 0.0 && x < size.0 && y > 0.0 && y < size.1, "{scene}: {now} is off screen at {x}, {y}");
        }
        let to_nav = if size == TV { Key::Up } else { Key::Left };
        // The desktop's field keeps Left for its own text.
        if size == DESK && focus(&mut rt) == "search-field" { press(&mut rt, &[Key::Down]); }
        press(&mut rt, &vec![to_nav; 12]);
        assert!(focus(&mut rt).starts_with("nav-"), "{scene}: the bar cannot be reached from {}", focus(&mut rt));
    }
}

#[test]
fn a_title_the_library_lacks_can_be_requested() {
    let mut rt = start("discover-tv", TV);
    press(&mut rt, &[Key::Right, Key::Enter]);
    let title = rt.state.request.as_ref().expect("the request dialog").title;
    assert_eq!(focus(&mut rt), "request-send");
    press(&mut rt, &[Key::Up, Key::Up, Key::Enter]);
    assert_eq!(focus(&mut rt), "request-all");
    press(&mut rt, &[Key::Down]);
    assert_eq!(focus(&mut rt), "request-season-2", "single seasons appear");
    press(&mut rt, &[Key::Down, Key::Down, Key::Down]);
    assert_eq!(focus(&mut rt), "request-close", "nothing is chosen, so there is nothing to send");
    press(&mut rt, &[Key::Up, Key::Up, Key::Enter, Key::Down, Key::Down]);
    press(&mut rt, &[Key::Left, Key::Enter]);
    assert!(rt.state.request.is_none());
    assert_eq!(rt.state.library.titles[title].offer.as_ref().unwrap().status, "Pending");
    assert_eq!(focus(&mut rt), format!("discover-trending~{title}"));
}

#[test]
fn a_category_opens_a_grid_and_back_returns_to_it() {
    let mut rt = start("discover-tv", TV);
    press(&mut rt, &[Key::Down, Key::Down, Key::Right, Key::Enter]);
    assert_eq!(rt.state.page, app::Page::Browse(id::Id::new("", "genres"), id::Id::new("", "mystery")));
    press(&mut rt, &[Key::Up, Key::Right, Key::Enter]);
    assert!(rt.state.browse.series);
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.page, focus(&mut rt).as_str()), (app::Page::Discover, "brand-genres-mystery"));
}

/// Lets time pass, a second at a time.
pub(crate) fn wait(rt: &mut Runtime<Bloom>, seconds: usize) { for _ in 0..seconds { rt.frame(1.0); } settle(rt); }

#[test]
fn an_episode_that_ends_counts_down_to_the_next() {
    let mut rt = start("player-tv", TV);
    rt.state.back.push(app::Left::page(app::Page::Home, "hero-play"));
    let length = rt.state.player.as_ref().unwrap().playing.duration;
    rt.state.player.as_mut().unwrap().playing.position = length;
    wait(&mut rt, 1);
    assert_eq!((rt.state.page, focus(&mut rt).as_str()), (app::Page::After, "after-play"));
    wait(&mut rt, 5);
    assert_eq!(rt.state.page, app::Page::After, "ten seconds are not over");
    wait(&mut rt, 6);
    assert_eq!(rt.state.page, app::Page::Player, "it starts by itself");
}

#[test]
fn looking_around_stops_the_countdown_and_back_leaves() {
    let mut rt = start("next-tv", TV);
    rt.state.after.as_mut().unwrap().counting = Some((1000.0, 10));
    press(&mut rt, &[Key::Down]);
    assert!(focus(&mut rt).starts_with("after-episode-"));
    assert!(rt.state.after.as_ref().unwrap().counting.is_none());
    press(&mut rt, &[Key::Escape]);
    assert!(matches!(rt.state.page, app::Page::Title(_)) && rt.state.after.is_none());
}

#[test]
fn still_watching_waits_for_an_answer() {
    let mut rt = start("next-ask-tv", TV);
    wait(&mut rt, 30);
    assert_eq!((rt.state.page, focus(&mut rt).as_str()), (app::Page::After, "after-play"));
}

#[test]
fn choosing_a_rating_again_clears_it() {
    let mut rt = start("movie-end-tv", TV);
    let title = rt.state.after.as_ref().unwrap().title;
    press(&mut rt, &[Key::Up, Key::Right, Key::Right, Key::Enter]);
    assert_eq!(rt.state.library.titles[title].own_rating, 3);
    press(&mut rt, &[Key::Enter]);
    assert_eq!(rt.state.library.titles[title].own_rating, 0);
    // The same control, from a card's menu.
    let mut rt = start("home-tv", TV);
    press(&mut rt, &[Key::Down, Key::ContextMenu]);
    let rate = rt.state.menu.as_ref().unwrap().items.iter().position(|item| item.label == "Rate…").unwrap();
    press(&mut rt, &vec![Key::Down; rate]);
    press(&mut rt, &[Key::Enter, Key::Right, Key::Enter, Key::Down, Key::Enter]);
    assert!(rt.state.dialog.is_none() && focus(&mut rt).starts_with("continue~"));
    assert!(rt.state.library.titles.iter().any(|t| t.own_rating == 2));
}

#[test]
fn a_key_only_ends_the_screensaver() {
    let mut rt = start("home-tv", TV);
    press(&mut rt, &[Key::Right]);
    let cards = |rt: &Runtime<Bloom>| rt.effect_slots().filter(|slot| slot.rect[2] < TV.0 / 2.0).count();
    assert!(cards(&rt) > 0);
    rt.update(screens::saver::open);
    wait(&mut rt, 20);
    assert_eq!(cards(&rt), 0, "the page under it is not drawn");
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.saver.is_none());
    assert!(cards(&rt) > 0, "the page is back");
    assert_eq!((rt.state.page, focus(&mut rt).as_str()), (app::Page::Home, "hero-details"), "Details was not opened");
}

#[test]
fn the_bar_has_spaces_power_and_the_choice_of_a_library() {
    let mut rt = start("home-tv", TV);
    press(&mut rt, &[Key::Up]);
    press(&mut rt, &vec![Key::Right; 7]);
    assert_eq!(focus(&mut rt), "nav-space");
    press(&mut rt, &[Key::Enter, Key::Down, Key::Enter]);
    assert_eq!((rt.state.space, focus(&mut rt).as_str()), (1, "nav-space"));
    press(&mut rt, &[Key::Enter, Key::Down, Key::Down, Key::Enter]);
    assert!(rt.state.onboarding.as_ref().is_some_and(|setup| setup.adding && setup.step == Step::Server));
    press(&mut rt, &[Key::Enter, Key::Escape]);
    assert!(rt.state.onboarding.is_none(), "Back leaves it again");
    press(&mut rt, &[Key::Right, Key::Enter]);
    assert!(rt.state.menu.as_ref().is_some_and(|menu| menu.title == "Power"));
    press(&mut rt, &[Key::Escape, Key::Down, Key::Escape]);
    assert!(rt.state.menu.as_ref().is_some_and(|menu| menu.title == "Power"), "and so does Back on Home");
    press(&mut rt, &[Key::Down, Key::Down, Key::Enter]);
    assert_eq!(focus(&mut rt), "dialog-cancel", "the computer is not restarted by accident");
}

/// The controls are away and an intro begins.
fn at_the_intro(seconds: i32) -> Runtime<Bloom> {
    let mut rt = start("player-hidden-tv", TV);
    rt.state.config.set_skip_button_auto_hide_seconds(seconds);
    // The scene keeps the controls for good.
    rt.update(|s, _| { let player = s.player.as_mut().unwrap(); (player.playing.position, player.overlay.shown, player.overlay.until) = (70.0, false, 0.0); });
    settle(&mut rt);
    rt
}

#[test]
fn skip_is_offered_for_a_while_and_back_sends_only_it_away() {
    let mut rt = at_the_intro(5);
    assert_eq!(focus(&mut rt), "player-skip");
    wait(&mut rt, 6);
    assert_eq!(focus(&mut rt), "player-surface", "it goes by itself");

    let mut rt = at_the_intro(5);
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.page, focus(&mut rt).as_str()), (app::Page::Player, "player-surface"));
    // With the controls it is still there.
    press(&mut rt, &[Key::Up]);
    assert!(rt.find("player-skip").is_some());

    let mut rt = at_the_intro(0);
    assert_eq!(focus(&mut rt), "player-surface", "0 never offers it");
    // An intro that is seen again can be skipped again.
    let mut rt = at_the_intro(5);
    press(&mut rt, &[Key::Enter]);
    assert_eq!(position(&rt), 152.0);
    rt.update(|s, _| s.player.as_mut().unwrap().playing.position = 65.0);
    settle(&mut rt);
    assert_eq!(focus(&mut rt), "player-skip");
}

#[test]
fn back_shows_a_paused_picture_and_wakes_a_sleeper() {
    let mut rt = start("title-tv", TV);
    press(&mut rt, &[Key::Enter, Key::Enter]);
    assert!(rt.state.player.as_ref().unwrap().playing.paused);
    press(&mut rt, &[Key::Escape]);
    assert_eq!(focus(&mut rt), "player-surface", "the controls no longer cover it");
    press(&mut rt, &[Key::Down]);
    assert_eq!(focus(&mut rt), "player-pause");
    rt.update(|s, _| s.player.as_mut().unwrap().playing.grace = Some(20));
    press(&mut rt, &[Key::Escape, Key::Escape, Key::Escape]);
    assert_eq!(rt.state.page, app::Page::Player);
}

#[test]
fn a_delay_goes_by_milliseconds_and_faster_while_held() {
    let mut rt = start("player-panel-tv", TV);
    rt.update(|s, tx| s.focus("play-delay".into(), tx));
    press(&mut rt, &[Key::Enter, Key::Right]);
    let delay = |rt: &Runtime<Bloom>| rt.state.player.as_ref().unwrap().playing.subtitle_delay;
    assert_eq!(delay(&rt), 1);
    rt.update(|s, tx| { live::controls::hold(true); for _ in 0..70 { s.arrow(crate::nav::Dir::Right, tx); } live::controls::hold(false); });
    assert!(delay(&rt) > 3000, "{} ms", delay(&rt));
}

#[test]
fn a_covered_window_leaves_a_controller_only_what_it_need_not_see() {
    use bloom_config::input::{Action, GamepadEvent};
    let mut rt = start("player-tv", TV);
    rt.update(|s, _| { s.player.as_mut().unwrap().playing.own_window = true; s.in_front = false; });
    let press = |rt: &mut Runtime<Bloom>, action| { rt.update(|s, tx| s.pad(GamepadEvent::Triggered { action, repeat: false }, tx)); settle(rt); };
    press(&mut rt, Action::Back);
    press(&mut rt, Action::Select);
    assert!(rt.state.page == app::Page::Player && !rt.state.player.as_ref().unwrap().playing.paused);
    press(&mut rt, Action::PlayPause);
    assert!(rt.state.player.as_ref().unwrap().playing.paused);
    rt.update(|s, _| s.in_front = true);
    press(&mut rt, Action::Back);
    assert!(rt.state.player.is_none(), "in front, everything can be seen");
}

#[test]
fn back_to_episodes_opens_the_series_on_the_next_one() {
    let mut rt = start("next-tv", TV);
    let title = rt.state.after.as_ref().unwrap().title;
    // It was started from Home.
    rt.state.back = vec![app::Left::page(app::Page::Home, "hero-play")];
    press(&mut rt, &[Key::Right, Key::Enter]);
    assert_eq!(rt.state.page, app::Page::Title(title));
    assert!(focus(&mut rt).starts_with("episode~"), "{}", focus(&mut rt));
    press(&mut rt, &[Key::Escape]);
    assert_eq!(rt.state.page, app::Page::Home);
}

#[test]
fn a_long_text_on_a_tv_is_read_with_up_and_down() {
    let mut rt = start("person-tv", TV);
    rt.update(|s, tx| s.open_dialog(ui::dialog::Dialog::note("Ines Varga", "She came to the screen late. ".repeat(600), "title-read"), tx));
    settle(&mut rt);
    let at = |rt: &Runtime<Bloom>| rt.state.shelf_offsets.borrow().get("dialog-note").copied().unwrap_or(0.0);
    assert_eq!((focus(&mut rt).as_str(), at(&rt)), ("dialog-confirm", 0.0));
    press(&mut rt, &[Key::Down, Key::Down]);
    let down = at(&rt);
    assert!(down > 200.0, "{down}");
    press(&mut rt, &[Key::Up]);
    assert!(at(&rt) < down && focus(&mut rt) == "dialog-confirm");
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.dialog.is_none());
}

#[test]
fn page_keys_take_the_focus_along_on_a_tv() {
    let mut rt = start("library-tv", TV);
    rt.update(|s, tx| {
        let first = s.library.titles.ids().next();
        s.grid.found = screens::grid::Found { items: vec![first; 500], letters: Vec::new() };
        s.focus("grid-1".into(), tx);
    });
    settle(&mut rt);
    let columns = rt.state.ui(TV).m.grid_columns;
    press(&mut rt, &[Key::PageDown, Key::PageDown]);
    assert_eq!(focus(&mut rt), format!("grid-{}", 1 + 4 * columns));
    let on = focus(&mut rt);
    let (_, y) = rt.find(&on).expect("the focused card is built");
    assert!(y > 0.0 && y < TV.1, "{y}");
    press(&mut rt, &[Key::End]);
    assert_eq!(focus(&mut rt), "grid-499");
    press(&mut rt, &[Key::Home, Key::PageUp]);
    assert_eq!(focus(&mut rt), "grid-0");
}

#[test]
fn the_artwork_behind_a_page_follows_once_the_focus_rests() {
    let mut rt = start("library-tv", TV);
    let behind = |rt: &Runtime<Bloom>| {
        let title = screens::title_of(&rt.state, &rt.state.focused).expect("a card has the focus");
        rt.find(&format!("stage-{title}")).is_some()
    };
    wait(&mut rt, 1);
    assert!(behind(&rt));
    for _ in 0..3 {
        rt.key(Key::Right.into());
        rt.frame(0.05);
        assert!(!behind(&rt), "nothing changes while the focus runs");
    }
    // Nothing else happens now that would draw the page again.
    for _ in 0..10 { rt.frame(0.05); }
    assert!(behind(&rt));
}

#[test]
fn the_hero_turns_without_taking_focus_away() {
    let mut rt = start("home-tv", TV);
    let (first, mut seen) = (rt.state.hero, std::collections::BTreeSet::new());
    for _ in 0..80 {
        rt.frame(0.5);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        assert_eq!(focus(&mut rt), "hero-play", "on {:?}", rt.state.hero);
        seen.insert(format!("{:?}", rt.state.hero));
    }
    assert!(seen.len() > 2, "the hero turned from {first:?} on");
}

#[test]
fn only_home_stays_behind_the_pages_of_the_bar() {
    let mut rt = start("home-tv", TV);
    for page in [app::Page::Movies, app::Page::Series, app::Page::Search, app::Page::Upcoming] { rt.update(|s, tx| s.visit_section(page, tx)); }
    settle(&mut rt);
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.page, focus(&mut rt).is_empty()), (app::Page::Home, false));
    rt.update(|s, tx| { s.visit_section(app::Page::Movies, tx); s.visit_section(app::Page::Home, tx); });
    assert!(rt.state.page == app::Page::Home && rt.state.back.is_empty());
}

#[test]
fn categories_can_be_browsed_when_there_are_no_titles() {
    for size in [TV, DESK] {
        let mut rt = start(if size == TV { "discover-tv" } else { "discover-desk" }, size);
        rt.update(|s, tx| { for shelf in &mut s.library.discover { shelf.items.clear(); } s.spot = None; s.enter_page(tx); });
        settle(&mut rt);
        let key = focus(&mut rt);
        assert!(key.starts_with("brand-") && rt.find(&key).is_some(), "{key} is not on the page");
    }
}

#[test]
fn moving_over_a_static_area_does_not_rebuild_the_page() {
    thread_local! { static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
    for scene in ["home-desk", "player-desk", "player-tv"] {
        let mut spec = spec();
        spec.view = |s, cx| {
            BUILDS.set(BUILDS.get() + 1);
            view(s, cx)
        };
        let mut rt = App::new(spec).headless_runtime(DESK, Env::default());
        rt.check_live_only(false);
        SCENES.iter().find(|entry| entry.0 == scene).unwrap().1(&mut rt.state);
        rt.update(|s, tx| s.enter_page(tx));
        settle(&mut rt);
        rt.pointer_move(600.0, 300.0);
        settle(&mut rt);
        BUILDS.set(0);
        for i in 1..=100 { rt.pointer_move(600.0 + i as f32, 300.0); rt.frame(0.0); }
        assert_eq!(rt.state.pointer.0, (700.0, 300.0));
        assert_eq!(BUILDS.get(), 0, "{scene}");
    }
}

#[test]
fn pointer_motion_still_reveals_controls_and_tracks_the_seek_bar() {
    let mut rt = start("player-desk", DESK);
    rt.update(|s, _| s.player.as_mut().unwrap().overlay.shown = false);
    settle(&mut rt);
    assert!(rt.find("player-seek").is_none());
    rt.pointer_move(600.0, 300.0);
    settle(&mut rt);
    let deadline = rt.state.player.as_ref().unwrap().overlay.until;
    rt.pointer_move(620.0, 300.0);
    settle(&mut rt);
    assert!(rt.state.player.as_ref().unwrap().overlay.until > deadline);
    let (x, y) = rt.find("player-seek").unwrap();
    rt.pointer_move(x, y);
    settle(&mut rt);
    assert!(rt.state.player.as_ref().unwrap().overlay.hover.is_some());
}

#[test]
fn slow_mouse_movement_brings_the_pointer_back_after_a_key() {
    let mut rt = start("home-desk", DESK);
    rt.pointer_move(600.0, 300.0);
    settle(&mut rt);
    press(&mut rt, &[Key::Down]);
    assert!(rt.state.pointer.1);
    for i in 1..=4 {
        rt.pointer_move(600.0 + i as f32, 300.0);
        settle(&mut rt);
        assert_eq!(rt.state.pointer.1, i <= 3);
    }
}
