//! The next episode: looked up near the end, offered after it, and Previous and Next meanwhile.

use std::sync::Arc;

use bloom_config::track_preferences::{TitleKind, TrackPick};
use bloom_models::{ArtworkKind, ArtworkRef, MediaItem, NetworkError};
use bloom_policy::completion::{EpisodeContext, PrefetchInput, is_usable_prefetch};
use bloom_policy::episodes::{self, Direction, Neighbour, adjacent_episodes, adjacent_season, entry_episode};
use bloom_policy::sleep_timer::PlaybackStart;
use bloom_policy::still_watching::AutoplayChain;
use bloom_policy::tracks::TrackOverride;

use super::request::PlaybackRequest;
use super::tracks::{TrackOverrides, preferences_with_carry};
use super::{Controller, resume_ms};
use crate::shuffle::ShuffleState;
use crate::state::{Overlay, PlayerEvent};

/// Early enough that Up Next opens at once, late enough that most titles are finished.
const PREFETCH_PERCENT: f64 = 70.0;
pub(crate) const UNTITLED: &str = "Now Playing";

#[derive(Default)]
pub(crate) struct NextEpisode {
    prefetch: Option<Prefetch>,
    /// The episode that ended, until another title starts or the viewer leaves Up Next.
    ended: Option<Ended>,
    pub neighbours: Option<Neighbours>,
    /// The title ended and what follows is not on screen yet: keep the player surface up.
    pub is_awaited: bool,
    chain: AutoplayChain,
    /// Up Next asks "Still watching?" instead of counting down.
    pub asks_still_watching: bool,
}

/// The next episode asked for while `item` plays.
struct Prefetch { series: String, item: String, next: Option<MediaItem> }

pub(crate) struct Ended {
    item: String,
    pub series: String,
    season: String,
    pub library: String,
    /// Up Next still has to be opened.
    waiting: bool,
    prefetched: Option<MediaItem>,
}

/// The playing episode's place in its series.
pub(crate) struct Neighbours {
    connection: String,
    season: Option<Vec<MediaItem>>,
    series: Option<Vec<MediaItem>>,
    before: AdjacentSeason,
    after: AdjacentSeason,
    previous: Option<Arc<MediaItem>>,
    next: Option<Arc<MediaItem>>,
}

#[derive(Default)]
enum AdjacentSeason { #[default] NotAsked, Asked, Loaded(Vec<MediaItem>) }

impl NextEpisode {
    pub fn clear_prefetch(&mut self) { self.prefetch = None; }
    pub fn started(&mut self, by_autoplay: bool) {
        self.chain = self.chain.after_start(by_autoplay);
        self.asks_still_watching = false;
    }
    /// Somebody is there.
    pub fn note_input(&mut self) { self.chain = self.chain.after_input(); }
    pub fn ended(&self) -> Option<&Ended> { self.ended.as_ref() }
}

pub(crate) fn episode_subtitle(episode: &MediaItem) -> String {
    let (season, number) = (episode.parent_index_number.unwrap_or(0), episode.index_number.unwrap_or(0));
    if episode.name.is_empty() { format!("S{season} E{number}") } else { format!("S{season} E{number} - {}", episode.name) }
}

pub(crate) fn season_number(episode: &MediaItem) -> Option<i32> { episode.parent_index_number.filter(|&number| number >= 0) }

impl Controller {
    pub fn series_logo(&self, series: &str) -> Option<ArtworkRef> {
        (!series.is_empty()).then(|| ArtworkRef::new(self.api.connection_id(), series, ArtworkKind::Logo, ""))
    }

    // --- Up Next ---

    pub fn prefetch_next_episode(&mut self) {
        let Some(play) = &self.play else { return };
        if !play.content.allows_next_episode() || self.is_shuffle_playback() { return; }
        let is_due = PrefetchInput {
            already_requested: self.next.prefetch.is_some(),
            is_playing: self.state().has_started(),
            series_id: &play.series_id,
            item_id: &play.item_id,
            position_seconds: play.position().0,
            duration_seconds: play.duration,
            trigger_percent: PREFETCH_PERCENT,
        }
        .is_due();
        if !is_due { return; }
        let (series, item, connection) = (play.series_id.clone(), play.item_id.clone(), self.api.connection_id());
        self.next.prefetch = Some(Prefetch { series: series.clone(), item: item.clone(), next: None });
        self.ask_about(self.title(), move |api| api.next_episode(&series, &item), move |c, next| {
            if c.api.connection_id() != connection { return; }
            // A failure is no news: the end of the episode asks again.
            if let (Some(prefetch), Ok(next)) = (&mut c.next.prefetch, next) { prefetch.next = next; }
        });
    }

    /// The episode was watched to its end: Up Next follows.
    pub fn expect_next_episode(&mut self) {
        let Some(play) = &self.play else { return };
        let ended = EpisodeContext { series_id: &play.series_id, item_id: &play.item_id };
        let prefetched = self.next.prefetch.take().and_then(|prefetch| {
            let looked_up_for = EpisodeContext { series_id: &prefetch.series, item_id: &prefetch.item };
            let usable = prefetch.next.as_ref().is_some_and(|next| is_usable_prefetch(next, looked_up_for, ended));
            prefetch.next.filter(|_| usable)
        });
        self.next.ended = Some(Ended {
            item: play.item_id.clone(),
            series: play.series_id.clone(),
            season: play.season_id.clone(),
            library: play.library_id.clone(),
            waiting: true,
            prefetched,
        });
        self.next.is_awaited = true;
    }

    pub fn offer_next_episode(&mut self) {
        let Some(ended) = self.next.ended.as_mut().filter(|ended| ended.waiting) else { return };
        if let Some(next) = ended.prefetched.take() { return self.open_up_next(Some(next)); }
        let (series, item, connection) = (ended.series.clone(), ended.item.clone(), self.api.connection_id());
        self.ask({ let (series, item) = (series.clone(), item.clone()); move |api| api.next_episode(&series, &item) }, move |c, next| {
            if !c.next.ended.as_ref().is_some_and(|ended| ended.waiting && ended.series == series && ended.item == item) { return; }
            c.next_episode_answered(&item, next, c.api.connection_id() == connection);
        });
    }

    fn next_episode_answered(&mut self, ended: &str, next: Result<Option<MediaItem>, NetworkError>, same_connection: bool) {
        match next {
            Ok(next) if same_connection && next.as_ref().is_none_or(|next| next.item_id() != ended) => {
                self.open_up_next(next.filter(|next| !next.item_id().is_empty()));
            }
            answer => {
                if let Err(error) = answer { log::warn!(target: "bloom.playback", "The next episode was not found: {}", error.user_message); }
                // Up Next cannot open, so nobody will give the display back.
                self.clear_pending_autoplay();
                self.release_up_next_display();
            }
        }
    }

    fn open_up_next(&mut self, next: Option<MediaItem>) {
        let Some(ended) = &mut self.next.ended else { return };
        ended.waiting = false;
        let (series_id, season_id) = (ended.series.clone(), ended.season.clone());
        let carry_season_id = next.as_ref().map(|next| self.carried_season(episodes::season_id(next).unwrap_or_default())).unwrap_or_default();
        let (autoplay, asks) = if next.is_some() { self.up_next_autoplay() } else { (false, false) };
        self.next.asks_still_watching = asks;
        self.emit(PlayerEvent::UpNext { next: next.map(Box::new), series_id, season_id, carry_season_id, autoplay });
        // Up Next is on screen before the player surface goes.
        self.later(|c| c.next.is_awaited = false);
    }

    /// Whether the next item starts by itself, and whether to ask for a sign of life instead.
    pub fn up_next_autoplay(&self) -> (bool, bool) {
        let configured = self.config.autoplay_next_episode();
        let asks = configured && self.next.chain.should_ask(self.config.still_watching_episodes());
        (configured && !asks, asks)
    }

    /// The season whose track choices `target` lacks. Empty when nothing carries over.
    fn carried_season(&self, target: &str) -> String {
        let Some(ended) = &self.next.ended else { return String::new() };
        // A season found only when the episode plays may turn out to be another one.
        if target.is_empty() { return ended.season.clone(); }
        let carried = preferences_with_carry(&self.track_preferences, TitleKind::Season, target, &ended.season);
        if carried == self.track_preferences.get(TitleKind::Season, target) { String::new() } else { ended.season.clone() }
    }

    pub fn clear_pending_autoplay(&mut self) {
        self.next.ended = None;
        self.next.is_awaited = false;
        self.next.asks_still_watching = false;
    }

    /// Plays what Up Next offers. `by_autoplay` when its countdown ran out.
    pub fn play_next_episode(&mut self, episode: &MediaItem, series_id: &str, by_autoplay: bool) {
        self.hold_display();
        if episode.item_id().is_empty() { return self.clear_pending_autoplay(); }
        let season_number = season_number(episode);
        let ended = self.next.ended.as_ref();
        let season_id = match episodes::season_id(episode) {
            Some(season) => season.to_owned(),
            // Its number finds the season. The one that just played is only a guess without.
            None if season_number.is_some() => String::new(),
            None => ended.map(|ended| ended.season.clone()).unwrap_or_default(),
        };
        let overlay = Overlay {
            title: if episode.series_name.is_empty() { UNTITLED.to_owned() } else { episode.series_name.clone() },
            subtitle: episode_subtitle(episode),
            backdrop: None,
            logo: self.series_logo(series_id),
        };
        self.overlay = Arc::new(overlay.clone());
        self.emit(PlayerEvent::PlayingNextEpisode { name: episode.name.clone(), series_name: episode.series_name.clone() });
        self.request_playback(PlaybackRequest {
            item_id: episode.item_id().to_owned(),
            series_id: series_id.to_owned(),
            carry_season_id: self.carried_season(&season_id),
            season_id,
            season_number,
            library_id: self.next.ended.as_ref().map(|ended| ended.library.clone()).unwrap_or_default(),
            start_ms: resume_ms(episode),
            overlay,
            allow_version_prompt: false,
            same_version_as_last: true,
            started_by_autoplay: by_autoplay,
            start: PlaybackStart::UpNext,
            ..PlaybackRequest::default()
        });
    }

    // --- Previous and Next ---

    pub fn load_neighbours(&mut self) {
        self.next.neighbours = None;
        let Some(play) = &self.play else { return };
        // A shuffle pick's next is the shuffle's.
        if play.is_shuffle || play.series_id.is_empty() || play.season_id.is_empty() { return; }
        self.next.neighbours = Some(Neighbours {
            connection: self.api.connection_id(),
            season: None, series: None, before: AdjacentSeason::NotAsked, after: AdjacentSeason::NotAsked, previous: None, next: None,
        });
        let (season, series) = (play.season_id.clone(), play.series_id.clone());
        self.ask_for_neighbours(move |api| api.episodes(&season), |neighbours, items| neighbours.season = Some(items));
        self.ask_for_neighbours(move |api| api.seasons(&series), |neighbours, items| neighbours.series = Some(items));
    }

    fn ask_for_neighbours(
        &self, call: impl FnOnce(&dyn crate::PlaybackApi) -> crate::ApiResult<Vec<MediaItem>> + Send + 'static,
        store: impl FnOnce(&mut Neighbours, Vec<MediaItem>) + Send + 'static,
    ) {
        self.ask_about(self.title(), call, move |c, items| {
            let connection = c.api.connection_id();
            let (Some(neighbours), Ok(items)) = (c.next.neighbours.as_mut().filter(|n| n.connection == connection), items) else { return };
            store(neighbours, items);
            c.find_neighbours();
        });
    }

    fn find_neighbours(&mut self) {
        let (Some(neighbours), Some(play)) = (&mut self.next.neighbours, &self.play) else { return };
        let Some((previous, next)) = neighbours.season.as_ref().and_then(|season| adjacent_episodes(season, &play.item_id)) else { return };
        let mut wanted = Vec::new();
        for (neighbour, direction) in [(previous, Direction::Previous), (next, Direction::Next)] {
            let (listing, slot) = match direction {
                Direction::Previous => (&mut neighbours.before, &mut neighbours.previous),
                Direction::Next => (&mut neighbours.after, &mut neighbours.next),
            };
            let found = match neighbour {
                Neighbour::Episode(episode) => Some(episode),
                Neighbour::InAdjacentSeason => {
                    if matches!(listing, AdjacentSeason::NotAsked) && let Some(series) = &neighbours.series {
                        *listing = AdjacentSeason::Asked;
                        if let Some(season) = adjacent_season(series, &play.season_id, direction) { wanted.push((season.to_owned(), direction)); }
                    }
                    if let AdjacentSeason::Loaded(episodes) = &*listing { entry_episode(episodes, direction) } else { None }
                }
            };
            *slot = found.map(|episode| Arc::new(episode.clone()));
        }
        for (season, direction) in wanted {
            self.ask_for_neighbours(move |api| api.episodes(&season), move |neighbours, items| match direction {
                Direction::Previous => neighbours.before = AdjacentSeason::Loaded(items),
                Direction::Next => neighbours.after = AdjacentSeason::Loaded(items),
            });
        }
    }

    /// Whether Previous and Next are shown, and where they lead.
    pub fn episode_navigation(&self) -> (bool, Option<Arc<MediaItem>>, Option<Arc<MediaItem>>) {
        if self.is_shuffle_playback() { return (true, None, None); }
        self.next.neighbours.as_ref().map_or((false, None, None), |found| (true, found.previous.clone(), found.next.clone()))
    }

    pub fn skip_to_previous_episode(&mut self) {
        if let (_, Some(episode), _) = self.episode_navigation() { self.play_neighbour(&episode); }
    }

    pub fn skip_to_next_episode(&mut self) {
        if self.is_shuffle_playback() {
            if self.shuffle.state() == ShuffleState::Ready { self.play_next_pick(PlaybackStart::EpisodeSkip, false); }
        } else if let (_, _, Some(episode)) = self.episode_navigation() {
            self.play_neighbour(&episode);
        }
    }

    fn play_neighbour(&mut self, episode: &MediaItem) {
        let Some(play) = &self.play else { return };
        let number = season_number(episode);
        let season_id = match episodes::season_id(episode) {
            Some(season) => season.to_owned(),
            None if number.is_some() => String::new(),
            None => play.season_id.clone(),
        };
        // The current tracks go along: sound by its place in the file, subtitles only when the
        // season has a choice.
        let subtitle = match self.track_preferences.get(TitleKind::Season, &play.season_id).subtitle.pick {
            TrackPick::Off => TrackOverride::Off,
            TrackPick::Explicit(_) => play.subtitle().filter(|&index| index >= 0).map_or(TrackOverride::None, TrackOverride::Stream),
            TrackPick::Unset => TrackOverride::None,
        };
        let title = if episode.series_name.is_empty() { self.overlay.title.clone() } else { episode.series_name.clone() };
        self.request_playback(PlaybackRequest {
            item_id: episode.item_id().to_owned(),
            series_id: play.series_id.clone(),
            season_id,
            season_number: number,
            library_id: play.library_id.clone(),
            start_ms: resume_ms(episode),
            overlay: Overlay {
                title,
                subtitle: episode_subtitle(episode),
                backdrop: self.overlay.backdrop.clone(),
                logo: self.overlay.logo.clone().or_else(|| self.series_logo(&play.series_id)),
            },
            tracks: TrackOverrides { audio: play.audio().map_or(TrackOverride::None, TrackOverride::Stream), subtitle },
            allow_version_prompt: false,
            same_version_as_last: true,
            start: PlaybackStart::EpisodeSkip,
            ..PlaybackRequest::default()
        });
    }
}
