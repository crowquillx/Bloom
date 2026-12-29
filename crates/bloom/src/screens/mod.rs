//! One module per page. Each lists its rows for the arrows and draws itself for both layouts.

pub mod account;
pub mod actions;
pub mod after;
pub mod collection;
pub mod discover;
pub mod grid;
pub mod home;
pub mod libraries;
pub mod onboarding;
pub mod person;
pub mod player;
pub mod request;
pub mod saver;
pub mod search;
pub mod session;
pub mod settings;
pub mod spaces;
pub mod title;
pub mod tracks;
pub mod upcoming;

use crate::app::{Bloom, Page};
use crate::icons;
use crate::library::{Art, Kind, Target, Title, pixels};
use crate::ui::Ui;
use crate::ui::card::{Card, Shape};
use crate::ui::menu::{At, Item, Menu};
use rune::{El, PointerPress, SurfaceFit, Tx, el, row};

/// The title's logo, or its name when it has none.
pub fn title_name(u: &Ui, t: &Title, max_h: f32) -> El {
    let Some((logo, (w, h))) = t.logo.as_ref().and_then(Art::get) else { return u.hero(t.name.as_str()) };
    let scale = (max_h / h).min(u.m.hero_copy_w * 0.62 / w);
    el().role("img").label(t.name.as_str()).size((w * scale).round(), (h * scale).round()).pixels_fit(logo, SurfaceFit::Fill)
}

pub fn facts(t: &Title) -> Vec<String> { vec![t.years.clone(), t.rating.clone(), t.length.clone()] }

pub fn chips(u: &Ui, t: &Title) -> El {
    row().gap(u.m.space_s).children((!t.score.is_empty()).then(|| u.chip(&format!("★ {}", t.score)))).children(t.quality.iter().map(|quality| u.chip(quality)))
}

pub fn progress(u: &Ui, at: f32) -> El {
    let m = &u.m;
    el().w(m.px(if m.is_desktop() { 140.0 } else { 260.0 })).h(m.progress_h).radius(m.progress_h).fill(u.c.track)
        .child(el().h_full().w_frac(at).radius(m.progress_h).fill(u.c.indicator))
}

/// The title whose card on this page has the key. A card is named after its shelf and its title's
/// id, and only this page's cards count: elsewhere another server may use the same id.
pub fn title_of(app: &Bloom, key: &str) -> Option<usize> {
    let find = |shelf: &str, items: &[usize]| {
        let id = key.strip_prefix(shelf)?.strip_prefix('-')?;
        items.iter().copied().find(|&at| app.library.titles[at].id == id)
    };
    match app.page {
        Page::Home => app.library.rows.iter().find_map(|row| find(&row.id, &row.items)),
        Page::Movies | Page::Series | Page::Library(_) | Page::Combined(_) => grid::title_at(app, key).or_else(|| grid::shelved(app).find_map(|(shelf, items)| find(&shelf, items))),
        Page::Title(at) => {
            let (id, detail) = (&app.library.titles[at].id, app.library.details.get(&at)?);
            find(&format!("similar-{id}"), &detail.similar).or_else(|| find(&format!("ask-{id}"), &detail.requests))
        }
        Page::Collection(at) => find("in-collection", &app.library.collections.get(at)?.items),
        Page::Person(at) => ["person-movies", "person-shows"].into_iter().find_map(|shelf| find(shelf, &app.library.people[at].titles)),
        Page::Search => search::titles(app).iter().find_map(|(shelf, items)| find(&format!("search-{shelf}"), items)),
        Page::Discover => app.library.discover.iter().find_map(|shelf| find(&format!("discover-{}", shelf.id), &shelf.items)),
        Page::Browse(shelf, brand) => find("browse", &discover::browsing(app, shelf, brand)),
        Page::After => app.after.as_ref().and_then(|after| find("after-similar", &after::similar_to(app, after))),
        Page::Upcoming | Page::Episode(..) | Page::History | Page::Devices | Page::Taste | Page::Settings | Page::Player => None,
    }
}

/// A title on any shelf or grid. It opens its page, and its menu has the same actions everywhere.
pub fn title_card(app: &Bloom, u: &Ui, key: String, item: usize, landscape: bool, width: Option<f32>) -> El {
    card_with(app, u, key, item, landscape, width, None)
}

/// The same with a line of its own under the title.
pub fn card_with(app: &Bloom, u: &Ui, key: String, item: usize, landscape: bool, width: Option<f32>, line: Option<String>) -> El {
    let t = &app.library.titles[item];
    let subtitle = line.unwrap_or_else(|| match (landscape, t.progress > 0.0, t.episode.split(" · ").next()) {
        (true, true, Some(ep)) if !ep.is_empty() => format!("{ep} · {}", t.left),
        (true, true, _) => t.left.clone(),
        (true, false, _) => t.episode.clone(),
        // Something new of a series.
        _ if t.is_part() => t.episode.clone(),
        _ => match &t.offer { Some(offer) if !offer.status.is_empty() => format!("{} · {}", t.years, offer.status), _ => t.years.clone() },
    });
    let mut card = Card::new(u, key.clone(), if landscape { Shape::Landscape } else { Shape::Poster }, &t.name, &subtitle);
    card.art = if landscape { pixels(&t.still).or_else(|| pixels(&t.backdrop)) } else { pixels(&t.poster) };
    card.focused = app.focused == key;
    card.missing = t.offer.is_some();
    if t.kind == Kind::Series { card.placeholder = icons::TV_SHOWS; }
    if let Some(width) = width { card.width = width; }
    // Where titles of several servers stand side by side.
    if matches!(app.page, Page::Home | Page::Search) && let Some(source) = app.sources.get(&t.connection) { card.source = source; }
    if !landscape && app.badges.enabled && let Some(item) = &t.item { card.badges = app.badges.badges_for(item); }
    if !landscape { (card.unwatched, card.watched) = (t.unwatched, t.watched); }
    // How far a series is, its count tells.
    if landscape || t.kind == Kind::Movie { card.progress = t.progress; }
    let follow = !u.m.is_desktop() && app.page == Page::Home && (app.config.hero_backdrop_sync_enabled() || app.featured.is_empty());
    let spot = app.page == Page::Discover;
    let opener = key.clone();
    // The menu is about titles that can be played.
    let owned = t.offer.is_none();
    card.build(u, move |s: &mut Bloom, tx| s.open_title(item, tx), move |s: &mut Bloom, on, _| {
        s.on_focus(&key, on);
        // On a TV the stage follows the card, so the couch sees what it is about.
        if on && follow { s.hero = item; }
        if on && spot { s.spot = Some(item); }
    }, owned.then(|| -> Box<dyn Fn(&mut Bloom, PointerPress, &mut Tx)> { Box::new(move |s: &mut Bloom, at: PointerPress, tx: &mut Tx| {
        let at = At::Pointer(at.x, at.y);
        let menu = if s.page == Page::History { account::history_menu(s, &opener, At::Pointer(0.0, 0.0)).map(|menu| Menu { at, ..menu }).unwrap_or_else(|| title_menu(s, item, At::Below(opener.clone()), &opener)) } else { title_menu(s, item, at, &opener) };
        s.open_menu(menu, tx);
    }) }))
}

/// Everything a title can do, for the card menu and the title page's More button. On its own page,
/// what the hero's buttons do is left out.
pub fn title_menu(app: &Bloom, item: usize, at: At, opener: &str) -> Menu {
    let t = &app.library.titles[item];
    let shown = if app.page == Page::Title(item) { title::keys(app, item) } else { Vec::new() };
    let what = Target::of(&app.library, item);
    let movie = what.episode.is_none();
    let started = title::started(app, item) > 0.0 || t.progress > 0.0;
    let mut items = Vec::new();
    let mut add = |button: &str, on: bool, item: Item| if on && !shown.contains(&button) { items.push(item); };
    add("title-play", true, Item::new(if started { "Resume" } else { "Play" }, move |s: &mut Bloom, tx: &mut Tx| s.play(item, tx)).icon(icons::PLAY_ARROW));
    add("title-start", started, Item::new("Play from start", move |s: &mut Bloom, tx: &mut Tx| { let what = Target::of(&s.library, item); actions::play(s, what, actions::From::Start, tx); }).icon(icons::REPLAY));
    add("title-shuffle", t.kind == Kind::Series && !movie && app.can_with(t).shuffle.series, Item::new("Shuffle all episodes", move |s: &mut Bloom, tx: &mut Tx| actions::shuffle(s, actions::Pool::Series(item), tx)).icon(icons::SHUFFLE));
    add("", app.page != Page::Title(item), Item::new(if t.is_part() { "Go to series" } else { "Details" }, move |s: &mut Bloom, tx: &mut Tx| s.open_series(item, tx)).icon(icons::INFO));
    let (watched, favorite, listed, hidden) = (t.watched, t.favorite, t.in_watchlist, t.not_interested);
    add("title-watched", true, Item::new(if watched { "Mark as unwatched" } else { "Mark as watched" }, move |s: &mut Bloom, tx: &mut Tx| actions::set_watched(s, item, !watched, tx)).icon(icons::CHECK));
    // The rest is kept for movies and series, not for their episodes.
    let (whole, can) = (!t.is_part(), app.can_with(t));
    add("title-favorite", whole, Item::new(if favorite { "Remove from favorites" } else { "Add to favorites" }, move |s: &mut Bloom, tx: &mut Tx| actions::set_favorite(s, item, !favorite, tx)).icon(if favorite { icons::FAVORITE } else { icons::FAVORITE_BORDER }));
    add("title-list", whole && can.watchlist, Item::new(if listed { "Remove from watchlist" } else { "Add to watchlist" }, move |s: &mut Bloom, tx: &mut Tx| actions::set_watchlist(s, item, !listed, tx)).icon(if listed { icons::BOOKMARK } else { icons::BOOKMARK_BORDER }));
    add("", whole && can.rate, Item::new(crate::ui::rating::said(app, item).unwrap_or_else(|| "Rate…".into()), {
        let opener = opener.to_owned();
        move |s: &mut Bloom, tx: &mut Tx| s.open_dialog(crate::ui::dialog::Dialog::rating(item, &opener), tx)
    }).icon(icons::STAR));
    add("", whole && can.not_interested, Item::new(if hidden { "Interested again" } else { "Not interested" }, move |s: &mut Bloom, tx: &mut Tx| actions::set_interested(s, item, hidden, tx)).icon(if hidden { icons::VISIBILITY } else { icons::VISIBILITY_OFF }));
    add("title-tracks", movie && tracks::any(app, what), Item::new("Audio and subtitles", {
        let opener = opener.to_owned();
        move |s: &mut Bloom, tx: &mut Tx| { let menu = tracks::menu(s, Target { title: item, episode: None }, &opener); s.open_menu(menu, tx); }
    }).detail(tracks::summary(app, what)).icon(icons::TUNE));
    // Something to set up once, so only on the series' own page.
    add("", t.kind == Kind::Series && app.page == Page::Title(item), Item::new("Player profile", {
        let opener = opener.to_owned();
        move |s: &mut Bloom, tx: &mut Tx| { let menu = profile_menu(s, item, &opener); s.open_menu(menu, tx); }
    }).detail(app.config.series_mpv_profile(&t.id).unwrap_or_else(|| "Default".into())).icon(icons::SETTINGS));
    items.extend(home::extras(app, item, opener));
    Menu { title: t.name.clone(), at, items, opener: opener.to_owned() }
}

/// Which of the mpv profiles a series plays with.
fn profile_menu(app: &Bloom, title: usize, opener: &str) -> Menu {
    let now = app.config.series_mpv_profile(&app.library.titles[title].id);
    let items = std::iter::once(Item::new("Default", move |s: &mut Bloom, tx: &mut Tx| actions::set_player_profile(s, title, None, tx)).detail("From the library or the settings").checked(now.is_none()))
        .chain(app.config.mpv_profile_names().into_iter().map(|name| {
            let on = now.as_ref() == Some(&name);
            Item::new(name.clone(), move |s: &mut Bloom, tx: &mut Tx| actions::set_player_profile(s, title, Some(&name), tx)).checked(on)
        })).collect();
    Menu { title: "Player profile".into(), at: At::Below(opener.to_owned()), items, opener: opener.to_owned() }
}
