//! What people do to titles, episodes and collections, one function each. They change what is on
//! screen at once; this is where the services get connected.

use crate::app::{Bloom, Page};
use crate::library::{Kind, Target, Track, minutes};
use crate::live::engine;
use crate::live::writes::{self, Field};
use crate::screens::{player, tracks};
use crate::ui::rating;
use bloom_models::ShuffleScopeKind;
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
    if s.live.is_some() { return engine::play(s, what, from, version, tx); }
    let mut opened = player::demo(s, what.title);
    let playing = &mut opened.playing;
    let title = &s.library.titles[what.title];
    let (mut progress, mut length) = (title.progress, title.length.as_str());
    if let Some((season, episode)) = s.library.episode(what) {
        (progress, length) = (episode.progress, &episode.length);
        playing.line = format!("{} · {}", crate::screens::after::label(season.number, episode), episode.name);
    } else { playing.line.clear(); }
    if let Some(minutes) = minutes(length) { playing.duration = f64::from(minutes) * 60.0; }
    // The invented credits belong to the invented length.
    playing.segments.retain(|segment| segment.kind == player::SegmentKind::Intro);
    playing.position = match from { From::Resume => playing.duration * f64::from(progress), From::Start => 0.0, From::At(at) => at }.min(playing.duration - 1.0).max(0.0);
    playing.buffered = playing.position + 120.0;
    if let Some(media) = s.library.media(what).filter(|media| !media.chapters.is_empty()) {
        playing.chapters = media.chapters.iter().map(|chapter| player::Chapter { name: chapter.name.clone(), start: chapter.start, still: None }).collect();
    }
    if let Some(picked) = s.library.picked(what, s.config.version_preference()) {
        let versions = &s.library.media(what).map(|media| &media.versions[..]).unwrap_or_default();
        playing.versions = versions.iter().map(|version| version.name.clone()).collect();
        playing.version_at = version.unwrap_or(picked.at);
        (playing.audio, playing.audio_at) = (picked.version.audio.clone(), picked.audio);
        (playing.subtitles, playing.subtitle_at) = (picked.version.subtitles.clone(), picked.subtitle);
    }
    s.player = Some(opened);
    s.open(Page::Player, tx);
    player::show(s, false, tx);
}

/// A trailer or another extra. It plays on its own: from the start, with nothing after it.
pub fn play_extra(s: &mut Bloom, title: usize, extra: usize, tx: &mut Tx) {
    if s.live.is_some() { return engine::play_extra(s, title, extra, tx); }
    let Some((name, seconds)) = s.library.details.get(&title).and_then(|detail| detail.extras.get(extra)).map(|extra| (extra.title().to_owned(), extra.seconds)) else { return };
    let mut opened = player::demo(s, title);
    let playing = &mut opened.playing;
    (playing.extra, playing.line, playing.position, playing.buffered, playing.has_next) = (true, name, 0.0, 30.0, false);
    if seconds > 0.0 { playing.duration = seconds; }
    (playing.chapters, playing.segments, playing.versions) = (Vec::new(), Vec::new(), Vec::new());
    s.player = Some(opened);
    s.open(Page::Player, tx);
    player::show(s, false, tx);
}

/// What a shuffle picks from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pool { Series(usize), Season(usize, usize), Collection(usize), Library(usize) }

/// Plays one of `pool` at random, from its beginning.
pub fn shuffle(s: &mut Bloom, pool: Pool, tx: &mut Tx) {
    let library = &s.library;
    if s.live.is_some() {
        let found = match pool {
            Pool::Series(at) => library.titles.get(at).map(|t| (at, engine::scope(ShuffleScopeKind::Series, &t.id, &t.name, &t.connection))),
            Pool::Season(at, season) => library.details.get(&at).and_then(|detail| detail.seasons.get(season)).map(|season| (at, engine::scope(ShuffleScopeKind::Season, &season.id, &season.name, &library.titles[at].connection))),
            Pool::Collection(at) => library.collections.get(at).and_then(|one| Some((*one.items.first()?, engine::scope(ShuffleScopeKind::Collection(one.kind?), &one.id, &one.name, &one.connection)))),
            Pool::Library(at) => library.views.get(at).and_then(|view| Some((s.grid.found.items.iter().flatten().next().copied()?, engine::scope(ShuffleScopeKind::Library, &view.id, &view.name, &view.connection)))),
        };
        return match found { Some((title, scope)) => engine::shuffle(s, title, scope, tx), None => s.toast("There is nothing to shuffle here", tx) };
    }
    // Specials do not come up when a whole series is shuffled.
    let episodes = |title: usize| library.details.get(&title).into_iter().flat_map(|detail| &detail.seasons).enumerate().filter(|(_, season)| season.number > 0)
        .flat_map(move |(season, list)| (0..list.episodes.len()).map(move |episode| Target { title, episode: Some((season, episode)) })).collect::<Vec<_>>();
    let all = match pool {
        Pool::Series(title) => episodes(title),
        Pool::Season(title, season) => (0..library.details.get(&title).and_then(|detail| detail.seasons.get(season)).map_or(0, |season| season.episodes.len())).map(|episode| Target { title, episode: Some((season, episode)) }).collect(),
        Pool::Library(_) => s.grid.found.items.iter().flatten().map(|&title| Target::of(library, title)).collect(),
        Pool::Collection(at) => library.collections.get(at).into_iter().flat_map(|collection| &collection.items).flat_map(|&title| if library.titles[title].kind == Kind::Movie { vec![Target { title, episode: None }] } else { episodes(title) }).collect(),
    };
    if all.is_empty() { return s.toast("There is nothing to shuffle here", tx); }
    let pick = jiff::Timestamp::now().subsec_nanosecond().unsigned_abs() as usize / 1000 % all.len();
    start(s, all[pick], From::Start, None, tx);
    if let Some(player) = &mut s.player { player.playing.shuffling = true; }
}

/// A movie, or every episode of a series.
pub fn set_watched(s: &mut Bloom, title: usize, on: bool, _: &mut Tx) {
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
fn count(s: &mut Bloom, title: usize) {
    let Some(detail) = s.library.details.get(&title).filter(|detail| !detail.seasons.is_empty()) else { return };
    let left = detail.seasons.iter().filter(|season| season.number > 0).flat_map(|season| &season.episodes).filter(|episode| !episode.watched).count();
    let next = detail.next().map(|(season, episode)| (format!("{} · {}", crate::screens::after::label(detail.seasons[season].number, episode), episode.name), episode.progress, tracks::left(&episode.length, episode.progress)));
    let t = &mut s.library.titles[title];
    (t.unwatched, t.watched) = (u32::try_from(left).unwrap_or(u32::MAX), left == 0);
    (t.episode, t.progress, t.left) = next.unwrap_or_default();
}

pub fn set_favorite(s: &mut Bloom, title: usize, on: bool, tx: &mut Tx) {
    writes::title(s, title, Field::Favorite, on.into(), (!on).into(), |library, id, on| library.set_favorite(id, on != 0), |t, on| t.favorite = on != 0);
    s.library.titles[title].favorite = on;
    s.toast(if on { "Added to favorites" } else { "Removed from favorites" }, tx);
}

pub fn set_episode_favorite(s: &mut Bloom, what: Target, on: bool, tx: &mut Tx) {
    writes::episode_favorite(s, what, on);
    if let Some(episode) = s.library.episode_mut(what) { episode.favorite = on; }
    s.toast(if on { "Added to favorites" } else { "Removed from favorites" }, tx);
}

pub fn set_watchlist(s: &mut Bloom, title: usize, on: bool, tx: &mut Tx) {
    writes::title(s, title, Field::Watchlist, on.into(), (!on).into(), |library, id, on| library.set_in_watchlist(id, on != 0), |t, on| t.in_watchlist = on != 0);
    s.library.titles[title].in_watchlist = on;
    s.toast(if on { "Added to your watchlist" } else { "Removed from your watchlist" }, tx);
}

pub fn set_interested(s: &mut Bloom, title: usize, on: bool, tx: &mut Tx) {
    writes::title(s, title, Field::Hidden, (!on).into(), on.into(), |library, id, hidden| library.set_not_interested(id, hidden != 0), |t, hidden| t.not_interested = hidden != 0);
    s.library.titles[title].not_interested = !on;
    s.toast(if on { "This can be recommended again" } else { "You'll see less like this" }, tx);
}

/// 0 takes the rating back.
pub fn set_rating(s: &mut Bloom, title: usize, value: i8, _: &mut Tx) {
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
pub fn set_player_profile(s: &mut Bloom, title: usize, name: Option<&str>, _: &mut Tx) { s.config.set_series_mpv_profile(&s.library.titles[title].id, name); }
