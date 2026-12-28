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

/// Sends one change to a title's own server; `undo` runs when it did not get through.
fn send(s: &mut Bloom, connection: String, change: impl FnOnce(&Library) -> Result<()> + Send + 'static, undo: impl FnOnce(&mut Bloom) + Send + 'static) {
    let Some(live) = &mut s.live else { return };
    live.written += 1;
    let slot = format!("write-{}", live.written);
    s.ask(slot, move |reader| change(&reader.library.of(Some(&connection))?), |s, tx, result| if let Err(error) = result { undo(s); s.toast(error.user_message(), tx); });
}

/// Stores `value` for a title. The screen has it already and goes back to `before` when it has to.
pub fn title<T: Copy + Send + 'static>(s: &mut Bloom, title: usize, value: T, before: T, set: fn(&Library, &str, T) -> Result<()>, show: fn(&mut Title, T)) {
    let t = &s.library.titles[title];
    let (id, connection) = (t.id.clone(), t.connection.clone());
    send(s, connection, move |library| set(library, &id, value), move |s| if let Some(t) = s.library.titles.get_mut(title) { show(t, before); });
}

/// A movie, an episode, or every episode of a series.
pub fn watched(s: &mut Bloom, what: Target, on: bool) {
    let t = &s.library.titles[what.title];
    let connection = t.connection.clone();
    let id = if what.episode.is_some() { s.library.playable(what).map(|found| found.0).unwrap_or_default() } else { t.id.clone() };
    // The server says what is watched after a change that failed.
    let whole = s.library.series_of(what.title);
    send(s, connection, move |library| library.set_watched(&id, on), move |s| { pages::title(s, whole); pages::home(s); });
}

pub fn episode_favorite(s: &mut Bloom, what: Target, on: bool) {
    let Some((id, connection)) = s.library.playable(what) else { return };
    send(s, connection, move |library| library.set_favorite(&id, on), move |s| if let Some(episode) = s.library.episode_mut(what) { episode.favorite = !on; });
}

/// Shows again what Home had before a removal that failed.
fn put_back(s: &mut Bloom) { if let Some(removal) = s.removed.take() { home::put_back(s, removal); } }

/// Takes a card off Continue Watching or Next Up, or puts it back.
pub fn dismissed(s: &mut Bloom, title: usize, on: bool) {
    let t = &s.library.titles[title];
    let (Some(item), connection) = (t.item.clone(), t.connection.clone()) else { return };
    let item = (*item).clone();
    send(s, connection, move |library| {
        let surface = if item.user_state.position_ms > 0 { HomeSurface::ContinueWatching } else { HomeSurface::NextUp };
        library.set_home_dismissed(surface, &item, on)
    }, move |s| if on { put_back(s); } else { pages::home(s); });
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

pub fn taste(s: &mut Bloom, picked: &[usize]) {
    let ids: Vec<String> = picked.iter().map(|&at| s.library.titles[at].id.clone()).collect();
    let Some(connection) = picked.first().map(|&at| s.library.titles[at].connection.clone()) else { return };
    let config = s.config.clone();
    send(s, connection, move |library| {
        library.submit_taste_seed(&ids)?;
        if let Some(scope) = library.taste_seed_scope() { config.set_taste_seed_done(&scope, true); }
        Ok(())
    }, |s| s.invite = true);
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
