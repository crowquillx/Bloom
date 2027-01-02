//! Episodes. On a series page they are a shelf on a TV and a list with descriptions on a desk, where
//! Confirm or a click plays and the menu has the rest. Details opens an episode's own page.

use super::hero;
use crate::app::{Bloom, Page};
use crate::icons;
use crate::id::Id;
use crate::keys::Key;
use crate::library::{Art, Detail, Episode, Season, Target, Title, pixels};
use crate::nav::Row;
use crate::screens::actions::{self, From, Pool};
use crate::screens::{after, title_name, tracks};
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::card::{Card, Shape};
use crate::ui::menu::{At, Item, Menu};
use crate::ui::page::{self, Section, Staged};
use crate::ui::stretch;
use rune::{El, PointerPress, Tx, col, el, row};

/// The row of an episode page's buttons.
pub const ACTIONS: &str = "ep-actions";
const RETRY: &str = "season-retry";

/// The season on screen, and its place among the others.
fn shown<'a>(app: &Bloom, detail: &'a Detail) -> Option<(usize, &'a Season)> {
    let season = app.season.and_then(|id| detail.season(id)).or_else(|| detail.opening_season())?;
    Some((detail.seasons.iter().position(|known| known.id == season.id)?, season))
}

fn key(title: Id<Title>, episode: Id<Episode>) -> String { Key::Episode(title, episode).to_string() }

fn tab(at: usize) -> String { format!("season-{at}") }

/// The episode whose card this is.
pub fn at_key(app: &Bloom, wanted: &str) -> Option<Target> {
    let (Page::Title(at) | Page::Episode(at, ..)) = app.page else { return None };
    let Key::Episode(title, episode) = Key::read(wanted) else { return None };
    let detail = app.library.details.get(&title).filter(|_| title == at)?;
    // The one on screen, where several seasons list it.
    let on = match app.page { Page::Episode(_, season, _) => Some(season), _ => shown(app, detail).map(|shown| shown.1.id) };
    let (season, _) = detail.episode(on.unwrap_or_default(), episode)?;
    Some(Target { title, episode: Some((season.id, episode)) })
}

/// The episode under focus, also while its menu is open.
pub fn focused(app: &Bloom) -> Option<Target> { at_key(app, app.menu.as_ref().map_or(app.focused.as_str(), |menu| menu.opener.as_str())) }

/// Season tabs over that season's episodes. They move together, so changing season keeps them in view.
pub fn section<'a>(app: &'a Bloom, u: &'a Ui, title: &'a Title, detail: &'a Detail) -> Option<Section<'a>> {
    let (m, at) = (&u.m, title.id);
    let (shown, season) = shown(app, detail)?;
    let (list, on) = (&season.episodes, season.id);
    let next = detail.next().filter(|next| next.0.id == on).map(|next| next.1.id);
    let mut episodes = Row::new(format!("episodes-{at}-{shown}"), list.iter().map(|e| key(at, e.id)).chain(matches!(season.reading, Some(page::Reading::Failed(_))).then(|| RETRY.to_owned())));
    if m.is_desktop() { episodes.columns = Some(1); }
    if let Some(next) = next { episodes = episodes.start(key(at, next)); }
    // Where Down will go: the episode that had focus last, else the one to continue with.
    let begin = app.memory.enter(&episodes);
    let shuffles = !list.is_empty() && app.can_with(title).shuffle.season;
    let shuffle = shuffles.then(|| "season-shuffle".to_owned());
    Some(Section {
        rows: vec![Row::new(format!("seasons-{at}"), (0..detail.seasons.len()).map(tab).chain(shuffle)).start(tab(shown)), episodes],
        height: tabs_h(u) + 2.0 * m.shelf_room + m.landscape_h(),
        build: Box::new(move || {
            let tabs = detail.seasons.iter().enumerate().map(|(i, season)| {
                let (key, id) = (tab(i), season.id);
                let button = Button::new(&key, &season.name).selected(i == shown).height(m.button_m);
                let button = if i == shown { button } else { button.ghost() };
                let button = button.build(u, move |s: &mut Bloom, _: &mut Tx| s.season = Some(id)).on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&key, on));
                // Many seasons do not fit; a TV starts at the one that is open.
                if i == shown && !m.is_desktop() { button.on_mount(move |_: &mut Bloom, tx: &mut Tx| tx.scroll_into_view(tab(i))) } else { button }
            });
            let shuffle = shuffles.then(|| Button::new("season-shuffle", if m.is_desktop() { "Shuffle season" } else { "Shuffle" }).icon(icons::SHUFFLE).ghost().height(m.button_m)
                .build(u, move |s: &mut Bloom, tx: &mut Tx| actions::shuffle(s, Pool::Season(at, on), tx)).on_focus_change(|s: &mut Bloom, on, _| s.on_focus("season-shuffle", on)));
            let tabs = row().key("season-tabs").w_full().h(tabs_h(u)).center_y().scroll_x().scroll_margin(m.page_x).px(m.page_x).gap(m.space_s).children(tabs).children(shuffle);
            let list = if list.is_empty() {
                let (said, again) = match &season.reading { Some(page::Reading::Busy) => ("Loading episodes…", false), Some(page::Reading::Failed(why)) => (why.as_str(), true), None => ("No episodes in this season yet.", false) };
                col().w_full().px(m.page_x).pt(m.shelf_room).gap(m.space_m).items_start().child(u.body(said).color(u.c.text_2))
                    .children(again.then(|| Button::new(RETRY, "Try again").build(u, move |s: &mut Bloom, tx: &mut Tx| { if let Some(season) = s.library.details.get_mut(&at).and_then(|detail| detail.season_mut(on)) { season.reading = Some(page::Reading::Busy); }
                        crate::live::pages::title(s, at);
                        s.focus(tab(shown), tx); }).on_focus_change(|s: &mut Bloom, on, _| s.on_focus(RETRY, on))))
            } else if m.is_desktop() {
                col().key(format!("episodes-list-{shown}")).w_full().px(m.page_x - m.space_m).child(col().key("lines").w_full().gap(m.space_xs).growth(rune::GrowthSpec::default())
                    .virtual_rows(list.len(), line_h(u), move |s: &Bloom, i| key_at(s, at, on, i).into(), { let u = *u; move |s: &Bloom, i| line_at(s, &u, at, on, i) }).virtual_overscan(1.0, 0.5))
            } else {
                let track = track(app, u, &format!("episodes-track-{shown}"), at, on, list.len());
                // The shelf shows it before it has focus.
                match begin.clone() { Some(begin) => track.on_mount(move |_: &mut Bloom, tx: &mut Tx| tx.scroll_into_view(begin.clone())), None => track }
            };
            col().w_full().child(tabs).child(list)
        }),
    })
}

/// Asks again for the seasons.
pub const LIST_RETRY: &str = "seasons-retry";

/// The tab of the season that a series page shows.
pub fn first_tab(app: &Bloom, at: Id<Title>) -> Option<String> { shown(app, app.library.details.get(&at)?).map(|(place, _)| tab(place)) }

/// Stands where the seasons would be when the server did not say what they are.
pub fn unread<'a>(u: &'a Ui, at: Id<Title>, reading: &'a page::Reading) -> Section<'a> {
    let m = &u.m;
    let (said, label) = match reading { page::Reading::Busy => ("Loading seasons…", "Trying again…"), page::Reading::Failed(why) => (why.as_str(), "Try again") };
    Section {
        rows: vec![Row::new("seasons-failed", [LIST_RETRY.to_owned()])],
        // As tall as the seasons, so that nothing moves when they come after all.
        height: tabs_h(u) + 2.0 * m.shelf_room + m.landscape_h(),
        build: Box::new(move || col().w_full().px(m.page_x).py(m.shelf_room).gap(m.space_m).items_start().child(u.header("Couldn't load the seasons")).child(u.body(said).color(u.c.text_2))
            .child(Button::new(LIST_RETRY, label).icon(icons::REFRESH).build(u, move |s: &mut Bloom, _: &mut Tx| crate::live::pages::retry_seasons(s, at)).on_focus_change(|s: &mut Bloom, on, _| s.on_focus(LIST_RETRY, on)))),
    }
}

/// The episode in a place of its season's list, which may have changed since it was drawn.
fn episode_at(app: &Bloom, title: Id<Title>, season: Id<Season>, at: usize) -> Option<(Target, &Episode)> {
    let episode = app.library.details.get(&title)?.season(season)?.episodes.get(at)?;
    Some((Target { title, episode: Some((season, episode.id)) }, episode))
}

fn key_at(app: &Bloom, title: Id<Title>, season: Id<Season>, at: usize) -> String { episode_at(app, title, season, at).map_or_else(|| at.to_string(), |(_, e)| key(title, e.id)) }

fn line_at(app: &Bloom, u: &Ui, title: Id<Title>, season: Id<Season>, at: usize) -> El { episode_at(app, title, season, at).map_or_else(el, |(what, e)| line(u, what, &app.library.titles[title], e)) }

/// A season's cards side by side. Some seasons have a thousand.
fn track(app: &Bloom, u: &Ui, name: &str, title: Id<Title>, season: Id<Season>, count: usize) -> El {
    let u = *u;
    page::long_track(&u, app, name, count, u.m.landscape_w, move |s, at| key_at(s, title, season, at).into(), move |s, at| episode_at(s, title, season, at).map_or_else(el, |(what, e)| card(s, &u, what, &s.library.titles[title], e)))
}

fn still_w(u: &Ui) -> f32 { u.m.px(196.0) }
/// The picture is taller than the words beside it.
fn line_h(u: &Ui) -> f32 { (still_w(u) * 9.0 / 16.0).round() + 2.0 * u.m.space_s }

fn tabs_h(u: &Ui) -> f32 { u.m.button_m + 2.0 * (u.m.ring_w + u.m.ring_gap) }

fn name(episode: &Episode) -> String { format!("{}. {}", episode.number, episode.name) }

fn menu_at(what: Target, opener: String) -> Box<dyn Fn(&mut Bloom, PointerPress, &mut Tx)> {
    Box::new(move |s, at, tx| { let menu = menu(s, what, At::Pointer(at.x, at.y), &opener); s.open_menu(menu, tx); })
}

fn card(app: &Bloom, u: &Ui, what: Target, title: &Title, e: &Episode) -> El {
    let (key, name) = (key(title.id, e.id), name(e));
    let line = if e.progress > 0.0 { tracks::left(&e.length, e.progress) } else { e.length.clone() };
    let mut card = Card::new(u, key.clone(), Shape::Landscape, &name, &line);
    card.art = pixels(&e.still).or_else(|| pixels(&title.backdrop));
    (card.progress, card.watched, card.focused) = (e.progress, e.watched, app.focused == key);
    let opener = key.clone();
    card.build(u, move |s: &mut Bloom, tx: &mut Tx| actions::play(s, what, From::Resume, tx), move |s: &mut Bloom, on, _| s.on_focus(&key, on), Some(menu_at(what, opener)))
}

/// One episode of the desktop's list: its picture, what it is about, and quick actions under the pointer.
fn line(u: &Ui, what: Target, title: &Title, e: &Episode) -> El {
    let (c, m) = (&u.c, &u.m);
    let (key, w) = (key(title.id, e.id), still_w(u));
    let h = (w * 9.0 / 16.0).round();
    let mut still = el().key("still").size(w, h).radius(m.radius_art);
    still = match pixels(&e.still).or_else(|| pixels(&title.backdrop)) {
        Some(art) => still.child(stretch::artwork(art, m.radius_art, c.border)),
        None => still.fill(c.placeholder).border(1.0, c.border).group_border(c.border_strong),
    };
    if e.progress > 0.0 {
        still = still.child(el().pin(Some(m.space_s), None, Some(m.space_s), Some(m.space_s)).h(m.progress_h).radius(m.progress_h).fill(c.track_on_art).child(el().h_full().w_frac(e.progress.clamp(0.02, 1.0)).radius(m.progress_h).fill(c.indicator)));
    }
    if e.watched {
        let size = (m.caption * 1.75).round();
        still = still.child(row().pin(None, Some(m.space_s), Some(m.space_s), None).center().size(size, size).radius(size / 2.0).fill(c.art_scrim).border(1.0, c.art_border).child(u.icon(icons::CHECK, m.caption, c.on_art)));
    }
    let hint = m.px(40.0);
    still = still.child(row().absolute(0.0, 0.0).w_full().h_full().center().radius(m.radius_art).fill(c.art_scrim.alpha(0.35)).group_opacity(0.0, 1.0)
        .child(row().center().size(hint, hint).radius(hint / 2.0).fill(c.on_art).child(u.icon_filled(icons::PLAY_ARROW, m.px(24.0), crate::theme::ink()))));
    let tool = |id: &str, glyph: &str, label: &str, on: bool, run: Box<dyn Fn(&mut Bloom, &mut Tx)>| Button::icon_only(format!("{id}-{key}"), glyph, label).ghost().filled(on).height(m.button_m).build(u, move |s: &mut Bloom, tx: &mut Tx| run(s, tx));
    let more = format!("more-{key}");
    let tools = row().gap(m.space_xs).group_opacity(0.0, 1.0)
        .child(tool("watched", icons::CHECK, if e.watched { "Mark as unwatched" } else { "Mark as watched" }, e.watched, Box::new(move |s, tx| flip_watched(s, what, tx))))
        .child(tool("favorite", if e.favorite { icons::FAVORITE } else { icons::FAVORITE_BORDER }, if e.favorite { "Remove from favorites" } else { "Add to favorites" }, e.favorite, Box::new(move |s, tx| flip_favorite(s, what, tx))))
        .child(tool("details", icons::INFO, "Details", false, Box::new(move |s, tx| open(s, what, tx))))
        .child(tool("more", icons::MORE_HORIZ, "More", false, { let key = key.clone(); Box::new(move |s, tx| { let mut menu = menu(s, what, At::Below(more.clone()), &key); menu.opener.clone_from(&key); s.open_menu(menu, tx); }) }));
    let state = if e.watched { "Watched".to_owned() } else { tracks::left(&e.length, e.progress) };
    let copy = col().grow(1.0).min_w(0.0).gap(m.space_xs).child(u.medium(name(e)).truncate())
        .child(u.small([e.length.as_str(), &date(&e.date), &state].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("  ·  ")))
        .child(u.prose(e.overview.as_str()).max_lines(3).max_w(m.px(760.0)));
    let (watch, opener) = (key.clone(), key.clone());
    let line = row().key(key).role("button").label(format!("Play {}", name(e))).w_full().center_y().gap(m.space_l).px(m.space_m).py(m.space_s).radius(m.radius_l).hover_group().hover_fill(c.fill)
        .cursor(rune::Cursor::Pointer).child(still).child(copy).child(tools);
    u.ring(line.focusable(true), m.radius_l).press_on_return().on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on))
        .on_press_tx(move |s: &mut Bloom, tx: &mut Tx| actions::play(s, what, From::Resume, tx)).on_secondary_press(menu_at(what, opener))
}

fn flip_watched(s: &mut Bloom, what: Target, tx: &mut Tx) { let on = s.library.episode(what).is_some_and(|(_, e)| !e.watched); actions::set_episode_watched(s, what, on, tx); }
fn flip_favorite(s: &mut Bloom, what: Target, tx: &mut Tx) { let on = s.library.episode(what).is_some_and(|(_, e)| !e.favorite); actions::set_episode_favorite(s, what, on, tx); }

/// An episode's own page.
pub fn open(s: &mut Bloom, what: Target, tx: &mut Tx) { if let Some((season, episode)) = what.episode { s.open(Page::Episode(what.title, season, episode), tx); } }

/// The series page at this episode's season: back to it, or a new one.
pub fn open_series(s: &mut Bloom, what: Target, tx: &mut Tx) {
    let Some((season, _)) = what.episode else { return };
    if s.page == Page::Title(what.title) {} else if s.back.last().is_some_and(|from| from.page == Page::Title(what.title)) { s.go_back(tx); } else { s.open(Page::Title(what.title), tx); }
    // Where the episode is by now.
    let found = s.library.episode(what).map(|(season, episode)| (season.id, key(what.title, episode.id)));
    s.season = Some(found.as_ref().map_or(season, |found| found.0));
    if let Some((_, key)) = found { s.focus(key, tx); }
}

/// Everything an episode can do, without what its own page already shows.
pub fn menu(app: &Bloom, what: Target, at: At, opener: &str) -> Menu {
    let empty = || Menu { title: String::new(), at: At::Below(String::new()), items: Vec::new(), opener: opener.to_owned() };
    let (Some((season, e)), Some(place)) = (app.library.episode(what), what.episode) else { return empty() };
    let (own, on) = (matches!(app.page, Page::Episode(title, _, episode) if (title, episode) == (what.title, place.1)), season.id);
    let mut items = Vec::new();
    if !own {
        items.push(Item::new(if e.progress > 0.0 { "Resume" } else { "Play" }, move |s: &mut Bloom, tx: &mut Tx| actions::play(s, what, From::Resume, tx)).detail(tracks::left(&e.length, e.progress)).icon(icons::PLAY_ARROW));
        if e.progress > 0.0 { items.push(Item::new("Play from start", move |s: &mut Bloom, tx: &mut Tx| actions::play(s, what, From::Start, tx)).icon(icons::REPLAY)); }
        items.push(Item::new("Details", move |s: &mut Bloom, tx: &mut Tx| open(s, what, tx)).icon(icons::INFO));
        items.push(Item::new(if e.watched { "Mark as unwatched" } else { "Mark as watched" }, move |s: &mut Bloom, tx: &mut Tx| flip_watched(s, what, tx)).icon(icons::CHECK));
    }
    items.push(Item::new(if e.favorite { "Remove from favorites" } else { "Add to favorites" }, move |s: &mut Bloom, tx: &mut Tx| flip_favorite(s, what, tx)).icon(if e.favorite { icons::FAVORITE } else { icons::FAVORITE_BORDER }));
    if !own && tracks::any(app, what) {
        let opener = opener.to_owned();
        items.push(Item::new("Audio and subtitles", move |s: &mut Bloom, tx: &mut Tx| { let menu = tracks::menu(s, what, &opener); s.open_menu(menu, tx); }).detail(tracks::summary(app, what)).icon(icons::TUNE));
    }
    if app.can_with(&app.library.titles[what.title]).shuffle.season { items.push(Item::new(format!("Shuffle {}", if season.name.is_empty() { "season" } else { &season.name }), move |s: &mut Bloom, tx: &mut Tx| actions::shuffle(s, Pool::Season(what.title, on), tx)).icon(icons::SHUFFLE)); }
    Menu { title: format!("{} · {}", after::label(season.number, e), e.name), at, items, opener: opener.to_owned() }
}

pub fn page<'a>(app: &'a Bloom, u: &'a Ui, what: Target) -> Option<Staged<'a>> {
    let title = app.library.titles.get(what.title)?;
    let (season, e) = app.library.episode(what)?;
    let mut sections = Vec::new();
    if !app.reading.contains_key(&app.page) {
        sections.extend(super::chapters(app, u, e.id.tag(), what, &e.media, e.still.as_ref().or(title.backdrop.as_ref()), e.progress));
        let id = format!("season-of-{}", e.id);
        let place = season.id;
        sections.push(Section {
            rows: vec![Row::new(&id, season.episodes.iter().map(|e| key(what.title, e.id))).start(key(what.title, e.id))], height: page::shelf_h(&u.m, u.m.landscape_h()),
            build: Box::new(move || { let name = format!("{id}-track"); page::shelf_over(u, &id, &season.name, "", name.clone(), track(app, u, &name, what.title, place, season.episodes.len())) }),
        });
        sections.extend(super::people(app, u, e.id.tag(), &e.people));
    }
    let height = hero::height(&u.m, sections.first().map(|section| section.height));
    let read = super::is_long(u, &e.overview).then(|| Row::new(hero::READ, [hero::READ.to_owned()]));
    let art: Option<&Art> = title.backdrop.as_ref().or(e.still.as_ref());
    Some(Staged {
        id: title.id.tag(), art, sections,
        hero_rows: read.into_iter().chain([Row::new(ACTIONS, keys(app, what).into_iter().map(String::from))]).collect(),
        hero: Box::new(move || describe(app, u, what, height, Shown::Page)),
        // Over the season's shelf, it is the focused episode that is described.
        brief: Box::new(move |height| describe(app, u, focused(app).unwrap_or(what), height, Shown::Brief)),
    })
}

pub fn view(app: &Bloom, u: &Ui, what: Target) -> El { super::with_reading(app, u, page(app, u, what)) }

pub fn keys(app: &Bloom, what: Target) -> Vec<&'static str> {
    let started = app.library.episode(what).is_some_and(|(_, e)| e.progress > 0.0);
    [("ep-play", true), ("ep-start", started), ("ep-series", true), ("ep-watched", true), ("ep-tracks", tracks::any(app, what)), ("ep-more", true)].into_iter().filter_map(|(key, on)| on.then_some(key)).collect()
}

fn button(app: &Bloom, u: &Ui, what: Target, e: &Episode, key: &'static str) -> El {
    match key {
        "ep-play" => hero::labelled(u, key, Button::new(key, if e.progress > 0.0 { "Resume" } else { "Play" }).icon(icons::PLAY_ARROW).primary(), move |s, tx| actions::play(s, what, From::Resume, tx)),
        "ep-start" => hero::icon(app, u, key, icons::REPLAY, "Play from start", false, move |s, tx| actions::play(s, what, From::Start, tx)),
        "ep-series" => hero::labelled(u, key, Button::new(key, "All episodes").icon(icons::VIEW_LIST), move |s, tx| open_series(s, what, tx)),
        "ep-watched" => hero::icon(app, u, key, icons::CHECK, if e.watched { "Mark as unwatched" } else { "Mark as watched" }, e.watched, move |s, tx| flip_watched(s, what, tx)),
        "ep-tracks" => hero::icon(app, u, key, icons::TUNE, "Audio and subtitles", false, move |s, tx| { let menu = tracks::menu(s, what, "ep-tracks"); s.open_menu(menu, tx); }),
        _ => hero::icon(app, u, key, icons::MORE_HORIZ, "More", false, move |s, tx| { let menu = menu(s, what, At::Below("ep-more".into()), "ep-more"); s.open_menu(menu, tx); }),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown { Page, About, Brief }

/// A TV's description of the focused episode, in the series' hero.
pub fn about(app: &Bloom, u: &Ui, what: Target, height: f32) -> El { describe(app, u, what, height, Shown::About) }

fn describe(app: &Bloom, u: &Ui, what: Target, height: f32, shown: Shown) -> El {
    let Some((season, e)) = app.library.episode(what) else { return el() };
    let (m, title) = (&u.m, &app.library.titles[what.title]);
    let label = if season.number == 0 { "Special".to_owned() } else { format!("{}  ·  Episode {}", if season.name.is_empty() { format!("Season {}", season.number) } else { season.name.clone() }, e.number) };
    // Above other shelves there is no room for a logo.
    let logo = title.logo.as_ref().filter(|_| shown != Shown::Brief).and_then(Art::get).map(|_| title_name(u, title, m.logo_h * 0.45));
    // Without a logo the series is named in words.
    let eyebrow = if logo.is_some() { label } else { format!("{}  ·  {label}", title.name) };
    let name = col().gap(m.space_m).children(logo).child(u.display(e.name.as_str()).max_lines(2));
    let state = if e.watched { "Watched".to_owned() } else { String::new() };
    let score = if e.score.is_empty() { String::new() } else { format!("★ {}", e.score) };
    let chips = app.library.picked(what, app.config.version_preference()).map(|picked| picked.version.quality.clone()).unwrap_or_default();
    let status = if e.progress > 0.0 { [tracks::left(&e.length, e.progress), tracks::ends(&e.length, e.progress)].join("  ·  ") } else if shown == Shown::About { "Press Menu for details and more".into() } else { String::new() };
    let words = match shown {
        Shown::Page => hero::overview(app, u, &e.name, &e.overview, String::new(), super::lines(u)),
        Shown::About => u.prose(e.overview.as_str()).color(u.c.text.alpha(0.86)).max_lines(4),
        Shown::Brief => u.prose(e.overview.as_str()).color(u.c.text.alpha(0.86)).max_lines(2),
    };
    hero::Copy {
        key: match shown { Shown::Page => "title-hero", Shown::About => "episode-about", Shown::Brief => "title-brief" }, height, eyebrow, name, subtitle: "",
        facts: vec![e.length.clone(), date(&e.date), score, if e.progress > 0.0 { String::new() } else { tracks::ends(&e.length, 0.0) }, state],
        chips: if shown == Shown::Brief { Vec::new() } else { chips.iter().filter(|chip| !chip.is_empty()).map(|chip| u.chip(chip)).collect() }, credits: if m.is_desktop() { hero::credits(&app.library, &e.people) } else { String::new() },
        overview: (shown == Shown::Page || !e.overview.is_empty()).then_some(words), status: if shown == Shown::Brief { Default::default() } else { (e.progress, status) },
        actions: (shown == Shown::Page).then(|| hero::actions(u, keys(app, what).into_iter().map(|key| button(app, u, what, e, key)))),
    }.view(u)
}

/// "4 Jul 2018" from the server's own form, or whatever it sent.
fn date(iso: &str) -> String { iso.get(..10).and_then(|day| day.parse::<jiff::civil::Date>().ok()).map_or_else(|| iso.to_owned(), |day| day.strftime("%-d %b %Y").to_string()) }
