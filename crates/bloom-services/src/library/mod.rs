//! The media library: browsing, details, Home, and what the viewer changes on titles.
//!
//! [`LibraryService`] hands out a [`Library`] for the active connection or any other. Its calls
//! block and return their answer, so callers that replace a read drop the late answer themselves
//! (`bloom_rt::Generation`). Where one call reads several things, a part that fails costs only
//! that part.

mod airings;
mod appearance;
mod artwork_urls;
mod capabilities;
mod collections;
mod details;
mod home;
mod items;
mod query;
mod request;
mod search;
mod shuffle;
mod titles;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use bloom_config::Config;
use bloom_models::MediaRef;
use bloom_models::provider::{
    CatalogProvider, ProviderCapability, ProviderCatalogOperation, ProviderCatalogQuery, ProviderKind,
};
use bloom_rt::{Signal, TimerHandle};

pub use airings::{UpcomingAirings, next_airing_for};
pub use artwork_urls::{artwork_url, artwork_url_for};
pub use capabilities::RatingScale;
pub use collections::CollectionPage;
pub use details::{Detail, DetailArtwork, Extras, ThemeSongs};
pub use home::{HomeRequest, WATCH_TONIGHT_ROW_ID};
pub use items::ItemPage;
pub use query::{ItemQuery, TriState};
pub use request::Fetched;
pub(crate) use request::api_request;
pub use search::TitleMatches;
pub use titles::HomeCardCapabilities;

use crate::auth::{Auth, AuthEvent, ConnectionSession};
use crate::error::Result;
use crate::sync::lock;

/// What changed on a server through Bloom, or in what a server offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryEvent {
    /// A series carries its episodes along.
    WatchedChanged {
        media: MediaRef,
        watched: bool,
    },
    FavoriteChanged {
        media: MediaRef,
        favorite: bool,
    },
    WatchlistChanged {
        media: MediaRef,
        in_watchlist: bool,
    },
    NotInterestedChanged {
        media: MediaRef,
        not_interested: bool,
    },
    RatingChanged {
        media: MediaRef,
        rating: i32,
    },
    /// Its watched state and resume points are gone as well.
    RemovedFromHistory {
        media: MediaRef,
    },
    TasteSeedSubmitted {
        connection_id: String,
        item_ids: Vec<String>,
    },
    /// One of the `supports_...` answers may differ now.
    SupportChanged {
        connection_id: String,
    },
}

/// Requests one call keeps in flight at a time.
const AT_ONCE: usize = 6;

/// Clones share the caches.
#[derive(Clone)]
pub struct LibraryService(Arc<Inner>);

struct Inner {
    auth: Auth,
    events: Signal<LibraryEvent>,
    state: Mutex<State>,
    /// Repeats the airing probe of the active connection.
    probe_timer: Mutex<Option<TimerHandle>>,
}

#[derive(Default)]
struct State {
    /// By connection. Replaced once the session it was read in is over.
    sessions: HashMap<String, (ConnectionSession, Arc<SessionCache>)>,
    /// By connection, account and profile.
    accounts: HashMap<String, Arc<AccountCache>>,
}

/// What holds until the account or profile changes, or signs in again: the server may have been
/// upgraded meanwhile.
#[derive(Default)]
struct SessionCache {
    validators: Mutex<HashMap<String, bloom_http::Validators>>,
    capabilities: capabilities::Documents,
    theme_songs_capability: Mutex<Option<bool>>,
    cursors: Mutex<items::PageCursors>,
    server_version: crate::memo::Memo<String>,
    calendars: airings::Calendars,
    collections: collections::Scans,
    unsupported_libraries: Mutex<Option<Vec<String>>>,
}

/// What a sign-in does not change about an account and profile.
#[derive(Default)]
struct AccountCache {
    gates: capabilities::Gates,
    home: home::HomeCache,
    airing_probe: airings::Probe,
    appearance: appearance::Documents,
}

impl LibraryService {
    pub fn new(auth: Auth) -> Self {
        let service = Self(Arc::new(Inner {
            auth,
            events: Signal::new(),
            state: Mutex::default(),
            probe_timer: Mutex::default(),
        }));
        let weak = Arc::downgrade(&service.0);
        let on_event = move |event: &AuthEvent| {
            if let (AuthEvent::SignedIn { .. }, Some(service)) = (event, Self::upgrade(&weak)) {
                service.probe_active_airings();
            }
        };
        service.0.auth.events().subscribe(on_event).forever();
        service
    }

    fn upgrade(inner: &Weak<Inner>) -> Option<Self> {
        inner.upgrade().map(Self)
    }

    pub fn events(&self) -> &Signal<LibraryEvent> {
        &self.0.events
    }

    /// The library of the active connection.
    pub fn active(&self) -> Result<Library> {
        self.of(None)
    }

    /// The library of a connection, or of the active one for `None`. Blocks when that connection's
    /// sign-in is not loaded yet.
    pub fn of(&self, connection_id: Option<&str>) -> Result<Library> {
        self.0.auth.session_or_active(connection_id).map(|session| self.open(session))
    }

    /// The library of a connection whose sign-in is loaded. Never blocks.
    pub fn loaded(&self, connection_id: &str) -> Option<Library> {
        self.0.auth.loaded_session(connection_id).map(|session| self.open(session))
    }

    /// The library as seen by one session.
    pub fn open(&self, session: ConnectionSession) -> Library {
        let connection = session.connection();
        let mut state = lock(&self.0.state);
        let cached = state.sessions.get(session.id()).filter(|(owner, _)| owner.is_current());
        let cache = match cached {
            Some((_, cache)) => cache.clone(),
            None => {
                let cache = Arc::<SessionCache>::default();
                // A handle whose session is over reads nothing, so it must not displace a live one.
                if session.is_current() {
                    state.sessions.insert(session.id().to_owned(), (session.clone(), cache.clone()));
                }
                cache
            }
        };
        let key = format!("{}\n{}\n{}", connection.connection_id, connection.account_id, connection.profile_id);
        let account = state.accounts.entry(key).or_default().clone();
        Library { service: self.clone(), account_id: connection.account_id, session, cache, account }
    }
}

/// One connection's library, for the account and profile it was opened with. Once they change,
/// every call answers [`crate::ServiceError::SessionChanged`]; a write that was on its way may
/// still have landed.
#[derive(Clone)]
pub struct Library {
    service: LibraryService,
    session: ConnectionSession,
    account_id: String,
    cache: Arc<SessionCache>,
    account: Arc<AccountCache>,
}

impl Library {
    pub fn connection_id(&self) -> &str {
        self.session.id()
    }

    /// This connection and profile, as settings kept for each profile name them.
    fn profile_scope(&self) -> String {
        format!("{}\n{}", self.connection_id(), self.session.connection().profile_id)
    }

    pub fn session(&self) -> &ConnectionSession {
        &self.session
    }

    pub fn supports(&self, capability: ProviderCapability) -> bool {
        self.session.supports(capability)
    }

    fn catalog(&self) -> &dyn CatalogProvider {
        self.session.adapter().catalog_provider()
    }

    fn kind(&self) -> ProviderKind {
        self.session.adapter().provider_kind()
    }

    fn config(&self) -> &Config {
        self.service.0.auth.config()
    }

    fn now(&self) -> Duration {
        self.service.0.auth.timers().now()
    }

    fn query(&self) -> ProviderCatalogQuery {
        ProviderCatalogQuery { user_id: self.account_id.clone(), ..ProviderCatalogQuery::default() }
    }

    fn item(&self, item_id: &str) -> ProviderCatalogQuery {
        ProviderCatalogQuery { item_id: item_id.to_owned(), ..self.query() }
    }

    /// Whether the provider has an operation for this query.
    fn serves(&self, operation: ProviderCatalogOperation, query: &ProviderCatalogQuery) -> bool {
        self.catalog().create_request(operation, query).is_ok()
    }

    fn media(&self, item_id: &str) -> MediaRef {
        MediaRef::new(self.connection_id(), item_id)
    }

    fn emit(&self, event: LibraryEvent) {
        self.service.0.events.emit(event);
    }

    fn support_changed(&self) {
        self.emit(LibraryEvent::SupportChanged { connection_id: self.connection_id().to_owned() });
    }
}
