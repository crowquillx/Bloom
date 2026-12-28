//! Playing a shuffle: [`ShuffleSession`](crate::shuffle::ShuffleSession) picks, this plays.

use std::sync::Arc;

use bloom_models::{MediaItem, ShuffleScope, ShuffleScopeKind};
use bloom_policy::episodes;
use bloom_policy::sleep_timer::PlaybackStart;

use super::next::{UNTITLED, episode_subtitle, season_number};
use super::request::PlaybackRequest;
use super::{Controller, resume_ms};
use crate::shuffle::{Call, Effect, Reply};
use crate::state::{Overlay, PlayerEvent};

const ENDED: &str = "This shuffle has ended.";

#[derive(Default)]
pub(crate) struct Shuffling {
    pub next: Option<Arc<MediaItem>>,
    /// How to play the pick that is being fetched.
    start: Option<Start>,
    /// The pick that just ended leads to Up Next.
    pub up_next_pending: bool,
    /// Up Next opens as soon as there is a next item.
    up_next_waits: bool,
}

struct Start { from: PlaybackStart, by_autoplay: bool, allow_version_prompt: bool }

impl Controller {
    /// Starts a shuffle from a page. False when this one is not possible.
    pub fn start_shuffle(&mut self, scope: ShuffleScope) -> bool {
        let connection = self.api.connection_id();
        self.shuffling.up_next_pending = false;
        self.shuffling.up_next_waits = false;
        self.shuffling.start = None;
        let is_here = scope.connection_id.is_empty() || scope.connection_id == connection;
        if scope.id.is_empty() || !is_here || !self.api.can_shuffle(&scope) { return false; }
        self.shuffling.start = Some(Start { from: PlaybackStart::New, by_autoplay: false, allow_version_prompt: true });
        self.shuffle.start(scope, &connection, self.api.has_server_shuffle());
        self.run_shuffle();
        true
    }

    /// Up Next's Play, or its countdown.
    pub fn play_shuffle_next(&mut self, by_autoplay: bool) {
        if !self.shuffle.is_active() { return self.emit(PlayerEvent::ShuffleEnded { message: ENDED.to_owned() }); }
        self.play_next_pick(PlaybackStart::UpNext, by_autoplay);
    }

    pub fn play_next_pick(&mut self, from: PlaybackStart, by_autoplay: bool) {
        self.shuffling.start = Some(Start { from, by_autoplay, allow_version_prompt: false });
        self.shuffle.advance(&self.api.connection_id());
        self.run_shuffle();
    }

    /// Up Next's "Shuffle Again": another next item.
    pub fn skip_shuffle_next(&mut self) {
        if self.is_active() { return; }
        self.shuffle.skip_next(&self.api.connection_id());
        self.run_shuffle();
    }

    pub fn end_shuffle(&mut self) {
        self.shuffling.up_next_pending = false;
        self.shuffling.up_next_waits = false;
        self.shuffling.start = None;
        self.shuffle.stop(&self.api.connection_id());
        self.run_shuffle();
    }

    /// Carries out what the session wants, and keeps the next item for the UI.
    fn run_shuffle(&mut self) {
        for effect in self.shuffle.take_effects() {
            match effect {
                Effect::Call(ticket, call) => self.ask(
                    move |api| match call {
                        Call::Create(scope) => api.create_shuffle(&scope).map(Box::new).map(Reply::Shuffle),
                        Call::Read { id } => api.read_shuffle(&id).map(Box::new).map(Reply::Shuffle),
                        Call::Advance { id, current } => api.advance_shuffle(&id, &current).map(Box::new).map(Reply::Shuffle),
                        Call::Skip { id, next } => api.skip_shuffle_item(&id, &next).map(Box::new).map(Reply::Shuffle),
                        Call::Page { scope, count } => api.shuffle_page(&scope, count).map(Reply::Page),
                        Call::Seasons { series } => api.seasons(&series).map(Reply::Seasons),
                    },
                    move |c, reply| {
                        c.shuffle.answer(&ticket, reply);
                        c.run_shuffle();
                    },
                ),
                Effect::Delete { id } => self.ask(move |api| api.delete_shuffle(&id), |_, result| {
                    // The server forgets it by itself in the end.
                    if let Err(error) = result { log::info!(target: "bloom.playback", "The shuffle was not deleted: {}", error.user_message); }
                }),
                Effect::Play(item) => self.play_pick(&item),
                Effect::NextChanged => {
                    if self.shuffling.up_next_waits && self.shuffle.next().is_some() {
                        self.shuffling.up_next_waits = false;
                        self.open_shuffle_up_next();
                    }
                }
                Effect::Failed(message) => self.shuffle_failed(message),
            }
        }
        if self.shuffling.next.as_deref() != self.shuffle.next() { self.shuffling.next = self.shuffle.next().cloned().map(Arc::new); }
    }

    fn play_pick(&mut self, item: &MediaItem) {
        let Some(start) = self.shuffling.start.take() else { return };
        let is_episode = item.is_episode();
        let (series, season) = if is_episode {
            (item.series_id.clone(), episodes::season_id(item).unwrap_or_default().to_owned())
        } else {
            Default::default()
        };
        let named = |name: &String| (!name.is_empty()).then(|| name.clone());
        let title = if is_episode { named(&item.series_name) } else { None };
        let subtitle = if is_episode {
            episode_subtitle(item)
        } else if item.production_year > 0 {
            item.production_year.to_string()
        } else {
            String::new()
        };
        let owner = if series.is_empty() { item.item_id() } else { &series };
        let art = |own: &Option<bloom_models::ArtworkRef>, kind| {
            Some(own.clone().unwrap_or_else(|| bloom_models::ArtworkRef::new(self.api.connection_id(), owner, kind, "")))
        };
        let overlay = Overlay {
            title: title.or_else(|| named(&item.name)).unwrap_or_else(|| UNTITLED.to_owned()),
            subtitle,
            backdrop: art(&item.artwork.backdrop, bloom_models::ArtworkKind::Backdrop),
            logo: art(&item.artwork.logo, bloom_models::ArtworkKind::Logo),
        };
        let library = self.shuffle.scope().filter(|scope| scope.kind == ShuffleScopeKind::Library).map(|scope| scope.id.clone());
        // Next pressed just before the last pick ended by itself: Up Next does not open.
        let replaces_up_next = self.awaiting_next_episode;
        self.shuffling.up_next_pending = false;
        self.shuffling.up_next_waits = false;
        if start.from == PlaybackStart::UpNext || replaces_up_next { self.hold_display(); }
        self.request_playback(PlaybackRequest {
            item_id: item.item_id().to_owned(),
            series_id: series,
            season_id: season,
            season_number: season_number(item).filter(|_| is_episode),
            library_id: library.unwrap_or_default(),
            // From the beginning, but the old resume point stays on the server.
            start_ms: 0,
            resume_floor_ms: resume_ms(item),
            overlay,
            is_movie: !is_episode,
            is_shuffle: true,
            allow_version_prompt: start.allow_version_prompt,
            same_version_as_last: !start.allow_version_prompt,
            started_by_autoplay: start.by_autoplay,
            start: start.from,
            ..PlaybackRequest::default()
        });
        if replaces_up_next { self.awaiting_next_episode = false; }
    }

    fn shuffle_failed(&mut self, message: String) {
        let up_next_waited = std::mem::take(&mut self.shuffling.up_next_waits) | std::mem::take(&mut self.shuffling.up_next_pending);
        self.shuffling.start = None;
        if up_next_waited && !self.is_active() {
            self.awaiting_next_episode = false;
            self.release_up_next_display();
        }
        self.emit(PlayerEvent::ShuffleEnded { message });
    }

    pub fn open_shuffle_up_next(&mut self) {
        if !self.shuffle.is_active() {
            self.awaiting_next_episode = false;
            return self.release_up_next_display();
        }
        // Next moved the shuffle on already; its pick plays.
        if self.shuffling.start.is_some() { return; }
        let Some(next) = self.shuffle.next().cloned() else {
            self.shuffling.up_next_waits = true;
            self.shuffle.refresh(&self.api.connection_id());
            return self.run_shuffle();
        };
        let (autoplay, asks) = self.up_next_autoplay();
        self.later(move |c| {
            if !c.shuffle.is_active() || c.is_active() { return; }
            c.still_watching_prompt = asks;
            c.emit(PlayerEvent::ShuffleUpNext { next: Box::new(next), autoplay });
            c.later(|c| c.awaiting_next_episode = false);
        });
        // The server replaces an item that can no longer play.
        self.shuffle.refresh(&self.api.connection_id());
        self.run_shuffle();
    }
}
