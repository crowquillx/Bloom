//! Keeps the subtitle look in the settings and the one a Silo profile stores for this device in
//! step.
//!
//! Until the user changes the look here, the server's is adopted. A change made here is written
//! back a moment later, and a reset removes this device's override. What is still to send is
//! marked in the settings for its connection and profile, so a write that got lost is sent when
//! that profile is next in use, also after a restart.

use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use bloom_config::logging::category::LIBRARY;
use bloom_config::{Config, Setting};
use bloom_models::SubtitleAppearance;
use bloom_rt::{Executor, Subscription, TimerHandle, Timers};

use crate::auth::{Auth, AuthEvent};
use crate::error::{Result, ServiceError};
use crate::library::{Library, LibraryService};
use crate::sync::lock;

/// Changes made in quick succession go out as one.
pub const WRITE_DEBOUNCE: Duration = Duration::from_millis(1500);

/// Works for as long as it is kept.
#[derive(Clone)]
pub struct SubtitleAppearanceSync(Arc<Inner>);

struct Inner {
    library: LibraryService,
    config: Config,
    timers: Timers,
    executor: Executor,
    state: Mutex<State>,
    subscriptions: Mutex<Vec<Subscription>>,
}

#[derive(Default)]
struct State {
    /// Runs while the user is still changing the look.
    debounce: Option<TimerHandle>,
    refresh: Option<TimerHandle>,
    /// The scope of the request on its way. One runs at a time, so that they reach the server in
    /// the order they were made.
    in_flight: Option<String>,
    /// Counts the requests given up, whose answers must not change anything.
    given_up: u64,
    /// The scope whose look should be read, unless something is to be sent.
    wanted: Option<String>,
    /// Counts the changes, to see whether a write that arrived is still the latest.
    edits: u64,
}

#[derive(Clone, Copy)]
enum Request {
    Read,
    Write { edits: u64 },
    Remove,
}

impl SubtitleAppearanceSync {
    pub fn new(auth: &Auth, library: LibraryService) -> Self {
        let inner = Arc::new(Inner {
            library,
            config: auth.config().clone(),
            timers: auth.timers().clone(),
            executor: auth.executor().clone(),
            state: Mutex::default(),
            subscriptions: Mutex::default(),
        });
        let on_setting = weakly(&inner, |sync, setting: &Setting| match setting {
            Setting::SubtitleAppearanceEdited => sync.edited(),
            Setting::SubtitleAppearanceReset => sync.reset(),
            _ => {}
        });
        // Signing in announces itself more than once; the timer makes one read of it.
        let on_auth = weakly(&inner, |sync, event: &AuthEvent| {
            if matches!(event, AuthEvent::AccountChanged | AuthEvent::SignedIn { .. }) {
                sync.refresh_soon();
            }
        });
        *lock(&inner.subscriptions) =
            vec![inner.config.changes().subscribe(on_setting), auth.events().subscribe(on_auth)];
        Self(inner)
    }

    /// Looks at the active profile: sends what is still to send for it, else reads its look.
    /// Happens by itself after a sign-in or switch. Does not wait for the server.
    pub fn refresh(&self) {
        self.0.refresh();
    }

    /// Whether a change still waits to be sent.
    pub fn write_pending(&self) -> bool {
        lock(&self.0.state).debounce.is_some()
    }

    /// Sends a waiting change now, such as before quitting. If it gets lost, the next start sends
    /// it again.
    pub fn flush_pending_write(&self) {
        if lock(&self.0.state).debounce.take().is_some() {
            self.0.pump();
        }
    }
}

/// Calls `act` for as long as the sync is kept.
fn weakly<E, A: Fn(&Arc<Inner>, &E)>(inner: &Arc<Inner>, act: A) -> impl Fn(&E) + use<E, A> {
    let weak: Weak<Inner> = Arc::downgrade(inner);
    move |event| {
        if let Some(inner) = weak.upgrade() {
            act(&inner, event);
        }
    }
}

impl Inner {
    /// The active library and its scope, where the server keeps an appearance.
    fn live(&self) -> Option<(Library, String)> {
        let library = self.library.active().ok()?;
        let scope = library.subtitle_appearance_scope()?;
        Some((library, scope))
    }

    fn later(self: &Arc<Self>, delay: Duration, act: fn(&Arc<Self>)) -> TimerHandle {
        let act = weakly(self, move |sync, ()| act(sync));
        self.timers.after(delay, move || act(&()))
    }

    fn refresh_soon(self: &Arc<Self>) {
        let timer = self.later(Duration::ZERO, |sync| {
            let done = lock(&sync.state).refresh.take();
            drop(done);
            sync.refresh();
        });
        lock(&self.state).refresh = Some(timer);
    }

    fn refresh(self: &Arc<Self>) {
        let scope = self.live().map(|(_, scope)| scope);
        {
            let mut state = lock(&self.state);
            if state.in_flight.is_some() && state.in_flight != scope {
                // It cannot get in the way of the scope in use now, and its mark stays for when
                // its own scope is back.
                state.in_flight = None;
                state.given_up += 1;
            }
            state.wanted = scope;
        }
        self.pump();
    }

    fn edited(self: &Arc<Self>) {
        let Some((_, scope)) = self.live() else { return };
        let timer = self.later(WRITE_DEBOUNCE, |sync| {
            let done = lock(&sync.state).debounce.take();
            drop(done);
            sync.pump();
        });
        {
            let mut state = lock(&self.state);
            state.edits += 1;
            self.config.set_subtitle_write_pending(&scope, true);
            state.debounce = Some(timer);
        }
        // The read that a first write needs can go meanwhile.
        self.pump();
    }

    fn reset(self: &Arc<Self>) {
        let waiting = lock(&self.state).debounce.take();
        drop(waiting);
        let Some((_, scope)) = self.live() else { return };
        self.config.set_subtitle_write_pending(&scope, false);
        self.config.set_subtitle_delete_pending(&scope, true);
        self.pump();
    }

    /// Sends the next request, unless one is on its way.
    fn pump(self: &Arc<Self>) {
        let Some((library, scope)) = self.live() else { return };
        let (request, given_up) = {
            let mut state = lock(&self.state);
            if state.in_flight.is_some() {
                return;
            }
            let Some(request) = self.next(&state, &library, &scope) else { return };
            if matches!(request, Request::Read) && state.wanted.as_ref() == Some(&scope) {
                state.wanted = None;
            }
            state.in_flight = Some(scope.clone());
            (request, state.given_up)
        };
        let sync = self.clone();
        self.executor.spawn(move || sync.run(request, given_up, &library, &scope));
    }

    fn next(&self, state: &State, library: &Library, scope: &str) -> Option<Request> {
        if self.config.is_subtitle_delete_pending(scope) {
            // Before any read, or the old override would come back.
            Some(Request::Remove)
        } else if self.config.is_subtitle_write_pending(scope) {
            if !library.has_subtitle_appearance_document() {
                Some(Request::Read)
            } else {
                state.debounce.is_none().then_some(Request::Write { edits: state.edits })
            }
        } else {
            (state.wanted.as_deref() == Some(scope)).then_some(Request::Read)
        }
    }

    fn run(self: &Arc<Self>, request: Request, given_up: u64, library: &Library, scope: &str) {
        let answer = match request {
            Request::Read => library.subtitle_appearance().map(Option::unwrap_or_default),
            Request::Write { .. } => {
                let appearance = self.config.subtitle_appearance();
                library.set_subtitle_appearance(&appearance).map(|()| appearance)
            }
            Request::Remove => library.reset_subtitle_appearance().map(|()| SubtitleAppearance::default()),
        };
        if self.finish(request, given_up, scope, &answer) {
            self.pump();
        }
    }

    /// Takes over an answer. False when nothing should follow it.
    fn finish(
        self: &Arc<Self>,
        request: Request,
        given_up: u64,
        scope: &str,
        answer: &Result<SubtitleAppearance>,
    ) -> bool {
        let mut state = lock(&self.state);
        if state.given_up != given_up {
            return false;
        }
        state.in_flight = None;
        let appearance = match answer {
            Ok(appearance) => appearance,
            Err(ServiceError::SessionChanged) => {
                drop(state);
                self.refresh_soon();
                return false;
            }
            Err(error) => {
                // What was to be sent stays marked.
                log::debug!(target: LIBRARY, "The subtitle appearance was not synchronized: {error}");
                return false;
            }
        };
        match request {
            Request::Read => {
                // The settings also refuse a look when the user made their own.
                let adopt = !self.config.is_subtitle_write_pending(scope);
                drop(state);
                if adopt && self.config.adopt_subtitle_appearance(appearance, scope) {
                    log::info!(target: LIBRARY, "Adopted the server's subtitle appearance");
                }
            }
            Request::Write { edits } => {
                if state.edits == edits {
                    self.config.set_subtitle_write_pending(scope, false);
                }
            }
            Request::Remove => {
                self.config.set_subtitle_delete_pending(scope, false);
                // The profile's own look applies again.
                state.wanted = Some(scope.to_owned());
            }
        }
        true
    }
}
