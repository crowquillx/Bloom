//! A running shuffle: which item plays now and which comes next.
//!
//! The server keeps it (Silo), or Bloom queues pages of random items (Jellyfin). This is a pure
//! state machine: its owner carries out [`Effect`]s and feeds the answers back with the ticket of
//! the call, so an answer for an earlier shuffle or move is recognised and dropped.

use std::collections::{HashMap, VecDeque};

use bloom_models::{MediaItem, NetworkError, Shuffle, ShufflePage, ShuffleScope, ShuffleScopeKind};
use bloom_policy::shuffle::{PAGE_SIZE, REFILL_BELOW, Refill, plan_refill};

const ENDED: &str = "This shuffle has ended.";
const CANNOT_START: &str = "Shuffle could not start.";
const CANNOT_CONTINUE: &str = "Shuffle could not continue.";
const NOTHING_PLAYABLE: &str = "Nothing here can be played.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShuffleState {
    #[default]
    Idle,
    Starting,
    Ready,
    /// The server moves on, or the queue ran dry.
    Moving,
}

/// Which shuffle and call an answer belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket { generation: u64, connection: String, operation: Operation }

#[derive(Clone, Debug, PartialEq, Eq)]
enum Operation { Create, Advance, Skip, Refresh { moves: u64 }, Page, Seasons { series: String } }

#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Create(ShuffleScope),
    Read { id: String },
    Advance { id: String, current: String },
    Skip { id: String, next: String },
    Page { scope: ShuffleScope, count: usize },
    Seasons { series: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Shuffle(Box<Shuffle>),
    Page(ShufflePage),
    Seasons(Vec<MediaItem>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Call(Ticket, Call),
    /// Forget it on the server; the answer does not matter.
    Delete { id: String },
    /// Play this now.
    Play(Box<MediaItem>),
    NextChanged,
    /// The shuffle is over.
    Failed(String),
}

#[derive(Debug, Default)]
pub struct ShuffleSession {
    generation: u64,
    run: Option<Run>,
    effects: Vec<Effect>,
}

#[derive(Debug)]
struct Run {
    state: ShuffleState,
    /// Counts moves, so a refresh asked for before one is ignored.
    moves: u64,
    connection: String,
    scope: ShuffleScope,
    current: Option<MediaItem>,
    /// `current` still has to be handed out.
    current_pending: bool,
    source: Source,
    seasons: HashMap<String, HashMap<i32, String>>,
    awaiting_seasons: Option<String>,
}

#[derive(Debug)]
enum Source {
    Server { id: String, next: Option<Box<MediaItem>>, skipping: bool, advance_after_skip: bool },
    Local(LocalQueue),
}

#[derive(Debug, Default)]
struct LocalQueue {
    queue: VecDeque<MediaItem>,
    handed_out: Vec<String>,
    reading: bool,
    stale_reads: u32,
    exhausted: bool,
    /// Up Next waits for an item.
    wanted: bool,
}

/// `Err` carries the message when the shuffle ends, and whether the server should be told.
type Step = Result<(), (String, bool)>;

fn existing(item: MediaItem) -> Option<MediaItem> { (!item.item_id().is_empty()).then_some(item) }

fn message(error: &NetworkError, fallback: &str) -> String {
    if error.user_message.is_empty() { fallback.to_owned() } else { error.user_message.clone() }
}

impl ShuffleSession {
    pub fn new() -> Self { Self::default() }

    pub fn state(&self) -> ShuffleState { self.run.as_ref().map_or(ShuffleState::Idle, |run| run.state) }
    pub fn is_active(&self) -> bool { self.run.is_some() }
    pub fn scope(&self) -> Option<&ShuffleScope> { self.run.as_ref().map(|run| &run.scope) }
    pub fn current(&self) -> Option<&MediaItem> { self.run.as_ref()?.current.as_ref() }

    pub fn next(&self) -> Option<&MediaItem> {
        match &self.run.as_ref()?.source {
            Source::Server { next, .. } => next.as_deref(),
            Source::Local(local) => local.queue.front(),
        }
    }

    /// What the owner has to do since the last call.
    pub fn take_effects(&mut self) -> Vec<Effect> { std::mem::take(&mut self.effects) }

    /// Starts over with `scope`. `server` says whether the server keeps the shuffle.
    pub fn start(&mut self, scope: ShuffleScope, connection: &str, server: bool) {
        self.stop(connection);
        self.generation += 1;
        self.run = Some(Run {
            state: ShuffleState::Starting,
            moves: 0,
            connection: connection.to_owned(),
            scope: scope.clone(),
            current: None,
            current_pending: false,
            source: if server {
                Source::Server { id: String::new(), next: None, skipping: false, advance_after_skip: false }
            } else {
                Source::Local(LocalQueue::default())
            },
            seasons: HashMap::new(),
            awaiting_seasons: None,
        });
        if server { self.call(Operation::Create, Call::Create(scope)); } else { self.read_page(); }
    }

    /// Moves to the next item and plays it.
    pub fn advance(&mut self, connection: &str) {
        let Some(run) = &mut self.run else { return };
        if let Source::Server { skipping: true, advance_after_skip, .. } = &mut run.source {
            *advance_after_skip = true;
            return;
        }
        if run.state != ShuffleState::Ready || !self.still_on(connection) { return; }
        let Some(run) = &mut self.run else { return };
        run.moves += 1;
        match &mut run.source {
            Source::Server { id, .. } => {
                let call = Call::Advance { id: id.clone(), current: item_id(run.current.as_ref()) };
                run.state = ShuffleState::Moving;
                self.call(Operation::Advance, call);
            }
            Source::Local(local) => {
                local.exhausted = false;
                match local.queue.pop_front() {
                    None => {
                        run.state = ShuffleState::Moving;
                        run.current = None;
                    }
                    Some(item) => {
                        run.current = Some(item);
                        run.current_pending = true;
                        self.hand_out();
                        self.effects.push(Effect::NextChanged);
                    }
                }
                self.refill();
            }
        }
    }

    /// Replaces the next item with another one.
    pub fn skip_next(&mut self, connection: &str) {
        if self.state() != ShuffleState::Ready || !self.still_on(connection) { return; }
        let Some(run) = &mut self.run else { return };
        run.moves += 1;
        match &mut run.source {
            Source::Server { id, next, skipping, .. } => {
                let Some(next) = next else { return };
                let call = Call::Skip { id: id.clone(), next: next.item_id().to_owned() };
                *skipping = true;
                run.state = ShuffleState::Moving;
                self.call(Operation::Skip, call);
            }
            Source::Local(local) => {
                let Some(skipped) = local.queue.pop_front() else { return };
                if local.queue.is_empty() && !local.reading {
                    // Nothing else is left to offer.
                    local.queue.push_back(skipped);
                } else {
                    local.handed_out.retain(|id| id != skipped.item_id());
                }
                self.effects.push(Effect::NextChanged);
                self.refill();
            }
        }
    }

    /// Makes sure the next item can still play, or looks for one.
    pub fn refresh(&mut self, connection: &str) {
        if self.state() != ShuffleState::Ready || !self.still_on(connection) { return; }
        let Some(run) = &mut self.run else { return };
        match &mut run.source {
            Source::Server { id, .. } if !id.is_empty() => {
                let (call, moves) = (Call::Read { id: id.clone() }, run.moves);
                self.call(Operation::Refresh { moves }, call);
            }
            Source::Server { .. } => {}
            Source::Local(local) if local.queue.is_empty() => {
                local.wanted = true;
                local.exhausted = false;
                self.read_page();
            }
            Source::Local(_) => {}
        }
    }

    /// Ends it. The server is told unless Bloom moved on to another `connection`.
    pub fn stop(&mut self, connection: &str) {
        let run = self.run.take().filter(|run| run.connection == connection);
        if let Some(Run { source: Source::Server { id, .. }, .. }) = run && !id.is_empty() {
            self.effects.push(Effect::Delete { id });
        }
    }

    pub fn answer(&mut self, ticket: &Ticket, reply: Result<Reply, NetworkError>) {
        let Some(run) = &self.run else { return };
        if ticket.generation != self.generation || ticket.connection != run.connection { return; }
        let step = match reply {
            Ok(reply) => self.accept(&ticket.operation, reply),
            Err(error) => self.reject(&ticket.operation, &error),
        };
        if let Err((message, tell_server)) = step { self.fail(message, tell_server); }
    }

    fn accept(&mut self, operation: &Operation, reply: Reply) -> Step {
        let Some(run) = &mut self.run else { return Ok(()) };
        match (operation, reply) {
            (Operation::Page, Reply::Page(page)) => return self.accept_page(page),
            (Operation::Seasons { series }, Reply::Seasons(seasons)) => {
                if run.awaiting_seasons.as_ref() != Some(series) { return Ok(()); }
                let by_number = seasons
                    .iter()
                    .filter(|season| !season.item_id().is_empty())
                    .filter_map(|season| Some((season.index_number.filter(|&number| number >= 0)?, season.item_id().to_owned())))
                    .collect();
                run.awaiting_seasons = None;
                run.seasons.insert(series.clone(), by_number);
                self.hand_out();
            }
            (Operation::Refresh { moves }, Reply::Shuffle(shuffle)) => {
                let Source::Server { next, .. } = &mut run.source else { return Ok(()) };
                let current = item_id(run.current.as_ref());
                if run.state != ShuffleState::Ready || *moves != run.moves || shuffle.current.item_id() != current { return Ok(()); }
                let fresh = existing(shuffle.next);
                if item_id(fresh.as_ref()) != item_id(next.as_deref()) {
                    *next = fresh.map(Box::new);
                    self.effects.push(Effect::NextChanged);
                }
            }
            (Operation::Create | Operation::Advance, Reply::Shuffle(shuffle)) => {
                let shuffle = *shuffle;
                let Source::Server { id, next, .. } = &mut run.source else { return Ok(()) };
                if *operation == Operation::Create {
                    *id = shuffle.shuffle_id;
                    if !shuffle.scope_title.is_empty() { run.scope.title = shuffle.scope_title; }
                }
                *next = existing(shuffle.next).map(Box::new);
                run.current = existing(shuffle.current);
                run.current_pending = true;
                run.state = ShuffleState::Ready;
                self.hand_out();
                self.effects.push(Effect::NextChanged);
            }
            (Operation::Skip, Reply::Shuffle(shuffle)) => {
                if let Source::Server { next, .. } = &mut run.source { *next = existing(shuffle.next).map(Box::new); }
                self.skipped();
            }
            _ => {}
        }
        Ok(())
    }

    fn reject(&mut self, operation: &Operation, error: &NetworkError) -> Step {
        let Some(run) = &mut self.run else { return Ok(()) };
        log::warn!(target: "bloom.playback", "Shuffle request failed: {}", error.user_message);
        let gone = error.http_status == Some(404) && *operation != Operation::Create;
        match operation {
            Operation::Seasons { series } => {
                // The item plays without a season rather than not at all.
                if run.awaiting_seasons.as_ref() == Some(series) {
                    run.awaiting_seasons = None;
                    self.hand_out_without_season();
                }
                Ok(())
            }
            Operation::Page => {
                let Source::Local(local) = &mut run.source else { return Ok(()) };
                local.reading = false;
                let needed = run.state != ShuffleState::Ready || (local.wanted && local.queue.is_empty());
                if needed { Err((message(error, CANNOT_CONTINUE), false)) } else { Ok(()) }
            }
            _ if gone => Err((ENDED.to_owned(), false)),
            Operation::Refresh { .. } => Ok(()),
            Operation::Skip => {
                self.skipped();
                Ok(())
            }
            Operation::Create => Err((message(error, CANNOT_START), false)),
            Operation::Advance => Err((message(error, CANNOT_CONTINUE), error.http_status.is_some())),
        }
    }

    fn skipped(&mut self) {
        let Some(run) = &mut self.run else { return };
        let Source::Server { skipping, advance_after_skip, .. } = &mut run.source else { return };
        *skipping = false;
        let advance = std::mem::take(advance_after_skip);
        run.state = ShuffleState::Ready;
        let connection = run.connection.clone();
        if advance { self.advance(&connection); }
        self.effects.push(Effect::NextChanged);
    }

    fn accept_page(&mut self, page: ShufflePage) -> Step {
        let Some(run) = &mut self.run else { return Ok(()) };
        let Source::Local(local) = &mut run.source else { return Ok(()) };
        local.reading = false;
        let current = item_id(run.current.as_ref());
        let total = usize::try_from(page.total).unwrap_or(0);
        let mut new_round = false;
        let accepted = match plan_refill(page.items, &local.handed_out, &current, total, local.stale_reads) {
            Refill::Empty if run.current.is_none() && local.queue.is_empty() => return Err((NOTHING_PLAYABLE.to_owned(), false)),
            Refill::Empty => Vec::new(),
            Refill::ReadAgain => {
                local.stale_reads += 1;
                self.read_page();
                return Ok(());
            }
            Refill::NewRound(items) => {
                new_round = true;
                local.handed_out = Some(current).filter(|id| !id.is_empty()).into_iter()
                    .chain(local.queue.iter().map(|item| item.item_id().to_owned()))
                    .collect();
                items
            }
            Refill::Queue(items) => items,
        };
        local.stale_reads = 0;
        let before = local.queue.len();
        let first = accepted.first().cloned();
        for item in accepted {
            if local.handed_out.iter().any(|id| id == item.item_id()) { continue; }
            local.handed_out.push(item.item_id().to_owned());
            local.queue.push_back(item);
        }
        if new_round && local.queue.is_empty() && let Some(only) = first {
            // One playable item in all: it plays again.
            local.queue.push_back(only);
        }
        local.exhausted = local.queue.len() == before;
        if run.state != ShuffleState::Ready {
            let Some(item) = local.queue.pop_front() else { return Err((NOTHING_PLAYABLE.to_owned(), false)) };
            if !local.queue.is_empty() { local.wanted = false; }
            run.current = Some(item);
            run.current_pending = true;
            run.state = ShuffleState::Ready;
            self.hand_out();
        } else if local.queue.is_empty() {
            if local.wanted { return Err((CANNOT_CONTINUE.to_owned(), false)); }
        } else {
            local.wanted = false;
        }
        self.effects.push(Effect::NextChanged);
        self.refill();
        Ok(())
    }

    /// Plays the current item, after finding the season an episode did not name: its track
    /// choices are kept per season.
    fn hand_out(&mut self) {
        let Some(run) = &mut self.run else { return };
        let Some(item) = run.current.as_mut().filter(|_| run.current_pending) else { return };
        if item.is_episode() && item.season_id.is_empty() {
            let season = if run.scope.kind == ShuffleScopeKind::Season {
                Some(run.scope.id.clone())
            } else if item.series_id.is_empty() {
                None
            } else if let Some(seasons) = run.seasons.get(&item.series_id) {
                item.parent_index_number.and_then(|number| seasons.get(&number).cloned())
            } else {
                let series = item.series_id.clone();
                if run.awaiting_seasons.as_ref() != Some(&series) {
                    run.awaiting_seasons = Some(series.clone());
                    self.call(Operation::Seasons { series: series.clone() }, Call::Seasons { series });
                }
                return;
            };
            if let Some(season) = season {
                item.season_id.clone_from(&season);
                item.parent_id = season;
            }
        }
        self.hand_out_without_season();
    }

    fn hand_out_without_season(&mut self) {
        let Some(run) = &mut self.run else { return };
        let Some(item) = run.current.clone().filter(|_| run.current_pending) else { return };
        run.current_pending = false;
        self.effects.push(Effect::Play(Box::new(item)));
    }

    fn refill(&mut self) {
        let Some(Run { source: Source::Local(local), .. }) = &self.run else { return };
        if !local.exhausted && local.queue.len() <= REFILL_BELOW { self.read_page(); }
    }

    fn read_page(&mut self) {
        let Some(Run { source: Source::Local(local), scope, .. }) = &mut self.run else { return };
        if std::mem::replace(&mut local.reading, true) { return; }
        let call = Call::Page { scope: scope.clone(), count: PAGE_SIZE };
        self.call(Operation::Page, call);
    }

    fn call(&mut self, operation: Operation, call: Call) {
        let Some(run) = &self.run else { return };
        let ticket = Ticket { generation: self.generation, connection: run.connection.clone(), operation };
        self.effects.push(Effect::Call(ticket, call));
    }

    fn still_on(&mut self, connection: &str) -> bool {
        if self.run.as_ref().is_some_and(|run| run.connection == connection) { return true; }
        self.fail(ENDED.to_owned(), false);
        false
    }

    fn fail(&mut self, message: String, tell_server: bool) {
        log::warn!(target: "bloom.playback", "Shuffle ended: {message}");
        let connection = self.run.as_ref().map(|run| run.connection.clone()).filter(|_| tell_server);
        match connection {
            Some(connection) => self.stop(&connection),
            None => self.run = None,
        }
        self.effects.push(Effect::Failed(message));
    }
}

fn item_id(item: Option<&MediaItem>) -> String { item.map(|item| item.item_id().to_owned()).unwrap_or_default() }

#[cfg(test)]
mod tests;
