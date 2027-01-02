//! What the viewer changes, sent to the server. The screen shows a change at once and takes it
//! back if the server refuses it.

use super::{Result, pages};
use crate::app::{Bloom, Page};
use crate::id::Id;
use crate::library::{Target, Title};
use crate::screens::home;
use bloom_models::provider::HomeSurface;
use bloom_services::{LibraryEvent, ServiceError};
use bloom_services::library::Library;
use rune::Tx;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Sends one change to a title's own server; `undo` runs when it did not get through.
fn send(s: &mut Bloom, connection: &'static str, change: impl FnOnce(&Library) -> Result<()> + Send + 'static, undo: impl FnOnce(&mut Bloom) + Send + 'static) {
    let Some(live) = &mut s.live else { return };
    live.written += 1;
    let slot = format!("write-{}", live.written);
    s.ask(slot, move |reader| change(&reader.library.of(Some(connection))?), |s, tx, result| if let Err(error) = result { undo(s); s.toast(error.user_message(), tx); });
}

/// What about a title is changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field { Watched, Favorite, Watchlist, Hidden, Rating, Dismissed }

/// What is changed, and for whom: a server can have several viewers on one connection.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Changed { connection: &'static str, profile: Option<String>, id: String, field: Field }

/// Puts the screen right with what the server has.
type Back = Box<dyn FnOnce(&mut Bloom, i32) + Send>;

/// The changes of one thing, which go out one after the other. While one is under way only the
/// last wish waits: whoever presses a button four times wants what it shows then. It outlives a
/// switch to another account, so that a new change after switching back waits for the old one too.
pub struct Line {
    /// What the server has, as far as anyone knows.
    known: i32,
    sending: i32,
    next: Option<i32>,
    /// A worker still sends what waits.
    busy: bool,
    /// The visit to the account that wished last, and how to take it back there.
    visit: u64,
    back: Option<Back>,
}

/// A change of a value that the screen shows already. When it does not get through, `back` gets
/// what the server has.
fn change(s: &mut Bloom, (connection, id, field): (&'static str, &str, Field), value: i32, before: i32, set: impl Fn(&Library, i32) -> Result<()> + Send + 'static, back: impl FnOnce(&mut Bloom, i32) + Send + 'static) {
    let Some(live) = &mut s.live else { return };
    let profile = live.reader.auth.loaded_session(connection).map(|session| session.connection().profile_id);
    let what = Changed { connection, profile: profile.clone(), id: id.to_owned(), field };
    let (slot, visit) = (format!("write-{what:?}"), live.visit);
    // An answer that is not on screen yet says better what the server has than the screen does.
    let (old, back): (_, Back) = (live.writing.get(&what).cloned(), Box::new(back));
    if let Some(old) = &old && let Ok(mut line) = old.lock() && line.busy {
        // Leaving the account may have cut the last one short, so it does not count as sent.
        let again = line.visit != visit;
        line.next = (again || value != line.sending).then_some(value);
        if again { (line.visit, line.back) = (visit, Some(back)); }
        return;
    }
    let known = old.and_then(|old| old.lock().ok().map(|line| line.known)).unwrap_or(before);
    let line = Arc::new(Mutex::new(Line { known, sending: value, next: None, busy: true, visit, back: Some(back) }));
    live.writing.insert(what.clone(), line.clone());
    s.ask_for(slot, move |reader, answer| {
        let send = |value| {
            let library = reader.library.of(Some(connection))?;
            // What the last viewer wished is nothing to the next.
            if profile.as_ref().is_some_and(|profile| library.session().connection().profile_id != *profile) { return Err(ServiceError::SessionChanged); }
            set(&library, value)
        };
        let result = loop {
            let value = lock(&line).sending;
            let result = send(value);
            let mut line = lock(&line);
            if result.is_ok() { line.known = value; }
            // One that was cut short may have arrived all the same.
            let is_known = result.as_ref().map_or_else(is_refusal, |()| true);
            match line.next.take() {
                Some(next) if next != line.known || !is_known => line.sending = next,
                // The server has it already, so whatever failed before does not matter.
                Some(_) => { line.busy = false; break Ok(()); }
                None => { line.busy = false; break result; }
            }
        };
        // Not through `answer`, which is dropped after a switch: the line has to go in any case.
        answer.post.send(move |s, tx| sent(s, &what, &line, result, tx));
    });
}

/// The server said no, so it still has what it had.
fn is_refusal(error: &ServiceError) -> bool {
    match error {
        ServiceError::Request(error) => error.http_status.is_some_and(|status| (400..500).contains(&status)),
        ServiceError::Unsupported(_) | ServiceError::Refused(_) => true,
        _ => false,
    }
}

fn lock(line: &Mutex<Line>) -> MutexGuard<'_, Line> { line.lock().unwrap_or_else(PoisonError::into_inner) }

/// Nothing of `line` is under way any more.
fn sent(s: &mut Bloom, what: &Changed, line: &Arc<Mutex<Line>>, result: Result<()>, tx: &mut Tx) {
    let Some(live) = &mut s.live else { return };
    // A newer change took over what is known from this one.
    if !live.writing.get(what).is_some_and(|now| Arc::ptr_eq(now, line)) { return; }
    live.writing.remove(what);
    let (known, visit, back) = { let mut line = lock(line); (line.known, line.visit, line.back.take()) };
    let (Err(error), Some(back)) = (result, back.filter(|_| visit == live.visit)) else { return };
    back(s, known);
    s.toast(error.user_message(), tx);
}

/// Stores `value` for a title. The screen has it already and goes back to what the server has when it has to.
pub fn title(s: &mut Bloom, title: Id<Title>, field: Field, value: i32, before: i32, set: fn(&Library, &str, i32) -> Result<()>, show: fn(&mut Title, i32)) {
    change(s, (title.connection(), title.id(), field), value, before, move |library, value| set(library, title.id(), value), move |s, known| if let Some(t) = s.library.titles.get_mut(title) { show(t, known); });
}

/// A movie, an episode, or every episode of a series.
pub fn watched(s: &mut Bloom, what: Target, on: bool) {
    let (id, before) = match s.library.episode(what) { Some((_, episode)) => (episode.id.id(), episode.watched), None => (what.title.id(), s.library.titles[what.title].watched) };
    // The server says what is watched after a change that failed.
    let whole = s.library.series_of(what.title);
    change(s, (what.title.connection(), id, Field::Watched), on.into(), before.into(), move |library, on| library.set_watched(id, on != 0), move |s, _| { pages::title(s, whole); pages::home(s); });
}

pub fn episode_favorite(s: &mut Bloom, what: Target, on: bool) {
    let Some((id, connection)) = s.library.playable(what) else { return };
    let show = move |s: &mut Bloom, known: i32| if let Some(episode) = s.library.episode_mut(what) { episode.favorite = known != 0; };
    change(s, (connection, id, Field::Favorite), on.into(), (!on).into(), move |library, on| library.set_favorite(id, on != 0), show);
}

/// Takes a card off Continue Watching or Next Up, or puts it back. `removal` has the cards that went with it.
pub fn dismissed(s: &mut Bloom, removal: &home::Removal, on: bool) {
    let Some(item) = s.library.titles[removal.title].item.clone() else { return };
    let (item, removal, before) = ((*item).clone(), removal.clone(), i32::from(!on));
    change(s, (removal.title.connection(), removal.title.id(), Field::Dismissed), on.into(), before, move |library, on| {
        let surface = if item.user_state.position_ms > 0 { HomeSurface::ContinueWatching } else { HomeSurface::NextUp };
        library.set_home_dismissed(surface, &item, on != 0)
    }, move |s, known| if known == 0 { s.removed.take_if(|last| last.title == removal.title); home::put_back(s, &removal); } else { pages::home(s); });
}

/// Forgets where a title stopped, which also takes it off Continue Watching.
pub fn forget_position(s: &mut Bloom, title: Id<Title>) { send(s, title.connection(), move |library| library.clear_resume_position(title.id()), pages::home); }

pub fn remove_from_history(s: &mut Bloom, title: Id<Title>) { send(s, title.connection(), move |library| library.remove_from_history(title.id()), |s| pages::history(s, false)); }

/// Titles that are favorites from now on. `new` were none before.
pub fn taste(s: &mut Bloom, picked: &[Id<Title>], new: Vec<Id<Title>>) {
    let ids: Vec<String> = picked.iter().map(|title| title.id().to_owned()).collect();
    let Some(connection) = picked.first().map(|title| title.connection()) else { return };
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

/// Seconds until a server that learned of new favorites has other recommendations for them.
const LEARNS: f64 = 18.0;

/// A change arrived at the server. Its own rules say what that does to Home.
pub fn happened(s: &mut Bloom, event: &LibraryEvent, _: &mut Tx) {
    if matches!(event, LibraryEvent::TasteSeedSubmitted { .. }) {
        s.old_picks = true;
        s.picks_due = Some(s.clock + LEARNS);
    }
    let home = match event {
        LibraryEvent::FavoriteChanged { .. } => s.abilities.favorites_row,
        LibraryEvent::RatingChanged { .. } => false,
        _ => true,
    };
    if home && s.page == Page::Home { pages::home(s); } else if home { s.stale.insert(Page::Home); }
}
