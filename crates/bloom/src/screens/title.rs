//! A movie's or series' own page: what it is, how to play it, and what goes with it. Episodes are in
//! [`episodes`], and have pages of their own.

pub mod episodes;
pub mod hero;

use super::actions::{self, From, Pool};
use super::{tracks, title_card, title_menu, title_name};
use crate::app::{Bloom, Page};
use crate::icons;
use crate::id::Id;
use crate::keys::{self, Key};
use crate::library::{Art, Detail, Kind, Media, Person, Target, Title, minutes, pixels};
use crate::nav::Row;
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::card::{Card, Shape};
use crate::ui::menu::{At, Menu};
use crate::ui::page::{self, Section, Staged};
use crate::ui::stretch;
use rune::{El, Tx, col, el};

/// What these pages remember while they are open.
#[derive(Default)]
pub struct State {
    cycle: Option<Cycle>,
    /// The episode that focus rests on, and when Bloom looks closer at it.
    resting: Option<(Target, Option<f64>)>,
    pub order: super::collection::Order,
}

/// The backdrop on screen, counted from the title's own, and when the next one is due.
struct Cycle { title: Id<Title>, shown: usize, due: f64 }

/// A page was opened anew, so it starts at Play again.
pub fn opened(s: &mut Bloom) {
    match s.page {
        Page::Title(at) => s.memory.forget(&actions_row(at)),
        Page::Episode(..) => s.memory.forget(episodes::ACTIONS),
        _ => {}
    }
}

/// Reads the files of an episode that focus rests on, so that its details are there and it starts at once.
fn look_ahead(s: &mut Bloom, clock: f64, tx: &mut Tx) {
    if !matches!(s.page, Page::Title(_)) || !s.on_page() { return; }
    let Some(what) = episodes::at_key(s, &s.focused) else { s.titles.resting = None; return };
    match s.titles.resting {
        Some((known, None)) if known == what => {}
        Some((known, Some(due))) if known == what => if clock >= due { s.titles.resting = Some((what, None)); crate::live::pages::files(s, what); },
        _ => { s.titles.resting = Some((what, Some(clock + REST))); tx.wake_at(clock + REST); }
    }
}

/// Seconds that focus stays on an episode before Bloom looks closer at it.
const REST: f64 = 0.3;

/// Shows the next backdrop when it is time, while nothing covers the page.
pub fn poll(s: &mut Bloom, clock: f64, tx: &mut Tx) -> bool {
    look_ahead(s, clock, tx);
    let Page::Title(at) = s.page else { s.titles.cycle = None; return false };
    let count = s.library.details.get(&at).map_or(0, |detail| detail.backdrops.len()) + 1;
    let moves = !s.calm.get() && s.config.ui_animations_enabled() && !s.sidebar.get().reduce_motion;
    if count < 2 || !moves { return s.titles.cycle.take().is_some_and(|cycle| cycle.shown > 0); }
    let every = f64::from(s.config.backdrop_rotation_interval().max(1000)) / 1000.0;
    let idle = s.on_page() && s.saver.is_none();
    let cycle = s.titles.cycle.get_or_insert(Cycle { title: at, shown: 0, due: clock + every });
    if cycle.title != at { *cycle = Cycle { title: at, shown: 0, due: clock + every }; }
    let turn = clock >= cycle.due;
    if turn {
        if idle { cycle.shown = (cycle.shown + 1) % count; }
        cycle.due = clock + every;
    }
    tx.wake_at(cycle.due);
    turn && idle
}

/// Where focus starts among a page's rows: past what is above its buttons or titles.
pub fn entry(rows: &[Row]) -> usize { rows.iter().position(|row| row.id != hero::READ && row.id != "collection-tools").unwrap_or(0) }

/// What the Menu key opens on these pages, unless a title's card has focus.
pub fn focused_menu(app: &Bloom) -> Option<Menu> {
    let (key, below) = (app.focused.as_str(), At::Below(app.focused.clone()));
    if key.starts_with("nav-") { return None; }
    if let Some(what) = episodes::at_key(app, key) { return Some(episodes::menu(app, what, below, key)); }
    match app.page {
        Page::Title(at) => {
            app.library.details.get(&at)?;
            match Key::read(key) {
                Key::PartOf(_, collection) => Some(super::collection::menu(app, collection, below, key)),
                // The other shelves with titles have a menu for each.
                Key::Card(..) => None,
                _ => Some(title_menu(app, at, below, key)),
            }
        }
        Page::Episode(title, season, episode) => Some(episodes::menu(app, Target { title, episode: Some((season, episode)) }, below, key)),
        _ => None,
    }
}

fn stage<'a>(app: &'a Bloom, at: Id<Title>, title: &'a Title, detail: Option<&'a Detail>) -> (&'a str, Option<&'a Art>) {
    let shown = app.titles.cycle.as_ref().filter(|cycle| cycle.title == at).map_or(0, |cycle| cycle.shown);
    let other = shown.checked_sub(1).and_then(|at| detail?.backdrops.get(at));
    other.map_or((title.id.tag(), title.backdrop.as_ref()), |backdrop| (backdrop.id.as_str(), Some(&backdrop.art)))
}

fn actions_row(at: Id<Title>) -> String { format!("title-{at}") }

/// A shelf of titles on the page of `at`.
pub fn shelf_id(name: &str, at: Id<Title>) -> String { format!("{name}-{at}") }

pub fn page<'a>(app: &'a Bloom, u: &'a Ui, at: Id<Title>) -> Option<Staged<'a>> {
    let title = app.library.titles.get(at)?;
    let detail = app.library.details.get(&at);
    // While the rest is on its way, what the card knew is enough to start playback.
    let ready = detail.filter(|_| !app.reading.contains_key(&app.page));
    let mut sections = Vec::new();
    if let Some(detail) = ready {
        if let Some(seasons) = episodes::section(app, u, title, detail) { sections.push(seasons); } else if let Some(reading) = &detail.no_seasons { sections.push(episodes::unread(u, at, reading)); }
        let movie = Target::movie(at);
        sections.extend(chapters(app, u, at.tag(), movie, &detail.media, title.backdrop.as_ref(), title.progress));
        if !detail.extras.is_empty() {
            sections.push(shelf(app, u, format!("extras-{}", title.id), "Extras".into(), String::new(), detail.extras.len(), u.m.landscape_h(), move |i, key| {
                let extra = &detail.extras[i];
                // The kind is left out where it already is the name.
                let kind = if extra.name.is_empty() { "" } else { extra.kind.label() };
                let time = if extra.seconds > 0.0 { super::player::time(extra.seconds) } else { String::new() };
                let line = [kind, &time].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                still_card(app, u, key, extra.title(), &line, extra.still.as_ref().or(title.backdrop.as_ref()), move |s, tx| actions::play_extra(s, at, i, tx))
            }));
        }
        sections.extend(people(app, u, at.tag(), &detail.people));
        if !detail.collections.is_empty() {
            let (heading, count) = match detail.collections[..] {
                [only] => (format!("Part of {}", app.library.collections[only].name), String::new()),
                _ => ("Collections".to_owned(), detail.collections.len().to_string()),
            };
            let (id, key) = (shelf_id("collections", at), move |&one: &Id<_>| Key::PartOf(at, one).to_string());
            sections.push(Section {
                rows: vec![Row::new(&id, detail.collections.iter().map(key))], height: page::shelf_h(&u.m, u.m.poster_h() + u.m.caption_h),
                build: Box::new(move || page::shelf(u, app, &id, &heading, &count, detail.collections.iter().map(|one| super::collection::card(app, u, key(one), *one)).collect())),
            });
        }
        for (id, heading, list) in [("similar", "Recommended from your library", &detail.similar), ("ask", "More to request", &detail.requests)] {
            if list.is_empty() { continue; }
            let id = shelf_id(id, at);
            let key = { let id = id.clone(); move |&item: &Id<Title>| keys::card(&id, item) };
            sections.push(Section {
                rows: vec![Row::new(&id, list.iter().map(&key))], height: page::shelf_h(&u.m, u.m.poster_h() + u.m.caption_h),
                build: Box::new(move || page::shelf(u, app, &id, heading, "", list.iter().map(|item| title_card(app, u, key(item), *item, false, None)).collect())),
            });
        }
    }
    let height = hero::height(&u.m, sections.first().map(|section| section.height));
    let read = is_long(u, &title.overview).then(|| Row::new(hero::READ, [hero::READ.to_owned()]));
    let (id, art) = stage(app, at, title, detail);
    Some(Staged {
        id, art, sections,
        hero_rows: read.into_iter().chain([Row::new(actions_row(at), keys(app, at).into_iter().map(String::from))]).collect(),
        hero: Box::new(move || match episodes::focused(app).filter(|_| !u.m.is_desktop()) {
            // A TV describes the focused episode where the series was described.
            Some(what) => episodes::about(app, u, what, height),
            None => describe(app, u, at, title, detail, height, true),
        }),
        brief: Box::new(move |height| describe(app, u, at, title, detail, height, false)),
    })
}

pub fn view(app: &Bloom, u: &Ui, at: Id<Title>) -> El { with_reading(app, u, page(app, u, at)) }

/// The page, or what stands in for it until its details have arrived.
fn with_reading(app: &Bloom, u: &Ui, staged: Option<Staged>) -> El {
    let Some(staged) = staged else { return el() };
    let waiting = page::waiting(app, u, "Loading details…", "Couldn't load this title");
    match (app.reading.get(&app.page), waiting) {
        (Some(page::Reading::Failed(_)), Some(message)) => page::plain(u, None, el(), message),
        (_, Some(message)) => el().w_full().h_full().child(staged.view(app, u)).child(el().pin(Some(0.0), None, Some(0.0), Some(0.0)).h(u.m.window.1 * 0.36).child(message)),
        _ => staged.view(app, u),
    }
}

fn is_long(u: &Ui, text: &str) -> bool { hero::is_long(text, lines(u)) }
fn lines(u: &Ui) -> usize { if u.m.is_desktop() { 3 } else { 2 } }

/// The hero's buttons. What is not here is in More, where a TV has most of it.
pub fn keys(app: &Bloom, at: Id<Title>) -> Vec<&'static str> {
    let (title, detail, desktop) = (&app.library.titles[at], app.library.details.get(&at), app.is_desktop());
    let series = title.kind == Kind::Series;
    let any = [
        ("title-play", true), ("title-start", started(app, at) > 0.0), ("title-trailer", detail.is_some_and(|detail| detail.trailer().is_some())),
        ("title-shuffle", series && app.can_with(title).shuffle.series && detail.is_some_and(|detail| !detail.seasons.is_empty())), ("title-watched", desktop || !series), ("title-favorite", desktop), ("title-list", app.can_with(title).watchlist),
        ("title-tracks", !series && tracks::any(app, Target::movie(at))), ("title-more", true),
    ];
    any.into_iter().filter_map(|(key, on)| on.then_some(key)).collect()
}

/// How far along what Play plays is.
pub fn started(app: &Bloom, at: Id<Title>) -> f32 {
    let what = Target::of(&app.library, at);
    app.library.episode(what).map_or(app.library.titles[at].progress, |(_, episode)| episode.progress)
}

/// "Resume S1 E4".
pub fn play_label(app: &Bloom, at: Id<Title>) -> String {
    let verb = if started(app, at) > 0.0 { "Resume" } else { "Play" };
    match app.library.episode(Target::of(&app.library, at)) { Some((season, episode)) => format!("{verb} {}", super::after::label(season.number, episode)), None => verb.into() }
}

fn button(app: &Bloom, u: &Ui, at: Id<Title>, key: &'static str) -> El {
    let title = &app.library.titles[at];
    let play = move |from: From| move |s: &mut Bloom, tx: &mut Tx| { let what = Target::of(&s.library, at); actions::play(s, what, from, tx); };
    let icon = |glyph: &str, label: &str, on: bool, run: fn(&mut Bloom, Id<Title>, &mut Tx)| hero::icon(app, u, key, glyph, label, on, move |s, tx| run(s, at, tx));
    match key {
        "title-play" => hero::labelled(u, key, Button::new(key, &play_label(app, at)).icon(icons::PLAY_ARROW).primary(), play(From::Resume)),
        "title-start" => hero::icon(app, u, key, icons::REPLAY, "Play from start", false, play(From::Start)),
        "title-trailer" => hero::labelled(u, key, Button::new(key, "Trailer").icon(icons::MOVIE), move |s, tx| {
            if let Some(trailer) = s.library.details.get(&at).and_then(Detail::trailer) { actions::play_extra(s, at, trailer, tx); }
        }),
        "title-shuffle" => icon(icons::SHUFFLE, "Shuffle all episodes", false, |s, at, tx| actions::shuffle(s, Pool::Series(at), tx)),
        "title-watched" => icon(icons::CHECK, if title.watched { "Mark as unwatched" } else { "Mark as watched" }, title.watched, |s, at, tx| { let on = !s.library.titles[at].watched; actions::set_watched(s, at, on, tx); }),
        "title-favorite" => icon(if title.favorite { icons::FAVORITE } else { icons::FAVORITE_BORDER }, if title.favorite { "Remove from favorites" } else { "Add to favorites" }, title.favorite, |s, at, tx| { let on = !s.library.titles[at].favorite; actions::set_favorite(s, at, on, tx); }),
        "title-list" => icon(if title.in_watchlist { icons::BOOKMARK } else { icons::BOOKMARK_BORDER }, if title.in_watchlist { "Remove from watchlist" } else { "Add to watchlist" }, title.in_watchlist, |s, at, tx| { let on = !s.library.titles[at].in_watchlist; actions::set_watchlist(s, at, on, tx); }),
        "title-tracks" => icon(icons::TUNE, "Audio and subtitles", false, |s, at, tx| { let menu = tracks::menu(s, Target::movie(at), "title-tracks"); s.open_menu(menu, tx); }),
        _ => icon(icons::MORE_HORIZ, "More", false, |s, at, tx| { let menu = title_menu(s, at, At::Below("title-more".into()), "title-more"); s.open_menu(menu, tx); }),
    }
}

/// The title in words, with its buttons or, above other shelves, without.
fn describe(app: &Bloom, u: &Ui, at: Id<Title>, t: &Title, detail: Option<&Detail>, height: f32, whole: bool) -> El {
    let m = &u.m;
    let what = Target::of(&app.library, at);
    let next = app.library.episode(what);
    let (progress, length) = next.map_or((t.progress, t.length.as_str()), |(_, episode)| (episode.progress, episode.length.as_str()));
    let ends = tracks::ends(length, progress);
    let mut facts = vec![t.years.clone(), t.rating.clone()];
    match detail.map(|detail| &detail.seasons).filter(|seasons| !seasons.is_empty()) {
        Some(seasons) => {
            let (seasons, episodes) = seasons.iter().filter(|season| season.number > 0).fold((0, 0), |(n, all), season| (n + 1, all + season.episodes.len()));
            facts.push(format!("{} · {}", many(seasons, "season"), many(episodes, "episode")));
        }
        None => facts.extend([t.length.clone(), if progress > 0.0 { String::new() } else { ends.clone() }]),
    }
    let mut status = Vec::new();
    if let Some((_, episode)) = next { status.push(episode.name.clone()); }
    if progress > 0.0 { status.push(tracks::left(length, progress)); }
    if progress > 0.0 || next.is_some() { status.push(ends); }
    status.retain(|part| !part.is_empty());

    let genres = detail.map(|d| d.genres.iter().take(3).cloned().collect::<Vec<_>>().join("  ·  ")).filter(|g| !g.is_empty());
    let kind = if t.kind == Kind::Movie { "Movie" } else { "Series" };
    let tagline = detail.map_or("", |detail| detail.tagline.as_str());
    let words = (whole || !t.overview.is_empty()).then(|| if whole { hero::overview(app, u, &t.name, &t.overview, hero::footnotes(&app.library, detail), lines(u)) } else { u.prose(t.overview.as_str()).color(u.c.text.alpha(0.86)).max_lines(2) });
    hero::Copy {
        key: if whole { "title-hero" } else { "title-brief" }, height, eyebrow: if whole { genres.unwrap_or_else(|| kind.into()) } else { String::new() }, name: title_name(u, t, m.logo_h * if whole { 0.8 } else { 0.6 }),
        // On a TV the tagline waits in the full description, unless there is room.
        subtitle: if whole && (m.is_desktop() || !hero::is_long(&t.overview, 1)) { tagline } else { "" },
        facts, chips: chips(app, u, t, detail, what), credits: if whole { detail.map(|detail| hero::credits(&app.library, &detail.people)).unwrap_or_default() } else { String::new() }, overview: words,
        status: if whole { (progress, status.join("  ·  ")) } else { Default::default() },
        actions: whole.then(|| hero::actions(u, keys(app, at).into_iter().map(|key| button(app, u, at, key)))),
    }.view(u)
}

pub fn many(n: usize, what: &str) -> String { if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") } }

/// What is new, how good it is, and the quality of the file that would play.
fn chips(app: &Bloom, u: &Ui, t: &Title, detail: Option<&Detail>, what: Target) -> Vec<El> {
    let mut chips: Vec<El> = detail.filter(|detail| !detail.airs.is_empty()).map(|detail| u.chip(&detail.airs)).into_iter().collect();
    // The title's own star is one of the server's scores, where it lists them.
    if detail.is_none_or(|detail| detail.scores.is_empty()) && !t.score.is_empty() { chips.push(u.chip(&format!("★ {}", t.score))); }
    chips.extend(detail.into_iter().flat_map(Detail::all_scores).map(|score| score.view(u)));

    let quality = app.library.picked(what, app.config.version_preference()).map_or(&t.quality, |picked| &picked.version.quality);
    chips.extend(quality.iter().map(|quality| u.chip(quality)));
    chips
}

/// A shelf whose cards are known by their place.
fn shelf<'a>(app: &'a Bloom, u: &'a Ui, id: String, heading: String, detail: String, count: usize, card_h: f32, card: impl Fn(usize, String) -> El + 'a) -> Section<'a> {
    let key = { let id = id.clone(); move |i: usize| format!("{id}-{i}") };
    Section {
        rows: vec![Row::new(&id, (0..count).map(&key))], height: page::shelf_h(&u.m, card_h),
        build: Box::new(move || page::shelf(u, app, &id, &heading, &detail, (0..count).map(|i| card(i, key(i))).collect())),
    }
}

fn still_card(app: &Bloom, u: &Ui, key: String, name: &str, line: &str, art: Option<&Art>, run: impl Fn(&mut Bloom, &mut Tx) + 'static) -> El {
    let mut card = Card::new(u, key.clone(), Shape::Landscape, name, line);
    (card.art, card.focused) = (art.and_then(Art::get).map(|(pixels, _)| pixels), app.focused == key);
    card.build(u, run, move |s: &mut Bloom, on, _| s.on_focus(&key, on), None)
}

/// Chapters as pictures, or as a line of names where the file has none. Each plays from there.
fn chapters<'a>(app: &'a Bloom, u: &'a Ui, id: &str, what: Target, media: &'a Media, fallback: Option<&'a Art>, progress: f32) -> Option<Section<'a>> {
    if media.chapters.is_empty() { return None; }
    let id = format!("chapters-{id}");
    let length = app.library.episode(what).map_or(app.library.titles[what.title].length.as_str(), |(_, episode)| episode.length.as_str());
    let position = minutes(length).map_or(0.0, |minutes| f64::from(minutes) * 60.0 * f64::from(progress));
    let now = media.chapters.iter().rposition(|chapter| chapter.start <= position).unwrap_or(0);
    let run = move |start: f64| move |s: &mut Bloom, tx: &mut Tx| actions::play(s, what, From::At(start), tx);
    let mut section = if media.chapters.iter().any(|chapter| chapter.still.is_some()) {
        shelf(app, u, id.clone(), "Chapters".into(), String::new(), media.chapters.len(), u.m.landscape_h(), move |i, key| {
            let chapter = &media.chapters[i];
            still_card(app, u, key, &chapter_name(i, &chapter.name), &super::player::time(chapter.start), chapter.still.as_ref().or(fallback), run(chapter.start))
        })
    } else {
        shelf(app, u, id.clone(), "Chapters".into(), String::new(), media.chapters.len(), u.m.button_l, move |i, key| {
            let chapter = &media.chapters[i];
            let watched = key.clone();
            Button::new(key, &format!("{}  {}", super::player::time(chapter.start), chapter_name(i, &chapter.name))).height(u.m.button_l).build(u, run(chapter.start)).on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watched, on))
        })
    };
    // Someone halfway through starts looking there.
    section.rows = section.rows.into_iter().map(|row| row.start(format!("{id}-{now}"))).collect();
    Some(section)
}

fn chapter_name(at: usize, name: &str) -> String { if name.is_empty() { format!("Chapter {}", at + 1) } else { name.to_owned() } }

fn people<'a>(app: &'a Bloom, u: &'a Ui, id: &str, people: &'a [(Id<Person>, String)]) -> Option<Section<'a>> {
    (!people.is_empty()).then(|| shelf(app, u, format!("people-{id}"), "Cast & crew".into(), String::new(), people.len(), person_w(u) + u.m.caption_h, move |i, key| person_card(app, u, key, people[i].0, &people[i].1)))
}

pub fn person_w(u: &Ui) -> f32 { (u.m.poster_w * 0.72).round() }

/// A face and a name. Opens that person's page.
pub fn person_card(app: &Bloom, u: &Ui, key: String, at: Id<Person>, role: &str) -> El {
    let person = &app.library.people[at];
    let (c, m) = (&u.c, &u.m);
    let (size, focused) = (person_w(u), app.focused == key);
    let initials: String = person.name.split_whitespace().filter_map(|word| word.chars().next()).take(2).collect();
    let mut photo = el().key("photo").size(size, size).radius(size / 2.0);
    photo = match pixels(&person.photo) {
        Some(image) => photo.child(stretch::artwork(image, size / 2.0, c.border)),
        None => photo.fill(c.placeholder).border(1.0, c.border).group_border(c.border_strong).center().child(u.title(initials).color(c.text_3)),
    };
    photo = u.ring(photo, size / 2.0).focus_ring_for(key.clone(), m.ring_w, m.ring_gap, c.ring);
    if focused { photo = photo.scale(m.focus_scale).raise(); }
    if u.animate { photo = photo.motion(rune::Spring::new(0.22, 0.0)); }
    let watch = key.clone();
    let line = |e: El| e.truncate().w_full().align(rune::Align::Center);
    col().key(key).role("button").label(if role.is_empty() { person.name.clone() } else { format!("{}, {role}", person.name) }).w(size).hover_group().focusable(true).no_focus_ring().press_on_return()
        .cursor(rune::Cursor::Pointer).on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(&watch, on)).on_press_tx(move |s: &mut Bloom, tx: &mut Tx| s.open(Page::Person(at), tx)).child(photo)
        .child(col().w_full().h(m.caption_h).pt(m.space_m).gap(4.0)
            .child(line(u.small(person.name.as_str()).color(if focused { c.text } else { c.text.alpha(0.88) }))).child(line(u.caption(role))))
}
