//! What people do to titles, episodes and collections, one function each. They change what is on
//! screen at once; this is where the services get connected.

use crate::app::Bloom;
use crate::id::Id;
use crate::library::{Collection, Season, Target, Title, Track, View};
use crate::live::engine;
use crate::live::writes::{self, Field};
use crate::screens::tracks;
use crate::ui::rating;
use rune::Tx;

/// Where playback begins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum From { Resume, Start, At(f64) }

/// Plays, after asking which version where the settings want that.
pub fn play(s: &mut Bloom, what: Target, from: From, tx: &mut Tx) {
    if tracks::must_ask(s, what) {
        let menu = tracks::question(s, what, from);
        return s.open_menu(menu, tx);
    }
    start(s, what, from, None, tx);
}

/// Plays without asking anything, as the next episode does. `version` counts for this time only.
pub fn start(s: &mut Bloom, what: Target, from: From, version: Option<usize>, tx: &mut Tx) {
    engine::play(s, what, from, version, tx);
}

/// A trailer or another extra. It plays on its own: from the start, with nothing after it.
pub fn play_extra(s: &mut Bloom, title: Id<Title>, extra: usize, tx: &mut Tx) {
    engine::play_extra(s, title, extra, tx);
}

/// What a shuffle picks from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pool { Series(Id<Title>), Season(Id<Title>, Id<Season>), Collection(Id<Collection>), Library(Id<View>) }

/// Plays one of `pool` at random, from its beginning.
pub fn shuffle(s: &mut Bloom, pool: Pool, tx: &mut Tx) {
    engine::shuffle(s, pool, tx);
}

/// A movie, or every episode of a series.
pub fn set_watched(s: &mut Bloom, title: Id<Title>, on: bool, _: &mut Tx) {
    writes::watched(s, Target { title, episode: None }, on);
    for episode in s.library.details.get_mut(&title).into_iter().flat_map(|detail| &mut detail.seasons).flat_map(|season| &mut season.episodes) { (episode.watched, episode.progress) = (on, 0.0); }
    let t = &mut s.library.titles[title];
    (t.watched, t.progress) = (on, 0.0);
    t.left.clear();
    if on { t.unwatched = 0; }
    count(s, title);
}

pub fn set_episode_watched(s: &mut Bloom, what: Target, on: bool, _: &mut Tx) {
    writes::watched(s, what, on);
    if let Some(episode) = s.library.episode_mut(what) { (episode.watched, episode.progress) = (on, 0.0); }
    count(s, what.title);
}

/// A series' card says how many episodes are left and which one is next.
fn count(s: &mut Bloom, title: Id<Title>) {
    let Some(detail) = s.library.details.get(&title).filter(|detail| !detail.seasons.is_empty()) else { return };
    let left = detail.seasons.iter().filter(|season| season.number > 0).flat_map(|season| &season.episodes).filter(|episode| !episode.watched).count();
    let next = detail.next().map(|(season, episode)| (format!("{} · {}", crate::screens::after::label(season.number, episode), episode.name), episode.progress, tracks::left(&episode.length, episode.progress)));
    let t = &mut s.library.titles[title];
    (t.unwatched, t.watched) = (u32::try_from(left).unwrap_or(u32::MAX), left == 0);
    (t.episode, t.progress, t.left) = next.unwrap_or_default();
}

pub fn set_favorite(s: &mut Bloom, title: Id<Title>, on: bool, tx: &mut Tx) {
    writes::title(s, title, Field::Favorite, on.into(), (!on).into(), |library, id, on| library.set_favorite(id, on != 0), |t, on| t.favorite = on != 0);
    s.library.titles[title].favorite = on;
    s.toast(if on { "Added to favorites" } else { "Removed from favorites" }, tx);
}

pub fn set_episode_favorite(s: &mut Bloom, what: Target, on: bool, tx: &mut Tx) {
    writes::episode_favorite(s, what, on);
    if let Some(episode) = s.library.episode_mut(what) { episode.favorite = on; }
    s.toast(if on { "Added to favorites" } else { "Removed from favorites" }, tx);
}

pub fn set_watchlist(s: &mut Bloom, title: Id<Title>, on: bool, tx: &mut Tx) {
    writes::title(s, title, Field::Watchlist, on.into(), (!on).into(), |library, id, on| library.set_in_watchlist(id, on != 0), |t, on| t.in_watchlist = on != 0);
    s.library.titles[title].in_watchlist = on;
    s.toast(if on { "Added to your watchlist" } else { "Removed from your watchlist" }, tx);
}

pub fn set_interested(s: &mut Bloom, title: Id<Title>, on: bool, tx: &mut Tx) {
    writes::title(s, title, Field::Hidden, (!on).into(), on.into(), |library, id, hidden| library.set_not_interested(id, hidden != 0), |t, hidden| t.not_interested = hidden != 0);
    s.library.titles[title].not_interested = !on;
    s.toast(if on { "This can be recommended again" } else { "You'll see less like this" }, tx);
}

/// 0 takes the rating back.
pub fn set_rating(s: &mut Bloom, title: Id<Title>, value: i8, _: &mut Tx) {
    debug_assert!(value == 0 || rating::keys(s, title).len() >= usize::from(value.unsigned_abs()));
    let before = std::mem::replace(&mut s.library.titles[title].own_rating, value);
    writes::title(s, title, Field::Rating, value.into(), before.into(), |library, id, value| library.set_rating(id, value), |t, value| t.own_rating = i8::try_from(value).unwrap_or(0));
}

pub fn set_version(s: &mut Bloom, what: Target, name: Option<String>, _: &mut Tx) { if let Some(choice) = s.library.choice_mut(what) { choice.version = name; } }

/// Kept for the movie, or for the whole season.
pub fn set_audio(s: &mut Bloom, what: Target, track: Track, _: &mut Tx) {
    engine::choose_track(s, what, false, Some(&track));
    if let Some(choice) = s.library.choice_mut(what) { choice.audio = Some(track); }
}

/// `None` turns them off.
pub fn set_subtitle(s: &mut Bloom, what: Target, track: Option<Track>, _: &mut Tx) {
    engine::choose_track(s, what, true, track.as_ref());
    if let Some(choice) = s.library.choice_mut(what) { choice.subtitle = Some(track); }
}

/// The mpv options a series plays with; `None` follows its library and the settings.
pub fn set_player_profile(s: &mut Bloom, title: Id<Title>, name: Option<&str>, _: &mut Tx) { s.config.set_series_mpv_profile(title.id(), name); }
