//! Choosing the backend, and keeping one account's answers from another.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bloom_config::logging::category::NETWORK as LOG;
use bloom_config::{Config, Setting};
use bloom_http::{CancelToken, HttpTransport};
use bloom_models::jiff::Zoned;
use bloom_models::provider::{CatalogMetadata, ProviderCatalogOperation as Op, ProviderCatalogQuery as Query};
use bloom_models::requests::{
    BrowseCategory, BrowseKind, BrowseSort, DiscoverRow, DiscoveryItem, LayoutRow, RequestBackend, RequestDetail, RequestFeatures, RequestItem, RequestMediaType,
};
use bloom_rt::{Executor, Signal, Subscription};
use log::{debug, warn};

use crate::options::without_library_titles;
use crate::{ActiveConnection, BrowseEntry, BrowseGroup, Created, NewRequest, Preparation, RequestError, Seerr, SiloOptions, Viewer};

type Result<T> = std::result::Result<T, RequestError>;

/// Titles whose details are kept for a request body.
const MAX_PREPARED: usize = 16;
/// Seerr's request list is everyone's, so only its newest entries matter.
const SEERR_REQUESTS: i32 = 20;

/// Who answers requests, and what else they can do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Availability {
    /// `None` hides everything about requests.
    pub backend: Option<RequestBackend>,
    /// "Seerr", or the Silo server's name.
    pub name: String,
    /// Silo's extras; all off for Seerr.
    pub features: RequestFeatures,
}

/// Requests through whichever backend serves the active account.
pub struct MediaRequests { inner: Arc<Inner>, _config: Subscription }

struct Inner {
    config: Config,
    connection: Arc<dyn ActiveConnection>,
    transport: HttpTransport,
    executor: Executor,
    changed: Signal<()>,
    /// Held from asking who is signed in until that is stored, so an older answer cannot win.
    syncing: Mutex<()>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    viewer: Option<Viewer>,
    /// What Silo allows the viewer; `None` until it says requests are available.
    silo: Option<RequestFeatures>,
    backend: Option<RequestBackend>,
    /// Fires when answers for the current account and backend are no longer wanted.
    work: CancelToken,
    /// The capability read in flight. It outlives a change of backend, as it decides whether Silo
    /// can take over again.
    status: Option<CancelToken>,
    prepared: HashMap<(RequestMediaType, i64), DiscoveryItem>,
}

/// The backend one piece of work began on.
enum Route { Seerr, Silo(SiloWork) }

struct SiloWork { viewer: Viewer, features: RequestFeatures, token: CancelToken }

impl MediaRequests {
    /// Reads what the active server allows in the background, on `executor`.
    pub fn new(config: Config, connection: Arc<dyn ActiveConnection>, transport: HttpTransport, executor: Executor) -> Self {
        let inner = Arc::new(Inner {
            config: config.clone(), connection, transport, executor, changed: Signal::new(), syncing: Mutex::default(), state: Mutex::default(),
        });
        let weak = Arc::downgrade(&inner);
        let subscription = config.changes().subscribe(move |setting| {
            let Some(inner) = weak.upgrade() else { return };
            match setting {
                Setting::SeerrBaseUrl | Setting::SeerrApiKey => inner.change(|_| {}),
                // Switching the household profile rewrites the active connection.
                Setting::Connections | Setting::Session => { inner.sync(); }
                _ => {}
            }
        });
        inner.change(|_| {});
        inner.sync();
        Self { inner, _config: subscription }
    }

    pub fn availability(&self) -> Availability {
        let state = self.inner.state();
        Availability {
            backend: state.backend,
            name: match (state.backend, &state.viewer) {
                (Some(RequestBackend::Seerr), _) => "Seerr".into(),
                (Some(RequestBackend::Silo), Some(viewer)) if !viewer.server_name.trim().is_empty() => viewer.server_name.trim().into(),
                (Some(RequestBackend::Silo), _) => "Silo".into(),
                (None, _) => String::new(),
            },
            features: state.features(),
        }
    }

    /// Fires after [`Self::availability`] changed. Drop what the old backend showed.
    pub fn changed(&self) -> &Signal<()> { &self.inner.changed }

    /// Call when someone signs in or out, or the active connection or profile changes. Changes that
    /// go through `Config` are noticed without it.
    pub fn viewer_changed(&self) { self.inner.sync(); }

    /// Reads again what the server allows, for when Discover opens. Does not block.
    pub fn refresh_availability(&self) { if !self.inner.sync() { self.inner.read_status(); } }

    /// The configured Seerr, for its account, quotas and per-server options. `None` when it is not
    /// set up.
    pub fn seerr(&self) -> Option<Result<Seerr>> {
        if !self.inner.has_seerr() { return None; }
        let work = self.inner.state().work.clone();
        Some(self.inner.seerr().map(|seerr| seerr.canceled_by(work)))
    }

    /// Titles to request. Silo leaves out those the library has.
    pub fn search(&self, term: &str) -> Result<Vec<DiscoveryItem>> {
        let term = term.trim();
        if term.is_empty() { return Ok(Vec::new()); }
        self.route(
            |seerr| seerr.search(term, 1),
            |silo| match self.ask(silo, Op::MediaRequestSearch, Query { search_term: term.into(), ..Query::default() })? {
                CatalogMetadata::RequestSearch { items, .. } => Ok(without_library_titles(items)),
                _ => Err(mismatch()),
            },
        ).or_else(|error| if error == RequestError::Unavailable { Ok(Vec::new()) } else { Err(error) })
    }

    pub fn similar(&self, media_type: RequestMediaType, tmdb_id: i64) -> Result<Vec<DiscoveryItem>> {
        valid(tmdb_id)?;
        self.route(|seerr| seerr.similar(media_type, tmdb_id), |silo| Ok(without_library_titles(self.detail(silo, media_type, tmdb_id)?.recommendations)))
    }

    /// Reads what a request for the title can choose. `title` names it where the server does not.
    pub fn prepare(&self, media_type: RequestMediaType, tmdb_id: i64, title: &str) -> Result<Preparation> {
        self.prepare_quality(media_type, tmdb_id, title, false)
    }

    /// Like [`Self::prepare`], for Seerr's 4K servers.
    pub fn prepare_4k(&self, media_type: RequestMediaType, tmdb_id: i64, title: &str) -> Result<Preparation> {
        self.prepare_quality(media_type, tmdb_id, title, true)
    }

    fn prepare_quality(&self, media_type: RequestMediaType, tmdb_id: i64, title: &str, is_4k: bool) -> Result<Preparation> {
        valid(tmdb_id)?;
        self.route(|seerr| seerr.prepare(media_type, tmdb_id, is_4k).map(Preparation::Seerr), |silo| {
            let mut detail = self.detail(silo, media_type, tmdb_id)?;
            detail.recommendations.clear();
            if detail.item.name.is_empty() { detail.item.name = title.into(); }
            let mut state = self.inner.state();
            if silo.token.is_canceled() { return Err(RequestError::Abandoned); }
            if state.prepared.len() >= MAX_PREPARED { state.prepared.clear(); }
            state.prepared.insert((media_type, tmdb_id), detail.item.clone());
            Ok(Preparation::Silo(SiloOptions { detail, features: silo.features.clone() }))
        })
    }

    /// Files a request. Never sent twice.
    pub fn create(&self, request: &NewRequest) -> Result<Created> {
        valid(request.tmdb_id)?;
        let title = (request.media_type, request.tmdb_id);
        self.route(|seerr| seerr.create(request), |silo| {
            let media = self.inner.state().prepared.get(&title).cloned().ok_or(RequestError::NotPrepared)?;
            // Without a list, Silo requests every aired season the library lacks.
            let choosable = request.media_type == RequestMediaType::Tv && silo.features.season_requests_supported;
            let seasons = request.seasons.chosen().filter(|_| choosable);
            if seasons.as_ref().is_some_and(Vec::is_empty) { return Err(RequestError::NoSeasonsChosen); }
            let query = Query { request_media: Some(media), request_seasons: seasons.unwrap_or_default(), ..title_query(title.0, title.1) };
            let CatalogMetadata::RequestCreated { request_id, request_state } = self.ask(silo, Op::CreateMediaRequest, query)? else { return Err(mismatch()) };
            // The title's request state changed, so it has to be read again before another request.
            self.inner.state().prepared.remove(&title);
            Ok(Created { backend: RequestBackend::Silo, request_id, state: request_state })
        })
    }

    /// Discover's shelves in order. Without an administrator's layout, rows for each kind of browse
    /// category follow the titles.
    pub fn discover(&self) -> Result<Vec<LayoutRow>> {
        self.route(|seerr| seerr.discover().map(with_browse_rows), |silo| match self.ask(silo, Op::MediaRequestDiscover, Query::default())? {
            CatalogMetadata::Discover { layout_rows: Some(rows), .. } if silo.features.discover_rows_supported => Ok(rows),
            CatalogMetadata::Discover { rows, .. } => Ok(with_browse_rows(rows)),
            _ => Err(mismatch()),
        })
    }

    /// A page of one title row, from [`DiscoverRow::next_page`].
    pub fn discover_row(&self, key: &str, page: i32) -> Result<DiscoverRow> {
        if page < 1 { return Err(RequestError::InvalidTarget); }
        self.route(|seerr| seerr.discover_row(key, page), |silo| {
            row(self.ask(silo, Op::MediaRequestDiscoverSection, Query { section_key: key.into(), page, ..Query::default() })?)
        })
    }

    /// Genres, studios and networks, without the kinds that have none.
    pub fn browse_categories(&self) -> Result<Vec<BrowseGroup>> {
        let groups = self.route(|seerr| Ok(vec![(BrowseKind::Genre, seerr.genres()?)]), |silo| {
            let read = |kind| match self.ask(silo, Op::MediaRequestBrowseCategories, Query { browse_kind: Some(kind), ..Query::default() })? {
                CatalogMetadata::BrowseCategories(items) => Ok(items.into_iter().map(|item| entry(kind, item)).collect::<Vec<_>>()),
                _ => Err(mismatch()),
            };
            let results = std::thread::scope(|scope| {
                [BrowseKind::Genre, BrowseKind::Studio, BrowseKind::Network].map(|kind| (kind, scope.spawn(move || read(kind))))
                    .map(|(kind, thread)| (kind, thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))))
            });
            let (mut groups, mut failure) = (Vec::new(), None);
            for (kind, result) in results { match result { Ok(items) => groups.push((kind, items)), Err(error) => failure = Some(error) } }
            // One kind that fails leaves a gap; only a page with nothing on it is an error.
            match failure { Some(error) if groups.iter().all(|(_, items)| items.is_empty()) => Err(error), _ => Ok(groups) }
        })?;
        Ok(groups.into_iter().filter(|(_, items)| !items.is_empty()).map(|(kind, items)| BrowseGroup { kind, items, title: match kind {
            BrowseKind::Genre => "Genres", BrowseKind::Studio => "Studios", BrowseKind::Network => "Networks",
        } }).collect())
    }

    /// Titles of a category. `id` is the [`BrowseEntry`]'s for `media_type`.
    pub fn browse(&self, kind: BrowseKind, id: &str, media_type: RequestMediaType, sort: BrowseSort, page: i32) -> Result<DiscoverRow> {
        let id = id.trim();
        if id.is_empty() || page < 1 { return Err(RequestError::InvalidTarget); }
        self.route(|seerr| match id.parse() {
            Ok(genre) if kind == BrowseKind::Genre && genre >= 0 => seerr.browse_genre(genre, media_type, sort, page, Zoned::now().date()),
            _ => Err(RequestError::GenresOnly),
        }, |silo| row(self.ask(silo, Op::MediaRequestBrowse, Query {
            browse_kind: Some(kind), browse_id: id.into(), browse_sort: sort, request_media_type: Some(media_type), page, ..Query::default()
        })?))
    }

    /// The profile's requests on Silo; the newest by anyone on Seerr.
    pub fn my_requests(&self) -> Result<Vec<RequestItem>> {
        self.route(|seerr| seerr.requests(SEERR_REQUESTS), |silo| match self.ask(silo, Op::MediaRequestList, Query::default())? {
            CatalogMetadata::RequestList { items, .. } => Ok(items),
            _ => Err(mismatch()),
        })
    }

    /// Withdraws a request for a title. Never sent twice.
    pub fn cancel(&self, request_id: &str, media_type: RequestMediaType, tmdb_id: i64) -> Result<()> {
        let id = request_id.trim();
        if id.is_empty() { return Err(RequestError::InvalidTarget); }
        self.route(|seerr| seerr.cancel(id.parse().map_err(|_| RequestError::InvalidTarget)?), |silo| {
            self.ask(silo, Op::CancelMediaRequest, Query { item_id: id.into(), ..Query::default() })?;
            self.inner.state().prepared.remove(&(media_type, tmdb_id));
            Ok(())
        })
    }

    /// Whether to tell the viewer when someone else's request arrives.
    pub fn set_following(&self, media_type: RequestMediaType, tmdb_id: i64, following: bool) -> Result<()> {
        self.set_title_state(Op::SetMediaRequestFollow, |features| features.follow_supported, RequestError::FollowUnsupported, media_type, tmdb_id, following)
    }

    /// Whether a title the library lacks is on the watchlist. May request it as well, see
    /// [`SiloOptions::watchlisting_requests`].
    pub fn set_watchlisted(&self, media_type: RequestMediaType, tmdb_id: i64, listed: bool) -> Result<()> {
        self.set_title_state(Op::SetWatchlistTitle, |features| features.watchlist_titles_supported, RequestError::WatchlistUnsupported, media_type, tmdb_id, listed)
    }

    fn set_title_state(&self, op: Op, supported: fn(&RequestFeatures) -> bool, refusal: RequestError, media_type: RequestMediaType, tmdb_id: i64, on: bool) -> Result<()> {
        if !supported(&self.inner.state().features()) { return Err(refusal); }
        valid(tmdb_id)?;
        self.route(|_| Err(refusal.clone()), |silo| self.ask(silo, op, Query { state_value: on, ..title_query(media_type, tmdb_id) }).map(drop))
    }

    /// Runs work on the current backend, and drops its result if the account or backend changed.
    fn route<T>(&self, seerr: impl FnOnce(&Seerr) -> Result<T>, silo: impl FnOnce(&SiloWork) -> Result<T>) -> Result<T> {
        let (route, token) = {
            let state = self.inner.state();
            let route = match (state.backend, &state.viewer, &state.silo) {
                (Some(RequestBackend::Seerr), ..) => Route::Seerr,
                (Some(RequestBackend::Silo), Some(viewer), Some(features)) => {
                    Route::Silo(SiloWork { viewer: viewer.clone(), features: features.clone(), token: state.work.clone() })
                }
                _ => return Err(RequestError::Unavailable),
            };
            (route, state.work.clone())
        };
        let result = match &route {
            Route::Seerr => self.inner.seerr().and_then(|client| seerr(&client.canceled_by(token.clone()))),
            Route::Silo(work) => silo(work),
        };
        if token.is_canceled() { return Err(RequestError::Abandoned); }
        result.inspect_err(|error| match error {
            RequestError::InvalidResponse(details) | RequestError::Unsupported(details) => warn!(target: LOG, "Media request failed: {details}"),
            RequestError::Failed(error) => warn!(target: LOG, "Media request failed: {error:?}"),
            _ => {}
        })
    }

    fn detail(&self, work: &SiloWork, media_type: RequestMediaType, tmdb_id: i64) -> Result<RequestDetail> {
        match self.ask(work, Op::MediaRequestDetail, title_query(media_type, tmdb_id))? {
            CatalogMetadata::RequestDetail(detail) => Ok(*detail),
            _ => Err(mismatch()),
        }
    }

    fn ask(&self, work: &SiloWork, op: Op, query: Query) -> Result<CatalogMetadata> { self.inner.ask(&work.viewer, &work.token, op, &query) }
}

impl State {
    fn features(&self) -> RequestFeatures {
        self.silo.clone().filter(|_| self.backend == Some(RequestBackend::Silo)).unwrap_or_default()
    }
}

impl Inner {
    /// Every update of the state is complete on its own, so a panic elsewhere leaves it usable.
    fn state(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap_or_else(PoisonError::into_inner) }

    fn has_seerr(&self) -> bool { !self.config.seerr_base_url().trim().is_empty() && !self.config.seerr_api_key().trim().is_empty() }

    fn seerr(&self) -> Result<Seerr> { Seerr::new(self.transport.clone(), &self.config.seerr_base_url(), &self.config.seerr_api_key()) }

    /// Applies `edit` and tells listeners when that changed anything for them.
    fn change(&self, edit: impl FnOnce(&mut State)) { if self.apply(edit) { self.changed.emit(()); } }

    /// Applies `edit` and chooses the backend again. True when the availability changed.
    fn apply(&self, edit: impl FnOnce(&mut State)) -> bool {
        let mut state = self.state();
        let before = state.features();
        edit(&mut state);
        let backend = if self.has_seerr() { Some(RequestBackend::Seerr) } else { state.silo.as_ref().map(|_| RequestBackend::Silo) };
        let switched = std::mem::replace(&mut state.backend, backend) != backend;
        if switched {
            debug!(target: LOG, "Media requests now go to {backend:?}");
            std::mem::take(&mut state.work).cancel();
        }
        switched || state.features() != before
    }

    /// Notices another viewer. True when it did, and began to read what they may do.
    fn sync(self: &Arc<Self>) -> bool {
        let syncing = self.syncing.lock().unwrap_or_else(PoisonError::into_inner);
        let viewer = self.connection.viewer();
        let mut switched = false;
        let changed = self.apply(|state| {
            switched = match (&state.viewer, &viewer) { (Some(old), Some(new)) => !old.is_same(new), (None, None) => false, _ => true };
            // The server may have been renamed even when nobody switched.
            state.viewer = viewer;
            if !switched { return; }
            state.silo = None;
            state.prepared.clear();
            if let Some(status) = state.status.take() { status.cancel(); }
            // Seerr answers the same for everyone.
            if state.backend != Some(RequestBackend::Seerr) { std::mem::take(&mut state.work).cancel(); }
        });
        drop(syncing);
        if changed { self.changed.emit(()); }
        if switched { self.read_status(); }
        switched
    }

    /// Asks Silo what the viewer may do, unless it is being asked already.
    fn read_status(self: &Arc<Self>) {
        let (viewer, token) = {
            let mut state = self.state();
            let Some(viewer) = state.viewer.clone().filter(|_| state.status.is_none()) else { return };
            (viewer, state.status.insert(CancelToken::new()).clone())
        };
        let weak = Arc::downgrade(self);
        self.executor.spawn(move || {
            let Some(inner) = weak.upgrade() else { return };
            let answer = inner.ask(&viewer, &token, Op::MediaRequestStatus, &Query::default());
            inner.change(|state| {
                // Someone else signed in; their own read decides.
                if token.is_canceled() { return; }
                state.status = None;
                // A failed read says nothing new, so the last answer stands.
                if let Ok(CatalogMetadata::RequestFeatures(features)) = answer { state.silo = Some(features).filter(|features| features.available); }
            });
        });
    }

    fn ask(&self, viewer: &Viewer, token: &CancelToken, op: Op, query: &Query) -> Result<CatalogMetadata> {
        let request = viewer.catalog.create_request(op, query).map_err(|error| RequestError::Unsupported(error.0))?;
        // Reads end when nobody waits for them. A change is seen through: giving up on it would
        // leave open whether it happened.
        let changes = matches!(op, Op::CreateMediaRequest | Op::CancelMediaRequest | Op::SetMediaRequestFollow | Op::SetWatchlistTitle);
        let answer = self.connection.send(viewer, &request, &if changes { CancelToken::new() } else { token.clone() })?;
        let answer = viewer.catalog.parse_response(op, &answer.body, &answer.headers).map_err(|error| RequestError::InvalidResponse(error.0))?;
        Ok(answer.metadata)
    }
}

fn valid(tmdb_id: i64) -> Result<()> { if tmdb_id > 0 { Ok(()) } else { Err(RequestError::InvalidTarget) } }

fn title_query(media_type: RequestMediaType, tmdb_id: i64) -> Query { Query { request_media_type: Some(media_type), tmdb_id, ..Query::default() } }

fn mismatch() -> RequestError { RequestError::InvalidResponse("the provider answered another operation".into()) }

fn row(metadata: CatalogMetadata) -> Result<DiscoverRow> {
    match metadata { CatalogMetadata::DiscoverRow(row) => Ok(row), _ => Err(mismatch()) }
}

fn with_browse_rows(rows: Vec<DiscoverRow>) -> Vec<LayoutRow> {
    let brands = [BrowseKind::Genre, BrowseKind::Studio, BrowseKind::Network]
        .map(|browse_kind| LayoutRow::Brands { key: format!("browse:{browse_kind}"), title: String::new(), browse_kind });
    rows.into_iter().map(LayoutRow::Titles).chain(brands).collect()
}

/// Studios make movies and networks air series. A genre has series only when the server says so.
fn entry(kind: BrowseKind, category: BrowseCategory) -> BrowseEntry {
    let series = kind == BrowseKind::Network || (kind == BrowseKind::Genre && category.series_supported);
    BrowseEntry {
        kind,
        movie_id: (kind != BrowseKind::Network).then(|| category.id.clone()),
        tv_id: series.then(|| category.id.clone()),
        id: category.id, name: category.name, logo_url: category.logo_url,
    }
}
