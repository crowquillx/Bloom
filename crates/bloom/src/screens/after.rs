//! What follows playback: the next episode with its countdown, the end of a series, and a movie
//! that was just watched.

use super::{actions, chips, facts, title_card, title_name};
use crate::app::{Bloom, Page};
use crate::icons;
use crate::library::{Detail, Episode, Kind, Library, Target, Title, pixels};
use crate::live::{convert, engine};
use crate::nav::Row;
use crate::ui::Ui;
use crate::ui::button::Button;
use crate::ui::card::{Card, Shape};
use crate::ui::page::{self, Section, Staged};
use crate::ui::rating;
use bloom_models::MediaItem;
use rune::{El, Tx, col, el, row};

pub enum Ending { Next(Box<Next>), CaughtUp, Movie }

/// What plays next: an episode, or a movie a shuffle picked.
pub struct Next {
    /// "S1 E2"; empty for a movie.
    pub label: String,
    pub episode: Episode,
    /// How the player knows it.
    pub item: Option<MediaItem>,
}

impl Next {
    pub fn of(library: &mut Library, item: MediaItem) -> Self {
        let season = u32::try_from(item.parent_index_number.unwrap_or(0)).unwrap_or(0);
        let episode = convert::episode(library, &item);
        Self { label: if item.is_episode() { label(season, &episode) } else { String::new() }, episode, item: Some(item) }
    }

    pub fn at(detail: &Detail, season: usize, episode: usize) -> Option<Self> {
        let season = detail.seasons.get(season)?;
        let episode = season.episodes.get(episode)?.clone();
        Some(Self { label: label(season.number, &episode), item: episode.item.as_deref().cloned(), episode })
    }

    fn is_movie(&self) -> bool { self.label.is_empty() }
}

pub struct After {
    pub title: usize,
    pub what: Ending,
    /// The next episode is a shuffle's pick.
    pub shuffle: bool,
    /// Several episodes played by themselves, so nothing starts until someone answers.
    pub asks: bool,
    /// When the next episode starts by itself, on the frame clock, and how long that takes.
    pub counting: Option<(f64, u32)>,
    /// The playback that a movie's end belongs to.
    pub attempt: Option<u64>,
}

/// Opens the right screen for `title`, whose playback just ended.
pub fn open(s: &mut Bloom, title: usize, asks: bool, tx: &mut Tx) {
    let next = s.library.details.get(&title).and_then(|detail| { let (season, episode) = detail.next_at()?; Next::at(detail, season, episode) });
    let what = match next { _ if s.library.titles[title].kind == Kind::Movie => Ending::Movie, Some(next) => Ending::Next(Box::new(next)), None => Ending::CaughtUp };
    let seconds = u32::try_from(s.config.autoplay_countdown_seconds()).unwrap_or(10);
    let counts = matches!(what, Ending::Next(_)) && s.config.autoplay_next_episode() && !asks;
    show(s, After { title, what, shuffle: false, asks, attempt: None, counting: counts.then(|| (tx.clock() + f64::from(seconds), seconds)) }, tx);
}

pub fn show(s: &mut Bloom, after: After, tx: &mut Tx) {
    if after.counting.is_some() { tx.wake_at(tx.clock() + 1.0); }
    let title = after.title;
    // This page opens by itself, often under a finger that is skipping ahead.
    s.ignore_confirm_until = tx.clock() + 0.6;
    s.after = Some(after);
    (s.menu, s.dialog, s.player) = (None, None, None);
    // Back leads to where playback was started from, not to the player.
    if matches!(s.page, Page::Player | Page::After) { s.page = Page::After; s.enter_page(tx); } else { s.open(Page::After, tx); }
    // Its episodes and what to watch then.
    if s.live.is_some() { crate::live::pages::after(s, title); }
}

/// Seconds until the next episode, rounded up.
fn left(app: &Bloom) -> Option<u32> { app.after.as_ref()?.counting.map(|(end, _)| (end - app.clock).max(0.0).ceil() as u32) }

pub fn poll(s: &mut Bloom, clock: f64, tx: &mut Tx) -> bool {
    let Some((end, _)) = s.after.as_ref().and_then(|after| after.counting) else { return false };
    if clock < end { tx.wake_at((clock + 1.0).min(end)); return true; }
    play(s, true, tx);
    true
}

/// Someone looks around, so nothing starts by itself any more.
fn stop_counting(s: &mut Bloom) { if let Some(after) = &mut s.after { after.counting = None; } }

fn play(s: &mut Bloom, by_itself: bool, tx: &mut Tx) {
    let Some(After { title, what: Ending::Next(next), shuffle, .. }) = s.after.take() else { return };
    if s.restore().is_none() { s.page = Page::Home; }
    if s.live.is_some() && let Some(item) = &next.item { return engine::play_next(s, title, item, shuffle, by_itself, tx); }
    // Up Next goes on with the version that played, so nothing is asked.
    let what = find(&s.library, title, &next.episode.id).map_or_else(|| Target::of(&s.library, title), |place| Target { title, episode: Some(place) });
    actions::start(s, what, actions::From::Resume, None, tx);
}

/// Another episode than the one that is next.
fn play_other(s: &mut Bloom, title: usize, id: &str, tx: &mut Tx) {
    if matches!(&s.after, Some(After { what: Ending::Next(next), .. }) if next.episode.id == id) { return play(s, false, tx); }
    let Some(place) = find(&s.library, title, id) else { return };
    left_behind(s);
    if s.restore().is_none() { s.page = Page::Home; }
    actions::play(s, Target { title, episode: Some(place) }, actions::From::Resume, tx);
}

fn find(library: &Library, title: usize, id: &str) -> Option<(usize, usize)> {
    library.details.get(&title)?.seasons.iter().enumerate().find_map(|(season, list)| Some((season, list.episodes.iter().position(|episode| episode.id == id)?)))
}

/// Nothing follows this playback any more.
pub fn left_behind(s: &mut Bloom) { if let Some(after) = s.after.take() { engine::after_left(s, after.attempt); } }

pub fn leave(s: &mut Bloom, home: bool, tx: &mut Tx) {
    left_behind(s);
    if home { s.back.clear(); s.page = Page::Home; s.enter_page(tx); } else { s.go_back(tx); }
}

/// To the series' own page, on the episode that would be next.
fn to_series(s: &mut Bloom, tx: &mut Tx) {
    let Some(after) = &s.after else { return };
    let title = after.title;
    let place = next(after).and_then(|next| find(&s.library, title, &next.episode.id));
    leave(s, false, tx);
    if matches!(s.page, Page::Title(at) if at == title) && place.is_none() { return; }
    if let Some(place) = place { return super::title::episodes::open_series(s, Target { title, episode: Some(place) }, tx); }
    s.open(Page::Title(title), tx);
}

fn next(after: &After) -> Option<&Next> { if let Ending::Next(next) = &after.what { Some(next) } else { None } }

pub fn label(season: u32, episode: &Episode) -> String { if season == 0 { "Special".into() } else { format!("S{season} E{}", episode.number) } }

pub fn page<'a>(app: &'a Bloom, u: &'a Ui) -> Option<Staged<'a>> {
    let (after, m) = (app.after.as_ref()?, &u.m);
    let title = &app.library.titles[after.title];
    let detail = app.library.details.get(&after.title);
    let next = next(after);
    let mut rows = Vec::new();
    if matches!(after.what, Ending::Movie) && app.can_with(title).rate { rows.push(Row::new("after-rating", rating::keys(app, after.title))); }
    rows.push(Row::new("after-actions", buttons(after)));
    // The first thing under focus is always what most people want.
    let mut sections = Vec::new();
    let place = next.filter(|_| !after.shuffle).and_then(|next| find(&app.library, after.title, &next.episode.id));
    if let (Some((season, episode)), Some(detail)) = (place, detail) {
        let list = &detail.seasons[season].episodes[episode..];
        let key = |e: &Episode| format!("after-episode-{}", e.id);
        sections.push(Section {
            rows: vec![Row::new("after-episodes", list.iter().map(key))], height: page::shelf_h(m, m.landscape_h()),
            build: Box::new(move || {
                let cards = list.iter().map(|e| {
                    let (key, name, at) = (key(e), format!("{}. {}", e.number, e.name), (after.title, e.id.clone()));
                    let mut card = Card::new(u, key.clone(), Shape::Landscape, &name, &e.length);
                    (card.art, card.focused, card.watched) = (pixels(&e.still).or_else(|| pixels(&title.backdrop)), app.focused == key, e.watched);
                    card.build(u, move |s: &mut Bloom, tx: &mut Tx| play_other(s, at.0, &at.1, tx), move |s: &mut Bloom, on, _| { s.on_focus(&key, on); if on { stop_counting(s); } }, None)
                }).collect();
                page::shelf(u, app, "after-episodes", "Up next", "", cards)
            }),
        });
    } else if let Some(similar) = detail.map(|detail| similar(after, detail)).filter(|similar| !similar.is_empty()) {
        let key = move |at: usize| format!("after-similar-{}", app.library.titles[at].id);
        let heading = if matches!(after.what, Ending::Movie) { format!("Because you watched {}", title.name) } else { "Recommended next".to_owned() };
        sections.push(Section {
            rows: vec![Row::new("after-similar", similar.iter().map(|&at| key(at)))], height: page::shelf_h(m, m.poster_h() + m.caption_h),
            build: Box::new(move || page::shelf(u, app, "after-similar", &heading, "", similar.iter().map(|&at| title_card(app, u, key(at), at, false, None)).collect())),
        });
    }
    Some(Staged {
        id: &title.id, art: next.and_then(|next| next.episode.still.as_ref()).filter(|_| title.backdrop.is_none()).or(title.backdrop.as_ref()),
        hero_rows: rows, sections, hero: Box::new(move || hero(app, u, after, title, next)), brief: Box::new(move |_| hero(app, u, after, title, next)),
    })
}

/// Focus starts on the button that carries on.
pub fn first(app: &Bloom) -> String { app.after.as_ref().and_then(|after| buttons(after).into_iter().next()).unwrap_or_default() }

fn buttons(after: &After) -> Vec<String> {
    let keys: &[&str] = match after.what {
        Ending::Next(_) if after.shuffle => &["after-play", "after-again", "after-stop"],
        Ending::Next(_) => &["after-play", "after-stop"],
        Ending::CaughtUp => &["after-stop", "after-home"],
        Ending::Movie => &["after-stop"],
    };
    keys.iter().map(|key| (*key).to_owned()).collect()
}

fn hero(app: &Bloom, u: &Ui, after: &After, title: &Title, next: Option<&Next>) -> El {
    let (c, m) = (&u.c, &u.m);
    let at = after.title;
    let button = |key: &'static str, button: Button, run: fn(&mut Bloom, &mut Tx)| button.hero().build(u, run).on_focus_change(move |s: &mut Bloom, on, _| s.on_focus(key, on));
    let mut actions = row().center_y().gap(m.control_gap).pt(m.space_s);
    let mut copy = col();
    let line = |text: &str| u.prose(text).color(c.text.alpha(0.86));
    match next {
        Some(next) => {
            let episode = &next.episode;
            let eyebrow = if after.asks { "Still watching?" } else if after.shuffle { "Up next · Shuffle" } else { "Next episode" };
            copy = copy.child(u.eyebrow(eyebrow)).child(title_name(u, title, m.logo_h * 0.6)).children((!next.is_movie()).then(|| u.title(format!("{} · {}", next.label, episode.name)).truncate()))
                .child(u.metadata(&[episode.length.clone(), episode.date.clone()]))
                .child(if after.asks { line("Autoplay stopped after several episodes in a row.") } else { line(&episode.overview).max_lines(2) });
            let play_label = if after.asks { "Continue".to_owned() } else if next.is_movie() { "Play".to_owned() } else { format!("Play {}", next.label) };
            actions = actions.child(Button::new("after-play", &play_label).icon(icons::PLAY_ARROW).primary().hero().build(u, move |s: &mut Bloom, tx: &mut Tx| play(s, false, tx)).on_focus_change(|s: &mut Bloom, on, _| s.on_focus("after-play", on)));
            if after.shuffle { actions = actions.child(button("after-again", Button::new("after-again", "Shuffle again").icon(icons::SHUFFLE), |s, _| { stop_counting(s); engine::shuffle_again(s); })); }
            let stop = if after.asks || after.shuffle { "Stop" } else { "Back to episodes" };
            actions = actions.child(button("after-stop", Button::new("after-stop", stop), if after.asks || after.shuffle { |s, tx| leave(s, false, tx) } else { to_series }));
            if let (Some(left), Some((end, total))) = (left(app), after.counting) {
                let gone = (1.0 - (end - app.clock) / f64::from(total.max(1))).clamp(0.0, 1.0) as f32;
                let text = if left == 1 { "Starts in 1 second".to_owned() } else { format!("Starts in {left} seconds") };
                actions = actions.child(col().key("after-count").role("status").label(text.as_str()).gap(m.space_s).pl(m.space_m).child(u.caption(text.as_str())).child(super::progress(u, gone)));
            }
        }
        None if matches!(after.what, Ending::Movie) => {
            copy = copy.child(u.eyebrow("You just watched")).child(title_name(u, title, m.logo_h * 0.7)).child(row().center_y().gap(m.space_l).child(u.metadata(&facts(title))).child(chips(u, title)));
            let said = rating::said(app, at).unwrap_or_else(|| "How was it?".into());
            if app.can_with(title).rate { copy = copy.child(row().center_y().gap(m.space_l).pt(m.space_s).child(rating::control(app, u, at)).child(u.body(said).color(c.text_2))); }
            actions = actions.child(button("after-stop", Button::new("after-stop", "Done").primary(), |s, tx| leave(s, false, tx)));
        }
        None => {
            copy = copy.child(u.eyebrow("You're all caught up")).child(title_name(u, title, m.logo_h * 0.7)).child(line("There isn't another unwatched episode right now."));
            actions = actions.child(button("after-stop", Button::new("after-stop", "Back to series").primary(), to_series)).child(button("after-home", Button::new("after-home", "Home").icon(icons::HOME), |s, tx| leave(s, true, tx)));
        }
    }
    page::hero_frame(u, "after-hero", page::hero_h(m), copy.child(actions), None)
}

pub fn view(app: &Bloom, u: &Ui) -> El { page(app, u).map_or_else(el, |page| page.view(app, u)) }

pub fn similar_to(app: &Bloom, after: &After) -> Vec<usize> { app.library.details.get(&after.title).map(|detail| similar(after, detail)).unwrap_or_default() }

/// What to go on with. After a series there are also some the library lacks.
fn similar(after: &After, detail: &Detail) -> Vec<usize> {
    let more = if matches!(after.what, Ending::CaughtUp) { detail.requests.as_slice() } else { &[] };
    detail.similar.iter().chain(more).copied().collect()
}
