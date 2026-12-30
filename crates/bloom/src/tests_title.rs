//! Title, episode and collection pages, driven with the keys a remote has.

use crate::app::{Bloom, Page};
use crate::id::Id;
use crate::keys;
use crate::library::{Kind, Target, Track};
use crate::media::Stream;
use crate::screens::actions::Pool;
use crate::tests::{DESK, TV, focus, press, settle, start, wait};
use bloom_config::config::VersionPreference;
use rune::{Key, Runtime};
use std::collections::BTreeSet;

const SMALL: (f32, f32) = (1280.0, 720.0);
const SCENES: [&str; 3] = ["title", "movie", "episode"];

fn scene(name: &str, size: (f32, f32)) -> Runtime<Bloom> { start(&format!("{name}-{}", if size == DESK { "desk" } else { "tv" }), size) }

fn at(rt: &Runtime<Bloom>) -> Target {
    match rt.state.page {
        Page::Title(at) => Target::of(&rt.state.library, at),
        Page::Episode(title, season, episode) => Target { title, episode: Some((season, episode)) },
        page => panic!("{page:?} is not about a title"),
    }
}

fn rect(rt: &Runtime<Bloom>, key: &str) -> [f32; 4] { rt.elements().iter().find(|e| !e.exiting && e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} is not on the page")).rect }

/// Moves with `dir` until `key` has focus.
fn go(rt: &mut Runtime<Bloom>, dir: Key, key: &str) {
    for _ in 0..40 {
        if focus(rt) == key { return; }
        press(rt, std::slice::from_ref(&dir));
    }
    panic!("{key} is not reached, focus is on {}", focus(rt));
}

/// Picks the line of the open menu that starts with `label`.
fn pick(rt: &mut Runtime<Bloom>, label: &str) {
    let line = rt.state.menu.as_ref().expect("an open menu").items.iter().position(|item| item.label.starts_with(label)).unwrap_or_else(|| panic!("the menu has no {label}"));
    let now: usize = focus(rt).strip_prefix("menu-").expect("focus in the menu").parse().unwrap();
    press(rt, &vec![if line > now { Key::Down } else { Key::Up }; line.abs_diff(now)]);
    press(rt, &[Key::Enter]);
}

/// Everything on the page a remote should be able to reach. The desktop's hover buttons repeat what
/// the menu has, and the arrows beside its shelves are for a mouse.
fn controls(rt: &Runtime<Bloom>) -> Vec<(String, [f32; 4])> {
    rt.elements().into_iter().filter(|e| e.focusable && !e.exiting && !e.inert).filter_map(|e| Some((e.key?, e.rect)))
        .filter(|(key, _)| !["nav-", "watched-episode~", "favorite-episode~", "details-episode~", "more-episode~"].iter().any(|other| key.starts_with(other)) && !key.ends_with("-Back") && !key.ends_with("-More")).collect()
}

fn on_screen(rt: &Runtime<Bloom>, size: (f32, f32), key: &str) {
    let [x, y, w, h] = rect(rt, key);
    let top = if size == DESK || key.starts_with("nav-") { 0.0 } else { rt.state.ui(size).m.page_top };
    assert!(x > -2.0 && x + w < size.0 + 2.0 && y > top - 2.0 && y + h < size.1 + 2.0, "{key} is not fully on screen: {x}, {y}, {w} x {h}");
}

/// Goes over a page row by row, left and right in each, and checks every stop.
fn walk(name: &str, size: (f32, f32)) {
    let mut rt = scene(name, size);
    let (mut seen, mut visited) = (BTreeSet::new(), BTreeSet::new());
    let mut look = |rt: &mut Runtime<Bloom>| {
        let key = focus(rt);
        assert!(!key.is_empty(), "{name}: focus is lost after {:?}", visited.last());
        on_screen(rt, size, &key);
        seen.extend(controls(rt).into_iter().map(|control| control.0));
        visited.insert(key.clone());
        key
    };
    let sweep = |rt: &mut Runtime<Bloom>, look: &mut dyn FnMut(&mut Runtime<Bloom>) -> String| {
        let first = look(rt);
        let (mut now, mut steps) = (first.clone(), 0);
        loop {
            press(rt, &[Key::Right]);
            let next = look(rt);
            if next == now { break; }
            (now, steps) = (next, steps + 1);
        }
        press(rt, &vec![Key::Left; steps]);
        assert_eq!(look(rt), first, "{name}: Left undoes Right");
        // Left of a row's first is the desktop's sidebar.
        loop {
            let now = look(rt);
            let [x, y, _, h] = rect(rt, &now);
            if !controls(rt).iter().any(|(key, r)| *key != now && r[0] + r[2] <= x + 1.0 && r[1] < y + h && r[1] + r[3] > y) { break; }
            press(rt, &[Key::Left]);
            if look(rt) == now { break; }
        }
    };
    // What is above where the page starts, then everything downward.
    look(&mut rt);
    loop {
        let row = look(&mut rt);
        press(&mut rt, &[Key::Up]);
        let above = look(&mut rt);
        if above.starts_with("nav-") { press(&mut rt, &[Key::Down]); break; }
        if above == row { break; }
        sweep(&mut rt, &mut look);
    }
    loop {
        sweep(&mut rt, &mut look);
        let row = look(&mut rt);
        press(&mut rt, &[Key::Down]);
        if look(&mut rt) == row { break; }
    }
    // A list of episodes is entered in its middle; the first ones are above that.
    loop {
        let row = look(&mut rt);
        press(&mut rt, &[Key::Up]);
        let above = look(&mut rt);
        if above == row || above.starts_with("nav-") { break; }
    }
    let missed: Vec<_> = seen.difference(&visited).collect();
    assert!(missed.is_empty(), "{name} at {size:?}: arrows never reach {missed:?}");
    assert!(visited.len() >= 8, "{name}: only {visited:?}");
}

#[test] fn arrows_reach_everything_on_a_series() { walk("title", TV); }
#[test] fn arrows_reach_everything_on_a_movie() { walk("movie", TV); }
#[test] fn arrows_reach_everything_on_an_episode() { walk("episode", TV); }
#[test] fn arrows_reach_everything_on_a_collection() { walk("collection", TV); }
#[test] fn arrows_reach_everything_on_a_small_tv() { for name in ["title", "movie", "episode", "collection"] { walk(name, SMALL); } }
#[test] fn arrows_reach_everything_on_a_desktop_series() { walk("title", DESK); }
#[test] fn arrows_reach_everything_on_a_desktop_movie() { walk("movie", DESK); }
#[test] fn arrows_reach_everything_on_other_desktop_pages() { for name in ["episode", "collection"] { walk(name, DESK); } }

#[test]
fn the_fullest_hero_fits_a_small_tv() {
    for name in SCENES {
        let mut rt = scene(name, SMALL);
        let what = at(&rt);
        let long = "The very long name of something that goes on and on, and then on";
        let title = &mut rt.state.library.titles[what.title];
        (title.name, title.overview) = (long.into(), "A long overview. ".repeat(40));
        // An episode shows its series' logo above its own name.
        if name == "episode" { title.logo = Some(crate::library::Art::Ready(rune::Pixels::from_rgba(2, 1, vec![255; 8]), (400.0, 400.0))); }
        let detail = rt.state.library.details.get_mut(&what.title).unwrap();
        detail.scores.extend((0..6).map(|i| crate::ui::score::Score::new(&format!("Critics {i}"), "88%".into(), 88.0)));
        detail.tagline = long.into();
        if let Some(episode) = rt.state.library.episode_mut(what) { (episode.name, episode.overview) = (long.into(), "A long overview. ".repeat(40)); }
        rt.update(|_, _| {});
        rt.invalidate();
        settle(&mut rt);
        let bar = rt.state.ui(SMALL).m.page_top;
        let [x, top, w, h] = rect(&rt, "hero-copy");
        assert!(top >= bar - 1.0, "{name}: the hero starts at {top} under a bar that ends at {bar}");
        let mut below = SMALL.1;
        for (key, r) in controls(&rt) {
            let button = ["title-", "ep-"].iter().any(|own| key.starts_with(own));
            if button { assert!(r[0] > 0.0 && r[0] + r[2] < SMALL.0 && r[1] + r[3] <= top + h + 1.0, "{name}: {key} sticks out at {r:?}"); } else { below = below.min(r[1]); }
        }
        assert!(top + h <= below + 1.0 && x + w < SMALL.0, "{name}: the hero ends at {} and the first shelf starts at {below}", top + h);
        press(&mut rt, &[Key::Down, Key::Down]);
        assert!(rect(&rt, "hero-copy")[1] >= bar - 1.0, "{name}: the copy above the shelves is under the bar");
        walk_down(&mut rt);
    }
}

fn walk_down(rt: &mut Runtime<Bloom>) {
    loop {
        let before = focus(rt);
        on_screen(rt, SMALL, &before);
        press(rt, &[Key::Down]);
        if focus(rt) == before { return; }
    }
}

#[test]
fn a_long_description_is_read_on_a_panel_or_in_place() {
    let mut rt = scene("title", TV);
    let what = at(&rt);
    rt.state.library.titles[what.title].overview = "A long overview. ".repeat(200);
    press(&mut rt, &[Key::Up, Key::Enter]);
    assert!(rt.state.dialog.as_ref().is_some_and(crate::ui::dialog::Dialog::is_note));
    assert_eq!(focus(&mut rt), "dialog-confirm");
    on_screen(&rt, TV, "dialog-confirm");
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.dialog.is_none(), focus(&mut rt).as_str()), (true, "title-read"));

    let mut rt = scene("title", DESK);
    let what = at(&rt);
    rt.state.library.titles[what.title].overview = "A long overview. ".repeat(40);
    let before = { press(&mut rt, &[Key::Up]); rect(&rt, "title-read")[3] };
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.expanded && rect(&rt, "title-read")[3] > before + 20.0);
    press(&mut rt, &[Key::Enter]);
    assert!(!rt.state.expanded);
}

#[test]
fn buttons_change_the_title() {
    for size in [TV, DESK] {
        let mut rt = scene("movie", size);
        let what = at(&rt).title;
        go(&mut rt, Key::Right, "title-watched");
        press(&mut rt, &[Key::Enter]);
        assert!(rt.state.library.titles[what].watched && rt.state.library.titles[what].progress == 0.0);
        assert_eq!(focus(&mut rt), "title-watched", "Play from start went away, the focus stayed");
        press(&mut rt, &[Key::Enter]);
        assert!(!rt.state.library.titles[what].watched);
        go(&mut rt, Key::Right, "title-list");
        press(&mut rt, &[Key::Enter]);
        assert!(rt.state.library.titles[what].in_watchlist);
        let was = rt.state.library.titles[what].favorite;
        if size == DESK {
            go(&mut rt, Key::Left, "title-favorite");
            press(&mut rt, &[Key::Enter]);
        } else {
            go(&mut rt, Key::Right, "title-more");
            press(&mut rt, &[Key::Enter]);
            pick(&mut rt, if was { "Remove from favorites" } else { "Add to favorites" });
        }
        assert_ne!(rt.state.library.titles[what].favorite, was);
        go(&mut rt, Key::Right, "title-more");
        press(&mut rt, &[Key::Enter]);
        pick(&mut rt, "Not interested");
        assert!(rt.state.library.titles[what].not_interested);
        press(&mut rt, &[Key::Enter]);
        pick(&mut rt, "Interested again");
        assert!(!rt.state.library.titles[what].not_interested);
        press(&mut rt, &[Key::Enter]);
        pick(&mut rt, "Rat");
        assert!(rt.state.dialog.as_ref().is_some_and(|dialog| matches!(dialog.kind, crate::ui::dialog::Kind::Rating(title) if title == what)));
        press(&mut rt, &[Key::Right, Key::Enter, Key::Escape]);
        assert_ne!(rt.state.library.titles[what].own_rating, 0);
        assert_eq!(focus(&mut rt), "title-more");
    }
}

#[test]
fn a_whole_series_is_marked_watched() {
    let mut rt = scene("title", TV);
    let what = at(&rt).title;
    go(&mut rt, Key::Right, "title-more");
    press(&mut rt, &[Key::Enter]);
    pick(&mut rt, "Mark as watched");
    assert!(rt.state.library.titles[what].watched && rt.state.library.titles[what].unwatched == 0);
    assert!(rt.state.library.details[&what].seasons.iter().flat_map(|season| &season.episodes).all(|episode| episode.watched));
    assert_eq!(focus(&mut rt), "title-more");
    press(&mut rt, &[Key::Enter]);
    pick(&mut rt, "Mark as unwatched");
    let (episodes, left) = (rt.state.library.details[&what].seasons.iter().filter(|season| season.number > 0).map(|season| season.episodes.len()).sum::<usize>(), rt.state.library.titles[what].unwatched);
    assert_eq!(left as usize, episodes);
}

#[test]
fn play_resumes_and_from_start_does_not() {
    for (scene_name, play, again) in [("movie", "title-play", "title-start"), ("title", "title-play", "title-start"), ("episode", "ep-play", "ep-start")] {
        let mut rt = scene(scene_name, TV);
        let page = rt.state.page;
        assert_eq!(focus(&mut rt), play);
        press(&mut rt, &[Key::Enter]);
        assert_eq!(rt.state.page, Page::Player);
        assert!(rt.state.player.as_ref().unwrap().playing.position > 60.0, "{scene_name} resumes");
        while rt.state.page == Page::Player { press(&mut rt, &[Key::Escape]); }
        assert_eq!((rt.state.page, focus(&mut rt).as_str()), (page, play));
        press(&mut rt, &[Key::Right, Key::Enter]);
        assert!(rt.state.player.as_ref().unwrap().playing.position < 5.0, "{scene_name} starts over");
        while rt.state.page == Page::Player { press(&mut rt, &[Key::Escape]); }
        assert_eq!((rt.state.page, focus(&mut rt).as_str()), (page, again));
    }
}

#[test]
fn chapters_and_extras_play_and_come_back_to_their_card() {
    let mut rt = scene("movie", TV);
    let what = at(&rt);
    press(&mut rt, &[Key::Down]);
    assert!(focus(&mut rt).starts_with("chapters-"));
    press(&mut rt, &vec![Key::Left; 8]);
    press(&mut rt, &[Key::Right, Key::Right, Key::Enter]);
    let start = rt.state.library.media(what).unwrap().chapters[2].start;
    assert!((rt.state.player.as_ref().unwrap().playing.position - start).abs() < 5.0);
    while rt.state.page == Page::Player { press(&mut rt, &[Key::Escape]); }
    assert!(focus(&mut rt).starts_with("chapters-") && focus(&mut rt).ends_with("-2"));

    press(&mut rt, &[Key::Down, Key::Right, Key::Enter]);
    let playing = &rt.state.player.as_ref().unwrap().playing;
    assert!(playing.extra && playing.line == "Building the Listening Post" && playing.position < 5.0);
    // At its end it closes, without asking what to watch next.
    rt.state.player.as_mut().unwrap().playing.position = 1320.0;
    wait(&mut rt, 1);
    assert_eq!(rt.state.page, Page::Title(what.title));
    assert!(focus(&mut rt).starts_with("extras-") && focus(&mut rt).ends_with("-1"));
}

#[test]
fn a_trailer_does_not_touch_the_progress() {
    let mut rt = scene("movie", TV);
    let what = at(&rt).title;
    let before = rt.state.library.titles[what].progress;
    go(&mut rt, Key::Right, "title-trailer");
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.player.as_ref().unwrap().playing.extra);
    while rt.state.page == Page::Player { press(&mut rt, &[Key::Escape]); }
    assert_eq!((rt.state.library.titles[what].progress, focus(&mut rt).as_str()), (before, "title-trailer"));
}

#[test]
fn tracks_are_picked_before_playback_and_remembered() {
    let mut rt = scene("movie", TV);
    let what = at(&rt);
    for (list, choice) in [("Version", "1080p"), ("Audio", "French"), ("Subtitles", "Spanish")] {
        go(&mut rt, Key::Right, "title-tracks");
        press(&mut rt, &[Key::Enter]);
        pick(&mut rt, list);
        pick(&mut rt, choice);
        assert_eq!((rt.state.menu.is_none(), focus(&mut rt).as_str()), (true, "title-tracks"));
    }
    go(&mut rt, Key::Left, "title-play");
    press(&mut rt, &[Key::Enter]);
    let playing = &rt.state.player.as_ref().unwrap().playing;
    assert_eq!((playing.versions[playing.version_at].name.as_str(), playing.audio[playing.audio_at].track.name.as_str(), playing.subtitle_at.map(|at| playing.subtitles[at].track.name.as_str())), ("1080p", "French", Some("Spanish")));
    while rt.state.page == Page::Player { press(&mut rt, &[Key::Escape]); }
    let choice = rt.state.library.choice(what).unwrap();
    assert_eq!((choice.version.as_deref(), choice.audio.as_ref().map(|track| track.name.as_str())), (Some("1080p"), Some("French")));
}

#[test]
fn back_in_a_submenu_leads_to_the_menu_before() {
    for size in [TV, DESK] {
        let mut rt = scene("movie", size);
        go(&mut rt, Key::Right, "title-tracks");
        press(&mut rt, &[Key::Enter]);
        pick(&mut rt, "Subtitles");
        assert_eq!(rt.state.menu.as_ref().unwrap().title, "Subtitles");
        press(&mut rt, &[Key::Escape]);
        let focused = focus(&mut rt);
        let menu = rt.state.menu.as_ref().unwrap();
        let line = menu.items.iter().position(|item| item.label == "Subtitles").unwrap();
        assert_eq!((menu.title.as_str(), focused), ("Audio and subtitles", format!("menu-{line}")));
        press(&mut rt, &[Key::Escape]);
        assert_eq!((rt.state.menu.is_none(), rt.state.menu_trail.is_empty(), focus(&mut rt).as_str()), (true, true, "title-tracks"));
    }
}

#[test]
fn an_episodes_tracks_count_for_its_season() {
    let mut rt = scene("episode", TV);
    let what = at(&rt);
    go(&mut rt, Key::Right, "ep-tracks");
    press(&mut rt, &[Key::Enter]);
    pick(&mut rt, "Subtitles");
    pick(&mut rt, "French");
    let (season, episode) = what.episode.unwrap();
    let other = rt.state.library.details[&what.title].season(season).unwrap().episodes.iter().find(|one| one.id != episode).unwrap().id;
    let other = Target { episode: Some((season, other)), ..what };
    let picked = rt.state.library.picked(other, VersionPreference::HighestQuality).unwrap();
    assert_eq!(picked.subtitle.map(|at| picked.version.subtitles[at].track.name.as_str()), Some("French"));
}

#[test]
fn the_version_is_asked_for_where_the_settings_want_it() {
    for name in SCENES {
        let mut rt = scene(name, TV);
        let play = focus(&mut rt);
        rt.state.config.set_version_preference(VersionPreference::Ask);
        press(&mut rt, &[Key::Enter]);
        assert_eq!(rt.state.menu.as_ref().expect("the question").title, "Which version?");
        press(&mut rt, &[Key::Escape]);
        assert_eq!((rt.state.player.is_none(), focus(&mut rt)), (true, play), "Back plays nothing");
        press(&mut rt, &[Key::Enter]);
        pick(&mut rt, "1080p");
        let playing = &rt.state.player.as_ref().expect("playback").playing;
        assert_eq!(playing.versions[playing.version_at].name, "1080p");
        assert!(playing.position > 60.0, "{name}: still where it was left");
    }
    // What was picked on the page is not asked again.
    let mut rt = scene("movie", TV);
    let what = at(&rt);
    rt.state.config.set_version_preference(VersionPreference::Ask);
    rt.state.library.choice_mut(what).unwrap().version = Some("1080p".into());
    press(&mut rt, &[Key::Enter]);
    assert_eq!(rt.state.page, Page::Player);
}

#[test]
fn shuffle_starts_something_at_its_beginning() {
    let mut rt = scene("title", TV);
    go(&mut rt, Key::Right, "title-shuffle");
    press(&mut rt, &[Key::Enter]);
    let playing = &rt.state.player.as_ref().unwrap().playing;
    assert!(playing.shuffling && playing.position < 5.0);
    let mut rt = scene("title", TV);
    press(&mut rt, &[Key::Down]);
    go(&mut rt, Key::Right, "season-shuffle");
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.player.as_ref().unwrap().playing.line.starts_with("S1"));
    // Nothing to pick from says so.
    let mut rt = scene("collection", TV);
    let Page::Collection(at) = rt.state.page else { panic!() };
    rt.state.library.collections[at].items.clear();
    rt.update(|s, tx| crate::screens::actions::shuffle(s, Pool::Collection(at), tx));
    assert!(rt.state.player.is_none() && rt.state.toast.is_some());
}

#[test]
fn the_menu_key_works_on_episodes_and_every_kind_of_card() {
    for size in [TV, DESK] {
        let mut rt = scene("title", size);
        let what = at(&rt).title;
        press(&mut rt, &[Key::Down, Key::Down]);
        let episode = focus(&mut rt);
        assert!(episode.starts_with("episode~"), "{episode}");
        press(&mut rt, &[Key::ContextMenu]);
        pick(&mut rt, "Details");
        assert!(matches!(rt.state.page, Page::Episode(title, ..) if title == what));
        press(&mut rt, &[Key::Escape]);
        assert_eq!((rt.state.page, focus(&mut rt)), (Page::Title(what), episode.clone()));
        press(&mut rt, &[Key::ContextMenu]);
        pick(&mut rt, "Mark as watched");
        assert_eq!(focus(&mut rt), episode);
        press(&mut rt, &[Key::ContextMenu]);
        pick(&mut rt, "Add to favorites");
        let target = crate::screens::title::episodes::at_key(&rt.state, &episode).unwrap();
        let (_, now) = rt.state.library.episode(target).unwrap();
        assert!(now.watched && now.favorite && now.progress == 0.0);

        let mut rt = scene("movie", size);
        let mut opened = Vec::new();
        loop {
            let before = focus(&mut rt);
            press(&mut rt, &[Key::ContextMenu]);
            if let Some(menu) = &rt.state.menu { opened.push((before.clone(), menu.items[0].label.clone())); } else { assert!(rt.state.request.is_some(), "{before} has no menu"); }
            if rt.state.menu.is_some() { on_screen(&rt, size, &focus_of(&rt)); }
            press(&mut rt, &[Key::Escape]);
            assert_eq!(focus(&mut rt), before);
            press(&mut rt, &[Key::Down]);
            if focus(&mut rt) == before { break; }
        }
        assert!(opened.iter().any(|(key, first)| key.starts_with("collections~") && first == "Open"), "{opened:?}");
        assert!(opened.iter().any(|(key, first)| key.starts_with("similar-") && (first == "Play" || first == "Resume")), "{opened:?}");
    }
}

fn focus_of(rt: &Runtime<Bloom>) -> String { rt.state.focused.clone() }

#[test]
fn an_episode_page_leads_to_its_series_and_other_episodes() {
    let mut rt = scene("episode", TV);
    let Page::Episode(title, season, episode) = rt.state.page else { panic!() };
    go(&mut rt, Key::Right, "ep-series");
    press(&mut rt, &[Key::Enter]);
    assert_eq!((rt.state.page, rt.state.season), (Page::Title(title), Some(season)));
    assert_eq!(focus(&mut rt), keys::Key::Episode(title, episode).to_string());
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.page, focus(&mut rt).as_str()), (Page::Episode(title, season, episode), "ep-series"));
    go(&mut rt, Key::Right, "ep-watched");
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.library.details[&title].episode(season, episode).unwrap().1.watched);
}

#[test]
fn a_collection_opens_from_its_card_sorts_and_comes_back() {
    let mut rt = scene("movie", TV);
    let page = rt.state.page;
    while !focus(&mut rt).starts_with("collections~") { let before = focus(&mut rt); press(&mut rt, &[Key::Down]); assert_ne!(focus(&mut rt), before); }
    let card = focus(&mut rt);
    press(&mut rt, &[Key::Enter]);
    let Page::Collection(at) = rt.state.page else { panic!("{:?}", rt.state.page) };
    let first = |rt: &Runtime<Bloom>| controls(rt).into_iter().filter(|(key, _)| key.starts_with("in-collection~")).min_by(|a, b| (a.1[1], a.1[0]).partial_cmp(&(b.1[1], b.1[0])).unwrap()).unwrap().0;
    let items = rt.state.library.collections[at].items.clone();
    assert_eq!((focus(&mut rt), first(&rt)), (keys::card("in-collection", items[0]), keys::card("in-collection", items[0])));
    for (order, by) in [("Title", 0), ("Release date", 1)] {
        go(&mut rt, Key::Up, "collection-sort");
        press(&mut rt, &[Key::Enter]);
        pick(&mut rt, order);
        assert_eq!(focus(&mut rt), "collection-sort");
        let titles = &rt.state.library.titles;
        let least = items.iter().copied().min_by_key(|&item| if by == 0 { crate::library::sort_name(&titles[item].name) } else { titles[item].years.clone() }).unwrap();
        assert_eq!(first(&rt), keys::card("in-collection", least), "{order}");
        press(&mut rt, &[Key::Down]);
        if focus(&mut rt) == "title-read" { press(&mut rt, &[Key::Down]); }
    }
    let title = focus(&mut rt);
    press(&mut rt, &[Key::Enter]);
    assert!(matches!(rt.state.page, Page::Title(_)));
    press(&mut rt, &[Key::Escape]);
    assert_eq!((rt.state.page, focus(&mut rt), first(&rt)), (Page::Collection(at), title.clone(), first(&rt)), "sorted as it was left");
    press(&mut rt, &[Key::ContextMenu]);
    assert!(rt.state.menu.is_some());
    press(&mut rt, &[Key::Escape, Key::Escape]);
    assert_eq!((rt.state.page, focus(&mut rt)), (page, card));
}

#[test]
fn empty_and_failed_pages_keep_a_way_out() {
    use crate::ui::page::Reading;
    for size in [TV, DESK] {
        let mut rt = scene("collection", size);
        let Page::Collection(at) = rt.state.page else { panic!() };
        rt.state.library.collections[at].items.clear();
        rt.state.back.push(crate::app::Left::page(Page::Home, "hero-play"));
        rt.update(|s, tx| s.enter_page(tx));
        settle(&mut rt);
        assert_eq!(focus(&mut rt), "collection-back");
        press(&mut rt, &[Key::Enter]);
        assert_eq!(rt.state.page, Page::Home);
        for name in ["title", "movie", "episode", "collection"] {
            let mut rt = scene(name, size);
            let page = rt.state.page;
            rt.state.reading.insert(page, Reading::Failed("No connection".into()));
            rt.update(|s, tx| s.enter_page(tx));
            settle(&mut rt);
            assert_eq!(focus(&mut rt), "page-retry", "{name}");
            on_screen(&rt, size, "page-retry");
            press(&mut rt, &[Key::Enter]);
            assert!(!rt.state.reading.contains_key(&page) && !focus(&mut rt).is_empty(), "{name}: trying again shows the page");
            // While details are on their way there is something to press already.
            rt.state.reading.insert(page, Reading::Busy);
            rt.update(|s, tx| s.enter_page(tx));
            settle(&mut rt);
            assert!(!focus(&mut rt).is_empty(), "{name}");
        }
    }
}

#[test]
fn a_season_without_episodes_can_be_left_again() {
    for size in [TV, DESK] {
        let mut rt = scene("title", size);
        let what = at(&rt).title;
        rt.state.library.details.get_mut(&what).unwrap().seasons[1].episodes.clear();
        go(&mut rt, Key::Down, "season-0");
        press(&mut rt, &[Key::Right, Key::Enter]);
        assert_eq!(focus(&mut rt), "season-1");
        press(&mut rt, &[Key::Down, Key::Up]);
        assert_eq!(focus(&mut rt), "season-1");
        press(&mut rt, &[Key::Left, Key::Enter, Key::Down]);
        assert!(focus(&mut rt).starts_with("episode~"));
    }
}

#[test]
fn many_seasons_and_long_menus_scroll_with_the_focus() {
    for size in [SMALL, DESK] {
        let mut rt = scene("title", size);
        let what = at(&rt).title;
        let detail = rt.state.library.details.get_mut(&what).unwrap();
        detail.seasons.extend((3..30).map(|number| crate::library::Season { id: Id::new("", &format!("s{number}")), number, name: format!("Season {number}"), ..Default::default() }));
        go(&mut rt, Key::Down, "season-0");
        for i in 1..29 { press(&mut rt, &[Key::Right]); assert_eq!(focus(&mut rt), format!("season-{i}")); on_screen(&rt, size, &format!("season-{i}")); }

        let mut rt = scene("movie", size);
        let what = at(&rt);
        let version = &mut rt.state.library.details.get_mut(&what.title).unwrap().media.versions[0];
        version.subtitles = (0..40).map(|i| Stream { track: Track { name: format!("Language {i}"), detail: "SRT".into() }, index: i }).collect();
        go(&mut rt, Key::Right, "title-tracks");
        press(&mut rt, &[Key::Enter]);
        pick(&mut rt, "Subtitles");
        for i in 0..=40 { assert_eq!(focus(&mut rt), format!("menu-{i}")); on_screen(&rt, size, &format!("menu-{i}")); press(&mut rt, &[Key::Down]); }
        press(&mut rt, &[Key::Enter, Key::Enter]);
        pick(&mut rt, "Subtitles");
        assert_eq!(focus(&mut rt), "menu-40", "it opens on what was picked");
        on_screen(&rt, size, "menu-40");
    }
}

#[test]
fn backdrops_take_turns_only_while_nothing_is_open_and_motion_is_wanted() {
    let mut rt = scene("movie", TV);
    let what = at(&rt).title;
    rt.state.config.set_backdrop_rotation_interval(5000);
    let picture = |rt: &Runtime<Bloom>| crate::screens::title::page(&rt.state, &rt.state.ui(TV), what).unwrap().id.to_owned();
    let first = picture(&rt);
    wait(&mut rt, 45);
    let mut others = BTreeSet::new();
    for _ in 0..12 { wait(&mut rt, 2); others.insert(picture(&rt)); }
    assert_eq!(others.len(), 1 + rt.state.library.details[&what].backdrops.len(), "each has its turn");
    go(&mut rt, Key::Right, "title-more");
    press(&mut rt, &[Key::Enter]);
    let held = picture(&rt);
    for _ in 0..6 { wait(&mut rt, 2); assert_eq!(picture(&rt), held, "it holds still behind a menu"); }
    press(&mut rt, &[Key::Escape]);
    rt.state.config.set_ui_animations_enabled(false);
    for _ in 0..12 { wait(&mut rt, 2); assert_eq!(picture(&rt), first); }
    // Bloom's own setting is not the only one for it.
    rt.state.config.set_ui_animations_enabled(true);
    rt.state.sidebar.set_reduce_motion(true);
    for _ in 0..12 { wait(&mut rt, 2); assert_eq!(picture(&rt), first); }
}

#[test]
fn a_series_keeps_a_player_profile_of_its_own() {
    let mut rt = scene("title", TV);
    let id = at(&rt).title;
    let profiles = rt.state.config.mpv_profile_names();
    go(&mut rt, Key::Right, "title-more");
    press(&mut rt, &[Key::Enter]);
    pick(&mut rt, "Player profile");
    pick(&mut rt, &profiles[0]);
    assert_eq!(rt.state.config.series_mpv_profile(id.id()).as_deref(), Some(profiles[0].as_str()));
    assert_eq!(focus(&mut rt), "title-more");
}

#[test]
fn a_title_can_be_requested_from_the_page_of_another() {
    let mut rt = scene("movie", TV);
    while !focus(&mut rt).starts_with("ask-") { let before = focus(&mut rt); press(&mut rt, &[Key::Down]); assert_ne!(focus(&mut rt), before, "More to request is not reached"); }
    let card = focus(&mut rt);
    press(&mut rt, &[Key::Enter]);
    assert!(rt.state.request.is_some());
    press(&mut rt, &[Key::Escape]);
    assert_eq!(focus(&mut rt), card);
}

#[test]
fn a_mouse_reaches_an_episodes_quick_actions() {
    let mut rt = scene("title", DESK);
    let key = controls(&rt).into_iter().find(|(key, _)| key.starts_with("episode~")).unwrap().0;
    let what = crate::screens::title::episodes::at_key(&rt.state, &key).unwrap();
    let before = rt.state.library.episode(what).unwrap().1.watched;
    rt.click(&format!("watched-{key}"));
    settle(&mut rt);
    assert_ne!(rt.state.library.episode(what).unwrap().1.watched, before);
    assert_eq!(rt.state.page, Page::Title(what.title), "the row under it does not play");
    rt.click(&format!("details-{key}"));
    settle(&mut rt);
    assert!(matches!(rt.state.page, Page::Episode(..)));
}

#[test]
fn a_bare_title_from_a_server_still_makes_a_page() {
    // Nothing but a name, as an item without metadata comes.
    for size in [SMALL, DESK] {
        let mut rt = scene("movie", size);
        let what = at(&rt).title;
        let title = &mut rt.state.library.titles[what];
        (title.years, title.rating, title.length, title.overview, title.score, title.logo, title.backdrop) = Default::default();
        (title.progress, title.quality) = (0.0, Vec::new());
        assert_eq!(title.kind, Kind::Movie);
        rt.state.library.details.insert(what, Default::default());
        rt.update(|s, tx| s.enter_page(tx));
        settle(&mut rt);
        assert_eq!(focus(&mut rt), "title-play");
        on_screen(&rt, size, "title-play");
        press(&mut rt, &[Key::Enter]);
        assert_eq!(rt.state.page, Page::Player);
    }
}

#[test]
fn a_season_of_a_thousand_episodes_builds_only_what_is_near_and_opens_where_it_continues() {
    for size in [TV, DESK] {
        let mut rt = scene("title", size);
        let what = at(&rt).title;
        rt.state.library.details.get_mut(&what).unwrap().seasons[0].episodes = (0..1200).map(|i| crate::library::Episode { id: Id::new("", &format!("x{i}")), number: i + 1, name: format!("Episode {i}"), length: "24m".into(), watched: i < 900, ..Default::default() }).collect();
        rt.update(|_, _| {});
        rt.invalidate();
        settle(&mut rt);
        let card = |i: usize| keys::Key::Episode(what, Id::new("", &format!("x{i}"))).to_string();
        let built = |rt: &Runtime<Bloom>| controls(rt).iter().filter(|(key, _)| key.starts_with("episode~")).count();
        assert!(built(&rt) < 60, "{} episodes are built", built(&rt));
        go(&mut rt, Key::Down, "season-0");
        press(&mut rt, &[Key::Down]);
        for i in 900..905 {
            assert_eq!(focus(&mut rt), card(i));
            on_screen(&rt, size, &card(i));
            press(&mut rt, &[if size == TV { Key::Right } else { Key::Down }]);
        }
        assert!(built(&rt) < 60, "{} episodes are built", built(&rt));
        // Back from playback finds the same one, far down as it is.
        press(&mut rt, &[Key::Enter]);
        assert_eq!(rt.state.page, Page::Player);
        while rt.state.page == Page::Player { press(&mut rt, &[Key::Escape]); }
        assert_eq!(focus(&mut rt), card(905));
        on_screen(&rt, size, &card(905));
    }
}
