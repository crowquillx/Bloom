use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use bloom_http::{CancelToken, HttpTransport};
use bloom_rt::{Executor, Notifier, Observable, TimerHandle, Timers};

use crate::jellyfin::JellyfinBrowser;
use crate::mdns::MdnsBrowser;
use crate::search::{Candidate, Search};
use crate::{CandidateValidator, DiscoveredServer, LOG, LanServerAdvert, LanServerBrowser, PublicIdentityValidator, SavedServer};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiscoveryState {
    pub active: bool,
    /// False when no browser can run here. The screen hides its list then.
    pub available: bool,
    pub searching: bool,
    /// In the order they confirmed.
    pub servers: Vec<DiscoveredServer>,
}

/// When a search asks, and when it closes its sockets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timing { pub window: Duration, pub queries: Vec<Duration> }

impl Default for Timing {
    /// The spacing of RFC 6762 §5.2.
    fn default() -> Self { Self { window: Duration::from_secs(20), queries: [0, 1, 3, 7, 15].map(Duration::from_secs).into() } }
}

/// Lists the media servers on the local network while a screen that shows them is active.
///
/// Each activation is one bounded search. Every advert is a candidate until its server confirms the
/// advertised id. Deactivating closes the sockets, cancels running checks and clears the list.
/// Clones share the service.
#[derive(Clone)]
pub struct ServerDiscovery(Arc<Shared>);

type SavedServers = Box<dyn Fn() -> Vec<SavedServer> + Send + Sync>;

struct Shared {
    state: Observable<DiscoveryState>,
    validator: Option<Arc<dyn CandidateValidator>>,
    timers: Timers,
    executor: Executor,
    timing: Timing,
    saved: SavedServers,
    work: Mutex<Work>,
}

#[derive(Default)]
struct Work {
    browsers: Vec<Box<dyn LanServerBrowser>>,
    /// Which of `browsers` started.
    running: Vec<usize>,
    /// Numbers the searches, so that late adverts and checks of an earlier one are ignored.
    generation: u64,
    search: Search,
    cancel: CancelToken,
    timers: Vec<TimerHandle>,
}

impl ServerDiscovery {
    /// Silo over multicast DNS and Jellyfin's UDP broadcast, confirmed through `transport`, which
    /// should not be one that carries a session. `saved` lists the connections the user has.
    pub fn new(
        transport: HttpTransport, timers: Timers, executor: Executor, notifier: Notifier,
        saved: impl Fn() -> Vec<SavedServer> + Send + Sync + 'static,
    ) -> Self {
        let browsers: Vec<Box<dyn LanServerBrowser>> = vec![Box::new(MdnsBrowser::silo()), Box::new(JellyfinBrowser::new())];
        let validator = Arc::new(PublicIdentityValidator::new(transport));
        Self::with_parts(browsers, Some(validator), Timing::default(), timers, executor, notifier, saved)
    }

    /// Never searches and is never available, for `--test-mode`.
    pub fn inert(notifier: Notifier) -> Self {
        Self::with_parts(Vec::new(), None, Timing::default(), Timers::new(), Executor::inline(), notifier, Vec::new)
    }

    pub fn with_parts(
        browsers: Vec<Box<dyn LanServerBrowser>>, validator: Option<Arc<dyn CandidateValidator>>, timing: Timing,
        timers: Timers, executor: Executor, notifier: Notifier, saved: impl Fn() -> Vec<SavedServer> + Send + Sync + 'static,
    ) -> Self {
        let state = Observable::new(DiscoveryState::default(), notifier);
        let work = Mutex::new(Work { browsers, ..Work::default() });
        Self(Arc::new(Shared { state, validator, timers, executor, timing, saved: Box::new(saved), work }))
    }

    pub fn state(&self) -> &Observable<DiscoveryState> { &self.0.state }

    /// Starts a search, or ends the one running.
    pub fn set_active(&self, active: bool) {
        let mut work = self.0.lock();
        if !self.0.state.update_if(|state| std::mem::replace(&mut state.active, active) != active) { return; }
        self.0.end(&mut work);
        if active { self.0.begin(&mut work); }
    }

    /// Starts a fresh search, with an empty list, if active.
    pub fn refresh(&self) {
        let mut work = self.0.lock();
        if !self.0.state.read(|state| state.active) { return; }
        self.0.end(&mut work);
        self.0.begin(&mut work);
    }
}

impl Shared {
    // Every change of `state` happens under this lock, so none is lost or out of order.
    fn lock(&self) -> MutexGuard<'_, Work> { self.work.lock().unwrap() }

    fn begin(self: &Arc<Self>, work: &mut Work) {
        let generation = work.generation;
        for (at, browser) in work.browsers.iter_mut().enumerate() {
            let shared = Arc::downgrade(self);
            let found = Arc::new(move |advert| if let Some(shared) = shared.upgrade() { shared.announce(generation, advert) });
            if browser.start(found) { work.running.push(at); }
        }
        let available = !work.running.is_empty() && self.validator.is_some();
        self.state.update_if(|state| std::mem::replace(&mut state.available, available) != available);
        if !available { return stop_browsers(work); }
        log::debug!(target: LOG, "Searching the local network with {} browsers", work.running.len());
        // `Timers::after` never runs a job on the calling thread, so holding the lock here is fine.
        let schedule = |delay, step: fn(&Shared, &mut Work)| {
            let shared: Weak<Self> = Arc::downgrade(self);
            self.timers.after(delay, move || {
                let Some(shared) = shared.upgrade() else { return };
                let mut work = shared.lock();
                if work.generation == generation { step(&shared, &mut work); }
            })
        };
        for delay in &self.timing.queries {
            if delay.is_zero() { query(work); } else { work.timers.push(schedule(*delay, |_, work| query(work))); }
        }
        // The window closes the sockets; checks already running finish.
        work.timers.push(schedule(self.timing.window, |shared, work| { stop_browsers(work); shared.update_searching(work); }));
        self.update_searching(work);
    }

    fn end(&self, work: &mut Work) {
        work.generation += 1;
        stop_browsers(work);
        work.timers.clear();
        std::mem::take(&mut work.cancel).cancel();
        work.search = Search::default();
        self.state.update_if(|state| {
            let changed = state.searching || !state.servers.is_empty();
            state.searching = false;
            state.servers.clear();
            changed
        });
    }

    fn announce(self: &Arc<Self>, generation: u64, advert: LanServerAdvert) {
        let mut work = self.lock();
        if work.generation != generation || work.running.is_empty() { return; }
        work.search.announce(advert);
        self.check_next(work);
    }

    /// Starts the checks that fit, and releases the lock first: an inline executor runs them here.
    fn check_next(self: &Arc<Self>, mut work: MutexGuard<'_, Work>) {
        let candidates = work.search.start_checks();
        self.update_searching(&work);
        let (generation, cancel) = (work.generation, work.cancel.clone());
        drop(work);
        for candidate in candidates {
            let (shared, cancel) = (self.clone(), cancel.clone());
            self.executor.spawn(move || shared.check(generation, candidate, &cancel));
        }
    }

    fn check(self: &Arc<Self>, generation: u64, candidate: Candidate, cancel: &CancelToken) {
        let identity = self.validator.as_ref().filter(|_| !cancel.is_canceled())
            .and_then(|validator| validator.validate(candidate.provider, &candidate.url, &candidate.server_id, cancel));
        let saved = (self.saved)();
        let mut work = self.lock();
        if work.generation != generation { return; }
        if let Some(server) = work.search.finish(candidate, identity, &saved) {
            self.state.update(|state| state.servers.push(server));
        }
        self.check_next(work);
    }

    fn update_searching(&self, work: &Work) {
        let searching = !work.running.is_empty() || work.search.is_busy();
        self.state.update_if(|state| std::mem::replace(&mut state.searching, searching) != searching);
    }
}

fn query(work: &mut Work) {
    for &at in &work.running { work.browsers[at].query(); }
}

fn stop_browsers(work: &mut Work) {
    for at in std::mem::take(&mut work.running) { work.browsers[at].stop(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::tests::advert;
    use bloom_models::provider::ProviderKind;
    use crate::{Found, ServerIdentity};
    use std::sync::mpsc;
    use url::Url;

    #[derive(Default)]
    struct Log { starts: usize, queries: usize, running: bool, found: Option<Found> }

    #[derive(Clone)]
    struct FakeBrowser { log: Arc<Mutex<Log>>, available: bool }

    impl LanServerBrowser for FakeBrowser {
        fn start(&mut self, found: Found) -> bool {
            let mut log = self.log.lock().unwrap();
            log.starts += 1;
            (log.running, log.found) = (self.available, Some(found));
            self.available
        }
        fn query(&mut self) { self.log.lock().unwrap().queries += 1; }
        fn stop(&mut self) { self.log.lock().unwrap().running = false; }
    }

    impl FakeBrowser {
        fn new(available: bool) -> Self { Self { log: Arc::default(), available } }
        fn announce(&self, advert: LanServerAdvert) {
            // Even after a stop, as a datagram already being read would.
            let found = self.log.lock().unwrap().found.clone().unwrap();
            found(advert);
        }
        fn seen(&self) -> (usize, usize, bool) {
            let log = self.log.lock().unwrap();
            (log.starts, log.queries, log.running)
        }
    }

    /// Confirms every candidate.
    struct Trusting;
    impl CandidateValidator for Trusting {
        fn validate(&self, _: ProviderKind, _: &Url, server_id: &str, _: &CancelToken) -> Option<ServerIdentity> {
            Some(ServerIdentity { server_id: server_id.into(), server_name: "Den".into() })
        }
    }

    fn service(browser: &FakeBrowser, validator: Arc<dyn CandidateValidator>, timers: &Timers, executor: Executor) -> ServerDiscovery {
        ServerDiscovery::with_parts(vec![Box::new(browser.clone())], Some(validator), Timing::default(), timers.clone(),
            executor, Notifier::new(), Vec::new)
    }

    fn den() -> LanServerAdvert { advert(ProviderKind::Silo, "id", "Den", &["http://192.168.1.20:8080"], "192.168.1.20") }

    #[test]
    fn a_search_runs_only_while_active() {
        let (browser, timers) = (FakeBrowser::new(true), Timers::manual());
        let service = service(&browser, Arc::new(Trusting), &timers, Executor::inline());
        assert_eq!(service.state().get(), DiscoveryState::default());
        service.set_active(true);
        assert_eq!(service.state().get(), DiscoveryState { active: true, available: true, searching: true, servers: Vec::new() });
        assert_eq!(browser.seen(), (1, 1, true));
        browser.announce(den());
        assert_eq!(service.state().get().servers.len(), 1);

        let before = service.state().version();
        service.set_active(true);
        assert_eq!(service.state().version(), before, "activating twice changes nothing");
        service.set_active(false);
        assert_eq!(service.state().get(), DiscoveryState { available: true, ..DiscoveryState::default() });
        assert!(!browser.seen().2);
        browser.announce(den());
        assert!(service.state().get().servers.is_empty());
        timers.advance(Duration::from_secs(60));
        assert_eq!(browser.seen().1, 1);

        // The same address is checked again in the next search.
        service.set_active(true);
        browser.announce(den());
        assert_eq!((service.state().get().servers.len(), browser.seen().0), (1, 2));
    }

    #[test]
    fn the_window_and_its_queries_are_bounded() {
        let (browser, timers) = (FakeBrowser::new(true), Timers::manual());
        let service = service(&browser, Arc::new(Trusting), &timers, Executor::inline());
        service.set_active(true);
        let queries = [1, 1, 1, 4, 8].map(|step| { timers.advance(Duration::from_secs(step)); browser.seen().1 });
        assert_eq!(queries, [2, 2, 3, 4, 5]);
        browser.announce(den());
        timers.advance(Duration::from_millis(4999));
        assert!(service.state().get().searching && browser.seen().2);
        timers.advance(Duration::from_millis(1));
        let state = service.state().get();
        assert!(state.active && !state.searching && !browser.seen().2);
        assert_eq!(state.servers.len(), 1, "what was found stays listed");
        timers.advance(Duration::from_secs(60));
        assert_eq!(browser.seen().1, 5);

        service.refresh();
        let state = service.state().get();
        assert!(state.searching && state.servers.is_empty());
        assert_eq!(browser.seen(), (2, 6, true));
        service.set_active(false);
        service.refresh();
        assert_eq!(browser.seen().0, 2, "refreshing needs an active screen");
    }

    /// Reports each check, then answers it when told to, whether or not it was canceled.
    struct Slow { started: mpsc::Sender<CancelToken>, answer: Mutex<mpsc::Receiver<()>> }
    impl CandidateValidator for Slow {
        fn validate(&self, provider: ProviderKind, url: &Url, server_id: &str, cancel: &CancelToken) -> Option<ServerIdentity> {
            self.started.send(cancel.clone()).unwrap();
            self.answer.lock().unwrap().recv().unwrap();
            Trusting.validate(provider, url, server_id, cancel)
        }
    }

    #[test]
    fn deactivating_cancels_checks_and_ignores_their_answers() {
        let ((started, on_start), (go, answer)) = (mpsc::channel(), mpsc::channel());
        let (browser, timers) = (FakeBrowser::new(true), Timers::manual());
        let executor = Executor::new("test", 1);
        let service = service(&browser, Arc::new(Slow { started, answer: Mutex::new(answer) }), &timers, executor.clone());
        service.set_active(true);
        browser.announce(den());
        let cancel = on_start.recv().unwrap();
        // A running check keeps the search going after the window has closed.
        timers.advance(Duration::from_secs(20));
        assert!(service.state().get().searching);
        service.set_active(false);
        assert!(cancel.is_canceled());
        go.send(()).unwrap();
        let (tx, rx) = mpsc::channel();
        executor.spawn(move || tx.send(()).unwrap());
        rx.recv().unwrap();
        assert!(service.state().get().servers.is_empty());

        service.set_active(true);
        browser.announce(den());
        on_start.recv().unwrap();
        timers.advance(Duration::from_secs(20));
        go.send(()).unwrap();
        let (tx, rx) = mpsc::channel();
        executor.spawn(move || tx.send(()).unwrap());
        rx.recv().unwrap();
        let state = service.state().get();
        assert_eq!((state.servers.len(), state.searching), (1, false));
    }

    #[test]
    fn it_is_unavailable_without_a_browser() {
        let browser = FakeBrowser::new(false);
        let service = service(&browser, Arc::new(Trusting), &Timers::manual(), Executor::inline());
        service.set_active(true);
        assert_eq!(service.state().get(), DiscoveryState { active: true, ..DiscoveryState::default() });
        assert_eq!(browser.seen(), (1, 0, false));
        let inert = ServerDiscovery::inert(Notifier::new());
        inert.set_active(true);
        assert_eq!(inert.state().get(), DiscoveryState { active: true, ..DiscoveryState::default() });
    }
}
