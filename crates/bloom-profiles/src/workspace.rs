//! Which space is on screen, and keeping the live session on one of its sources.

use std::fmt;
use std::sync::{Arc, Mutex, Weak};

use bloom_config::logging::category::AUTH;
use bloom_config::{Config, Setting};
use bloom_models::provider::ServerConnection;
use bloom_rt::{Executor, Generation, Notifier, Observable, Signal, Token};
use bloom_services::auth::{SignIn, SignInStep};
use bloom_services::{Auth, AuthEvent, ServiceError};

use crate::repository::{Repository, SpaceError, SpacesEvent};
use crate::space::{self, Member, Space, SpaceMode};
use crate::sync::lock;

/// Why a switch or a route did not end on the wanted server.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkspaceError {
    Space(SpaceError),
    /// The connection is no shown source of the active space.
    OutsideSpace,
    /// The account needs its household profile or PIN again; the login screen goes on from there.
    NeedsSignIn,
    /// Something newer took over. Nothing to report.
    Superseded,
    Service(ServiceError),
}

pub type Result<T, E = WorkspaceError> = std::result::Result<T, E>;

impl WorkspaceError {
    /// Text for the user.
    pub fn user_message(&self) -> String {
        match self {
            Self::Space(error) => error.to_string(),
            Self::OutsideSpace => "This item belongs to a server outside the current space.".into(),
            Self::NeedsSignIn => "This account needs you to sign in again.".into(),
            Self::Superseded => ServiceError::SessionChanged.user_message().into(),
            Self::Service(error) => error.user_message().into(),
        }
    }
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.user_message())
    }
}

impl std::error::Error for WorkspaceError {}

impl From<SpaceError> for WorkspaceError {
    fn from(error: SpaceError) -> Self {
        Self::Space(error)
    }
}

impl From<ServiceError> for WorkspaceError {
    fn from(error: ServiceError) -> Self {
        if error == ServiceError::SessionChanged { Self::Superseded } else { Self::Service(error) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum WorkspaceEvent {
    /// Another space, or another source after an edit, is signed in: start over from Home.
    Switched { space_id: String },
    /// No source could be reached; the space before is back.
    SwitchFailed(WorkspaceError),
}

/// What the picker and the space settings draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkspaceState {
    pub spaces: Vec<SpaceSummary>,
    /// Every saved account.
    pub connections: Vec<ConnectionSummary>,
    pub active_space_id: String,
    pub active_space_name: String,
    pub merged: bool,
    /// The signed-in connection; empty without one.
    pub active_connection_id: String,
    pub switching: bool,
    /// An account is being added on the login screen.
    pub adding: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceSummary {
    pub id: String,
    pub name: String,
    pub merged: bool,
    pub active: bool,
    pub members: Vec<MemberSummary>,
    /// The names of the shown sources.
    pub summary: String,
    /// The line below the name: its source, or how many there are.
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberSummary {
    pub member: Member,
    pub label: String,
    pub is_default: bool,
    pub connection: ConnectionSummary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionSummary {
    pub connection_id: String,
    pub label: String,
    pub account_label: String,
    pub server_label: String,
    pub provider_name: &'static str,
    pub base_url: String,
    /// The signed-in one.
    pub live: bool,
}

/// Switches spaces, routes actions to the server that owns an item, and adds and removes
/// accounts. Edits go to the [`Repository`]; this follows them.
///
/// [`switch`](Self::switch), [`route`](Self::route), [`cancel_add`](Self::cancel_add) and
/// [`remove_connection`](Self::remove_connection) block. Clones share everything.
#[derive(Clone)]
pub struct Workspace(Arc<Inner>);

struct Inner {
    auth: Auth,
    spaces: Repository,
    executor: Executor,
    state: Observable<WorkspaceState>,
    events: Signal<WorkspaceEvent>,
    flow: Mutex<Flow>,
    /// Counts switches and routes. Moves only while `flow` is locked.
    operations: Generation,
    /// Held while the state is put together, so that an older one never replaces a newer one.
    publishing: Mutex<()>,
}

#[derive(Default)]
struct Flow {
    operation: Operation,
    adding: Option<Adding>,
    /// While above zero, changes to the spaces start no switch.
    holds: usize,
}

/// What this controller does with the live session. While it signs in itself, sign-in events are
/// no news.
#[derive(Default)]
enum Operation {
    #[default]
    Idle,
    /// Looks for a source, and returns to this when there is none.
    Switching(Previous),
    /// Goes back to this connection after an account was not added.
    Returning(String),
    /// The switch goes on once the login screen has signed in to this connection.
    Awaiting(String),
}

struct Adding {
    target: Option<String>,
    before: Option<String>,
}

#[derive(Clone, Default)]
struct Previous {
    space_id: Option<String>,
    connection_id: Option<String>,
}

impl Flow {
    fn is_idle(&self) -> bool {
        matches!(self.operation, Operation::Idle) && self.holds == 0
    }

    fn is_switching(&self) -> bool {
        matches!(self.operation, Operation::Switching(_))
    }
}

/// Keeps edits from starting a switch while it lives.
struct Hold<'a>(&'a Inner);

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        lock(&self.0.flow).holds -= 1;
    }
}

impl Workspace {
    /// Create this before anything else listens to `auth`, so that the space is settled when others
    /// hear of a sign-in. `executor` runs the switches that follow an edit.
    pub fn new(auth: Auth, spaces: Repository, executor: Executor, notifier: Notifier) -> Self {
        let workspace = Self(Arc::new(Inner {
            auth,
            spaces,
            executor,
            state: Observable::new(WorkspaceState::default(), notifier),
            events: Signal::new(),
            flow: Mutex::default(),
            operations: Generation::new(),
            publishing: Mutex::default(),
        }));
        workspace.subscribe();
        workspace.publish();
        workspace
    }

    fn subscribe(&self) {
        let of = |weak: &Weak<Inner>| weak.upgrade().map(Self);
        let weak = Arc::downgrade(&self.0);
        let on_spaces = move |event: &SpacesEvent| {
            let Some(workspace) = of(&weak) else { return };
            match event {
                SpacesEvent::Changed => workspace.publish(),
                SpacesEvent::ActiveChanged => workspace.follow(),
                SpacesEvent::LibrariesChanged => {}
            }
        };
        self.0.spaces.events().subscribe(on_spaces).forever();
        let weak = Arc::downgrade(&self.0);
        let on_setting = move |setting: &Setting| {
            if let (Setting::Connections, Some(workspace)) = (setting, of(&weak)) {
                workspace.publish();
            }
        };
        self.config().changes().subscribe(on_setting).forever();
        let weak = Arc::downgrade(&self.0);
        let on_auth = move |event: &AuthEvent| {
            let Some(workspace) = of(&weak) else { return };
            match event {
                AuthEvent::AccountChanged | AuthEvent::SignedOut => workspace.publish(),
                AuthEvent::StepChanged(SignInStep::Authenticated) | AuthEvent::SignedIn { .. } => workspace.settle(),
                AuthEvent::StepChanged(_) => workspace.publish(),
                _ => {}
            }
        };
        self.0.auth.events().subscribe(on_auth).forever();
    }

    pub fn state(&self) -> &Observable<WorkspaceState> {
        &self.0.state
    }

    pub fn events(&self) -> &Signal<WorkspaceEvent> {
        &self.0.events
    }

    pub fn spaces(&self) -> &Repository {
        &self.0.spaces
    }

    pub fn auth(&self) -> &Auth {
        &self.0.auth
    }

    fn config(&self) -> &Config {
        self.0.spaces.config()
    }

    fn live_connection(&self) -> Option<String> {
        self.0.auth.active().ok().map(|session| session.id().to_owned())
    }

    /// Selects a space and signs in to its primary source, or to the next one that answers. When
    /// none does, the space and session before come back. Anything but [`SignIn::Done`] goes on at
    /// the login screen, and [`WorkspaceEvent::Switched`] follows then.
    pub fn switch(&self, space_id: &str) -> Result<SignIn> {
        let space = self.0.spaces.space(space_id).ok_or(SpaceError::UnknownSpace)?;
        let live = self.live_connection();
        let active_id = self.0.spaces.active().map(|active| active.id);
        let here = active_id.as_ref() == Some(&space.id);
        if here && live.as_ref().is_some_and(|live| space.shows(live)) {
            return Ok(SignIn::Done);
        }
        let sources = space.sign_in_order();
        if sources.is_empty() {
            return Err(SpaceError::LastShownSource.into());
        }
        let token = self.begin_switch(Previous { space_id: active_id, connection_id: live });
        self.publish();
        let selected = {
            let _hold = self.hold();
            self.0.spaces.set_active(&space.id)
        };
        if let Err(error) = selected {
            self.end(&token)?;
            return Err(error.into());
        }
        self.sign_in_to_first(&space.id, &sources, &token)
    }

    /// Keeps the live session on a shown source of the active space after edits and repairs.
    fn follow(&self) {
        if lock(&self.0.flow).is_idle() && self.lost_source().is_some() {
            let workspace = self.clone();
            self.0.executor.spawn(move || workspace.find_source());
        }
    }

    fn find_source(&self) {
        let token = {
            let mut flow = lock(&self.0.flow);
            // Whatever runs now settles the session itself.
            if !flow.is_idle() {
                return;
            }
            flow.operation = Operation::Switching(Previous::default());
            self.0.operations.begin()
        };
        // Things may have settled since this was asked for.
        let Some((space, live)) = self.lost_source() else {
            if self.end(&token).is_ok() {
                self.settle();
            }
            return;
        };
        let previous = Previous { space_id: None, connection_id: Some(live) };
        if self.step(&token, |flow| flow.operation = Operation::Switching(previous)).is_ok() {
            self.publish();
            // Ends as an event.
            let _ = self.sign_in_to_first(&space.id, &space.sign_in_order(), &token);
        }
    }

    /// The active space and the live connection, when it does not show that but has something else
    /// to show.
    fn lost_source(&self) -> Option<(Space, String)> {
        let found = self.0.spaces.active().zip(self.live_connection());
        found.filter(|(space, live)| !space.shows(live) && !space.sign_in_order().is_empty())
    }

    fn hold(&self) -> Hold<'_> {
        lock(&self.0.flow).holds += 1;
        Hold(&self.0)
    }

    /// Takes over from any earlier operation. A switch that replaces a running one still goes back
    /// to where that one started.
    fn begin_switch(&self, previous: Previous) -> Token {
        let mut flow = lock(&self.0.flow);
        let previous = match std::mem::take(&mut flow.operation) {
            Operation::Switching(earlier) if earlier.space_id.is_some() => earlier,
            _ => previous,
        };
        flow.operation = Operation::Switching(previous);
        self.0.operations.begin()
    }

    /// Ends the running operation, if any, from outside. Returns where it would have gone back to.
    fn interrupt(&self) -> Option<Previous> {
        let mut flow = lock(&self.0.flow);
        self.0.operations.cancel();
        match std::mem::take(&mut flow.operation) {
            Operation::Switching(previous) => Some(previous),
            Operation::Returning(id) => Some(Previous { space_id: None, connection_id: Some(id) }),
            Operation::Idle | Operation::Awaiting(_) => None,
        }
    }

    /// Changes the flow for an operation, unless a newer one took over.
    fn step<T>(&self, token: &Token, change: impl FnOnce(&mut Flow) -> T) -> Result<T> {
        let mut flow = lock(&self.0.flow);
        if token.is_current() { Ok(change(&mut flow)) } else { Err(WorkspaceError::Superseded) }
    }

    fn end(&self, token: &Token) -> Result<()> {
        self.step(token, |flow| flow.operation = Operation::Idle)?;
        self.publish();
        Ok(())
    }

    /// Signs in for an operation, which this ends unless signing in failed.
    fn activate(&self, connection_id: &str, token: &Token) -> Result<SignIn> {
        self.step(token, |_| ())?;
        let outcome = self.0.auth.activate(connection_id);
        self.step(token, |flow| {
            // Taken over by the login screen.
            if matches!(outcome, Ok(_) | Err(ServiceError::SessionChanged)) {
                flow.operation = Operation::Idle;
            }
        })?;
        self.publish();
        if outcome == Err(ServiceError::SessionChanged) {
            self.settle();
        }
        Ok(outcome?)
    }

    fn sign_in_to_first(&self, space_id: &str, sources: &[String], token: &Token) -> Result<SignIn> {
        let mut failure = WorkspaceError::Space(SpaceError::LastShownSource);
        for source in sources {
            match self.activate(source, token) {
                Ok(SignIn::Done) => {
                    self.0.events.emit(WorkspaceEvent::Switched { space_id: space_id.to_owned() });
                    self.follow();
                    return Ok(SignIn::Done);
                }
                Ok(unfinished) => {
                    self.step(token, |flow| flow.operation = Operation::Awaiting(source.clone()))?;
                    // The login screen may have been faster.
                    self.settle();
                    return Ok(unfinished);
                }
                Err(WorkspaceError::Superseded) => return Err(WorkspaceError::Superseded),
                Err(error) => {
                    log::warn!(target: AUTH, "A source of the space is unavailable: {error}");
                    failure = error;
                }
            }
        }
        self.go_back(token)?;
        self.0.events.emit(WorkspaceEvent::SwitchFailed(failure.clone()));
        Err(failure)
    }

    fn go_back(&self, token: &Token) -> Result<()> {
        let previous = self.step(token, |flow| match &flow.operation {
            Operation::Switching(previous) => previous.clone(),
            _ => Previous::default(),
        })?;
        if let Some(space_id) = previous.space_id {
            let _hold = self.hold();
            // Gone meanwhile: stay in the selected one.
            let _ = self.0.spaces.set_active(&space_id);
        }
        // Usually it never went away.
        if let Some(id) = previous.connection_id.filter(|id| self.live_connection().as_ref() != Some(id)) {
            let _ = self.activate(&id, token);
        }
        self.end(token)
    }

    /// Makes the connection that owns an item the live one, before its details, playback or writes.
    /// Returns at once when it is already. The space stays, and so does the session before when
    /// this fails.
    pub fn route(&self, connection_id: &str) -> Result<()> {
        let id = connection_id.trim();
        let switching = lock(&self.0.flow).is_switching();
        if id.is_empty() || (!switching && self.live_connection().as_deref() == Some(id)) {
            return Ok(());
        }
        if !self.0.spaces.active().is_some_and(|space| space.shows(id)) {
            return Err(WorkspaceError::OutsideSpace);
        }
        let token = self.begin_switch(Previous::default());
        self.publish();
        let outcome = self.activate(id, &token);
        if !matches!(outcome, Ok(_) | Err(WorkspaceError::Superseded)) {
            self.end(&token)?;
        }
        self.follow();
        match outcome? {
            SignIn::Done => Ok(()),
            // The login screen goes on as a plain sign-in for that account.
            SignIn::ChooseProfile | SignIn::EnterPin => Err(WorkspaceError::NeedsSignIn),
        }
    }

    /// Leaves the session, keeping its sign-in, so that the login screen can add an account. The
    /// account joins `space_id`, or gets a space of its own.
    pub fn begin_add(&self, space_id: Option<&str>) {
        let live = self.live_connection();
        let interrupted = self.interrupt();
        let leaving = live.is_some() || interrupted.is_some();
        {
            let mut flow = lock(&self.0.flow);
            let earlier = flow.adding.take().and_then(|adding| adding.before);
            let interrupted = interrupted.and_then(|previous| previous.connection_id);
            flow.adding =
                Some(Adding { target: space_id.map(str::to_owned), before: live.or(interrupted).or(earlier) });
        }
        self.publish();
        if leaving {
            self.0.auth.suspend();
        }
    }

    /// Goes back to the session from before [`begin_add`](Self::begin_add).
    pub fn cancel_add(&self) -> Result<()> {
        let Some(adding) = lock(&self.0.flow).adding.take() else { return Ok(()) };
        self.publish();
        let Some(before) = adding.before else { return Ok(()) };
        let token = {
            let mut flow = lock(&self.0.flow);
            flow.operation = Operation::Returning(before.clone());
            self.0.operations.begin()
        };
        let outcome = self.activate(&before, &token);
        if !matches!(outcome, Ok(_) | Err(WorkspaceError::Superseded)) {
            self.end(&token)?;
        }
        self.follow();
        outcome.map(|_| ())
    }

    /// Removes a saved account with its credentials, from every space. When it was the live one,
    /// the active space or the next one takes over; the login screen follows only without one.
    pub fn remove_connection(&self, connection_id: &str) -> Result<()> {
        let connection = self.config().connection(connection_id).ok_or(SpaceError::UnknownAccount)?;
        let was_live = self.0.auth.active_connection().is_some_and(|active| active.connection_id == connection_id);
        {
            let _hold = self.hold();
            if was_live {
                self.interrupt();
            }
            if let Some(adding) = &mut lock(&self.0.flow).adding {
                adding.before.take_if(|before| before == connection_id);
            }
            self.0.auth.remove_credentials(&connection);
            self.config().remove_connection(connection_id);
        }
        match self.0.spaces.active().filter(|_| was_live) {
            // The account is gone either way; a failure arrives as an event.
            Some(next) => drop(self.switch(&next.id)),
            None => self.follow(),
        }
        Ok(())
    }

    /// Ends the live session on its server and deletes its credentials. The account stays listed.
    pub fn sign_out(&self) {
        self.interrupt();
        self.0.auth.sign_out();
        self.publish();
    }

    /// Fits the spaces to a sign-in this controller did not start: the login screen, or the start
    /// of the app.
    fn settle(&self) {
        self.publish();
        let Some(live) = self.live_connection() else { return };
        let (awaited, adding) = {
            let mut flow = lock(&self.0.flow);
            let awaited = match std::mem::take(&mut flow.operation) {
                Operation::Idle => None,
                Operation::Awaiting(id) => Some(id),
                own @ (Operation::Switching(_) | Operation::Returning(_)) => {
                    flow.operation = own;
                    return;
                }
            };
            (awaited, flow.adding.take())
        };
        if let Some(adding) = adding {
            self.finish_adding(&live, adding.target);
        } else if awaited.as_ref() == Some(&live) {
            let space_id = self.0.spaces.active().map(|space| space.id).unwrap_or_default();
            self.0.events.emit(WorkspaceEvent::Switched { space_id });
        } else {
            self.show_account(&live);
        }
        self.publish();
        self.follow();
    }

    fn finish_adding(&self, connection_id: &str, target: Option<String>) {
        let _hold = self.hold();
        let spaces = &self.0.spaces;
        let joined = target.filter(|target| spaces.add_member(target, connection_id).is_ok());
        self.select(joined.or_else(|| self.own_space(connection_id)));
    }

    /// Keeps the active space when it shows the account, else selects or creates one that does.
    fn show_account(&self, connection_id: &str) {
        let spaces = &self.0.spaces;
        if spaces.active().is_some_and(|space| space.shows(connection_id)) {
            return;
        }
        let _hold = self.hold();
        let shown = spaces.spaces().into_iter().find(|space| space.shows(connection_id)).map(|space| space.id);
        self.select(shown.or_else(|| self.own_space(connection_id)));
    }

    /// The single space of an account, created if needed.
    fn own_space(&self, connection_id: &str) -> Option<String> {
        let spaces = &self.0.spaces;
        let own = |space: &Space| !space.is_merged() && space.member_of(connection_id).is_some();
        let known = spaces.spaces().into_iter().find(own).map(|space| space.id);
        known.or_else(|| spaces.create("", SpaceMode::Single, &[connection_id]).ok())
    }

    fn select(&self, space_id: Option<String>) {
        if let Some(id) = space_id {
            let _ = self.0.spaces.set_active(&id);
        }
    }

    fn publish(&self) {
        let _turn = lock(&self.0.publishing);
        let (switching, adding) = {
            let flow = lock(&self.0.flow);
            (flow.is_switching(), flow.adding.is_some())
        };
        let connections = self.config().connections();
        let live = self.live_connection().unwrap_or_default();
        let active = self.0.spaces.active();
        let active_id = active.as_ref().map(|space| space.id.clone()).unwrap_or_default();
        let spaces = self.0.spaces.spaces();
        let state = WorkspaceState {
            spaces: spaces.iter().map(|space| summary(space, &active_id, &connections, &live)).collect(),
            connections: connections.iter().map(|connection| connection_summary(connection, &live)).collect(),
            active_space_id: active_id,
            active_space_name: active.as_ref().map(|space| space.name.clone()).unwrap_or_default(),
            merged: active.is_some_and(|space| space.is_merged()),
            active_connection_id: live,
            switching,
            adding,
        };
        self.0.state.update_if(|current| {
            let changed = *current != state;
            *current = state;
            changed
        });
    }
}

fn connection_summary(connection: &ServerConnection, live: &str) -> ConnectionSummary {
    ConnectionSummary {
        connection_id: connection.connection_id.clone(),
        label: space::connection_label(connection),
        account_label: space::account_label(connection).to_owned(),
        server_label: space::server_label(connection),
        provider_name: space::provider_name(connection.provider_kind),
        base_url: connection.base_url.clone(),
        live: connection.connection_id == live,
    }
}

fn summary(space: &Space, active_id: &str, connections: &[ServerConnection], live: &str) -> SpaceSummary {
    let known = space.members.iter().filter_map(|member| {
        let connection = connections.iter().find(|connection| connection.connection_id == member.connection_id)?;
        Some((member, connection))
    });
    let members: Vec<_> = known
        .clone()
        .map(|(member, connection)| MemberSummary {
            label: member.label(connection),
            is_default: member.id == space.default_member_id,
            member: member.clone(),
            connection: connection_summary(connection, live),
        })
        .collect();
    let shown: Vec<&str> = members.iter().filter(|m| m.member.enabled).map(|m| m.label.as_str()).collect();
    let detail = match (&members[..], known.clone().next()) {
        // The label would repeat a space named after its only source.
        ([only], Some((_, connection))) if only.label == space.name => {
            let host = space::server_host(connection).unwrap_or_default();
            format!("{} · {host}", only.connection.provider_name)
        }
        ([only], _) => only.label.clone(),
        _ => sources_detail(members.len(), &shown),
    };
    SpaceSummary {
        id: space.id.clone(),
        name: space.name.clone(),
        merged: space.is_merged(),
        active: space.id == active_id,
        summary: shown.join(", "),
        detail,
        members,
    }
}

/// "3 sources · Avery · Home, Family · Silo · 1 hidden"
fn sources_detail(count: usize, shown: &[&str]) -> String {
    let mut parts = vec![format!("{count} sources")];
    if !shown.is_empty() {
        parts.push(shown.join(", "));
    }
    if count > shown.len() {
        parts.push(format!("{} hidden", count - shown.len()));
    }
    parts.join(" · ")
}
