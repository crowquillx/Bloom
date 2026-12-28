//! The saved spaces: reading, repairing, changing and storing them.

use std::collections::HashSet;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use bloom_config::{Config, Setting};
use bloom_models::LibraryView;
use bloom_rt::Signal;
use jiff::{Timestamp, Unit};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::space::{self, Member, Space, SpaceMode, connection_label, normalized_ids};
use crate::sync::lock;

/// Why a change to the spaces was refused. Nothing was stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceError {
    UnknownSpace,
    UnknownSource,
    UnknownAccount,
    NameRequired,
    /// None of the accounts exists, or the last source would go.
    NoSource,
    /// A space always shows at least one source.
    LastShownSource,
    /// A hidden source cannot be the primary one.
    HiddenSource,
    /// Already first or last, or the list does not name each entry once.
    CannotMove,
}

pub type Result<T, E = SpaceError> = std::result::Result<T, E>;

impl fmt::Display for SpaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownSpace => "This space no longer exists.",
            Self::UnknownSource => "This source is no longer in the space.",
            Self::UnknownAccount => "This account is no longer saved.",
            Self::NameRequired => "Give the space a name.",
            Self::NoSource => "A space needs at least one source.",
            Self::LastShownSource => "A space must show at least one source.",
            Self::HiddenSource => "Show this source before making it primary.",
            Self::CannotMove => "It cannot move there.",
        })
    }
}

impl std::error::Error for SpaceError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpacesEvent {
    /// Any space, or their order.
    Changed,
    /// Another space is active, or the active one was edited. Follows `Changed`.
    ActiveChanged,
    /// The active space shows or searches other libraries. Comes last.
    LibrariesChanged,
}

/// Which source of which space a piece of work was started for. Late answers check
/// [`Repository::is_current`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestContext {
    pub space_id: String,
    pub member_id: String,
    pub connection_id: String,
    pub generation: u64,
}

/// The spaces in the settings file. Changes are stored at once. Clones share everything.
#[derive(Clone)]
pub struct Repository(Arc<Inner>);

struct Inner {
    config: Config,
    events: Signal<SpacesEvent>,
    store: Mutex<Store>,
    /// Held from reading the store until the change is on disk, so that changes never cross.
    editing: Mutex<()>,
}

#[derive(Clone, Default)]
struct Store {
    active_id: String,
    spaces: Vec<Space>,
    /// Counts changes to what the active space is.
    generation: u64,
}

impl Store {
    fn active(&self) -> Option<&Space> {
        self.space(&self.active_id)
    }

    fn space(&self, id: &str) -> Option<&Space> {
        self.spaces.iter().find(|space| space.id == id.trim())
    }

    fn to_json(&self) -> Value {
        json!({
            "version": 1,
            "active_profile_id": self.active_id,
            "items": self.spaces.iter().map(Space::to_json).collect::<Vec<_>>(),
        })
    }

    fn from_json(json: &Value) -> Self {
        let items = json["items"].as_array().into_iter().flatten().filter_map(Value::as_object);
        Self {
            active_id: space::text(json, "active_profile_id").trim().to_owned(),
            spaces: items.map(Space::from_json).collect(),
            generation: 0,
        }
    }

    /// Drops what cannot work and settles what is left. Repairing twice changes nothing more.
    fn repair(&mut self, connections: &HashSet<String>) {
        let mut seen = HashSet::new();
        let spaces = std::mem::take(&mut self.spaces).into_iter().map(|space| repair(space, connections));
        self.spaces = spaces.filter(|space| space.is_valid() && seen.insert(space.id.clone())).collect();
        if self.active().is_none() {
            self.active_id = self.spaces.first().map(|space| space.id.clone()).unwrap_or_default();
        }
    }
}

impl Repository {
    /// Reads the spaces, repairs them, and follows the saved connections from then on.
    pub fn new(config: Config) -> Self {
        let store = Store { generation: 1, ..Store::default() };
        let repository = Self(Arc::new(Inner {
            config,
            events: Signal::new(),
            store: Mutex::new(store),
            editing: Mutex::default(),
        }));
        let weak = Arc::downgrade(&repository.0);
        let on_change = move |setting: &Setting| {
            if let (Setting::Connections, Some(repository)) = (setting, Self::upgrade(&weak)) {
                repository.reload();
            }
        };
        repository.0.config.changes().subscribe(on_change).forever();
        repository.reload();
        repository
    }

    fn upgrade(inner: &Weak<Inner>) -> Option<Self> {
        inner.upgrade().map(Self)
    }

    pub fn events(&self) -> &Signal<SpacesEvent> {
        &self.0.events
    }

    pub fn config(&self) -> &Config {
        &self.0.config
    }

    /// In the order of the picker.
    pub fn spaces(&self) -> Vec<Space> {
        lock(&self.0.store).spaces.clone()
    }

    pub fn space(&self, id: &str) -> Option<Space> {
        lock(&self.0.store).space(id).cloned()
    }

    pub fn active(&self) -> Option<Space> {
        lock(&self.0.store).active().cloned()
    }

    /// Grows whenever the active space is another one or was edited.
    pub fn generation(&self) -> u64 {
        lock(&self.0.store).generation
    }

    /// The primary source of the active space, or its first shown one.
    pub fn active_context(&self) -> Option<RequestContext> {
        let store = lock(&self.0.store);
        let space = store.active()?;
        let shown = |member: &&Member| member.enabled;
        let member = space.member(&space.default_member_id).filter(shown);
        let member = member.or_else(|| space.members.iter().find(shown))?;
        Some(context(&store, space, member))
    }

    /// `None` for a hidden source.
    pub fn context(&self, space_id: &str, member_id: &str) -> Option<RequestContext> {
        let store = lock(&self.0.store);
        let space = store.space(space_id)?;
        Some(context(&store, space, space.member(member_id).filter(|member| member.enabled)?))
    }

    pub fn is_current(&self, context: &RequestContext) -> bool {
        self.context(&context.space_id, &context.member_id).as_ref() == Some(context)
    }

    /// Reads the settings again and stores what had to be repaired.
    pub fn reload(&self) {
        let turn = lock(&self.0.editing);
        let stored = self.0.config.bloom_profiles();
        let mut store = Store::from_json(&stored);
        store.repair(&self.known_connections());
        let needs_saving = !covers(&stored, &store.to_json());
        self.finish(turn, store, needs_saving);
    }

    fn known_connections(&self) -> HashSet<String> {
        self.0.config.connections().into_iter().map(|connection| connection.connection_id).collect()
    }

    /// Applies a change and stores it, unless it is refused.
    fn edit<T>(&self, change: impl FnOnce(&mut Store) -> Result<T>) -> Result<T> {
        let turn = lock(&self.0.editing);
        let before = lock(&self.0.store).clone();
        let mut store = before.clone();
        let answer = change(&mut store)?;
        let changed = before.active_id != store.active_id || before.spaces != store.spaces;
        self.finish(turn, store, changed);
        Ok(answer)
    }

    fn finish(&self, turn: MutexGuard<'_, ()>, mut store: Store, save: bool) {
        let (before, json) = {
            let mut current = lock(&self.0.store);
            let same_active = current.active() == store.active();
            store.generation = current.generation + u64::from(!same_active);
            let json = store.to_json();
            (std::mem::replace(&mut *current, store.clone()), json)
        };
        if save {
            self.0.config.set_bloom_profiles(json);
        }
        drop(turn);
        if before.active_id == store.active_id && before.spaces == store.spaces {
            return;
        }
        self.0.events.emit(SpacesEvent::Changed);
        if before.generation == store.generation {
            return;
        }
        self.0.events.emit(SpacesEvent::ActiveChanged);
        let (old, new) = (before.active(), store.active());
        if old.zip(new).is_some_and(|(old, new)| old.id == new.id && library_choices(old) != library_choices(new)) {
            self.0.events.emit(SpacesEvent::LibrariesChanged);
        }
    }

    /// Adds a space or replaces the one with its ID, after the same repairs as on loading.
    /// Returns it as stored. The first space becomes the active one.
    pub fn upsert(&self, space: Space) -> Result<Space> {
        if space.name.trim().is_empty() {
            return Err(SpaceError::NameRequired);
        }
        let connections = self.known_connections();
        self.edit(|store| {
            let mut space = repair(space, &connections);
            if !space.is_valid() {
                return Err(SpaceError::NoSource);
            }
            space.updated_at = now();
            match store.spaces.iter_mut().find(|known| known.id == space.id) {
                Some(known) => {
                    space.created_at = known.created_at.or(space.created_at);
                    known.clone_from(&space);
                }
                None => store.spaces.push(space.clone()),
            }
            if store.active_id.is_empty() {
                store.active_id.clone_from(&space.id);
            }
            Ok(space)
        })
    }

    /// Adds a space of these saved accounts. Without a name it takes that of its first source; a
    /// single space keeps only that one. Returns its ID.
    pub fn create<S: AsRef<str>>(&self, name: &str, mode: SpaceMode, connection_ids: &[S]) -> Result<String> {
        let wanted = if mode == SpaceMode::Single { 1 } else { connection_ids.len() };
        let mut space = Space::new(name, mode, &connection_ids[..connection_ids.len().min(wanted)]);
        if space.name.is_empty() {
            let first = connection_ids.first().and_then(|id| self.0.config.connection(id.as_ref()));
            space.name = first.map_or_else(|| "Space".into(), |connection| connection_label(&connection));
        }
        self.upsert(space).map(|space| space.id)
    }

    /// Removing the active space makes the first one left the active one.
    pub fn remove(&self, id: &str) -> Result<()> {
        self.edit(|store| {
            let at = store.spaces.iter().position(|space| space.id == id.trim()).ok_or(SpaceError::UnknownSpace)?;
            store.spaces.remove(at);
            if store.active_id == id.trim() {
                store.active_id = store.spaces.first().map(|space| space.id.clone()).unwrap_or_default();
            }
            Ok(())
        })
    }

    /// Selects a space without signing in to it; [`Workspace::switch`](crate::Workspace::switch)
    /// does both.
    pub fn set_active(&self, id: &str) -> Result<()> {
        self.edit(|store| {
            store.active_id = store.space(id).ok_or(SpaceError::UnknownSpace)?.id.clone();
            Ok(())
        })
    }

    /// Orders the spaces. Every one must be named once.
    pub fn reorder<S: AsRef<str>>(&self, ids: &[S]) -> Result<()> {
        self.edit(|store| sort_as(&mut store.spaces, ids, |space| &space.id))
    }

    /// Moves a space up (negative) or down.
    pub fn move_by(&self, id: &str, by: isize) -> Result<()> {
        self.edit(|store| {
            let at = store.spaces.iter().position(|space| space.id == id).ok_or(SpaceError::UnknownSpace)?;
            shift(&mut store.spaces, at, by)
        })
    }

    pub fn rename(&self, id: &str, name: &str) -> Result<()> {
        self.edit_space(id, |space| {
            name.trim().clone_into(&mut space.name);
            Ok(())
        })
    }

    /// Going back to a single space keeps only the primary source.
    pub fn set_mode(&self, id: &str, mode: SpaceMode) -> Result<()> {
        self.edit_space(id, |space| {
            space.mode = mode;
            Ok(())
        })
    }

    /// Adds a saved account. A second source makes the space a merged one.
    pub fn add_member(&self, id: &str, connection_id: &str) -> Result<()> {
        let connection_id = connection_id.trim();
        if self.0.config.connection(connection_id).is_none() {
            return Err(SpaceError::UnknownAccount);
        }
        self.edit_space(id, |space| {
            if space.member_of(connection_id).is_none() {
                space.mode = SpaceMode::Merged;
                space.members.push(Member::new(connection_id));
            }
            Ok(())
        })
    }

    /// A merged space left with one source becomes single and shows it, even if it was hidden.
    pub fn remove_member(&self, id: &str, member_id: &str) -> Result<()> {
        self.edit_space(id, |space| {
            let at = position(space, member_id)?;
            if space.members.len() == 1 {
                return Err(SpaceError::NoSource);
            }
            space.members.remove(at);
            if let [last] = &mut space.members[..] {
                last.enabled = true;
                space.mode = SpaceMode::Single;
            }
            Ok(())
        })
    }

    /// Orders the sources. Every one must be named once.
    pub fn reorder_members<S: AsRef<str>>(&self, id: &str, member_ids: &[S]) -> Result<()> {
        self.edit_space(id, |space| sort_as(&mut space.members, member_ids, |member| &member.id))
    }

    pub fn move_member_by(&self, id: &str, member_id: &str, by: isize) -> Result<()> {
        self.edit_space(id, |space| {
            let at = position(space, member_id)?;
            shift(&mut space.members, at, by)
        })
    }

    pub fn set_member_enabled(&self, id: &str, member_id: &str, enabled: bool) -> Result<()> {
        self.edit_space(id, |space| {
            let at = position(space, member_id)?;
            space.members[at].enabled = enabled;
            if !space.members.iter().any(|member| member.enabled) {
                return Err(SpaceError::LastShownSource);
            }
            Ok(())
        })
    }

    /// Makes a shown source the primary one, which switching to the space signs in to.
    pub fn set_default_member(&self, id: &str, member_id: &str) -> Result<()> {
        self.edit_space(id, |space| {
            let at = position(space, member_id)?;
            if !space.members[at].enabled {
                return Err(SpaceError::HiddenSource);
            }
            space.default_member_id = space.members[at].id.clone();
            Ok(())
        })
    }

    /// Names a source; a blank name goes back to its account and server.
    pub fn set_member_label(&self, id: &str, member_id: &str, label: &str) -> Result<()> {
        self.edit_space(id, |space| {
            let at = position(space, member_id)?;
            label.trim().clone_into(&mut space.members[at].label_override);
            Ok(())
        })
    }

    /// Replaces the libraries a source leaves out of browsing and out of search.
    pub fn set_member_libraries(
        &self,
        id: &str,
        member_id: &str,
        hidden: &[String],
        search_hidden: &[String],
    ) -> Result<()> {
        self.edit_space(id, |space| {
            let at = position(space, member_id)?;
            let ids = |ids: &[String]| normalized_ids(ids.iter().map(String::as_str));
            space.members[at].hidden_library_ids = ids(hidden);
            space.members[at].search_hidden_library_ids = ids(search_hidden);
            Ok(())
        })
    }

    /// Stores nothing when `change` leaves the space as it was.
    fn edit_space(&self, id: &str, change: impl FnOnce(&mut Space) -> Result<()>) -> Result<()> {
        let connections = self.known_connections();
        self.edit(|store| {
            let space = store.spaces.iter_mut().find(|space| space.id == id.trim()).ok_or(SpaceError::UnknownSpace)?;
            let mut changed = space.clone();
            change(&mut changed)?;
            if changed == *space {
                return Ok(());
            }
            if changed.name.is_empty() {
                return Err(SpaceError::NameRequired);
            }
            let changed = repair(changed, &connections);
            if !changed.is_valid() {
                return Err(SpaceError::NoSource);
            }
            *space = Space { updated_at: now(), ..changed };
            Ok(())
        })
    }

    /// The libraries the active space shows when browsing.
    pub fn visible_libraries(&self, mut views: Vec<LibraryView>) -> Vec<LibraryView> {
        if let Some(space) = lock(&self.0.store).active() {
            views.retain(|view| {
                space.member_of(&view.media.connection_id).is_none_or(|member| member.shows_library(view.library_id()))
            });
        }
        views
    }

    /// The libraries of a connection the active space leaves out of browsing.
    pub fn hidden_library_ids(&self, connection_id: &str) -> Vec<String> {
        self.of_active_member(connection_id, |member| &member.hidden_library_ids)
    }

    /// The libraries of a connection the active space leaves out of search.
    pub fn search_hidden_library_ids(&self, connection_id: &str) -> Vec<String> {
        self.of_active_member(connection_id, |member| &member.search_hidden_library_ids)
    }

    fn of_active_member(&self, connection_id: &str, ids: impl Fn(&Member) -> &Vec<String>) -> Vec<String> {
        let store = lock(&self.0.store);
        let member = store.active().and_then(|space| space.member_of(connection_id));
        member.map(|member| ids(member).clone()).unwrap_or_default()
    }
}

fn context(store: &Store, space: &Space, member: &Member) -> RequestContext {
    RequestContext {
        space_id: space.id.clone(),
        member_id: member.id.clone(),
        connection_id: member.connection_id.clone(),
        generation: store.generation,
    }
}

fn library_choices(space: &Space) -> Vec<(&str, &[String], &[String])> {
    let choices =
        |member: &Member| !member.hidden_library_ids.is_empty() || !member.search_hidden_library_ids.is_empty();
    let members = space.members.iter().filter(|member| choices(member));
    members
        .map(|member| {
            let (hidden, search) = (&member.hidden_library_ids[..], &member.search_hidden_library_ids[..]);
            (member.connection_id.as_str(), hidden, search)
        })
        .collect()
}

fn position(space: &Space, member_id: &str) -> Result<usize> {
    let mut members = space.members.iter();
    members.position(|member| member.id == member_id.trim()).ok_or(SpaceError::UnknownSource)
}

fn shift<T>(list: &mut [T], from: usize, by: isize) -> Result<()> {
    let to = from.checked_add_signed(by).filter(|to| *to < list.len() && *to != from).ok_or(SpaceError::CannotMove)?;
    if to > from {
        list[from..=to].rotate_left(1)
    } else {
        list[to..=from].rotate_right(1)
    }
    Ok(())
}

fn sort_as<T: Clone, S: AsRef<str>>(list: &mut Vec<T>, ids: &[S], id_of: impl Fn(&T) -> &str) -> Result<()> {
    let ids: Vec<&str> = ids.iter().map(|id| id.as_ref().trim()).collect();
    let distinct: HashSet<&str> = ids.iter().copied().collect();
    let sorted =
        ids.iter().map(|id| list.iter().find(|entry| id_of(entry) == *id).cloned()).collect::<Option<Vec<T>>>();
    match sorted.filter(|sorted| sorted.len() == list.len() && distinct.len() == list.len()) {
        Some(sorted) => {
            *list = sorted;
            Ok(())
        }
        None => Err(SpaceError::CannotMove),
    }
}

/// The file keeps whole seconds.
fn now() -> Option<Timestamp> {
    Timestamp::now().round(Unit::Second).ok()
}

/// A space without usable members comes back without any.
fn repair(mut space: Space, connections: &HashSet<String>) -> Space {
    space.id = space.id.trim().to_owned();
    if space.id.is_empty() {
        space.id = Uuid::new_v4().to_string();
    }
    space.name = space.name.trim().to_owned();
    if space.name.is_empty() {
        space.name = "Space".into();
    }
    space.default_member_id = space.default_member_id.trim().to_owned();
    space.members = repair_members(&space, connections);
    if space.mode == SpaceMode::Single && space.members.len() > 1 {
        let kept = space.members.iter().position(|member| member.id == space.default_member_id).unwrap_or(0);
        space.members = vec![space.members.swap_remove(kept)];
    }
    for (place, member) in (0..).zip(&mut space.members) {
        member.priority = place;
    }
    // A hidden source is primary only when every source is hidden.
    let any_shown = space.members.iter().any(|member| member.enabled);
    let usable = |member: &&Member| member.enabled || !any_shown;
    if space.member(&space.default_member_id).filter(usable).is_none() {
        let first = space.members.iter().find(usable);
        space.default_member_id = first.map(|member| member.id.clone()).unwrap_or_default();
    }
    space.created_at = space.created_at.or_else(now);
    space.updated_at = space.updated_at.or(space.created_at);
    space
}

/// Keeps the first membership of each saved connection, and gives each an ID of its own.
fn repair_members(space: &Space, connections: &HashSet<String>) -> Vec<Member> {
    let mut members: Vec<Member> = Vec::new();
    for member in &space.members {
        let connection_id = member.connection_id.trim().to_owned();
        if !connections.contains(&connection_id) || members.iter().any(|known| known.connection_id == connection_id) {
            continue;
        }
        let mut id = member.id.trim().to_owned();
        if id.is_empty() {
            id = space::deterministic_member_id(&space.id, &connection_id);
        }
        if members.iter().any(|known| known.id == id) {
            id = Uuid::new_v4().to_string();
        }
        let ids = |ids: &[String]| normalized_ids(ids.iter().map(String::as_str));
        members.push(Member {
            id,
            connection_id,
            hidden_library_ids: ids(&member.hidden_library_ids),
            search_hidden_library_ids: ids(&member.search_hidden_library_ids),
            ..member.clone()
        });
    }
    members
}

/// Whether `stored` already says everything in `wanted`. It may say more: keys of a newer Bloom
/// are no reason to rewrite the file.
fn covers(stored: &Value, wanted: &Value) -> bool {
    match (stored, wanted) {
        (Value::Object(stored), Value::Object(wanted)) => {
            wanted.iter().all(|(key, value)| stored.get(key).is_some_and(|stored| covers(stored, value)))
        }
        (Value::Array(stored), Value::Array(wanted)) => {
            stored.len() == wanted.len() && stored.iter().zip(wanted).all(|(stored, wanted)| covers(stored, wanted))
        }
        _ => stored == wanted,
    }
}
