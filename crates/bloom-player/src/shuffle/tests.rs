use super::*;
use bloom_models::{MediaRef, MediaType};
use std::collections::BTreeSet;

const HOME: &str = "connection-1";

fn item(id: &str, media_type: MediaType) -> MediaItem { MediaItem { media: MediaRef::new(HOME, id), media_type, ..MediaItem::default() } }
fn movie(id: &str) -> MediaItem { item(id, MediaType::Movie) }

fn episode(id: &str, series: &str, season_number: i32, season: &str) -> MediaItem {
    let mut episode = item(id, MediaType::Episode);
    episode.series_id = series.into();
    episode.season_id = season.into();
    episode.parent_id = if season.is_empty() { series } else { season }.into();
    episode.parent_index_number = Some(season_number);
    episode.index_number = Some(1);
    episode.user_state.position_ms = 600_000;
    episode
}

fn season(id: &str, number: i32) -> MediaItem { MediaItem { index_number: Some(number), ..item(id, MediaType::Season) } }

fn scope(kind: ShuffleScopeKind, id: &str) -> ShuffleScope {
    ShuffleScope { kind, id: id.into(), title: "Dark".into(), connection_id: String::new() }
}

fn server_shuffle(current: MediaItem, next: MediaItem) -> Reply {
    Reply::Shuffle(Box::new(Shuffle { shuffle_id: "shuffle-1".into(), scope_title: "Dark".into(), current, next }))
}

fn page(items: Vec<MediaItem>, total: i32) -> Reply { Reply::Page(ShufflePage { items, total }) }
fn error(status: Option<u16>) -> NetworkError { NetworkError { http_status: status, ..NetworkError::default() } }

/// The session with everything it asked for.
struct Rig { session: ShuffleSession, calls: Vec<(Ticket, Call)>, played: Vec<MediaItem>, failed: Vec<String>, deleted: Vec<String>, next_changes: usize, connection: String }

impl Rig {
    fn new() -> Self {
        Self { session: ShuffleSession::new(), calls: vec![], played: vec![], failed: vec![], deleted: vec![], next_changes: 0, connection: HOME.into() }
    }

    fn collect(&mut self) {
        for effect in self.session.take_effects() {
            match effect {
                Effect::Call(ticket, call) => self.calls.push((ticket, call)),
                Effect::Delete { id } => self.deleted.push(id),
                Effect::Play(item) => self.played.push(*item),
                Effect::NextChanged => self.next_changes += 1,
                Effect::Failed(message) => self.failed.push(message),
            }
        }
    }

    fn start(&mut self, kind: ShuffleScopeKind, id: &str, server: bool) {
        self.session.start(scope(kind, id), &self.connection.clone(), server);
        self.collect();
    }
    fn advance(&mut self) { self.session.advance(&self.connection.clone()); self.collect(); }
    fn skip(&mut self) { self.session.skip_next(&self.connection.clone()); self.collect(); }
    fn refresh(&mut self) { self.session.refresh(&self.connection.clone()); self.collect(); }
    fn stop(&mut self) { self.session.stop(&self.connection.clone()); self.collect(); }

    /// Answers the last call.
    fn reply(&mut self, reply: Result<Reply, NetworkError>) {
        let ticket = self.calls.last().expect("a call to answer").0.clone();
        self.session.answer(&ticket, reply);
        self.collect();
    }
    fn answer(&mut self, reply: Reply) { self.reply(Ok(reply)); }
    fn fail(&mut self, status: Option<u16>) { self.reply(Err(error(status))); }

    fn last_call(&self) -> &Call { &self.calls.last().unwrap().1 }
    fn pages(&self) -> usize { self.calls.iter().filter(|(_, call)| matches!(call, Call::Page { .. })).count() }
    fn season_lookups(&self) -> usize { self.calls.iter().filter(|(_, call)| matches!(call, Call::Seasons { .. })).count() }
    fn next_id(&self) -> &str { self.session.next().map_or("", MediaItem::item_id) }
    fn current_id(&self) -> &str { self.session.current().map_or("", MediaItem::item_id) }
    fn last_played(&self) -> &MediaItem { self.played.last().unwrap() }
}

#[test]
fn server_shuffle_starts_advances_skips_and_stops() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Library, "7", true);
    assert_eq!(rig.session.state(), ShuffleState::Starting);
    assert!(matches!(rig.last_call(), Call::Create(scope) if scope.id == "7"));
    rig.answer(server_shuffle(movie("m1"), movie("m2")));
    assert_eq!(rig.session.state(), ShuffleState::Ready);
    assert_eq!((rig.played.len(), rig.last_played().item_id(), rig.next_id()), (1, "m1", "m2"));

    rig.advance();
    assert_eq!(rig.session.state(), ShuffleState::Moving);
    assert_eq!(*rig.last_call(), Call::Advance { id: "shuffle-1".into(), current: "m1".into() });
    rig.answer(server_shuffle(movie("m2"), movie("m3")));
    assert_eq!((rig.played.len(), rig.last_played().item_id(), rig.current_id()), (2, "m2", "m2"));

    rig.skip();
    assert_eq!(*rig.last_call(), Call::Skip { id: "shuffle-1".into(), next: "m3".into() });
    rig.answer(server_shuffle(movie("m2"), movie("m4")));
    assert_eq!((rig.played.len(), rig.next_id()), (2, "m4"), "the playing item stays");

    rig.refresh();
    assert_eq!(*rig.last_call(), Call::Read { id: "shuffle-1".into() });
    rig.answer(server_shuffle(movie("m2"), movie("m5")));
    assert_eq!(rig.next_id(), "m5");

    rig.stop();
    assert_eq!(rig.deleted, ["shuffle-1"]);
    assert!(!rig.session.is_active());
    rig.answer(server_shuffle(movie("m9"), movie("m8")));
    assert_eq!(rig.played.len(), 2);
}

#[test]
fn server_episode_resolves_its_own_season() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Series, "series-1", true);
    rig.answer(server_shuffle(episode("e1", "series-1", 2, ""), episode("e2", "series-1", 1, "")));
    assert!(rig.played.is_empty(), "it waits for its season");
    assert_eq!(*rig.last_call(), Call::Seasons { series: "series-1".into() });
    rig.answer(Reply::Seasons(vec![season("season-a", 1), season("season-b", 2)]));
    assert_eq!((rig.last_played().season_id.as_str(), rig.last_played().parent_id.as_str()), ("season-b", "season-b"));

    rig.advance();
    rig.answer(server_shuffle(episode("e2", "series-1", 1, ""), episode("e3", "series-1", 2, "")));
    assert_eq!((rig.season_lookups(), rig.played.len()), (1, 2), "the list is remembered");
    assert_eq!(rig.last_played().season_id, "season-a");

    rig.start(ShuffleScopeKind::Season, "season-x", true);
    rig.answer(server_shuffle(episode("e7", "series-2", 4, ""), episode("e8", "series-2", 4, "")));
    assert_eq!((rig.season_lookups(), rig.last_played().season_id.as_str()), (1, "season-x"));

    rig.start(ShuffleScopeKind::Series, "series-3", true);
    rig.answer(server_shuffle(episode("e9", "series-3", 1, ""), episode("e10", "series-3", 1, "")));
    rig.fail(None);
    assert_eq!((rig.last_played().item_id(), rig.last_played().season_id.as_str()), ("e9", ""), "it plays without one");
}

#[test]
fn server_shuffle_ends_when_gone_or_stuck() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Series, "series-1", true);
    rig.reply(Err(NetworkError { user_message: "Nothing here can be played.".into(), ..error(Some(409)) }));
    assert!(!rig.session.is_active());
    assert_eq!(rig.failed, ["Nothing here can be played."]);
    assert!(rig.deleted.is_empty());

    let begin = |rig: &mut Rig| {
        rig.start(ShuffleScopeKind::Library, "7", true);
        rig.answer(server_shuffle(movie("m1"), movie("m2")));
    };
    begin(&mut rig);
    rig.advance();
    rig.fail(Some(404));
    assert!(!rig.session.is_active());
    assert_eq!(rig.failed.last().unwrap(), "This shuffle has ended.");
    assert!(rig.deleted.is_empty(), "the server forgot it already");

    begin(&mut rig);
    rig.advance();
    rig.fail(Some(503));
    assert_eq!((rig.failed.len(), rig.deleted.as_slice()), (3, &["shuffle-1".to_owned()][..]));

    begin(&mut rig);
    rig.skip();
    rig.fail(Some(503));
    assert_eq!((rig.failed.len(), rig.session.state(), rig.next_id()), (3, ShuffleState::Ready, "m2"));
}

#[test]
fn advance_during_a_skip_runs_after_it() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Library, "7", true);
    rig.answer(server_shuffle(movie("m1"), movie("m2")));
    rig.skip();
    rig.advance();
    assert!(matches!(rig.last_call(), Call::Skip { .. }));
    rig.answer(server_shuffle(movie("m1"), movie("m3")));
    assert!(matches!(rig.last_call(), Call::Advance { current, .. } if current == "m1"));
    rig.answer(server_shuffle(movie("m3"), movie("m4")));
    assert_eq!(rig.last_played().item_id(), "m3");
}

#[test]
fn replies_for_another_connection_or_shuffle_are_dropped() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Library, "7", true);
    let mut foreign = rig.calls.last().unwrap().0.clone();
    foreign.connection = "connection-2".into();
    rig.session.answer(&foreign, Ok(server_shuffle(movie("m1"), movie("m2"))));
    rig.collect();
    assert!(rig.played.is_empty());
    assert_eq!(rig.session.state(), ShuffleState::Starting);

    let earlier = rig.calls.last().unwrap().0.clone();
    rig.start(ShuffleScopeKind::Library, "8", true);
    rig.session.answer(&earlier, Ok(server_shuffle(movie("m1"), movie("m2"))));
    rig.collect();
    assert!(rig.played.is_empty());
    rig.answer(server_shuffle(movie("m5"), movie("m6")));
    assert_eq!(rig.played.len(), 1);

    rig.connection = "connection-2".into();
    rig.stop();
    assert!(rig.deleted.is_empty(), "the other server knows no such shuffle");
}

#[test]
fn local_shuffle_queues_without_repeats_and_refills() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Season, "season-1", false);
    assert!(matches!(rig.last_call(), Call::Page { count: PAGE_SIZE, .. }));
    let four: Vec<_> = ["e1", "e2", "e3", "e4"].map(|id| episode(id, "s", 1, "season-1")).into();
    rig.answer(page(four.clone(), 4));
    assert_eq!((rig.played.len(), rig.next_id(), rig.pages()), (1, "e2", 1));
    let mut order = vec![rig.current_id().to_owned()];
    rig.advance();
    order.push(rig.current_id().to_owned());
    assert_eq!(rig.pages(), 2, "two left: read ahead");
    rig.answer(page(four, 4));
    for _ in 0..2 {
        rig.advance();
        order.push(rig.current_id().to_owned());
    }
    assert_eq!(order, ["e1", "e2", "e3", "e4"]);
    assert_eq!(rig.next_id(), "e1", "a new round");
    rig.advance();
    assert_eq!((rig.current_id(), rig.played.len(), rig.season_lookups()), ("e1", 5, 0));
    assert_eq!(rig.last_played().user_state.position_ms, 600_000);

    rig.start(ShuffleScopeKind::Season, "season-1", false);
    rig.answer(page(vec![episode("e1", "s", 1, "season-1")], 30));
    assert!(rig.session.next().is_none());
    rig.advance();
    assert_eq!(rig.session.state(), ShuffleState::Moving);
    rig.answer(page(vec![episode("e5", "s", 1, "season-1")], 30));
    assert_eq!((rig.session.state(), rig.last_played().item_id()), (ShuffleState::Ready, "e5"));
}

#[test]
fn local_skip_returns_the_item_to_the_pool() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Library, "lib", false);
    rig.answer(page(["m1", "m2", "m3", "m4"].map(movie).into(), 4));
    assert_eq!(rig.next_id(), "m2");
    rig.skip();
    assert_eq!(rig.next_id(), "m3");
    rig.answer(page(vec![movie("m2"), movie("m1")], 4));
    for _ in 0..3 { rig.advance(); }
    assert_eq!(rig.current_id(), "m2");
}

#[test]
fn local_shuffle_with_nothing_playable_fails() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Series, "series-1", false);
    rig.answer(page(vec![item("s1", MediaType::Series)], 1));
    assert_eq!(rig.failed, ["Nothing here can be played."]);
    assert!(!rig.session.is_active());
    rig.start(ShuffleScopeKind::Series, "series-1", false);
    rig.fail(Some(500));
    assert_eq!(rig.failed.len(), 2);
    assert!(rig.deleted.is_empty());
}

#[test]
fn small_local_scopes_stop_reading_and_always_have_a_next() {
    for total in 1..=3 {
        let all: Vec<_> = (1..=total).map(|i| movie(&format!("m{i}"))).collect();
        let mut rig = Rig::new();
        let answer_pages = |rig: &mut Rig, answered: &mut usize| {
            while *answered < rig.calls.len() {
                assert!(rig.calls.len() < 40, "reads forever");
                let ticket = rig.calls[*answered].0.clone();
                *answered += 1;
                rig.session.answer(&ticket, Ok(page(all.clone(), total)));
                rig.collect();
            }
        };
        let mut answered = 0;
        rig.start(ShuffleScopeKind::Library, "lib", false);
        answer_pages(&mut rig, &mut answered);
        assert_eq!((rig.session.state(), rig.played.len()), (ShuffleState::Ready, 1));
        assert!(rig.pages() <= 3);
        let mut order = vec![rig.current_id().to_owned()];
        for pick in 1..=3 * total {
            assert!(rig.session.next().is_some(), "pick {pick} of {total}");
            let before = rig.pages();
            rig.advance();
            answer_pages(&mut rig, &mut answered);
            assert_eq!((rig.session.state(), rig.played.len()), (ShuffleState::Ready, pick as usize + 1));
            assert!(rig.pages() - before <= 2);
            order.push(rig.current_id().to_owned());
        }
        assert!(rig.failed.is_empty());
        let total = total as usize;
        for round in order.chunks_exact(total) { assert_eq!(round.iter().collect::<BTreeSet<_>>().len(), total, "{order:?}"); }
        if total > 1 { assert!(order.windows(2).all(|pair| pair[0] != pair[1]), "{order:?}"); }
    }
}

#[test]
fn failed_refill_while_up_next_waits_ends_the_shuffle() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Library, "lib", false);
    rig.answer(page(vec![movie("m1"), movie("m2")], 30));
    assert_eq!(rig.next_id(), "m2");
    rig.fail(Some(503));
    assert!(rig.session.is_active() && rig.failed.is_empty(), "nothing needed it yet");
    rig.advance();
    assert_eq!((rig.current_id(), rig.next_id()), ("m2", ""));
    let reads = rig.pages();
    rig.refresh();
    assert_eq!(rig.pages(), reads, "one is on its way");
    rig.fail(Some(503));
    assert!(!rig.session.is_active());
    assert_eq!(rig.failed.len(), 1);

    rig.start(ShuffleScopeKind::Library, "lib", false);
    rig.answer(page(vec![movie("m1")], 30));
    rig.fail(Some(503));
    assert!(rig.session.is_active() && rig.session.next().is_none());
    rig.refresh();
    assert_eq!(rig.pages(), reads + 3);
    rig.fail(Some(503));
    assert!(!rig.session.is_active());
    assert_eq!(rig.failed.len(), 2);
}

#[test]
fn dropped_requests_end_a_starting_or_moving_shuffle() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Library, "7", true);
    rig.fail(None);
    assert!(!rig.session.is_active());
    let begin = |rig: &mut Rig| {
        rig.start(ShuffleScopeKind::Library, "7", true);
        rig.answer(server_shuffle(movie("m1"), movie("m2")));
    };
    begin(&mut rig);
    rig.advance();
    rig.fail(None);
    assert!(!rig.session.is_active());
    assert_eq!(rig.failed.len(), 2);
    assert!(rig.deleted.is_empty());

    begin(&mut rig);
    rig.connection = "connection-2".into();
    let calls = rig.calls.len();
    rig.advance();
    assert!(!rig.session.is_active());
    assert_eq!((rig.failed.len(), rig.calls.len()), (3, calls));
    assert!(rig.deleted.is_empty());
}

#[test]
fn season_listing_failures_are_not_kept() {
    let mut rig = Rig::new();
    rig.start(ShuffleScopeKind::Series, "series-1", true);
    rig.answer(server_shuffle(episode("e1", "series-1", 2, ""), episode("e2", "series-1", 1, "")));
    rig.fail(None);
    assert_eq!((rig.played.len(), rig.last_played().season_id.as_str()), (1, ""));
    rig.advance();
    rig.answer(server_shuffle(episode("e2", "series-1", 1, ""), episode("e3", "series-1", 2, "")));
    assert_eq!((rig.season_lookups(), rig.played.len()), (2, 1));
    rig.answer(Reply::Seasons(vec![season("season-a", 1)]));
    assert_eq!((rig.played.len(), rig.last_played().season_id.as_str()), (2, "season-a"));

    rig.start(ShuffleScopeKind::Series, "series-1", true);
    rig.answer(server_shuffle(episode("e2", "series-1", 1, ""), episode("e3", "series-1", 2, "")));
    assert_eq!(rig.season_lookups(), 3, "each shuffle looks for itself");
}
