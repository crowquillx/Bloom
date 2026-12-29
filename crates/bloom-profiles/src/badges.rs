//! The badges each Silo profile chose for posters.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bloom_config::Setting;
use bloom_config::logging::category::LIBRARY;
use bloom_models::provider::{ProviderKind, ServerConnection};
use bloom_models::{MediaItem, PosterBadge, PosterBadgeLayout};
use bloom_rt::{Executor, Notifier, Observable, Timers};
use bloom_services::{Auth, AuthEvent, LibraryService, ServiceError};

use crate::repository::Repository;
use crate::sync::lock;

/// How old a layout gets before [`PosterBadges::refresh`] reads it again.
const REFRESH_AFTER: Duration = Duration::from_secs(60);

/// What the posters draw from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BadgeState {
    /// The user's switch. Off, the layouts are kept but nothing shows.
    pub enabled: bool,
    /// Whether any saved connection has badges, so that the settings offer the switch.
    pub available: bool,
    /// By connection, with the profile that chose it.
    layouts: HashMap<String, (String, PosterBadgeLayout)>,
}

impl BadgeState {
    /// The badges of an item, by the layout of the server it came from.
    pub fn badges_for(&self, item: &MediaItem) -> Vec<PosterBadge> {
        match self.layouts.get(&item.media.connection_id) {
            Some((_, layout)) if self.enabled => layout.resolve(item),
            _ => Vec::new(),
        }
    }

    pub fn layout_for(&self, connection_id: &str) -> Option<&PosterBadgeLayout> {
        self.layouts.get(connection_id).map(|(_, layout)| layout)
    }
}

/// Reads the badge layouts of the active space's Silo connections, and again when they may have
/// changed. Clones share everything.
#[derive(Clone)]
pub struct PosterBadges(Arc<Inner>);

struct Inner {
    auth: Auth,
    library: LibraryService,
    spaces: Repository,
    timers: Timers,
    executor: Executor,
    state: Observable<BadgeState>,
    reads: Mutex<Reads>,
}

#[derive(Default)]
struct Reads {
    /// When each connection was last read, whatever came of it.
    attempted: HashMap<String, Duration>,
    /// The reads under way, by number.
    running: HashMap<String, u64>,
    count: u64,
}

impl PosterBadges {
    pub fn new(
        auth: Auth,
        library: LibraryService,
        spaces: Repository,
        timers: Timers,
        executor: Executor,
        notifier: Notifier,
    ) -> Self {
        let badges = Self(Arc::new(Inner {
            auth,
            library,
            spaces,
            timers,
            executor,
            state: Observable::new(BadgeState::default(), notifier),
            reads: Mutex::default(),
        }));
        badges.subscribe();
        badges.reconcile();
        badges
    }

    fn subscribe(&self) {
        let reconcile = |weak: &std::sync::Weak<Inner>| {
            if let Some(badges) = weak.upgrade().map(Self) {
                badges.reconcile();
            }
        };
        let weak = Arc::downgrade(&self.0);
        self.0.spaces.events().subscribe(move |_| reconcile(&weak)).forever();
        let weak = Arc::downgrade(&self.0);
        let on_setting = move |setting: &Setting| {
            if matches!(setting, Setting::Connections | Setting::ServerPosterBadges) {
                reconcile(&weak);
            }
        };
        self.0.spaces.config().changes().subscribe(on_setting).forever();
        let weak = Arc::downgrade(&self.0);
        let on_auth = move |event: &AuthEvent| {
            if matches!(event, AuthEvent::SignedIn { .. } | AuthEvent::SignedOut | AuthEvent::ConnectionReady { .. }) {
                reconcile(&weak);
            }
        };
        self.0.auth.events().subscribe(on_auth).forever();
    }

    pub fn state(&self) -> &Observable<BadgeState> {
        &self.0.state
    }

    /// Reads the layouts again, unless that was done a moment ago. Call when Home refreshes.
    pub fn refresh(&self) {
        if !self.enabled() {
            return;
        }
        let now = self.0.timers.now();
        for id in self.targets() {
            let attempted = lock(&self.0.reads).attempted.get(&id).copied();
            if attempted.is_none_or(|attempted| now.saturating_sub(attempted) >= REFRESH_AFTER) {
                self.read(id);
            }
        }
    }

    fn enabled(&self) -> bool {
        self.0.spaces.config().server_poster_badges_enabled()
    }

    /// Forgets the layouts of other connections and profiles, and reads the missing ones.
    fn reconcile(&self) {
        let targets = self.targets();
        {
            let mut reads = lock(&self.0.reads);
            reads.attempted.retain(|id, _| targets.contains(id));
            reads.running.retain(|id, _| targets.contains(id));
        }
        let connections = self.0.spaces.config().connections();
        let available = connections.iter().any(|connection| connection.provider_kind == ProviderKind::Silo);
        let enabled = self.enabled();
        self.0.state.update_if(|state| {
            let before = (state.enabled, state.available, state.layouts.len());
            (state.enabled, state.available) = (enabled, available);
            state.layouts.retain(|id, (profile, _)| {
                // Without a profile one is being chosen, often the same.
                let stays = |one: &ServerConnection| one.profile_id.is_empty() || one.profile_id == *profile;
                targets.contains(id) && connections.iter().any(|one| one.connection_id == *id && stays(one))
            });
            before != (enabled, available, state.layouts.len())
        });
        if enabled {
            let missing = |id: &String| self.0.state.read(|state| !state.layouts.contains_key(id));
            targets.into_iter().filter(missing).for_each(|id| self.read(id));
        }
    }

    /// The Silo connections of the active space, or the live one without a space.
    fn targets(&self) -> Vec<String> {
        let shown = match self.0.spaces.active() {
            Some(space) => {
                let members = space.members.into_iter().filter(|member| member.enabled);
                members.map(|member| member.connection_id).collect()
            }
            None => self.0.auth.active().map(|session| vec![session.id().to_owned()]).unwrap_or_default(),
        };
        let config = self.0.spaces.config();
        let is_silo =
            |id: &String| config.connection(id).is_some_and(|found| found.provider_kind == ProviderKind::Silo);
        shown.into_iter().filter(is_silo).collect()
    }

    fn read(&self, connection_id: String) {
        // Its sign-in reports when it is ready.
        let Some(library) = self.0.library.loaded(&connection_id) else { return };
        let number = {
            let mut reads = lock(&self.0.reads);
            if reads.running.contains_key(&connection_id) {
                return;
            }
            reads.count += 1;
            let number = reads.count;
            reads.running.insert(connection_id.clone(), number);
            reads.attempted.insert(connection_id.clone(), self.0.timers.now());
            number
        };
        let profile = library.session().connection().profile_id;
        let weak = Arc::downgrade(&self.0);
        self.0.executor.spawn(move || {
            let answer = library.poster_badge_layout();
            if let Some(badges) = weak.upgrade().map(Self) {
                badges.finish(connection_id, profile, number, answer);
            }
        });
    }

    fn finish(
        &self,
        connection_id: String,
        profile: String,
        number: u64,
        answer: Result<Option<PosterBadgeLayout>, ServiceError>,
    ) {
        {
            let mut reads = lock(&self.0.reads);
            // The connection left the space meanwhile.
            if reads.running.get(&connection_id) != Some(&number) {
                return;
            }
            reads.running.remove(&connection_id);
        }
        match answer {
            Ok(Some(layout)) => {
                self.0.state.update_if(|state| {
                    let changed = state.layout_for(&connection_id) != Some(&layout);
                    state.layouts.insert(connection_id, (profile, layout));
                    changed
                });
            }
            Ok(None) => {}
            // Signed in again while reading.
            Err(ServiceError::SessionChanged) => self.reconcile(),
            // The layout before stays; the next refresh tries again.
            Err(error) => log::debug!(target: LIBRARY, "Poster badges are unavailable: {error}"),
        }
    }
}
