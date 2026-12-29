//! What the viewer changes, sent to the server. The screen shows a change at once and takes it
//! back if the server refuses it.

use super::{Result, pages};
use crate::app::{Bloom, Page};
use crate::library::{Target, Title};
use crate::screens::home;
use bloom_models::provider::HomeSurface;
use bloom_services::LibraryEvent;
use bloom_services::library::Library;
use rune::Tx;
use std::sync::{Arc, Mutex, PoisonError};

/// Sends one change to a title's own server; `undo` runs when it did not get through.
fn send(s: &mut Bloom, connection: String, change: impl FnOnce(&Library) -> Result<()> + Send + 'static, undo: impl FnOnce(&mut Bloom) + Send + 'static) {
    let Some(live) = &mut s.live else { return };
    live.written += 1;
    let slot = format!("write-{}", live.written);
    s.ask(slot, move |reader| change(&reader.library.of(Some(&connection))?), |s, tx, result| if let Err(error) = result { undo(s); s.toast(error.user_message(), tx); });
}

/// What about a title is changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field { Watched, Favorite, Watchlist, Hidden, Rating, Dismissed }

/// A title's own server, its id there, and what is changed about it.
pub type Changed = (String, String, Field);

/// The changes of one thing, which go out one after the other. While one is under way only the
/// last wish waits: whoever presses a button four times wants what it shows then.
pub struct Line {
    /// What the server has, as far as anyone knows.
    known: i32,
    sending: i32,
    next: Option<i32>,
    /// A worker still sends what waits.
    busy: bool,
}

/// A change of a value that the screen shows already. When it does not get through, `back` gets
/// what the server has.
fn change(s: &mut Bloom, what: Changed, value: i32, before: i32, set: impl Fn(&Library, i32) -> Result<()> + Send + 'static, back: impl FnOnce(&mut Bloom, i32) + Send + 'static) {
    let slot = format!("write-{what:?}");
    let Some(live) = &mut s.live else { return };
    // An answer that is not on screen yet says better what the server has than the screen does.
    let old = live.writing.get(&what).cloned();
    if let Some(old) = &old && let Ok(mut line) = old.lock() && line.busy {
        line.next = (value != line.sending).then_some(value);
        return;
    }
    let known = old.and_then(|old| old.lock().ok().map(|line| line.known)).unwrap_or(before);
    let line = Arc::new(Mutex::new(Line { known, sending: value, next: None, busy: true }));
    live.writing.insert(what.clone(), line.clone());
    let (connection, sends) = (what.0.clone(), line.clone());
    s.ask(slot, move |reader| {
        loop {
            let value = sends.lock().unwrap_or_else(PoisonError::into_inner).sending;
            let result = reader.library.of(Some(&connection)).and_then(|library| set(&library, value));
            let mut line = sends.lock().unwrap_or_else(PoisonError::into_inner);
            if result.is_ok() { line.known = value; }
            match line.next.take() {
                Some(next) if next != line.known => line.sending = next,
                // The server has it already, so whatever failed before does not matter.
                Some(_) => { line.busy = false; return Ok(()); }
                None => { line.busy = false; return result; }
            }
        }
    }, move |s, tx, result| {
        if let Some(live) = &mut s.live { live.writing.remove(&what); }
        let Err(error) = result else { return };
        back(s, line.lock().unwrap_or_else(PoisonError::into_inner).known);
        s.toast(error.user_message(), tx);
    });
}

/// Stores `value` for a title. The screen has it already and goes back to what the server has when it has to.
pub fn title(s: &mut Bloom, title: usize, field: Field, value: i32, before: i32, set: fn(&Library, &str, i32) -> Result<()>, show: fn(&mut Title, i32)) {
    let t = &s.library.titles[title];
    let (id, what) = (t.id.clone(), (t.connection.clone(), t.id.clone(), field));
    change(s, what, value, before, move |library, value| set(library, &id, value), move |s, known| if let Some(t) = s.library.titles.get_mut(title) { show(t, known); });
}

/// A movie, an episode, or every episode of a series.
pub fn watched(s: &mut Bloom, what: Target, on: bool) {
    let t = &s.library.titles[what.title];
    let connection = t.connection.clone();
    let (id, before) = match s.library.episode(what) { Some((_, episode)) => (s.library.playable(what).map(|found| found.0).unwrap_or_default(), episode.watched), None => (t.id.clone(), t.watched) };
    // The server says what is watched after a change that failed.
    let whole = s.library.series_of(what.title);
    change(s, (connection, id.clone(), Field::Watched), on.into(), before.into(), move |library, on| library.set_watched(&id, on != 0), move |s, _| { pages::title(s, whole); pages::home(s); });
}

pub fn episode_favorite(s: &mut Bloom, what: Target, on: bool) {
    let Some((id, connection)) = s.library.playable(what) else { return };
    let of = id.clone();
    // The episodes may have been read again by then, and have other places.
    let show = move |s: &mut Bloom, known: i32| for episode in s.library.details.get_mut(&what.title).into_iter().flat_map(|detail| &mut detail.seasons).flat_map(|season| &mut season.episodes).filter(|episode| episode.id == of) { episode.favorite = known != 0; };
    change(s, (connection, id.clone(), Field::Favorite), on.into(), (!on).into(), move |library, on| library.set_favorite(&id, on != 0), show);
}

/// Takes a card off Continue Watching or Next Up, or puts it back. `removal` has the cards that went with it.
pub fn dismissed(s: &mut Bloom, removal: &home::Removal, on: bool) {
    let t = &s.library.titles[removal.title];
    let (Some(item), connection) = (t.item.clone(), t.connection.clone()) else { return };
    let (item, removal, before) = ((*item).clone(), removal.clone(), i32::from(!on));
    change(s, (connection, item.item_id().to_owned(), Field::Dismissed), on.into(), before, move |library, on| {
        let surface = if item.user_state.position_ms > 0 { HomeSurface::ContinueWatching } else { HomeSurface::NextUp };
        library.set_home_dismissed(surface, &item, on != 0)
    }, move |s, known| if known == 0 { s.removed.take_if(|last| last.title == removal.title); home::put_back(s, &removal); } else { pages::home(s); });
}

/// Forgets where a title stopped, which also takes it off Continue Watching.
pub fn forget_position(s: &mut Bloom, title: usize) {
    let t = &s.library.titles[title];
    let (id, connection) = (t.id.clone(), t.connection.clone());
    send(s, connection, move |library| library.clear_resume_position(&id), pages::home);
}

pub fn remove_from_history(s: &mut Bloom, title: usize) {
    let t = &s.library.titles[title];
    let (id, connection) = (t.id.clone(), t.connection.clone());
    send(s, connection, move |library| library.remove_from_history(&id), |s| pages::history(s, false));
}

/// Titles that are favorites from now on. `new` were none before.
pub fn taste(s: &mut Bloom, picked: &[usize], new: Vec<usize>) {
    let ids: Vec<String> = picked.iter().map(|&at| s.library.titles[at].id.clone()).collect();
    let Some(connection) = picked.first().map(|&at| s.library.titles[at].connection.clone()) else { return };
    let config = s.config.clone();
    send(s, connection, move |library| {
        library.submit_taste_seed(&ids)?;
        if let Some(scope) = library.taste_seed_scope() { config.set_taste_seed_done(&scope, true); }
        Ok(())
    }, move |s| {
        s.invite = true;
        for at in new { if let Some(title) = s.library.titles.get_mut(at) { title.favorite = false; } }
    });
}

/// Home does not ask again.
pub fn taste_later(s: &mut Bloom) {
    s.invite = false;
    let config = s.config.clone();
    s.ask("taste-later", move |reader| { if let Some(scope) = reader.library.active()?.taste_seed_scope() { config.set_taste_seed_done(&scope, true); } Ok(()) }, |_, _, _| {});
}

/// A change arrived at the server. Its own rules say what that does to Home.
pub fn happened(s: &mut Bloom, event: &LibraryEvent, _: &mut Tx) {
    let home = match event {
        LibraryEvent::FavoriteChanged { .. } => s.abilities.favorites_row,
        LibraryEvent::RatingChanged { .. } => false,
        _ => true,
    };
    if home && s.page == Page::Home { pages::home(s); } else if home { s.stale.insert(Page::Home); }
}
