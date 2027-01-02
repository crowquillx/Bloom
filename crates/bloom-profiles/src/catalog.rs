//! Reading every source of a merged space at once.

use std::fmt;
use std::sync::{Arc, Mutex, mpsc};

use bloom_config::Setting;
use bloom_config::logging::category::LIBRARY;
use bloom_models::{LibraryView, MediaItem, Person};
use bloom_policy::merge::{Labelled, SourceResult, merge_by_rank, merge_by_recency, merge_in_order};
use bloom_rt::{Executor, Generation, Notifier, Observable, Signal, Token};
use bloom_services::library::TitleMatches;
use bloom_services::{Auth, Library, LibraryService, ServiceError};

use crate::repository::Repository;
use crate::space::connection_label;
use crate::sync::lock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogError {
    /// The active space is not a merged one.
    Inactive,
    /// The space changed, or the same was asked again. Nothing to report.
    Superseded,
    /// No source answered. Holds the text for the user, one line for each reason.
    Unavailable(String),
}

pub type Result<T, E = CatalogError> = std::result::Result<T, E>;

impl CatalogError {
    /// Text for the user.
    pub fn user_message(&self) -> &str {
        match self {
            Self::Inactive => "No combined space is active.",
            Self::Superseded => ServiceError::SessionChanged.user_message(),
            Self::Unavailable(message) => message,
        }
    }
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.user_message())
    }
}

impl std::error::Error for CatalogError {}

/// One server of the merged space, and how its last read went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub member_id: String,
    pub connection_id: String,
    pub label: String,
    pub state: SourceState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SourceState {
    /// Not read yet.
    #[default]
    Loading,
    Ready,
    /// With text for the user, as the next one.
    Failed(String),
    SignInRequired(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogEvent {
    /// Other sources, names or hidden libraries, or no merged space any more: read everything
    /// again.
    SourcesReplaced,
}

/// A person on one server. The same name on two servers may be two people, so both stay.
#[derive(Clone, Debug, PartialEq)]
pub struct PersonMatch {
    pub person: Person,
    pub source_label: String,
}

impl Labelled for PersonMatch {
    fn set_source_label(&mut self, label: &str) {
        self.source_label = label.into();
    }
}

#[derive(Clone, PartialEq)]
struct Member {
    id: String,
    connection_id: String,
    label: String,
    priority: i32,
    hidden: Vec<String>,
    search_hidden: Vec<String>,
}

/// Reads block until every source answered or failed, and `progress` gets the merged list so far
/// as they arrive. A source that fails only leaves its items out. Clones share everything.
#[derive(Clone)]
pub struct MergedCatalog(Arc<Inner>);

struct Inner {
    auth: Auth,
    library: LibraryService,
    spaces: Repository,
    executor: Executor,
    sources: Observable<Vec<Source>>,
    events: Signal<CatalogEvent>,
    members: Mutex<Vec<Member>>,
    /// Moves with `members`: older reads belong to other sources.
    epoch: Generation,
    next_up: Generation,
    titles: Generation,
    people: Generation,
}

/// Which reads an answer still counts for.
#[derive(Clone)]
struct Turn {
    epoch: Token,
    /// Newer reads of the same kind replace older ones.
    latest: Option<Token>,
}

impl Turn {
    fn is_current(&self) -> bool {
        self.epoch.is_current() && self.latest.as_ref().is_none_or(Token::is_current)
    }
}

impl MergedCatalog {
    /// `executor` runs one read per source at a time, so give it several threads.
    pub fn new(
        auth: Auth,
        library: LibraryService,
        spaces: Repository,
        executor: Executor,
        notifier: Notifier,
    ) -> Self {
        let catalog = Self(Arc::new(Inner {
            auth,
            library,
            spaces,
            executor,
            sources: Observable::new(Vec::new(), notifier),
            events: Signal::new(),
            members: Mutex::default(),
            epoch: Generation::new(),
            next_up: Generation::new(),
            titles: Generation::new(),
            people: Generation::new(),
        }));
        let weak = Arc::downgrade(&catalog.0);
        let on_spaces = move |_: &_| {
            if let Some(catalog) = weak.upgrade().map(Self) {
                catalog.rebuild();
            }
        };
        catalog.0.spaces.events().subscribe(on_spaces).forever();
        let weak = Arc::downgrade(&catalog.0);
        let on_setting = move |setting: &Setting| {
            // Accounts and servers name the sources.
            if let (Setting::Connections, Some(catalog)) = (setting, weak.upgrade().map(Self)) {
                catalog.rebuild();
            }
        };
        catalog.0.spaces.config().changes().subscribe(on_setting).forever();
        catalog.rebuild();
        catalog
    }

    /// In the order of the space. Empty without a merged one.
    pub fn sources(&self) -> &Observable<Vec<Source>> {
        &self.0.sources
    }

    pub fn events(&self) -> &Signal<CatalogEvent> {
        &self.0.events
    }

    /// Whether the active space is merged, so that Home and search read here.
    pub fn is_active(&self) -> bool {
        !lock(&self.0.members).is_empty()
    }

    pub fn is_source(&self, connection_id: &str) -> bool {
        self.member(connection_id).is_some()
    }

    /// The name that marks this server's cards; `None` outside the merged space.
    pub fn source_label(&self, connection_id: &str) -> Option<String> {
        self.member(connection_id).map(|(member, _)| member.label)
    }

    fn member(&self, connection_id: &str) -> Option<(Member, Token)> {
        let members = lock(&self.0.members);
        let member = members.iter().find(|member| member.connection_id == connection_id)?;
        Some((member.clone(), self.0.epoch.current()))
    }

    fn rebuild(&self) {
        {
            let mut members = lock(&self.0.members);
            let next = self.current_members();
            if *members == next {
                return;
            }
            *members = next;
            self.0.epoch.cancel();
            self.0.sources.update(|sources| *sources = members.iter().map(Source::from).collect());
        }
        // Again when someone else replaced them meanwhile, so that the last ones win.
        loop {
            let ids = self.connection_ids();
            self.0.auth.track(&ids);
            if self.connection_ids() == ids {
                break;
            }
        }
        self.0.events.emit(CatalogEvent::SourcesReplaced);
    }

    fn connection_ids(&self) -> Vec<String> {
        lock(&self.0.members).iter().map(|member| member.connection_id.clone()).collect()
    }

    fn current_members(&self) -> Vec<Member> {
        let Some(space) = self.0.spaces.active().filter(|space| space.is_merged()) else { return Vec::new() };
        let shown = space.members.into_iter().filter(|member| member.enabled);
        let known = shown.filter_map(|member| {
            let connection = self.0.spaces.config().connection(&member.connection_id)?;
            Some(Member {
                label: member.label(&connection),
                id: member.id,
                connection_id: member.connection_id,
                priority: member.priority,
                hidden: member.hidden_library_ids,
                search_hidden: member.search_hidden_library_ids,
            })
        });
        known.collect()
    }

    /// The movie and series libraries of every source, source after source, without the hidden
    /// ones.
    pub fn libraries(&self, progress: impl FnMut(Vec<LibraryView>)) -> Result<Vec<LibraryView>> {
        let read = |library: &Library, member: &Member| {
            let mut views = library.libraries()?;
            views.retain(|view| !member.hidden.iter().any(|hidden| hidden == view.library_id()));
            Ok(views)
        };
        self.gather(None, true, read, merge_in_order, progress)
    }

    /// Continue Watching and Next Up, most recently played first. A newer call replaces this one.
    pub fn next_up(&self, progress: impl FnMut(Vec<MediaItem>)) -> Result<Vec<MediaItem>> {
        let latest = Some(self.0.next_up.begin());
        self.gather(latest, true, |library, _| library.next_up(), merge_by_recency, progress)
    }

    /// The recently added titles of one library.
    pub fn latest(&self, connection_id: &str, library_id: &str) -> Result<Vec<MediaItem>> {
        let (member, epoch) = self.member(connection_id).ok_or(CatalogError::Inactive)?;
        let turn = Turn { epoch, latest: None };
        let read = |library: &Library, _: &Member| library.latest(library_id);
        let mut items = self.read(&member, &turn, true, read).map_err(CatalogError::Unavailable)?;
        if !turn.is_current() {
            return Err(CatalogError::Superseded);
        }
        items.iter_mut().for_each(|item| item.set_source_label(&member.label));
        Ok(items)
    }

    /// Movies and series matching `term` in the searched libraries, the best of each source in
    /// turn. A newer call replaces this one.
    pub fn search(&self, term: &str, limit: i32, mut progress: impl FnMut(TitleMatches)) -> Result<TitleMatches> {
        let latest = Some(self.0.titles.begin());
        let term = term.trim().to_owned();
        if term.is_empty() && self.is_active() {
            return Ok(TitleMatches::default());
        }
        let read = move |library: &Library, member: &Member| library.search_ranked(&term, limit, &member.search_hidden);
        // Split by kind only after merging, so that the ranks take their turns across both.
        self.gather(latest, true, read, merge_by_rank, |items| progress(by_kind(items))).map(by_kind)
    }

    /// People matching `term`. A newer call replaces this one. How it goes says nothing about the
    /// sources.
    pub fn search_people(
        &self,
        term: &str,
        limit: i32,
        progress: impl FnMut(Vec<PersonMatch>),
    ) -> Result<Vec<PersonMatch>> {
        let latest = Some(self.0.people.begin());
        let term = term.trim().to_owned();
        if term.is_empty() && self.is_active() {
            return Ok(Vec::new());
        }
        let read = move |library: &Library, _: &Member| {
            let people = library.search_people(&term, limit)?;
            Ok(people.into_iter().map(|person| PersonMatch { person, source_label: String::new() }).collect())
        };
        self.gather(latest, false, read, merge_by_rank, progress)
    }

    /// Every movie and series library of a source, the hidden ones too, to choose from in the
    /// space settings. Works for the sources of a merged space and for signed-in connections.
    pub fn source_libraries(&self, connection_id: &str) -> Result<Vec<LibraryView>> {
        if let Some((member, epoch)) = self.member(connection_id) {
            let turn = Turn { epoch, latest: None };
            return self
                .read(&member, &turn, true, |library, _| library.libraries())
                .map_err(CatalogError::Unavailable);
        }
        let connection = self.0.spaces.config().connection(connection_id);
        let label = connection.as_ref().map_or_else(|| connection_id.to_owned(), connection_label);
        let Some(library) = self.0.library.loaded(connection_id) else {
            return Err(CatalogError::Unavailable(format!("Sign in to {label} to choose its libraries.")));
        };
        library.libraries().map_err(|error| CatalogError::Unavailable(self.explain(connection_id, &label, &error).1))
    }

    /// Reads every source side by side. `reports` says whether the outcome shows on the sources.
    fn gather<T: Labelled + Clone + Send + 'static>(
        &self,
        latest: Option<Token>,
        reports: bool,
        read: impl Fn(&Library, &Member) -> Result<Vec<T>, ServiceError> + Send + Sync + 'static,
        merge: fn(Vec<SourceResult<T>>) -> Vec<T>,
        mut progress: impl FnMut(Vec<T>),
    ) -> Result<Vec<T>> {
        let (members, epoch) = {
            let members = lock(&self.0.members);
            (members.clone(), self.0.epoch.current())
        };
        if members.is_empty() {
            return Err(CatalogError::Inactive);
        }
        let turn = Turn { epoch, latest };
        let total = members.len();
        let (sender, answers) = mpsc::channel();
        let read = Arc::new(read);
        for member in members {
            let (catalog, turn, read, sender) = (self.clone(), turn.clone(), read.clone(), sender.clone());
            self.0.executor.spawn(move || {
                let answer = catalog.read(&member, &turn, reports, &*read);
                let _ = sender.send((member, answer));
            });
        }
        drop(sender);

        let (mut results, mut errors) = (Vec::new(), Vec::new());
        for (member, answer) in answers {
            if !turn.is_current() {
                return Err(CatalogError::Superseded);
            }
            let Member { connection_id, label, priority, .. } = member;
            match answer {
                Ok(items) => results.push(SourceResult { connection_id, label, priority, items: Some(items) }),
                Err(error) => {
                    errors.push(error);
                    continue;
                }
            }
            if results.len() + errors.len() < total {
                progress(merge(results.clone()));
            }
        }
        if !turn.is_current() {
            return Err(CatalogError::Superseded);
        }
        if results.is_empty() {
            errors.sort();
            errors.dedup();
            return Err(CatalogError::Unavailable(errors.join("\n")));
        }
        Ok(merge(results))
    }

    /// Reads one source. The error is text for the user.
    fn read<T>(
        &self,
        member: &Member,
        turn: &Turn,
        reports: bool,
        read: impl Fn(&Library, &Member) -> Result<T, ServiceError>,
    ) -> Result<T, String> {
        let id = member.connection_id.as_str();
        let once = || self.0.library.of(Some(id)).and_then(|library| read(&library, member));
        let answer = match once() {
            // Signed in again while reading; the space is the same.
            Err(ServiceError::SessionChanged) if turn.is_current() => once(),
            answer => answer,
        };
        let (state, answer) = match answer {
            Ok(items) => (Some(SourceState::Ready), Ok(items)),
            Err(error) => {
                if turn.epoch.is_current() {
                    log::warn!(target: LIBRARY, "A read failed for one source of the space: {error}");
                }
                let (state, message) = self.explain(id, &member.label, &error);
                (state, Err(message))
            }
        };
        if let Some(state) = state.filter(|_| reports) {
            self.set_state(id, state, &turn.epoch);
        }
        answer
    }

    /// What a failure makes of the source, if anything, and the text for the user.
    fn explain(&self, connection_id: &str, label: &str, error: &ServiceError) -> (Option<SourceState>, String) {
        let refused = matches!(error.http_status(), Some(401 | 403));
        let signed_out = matches!(error, ServiceError::NotSignedIn | ServiceError::UnknownConnection);
        if refused || signed_out || self.0.auth.is_rejected(connection_id) {
            let message = format!("Sign in to {label} again to include it.");
            return (Some(SourceState::SignInRequired(message.clone())), message);
        }
        let message = match error {
            ServiceError::Unsupported(reason) if reason.is_empty() => format!("{label} does not support this view."),
            ServiceError::InvalidResponse(reason) if reason.is_empty() => {
                format!("{label} returned an invalid response.")
            }
            ServiceError::SessionChanged => format!("{label} is unavailable."),
            error if error.user_message().is_empty() => format!("{label} is unavailable."),
            error => error.user_message().to_owned(),
        };
        // A server that lacks a feature is not down.
        let failed = !matches!(error, ServiceError::Unsupported(_));
        (failed.then(|| SourceState::Failed(message.clone())), message)
    }

    fn set_state(&self, connection_id: &str, state: SourceState, epoch: &Token) {
        let _members = lock(&self.0.members);
        if !epoch.is_current() {
            return;
        }
        self.0.sources.update_if(|sources| {
            let source = sources.iter_mut().find(|source| source.connection_id == connection_id);
            let Some(source) = source.filter(|source| source.state != state) else { return false };
            source.state = state;
            true
        });
    }
}

impl From<&Member> for Source {
    fn from(member: &Member) -> Self {
        Self {
            member_id: member.id.clone(),
            connection_id: member.connection_id.clone(),
            label: member.label.clone(),
            state: SourceState::Loading,
        }
    }
}

fn by_kind(items: Vec<MediaItem>) -> TitleMatches {
    let (movies, others): (Vec<_>, Vec<_>) = items.into_iter().partition(MediaItem::is_movie);
    TitleMatches { movies, series: others.into_iter().filter(MediaItem::is_series).collect() }
}
