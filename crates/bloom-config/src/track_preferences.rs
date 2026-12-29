//! The audio and subtitle tracks picked for a season or a movie, in `track_preferences.json`.
//! Kept per connection, since two servers may use the same ids.

use crate::config::{Config, Setting};
use crate::json::{at, int, lock, map, pretty, text};
use crate::logging::category;
use crate::storage::{ConfigStorage, OnDisk};
use bloom_rt::{Subscription, TimerHandle, Timers};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const VERSION: i32 = 4;
/// Without a config there is only one place to keep them.
const LOCAL: &str = "_local";
/// Picks made before any server was active.
const PENDING: &str = "_pending";
const SAVE_DELAY: Duration = Duration::from_secs(1);
const MAX_RETRIES: u32 = 3;

/// Overrides kept per season or movie; the oldest goes first.
pub const MAX_DELAY_OVERRIDES: usize = 64;

/// How a track was picked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackPick {
    #[default]
    Unset,
    Off,
    /// One track. Its stream index is unknown for a downloaded subtitle that is no stream of the
    /// source; the preference then says what the track was.
    Explicit(Option<i32>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackPreference {
    pub pick: TrackPick,
    /// With `forced_only`, `hearing_impaired`, `title`, `codec` and `channels`: what the picked
    /// track was, to find the same one in a file whose stream indexes differ.
    pub language: String,
    pub forced_only: bool,
    pub hearing_impaired: bool,
    pub strategy: String,
    pub title: String,
    pub codec: String,
    pub channels: Option<u32>,
}

impl TrackPreference {
    pub fn explicit(stream_index: i32) -> Self { Self { pick: TrackPick::Explicit(Some(stream_index)), ..Self::default() } }

    /// Whether it says anything about which track to use.
    pub fn is_meaningful(&self) -> bool {
        self.pick != TrackPick::Unset || !self.language.is_empty() || self.forced_only || self.hearing_impaired || !self.strategy.is_empty()
    }

    fn from_json(value: &Value) -> Self {
        let string = |key| text(at(value, &[key])).to_owned();
        let flag = |key| at(value, &[key]).as_bool().unwrap_or(false);
        let mut preference = Self {
            pick: TrackPick::Unset,
            language: string("preferredLanguage"),
            forced_only: flag("forcedOnly"),
            hearing_impaired: flag("hearingImpaired"),
            strategy: string("strategy"),
            title: string("title"),
            codec: string("codec"),
            channels: int(at(value, &["channels"])).and_then(|channels| u32::try_from(channels).ok()).filter(|&channels| channels > 0),
        };
        let knows_track = !preference.language.is_empty() || !preference.title.is_empty() || !preference.codec.is_empty()
            || preference.channels.is_some() || preference.forced_only || preference.hearing_impaired;
        preference.pick = match text(at(value, &["mode"])).trim().to_ascii_lowercase().as_str() {
            "off" => TrackPick::Off,
            "explicit" => match int(at(value, &["streamIndex"])).filter(|&index| index >= 0) {
                // Naming neither a stream nor a track picks nothing.
                None if !knows_track => TrackPick::Unset,
                index => TrackPick::Explicit(index),
            },
            _ => TrackPick::Unset,
        };
        preference
    }

    fn to_json(&self) -> Value {
        let mut json = Map::new();
        json.insert("mode".into(), match self.pick { TrackPick::Unset => "unset", TrackPick::Off => "off", TrackPick::Explicit(_) => "explicit" }.into());
        if let TrackPick::Explicit(Some(index)) = self.pick && index >= 0 { json.insert("streamIndex".into(), index.into()); }
        for (key, value) in [("preferredLanguage", &self.language), ("strategy", &self.strategy), ("title", &self.title), ("codec", &self.codec)] {
            if !value.is_empty() { json.insert(key.into(), value.as_str().into()); }
        }
        for (key, on) in [("forcedOnly", self.forced_only), ("hearingImpaired", self.hearing_impaired)] { if on { json.insert(key.into(), true.into()); } }
        if let Some(channels) = self.channels { json.insert("channels".into(), channels.into()); }
        json.into()
    }
}

/// The delay of one external subtitle the server re-timed, which replaces the title's delay while
/// that subtitle plays. `sync_key` is the provider's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelayOverride { pub sync_key: String, pub delay_ms: i32 }

/// What was picked for one season or movie.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TitlePreferences {
    pub audio: TrackPreference,
    pub subtitle: TrackPreference,
    pub subtitle_delay_ms: i32,
    delay_overrides: Vec<DelayOverride>,
}

impl TitlePreferences {
    pub fn is_empty(&self) -> bool {
        !self.audio.is_meaningful() && !self.subtitle.is_meaningful() && self.subtitle_delay_ms == 0 && self.delay_overrides.is_empty()
    }

    /// The most recently set one is last.
    pub fn delay_overrides(&self) -> &[DelayOverride] { &self.delay_overrides }

    pub fn delay_override(&self, sync_key: &str) -> Option<i32> {
        self.delay_overrides.iter().find(|entry| entry.sync_key == sync_key).map(|entry| entry.delay_ms)
    }

    /// `None` removes it.
    pub fn set_delay_override(&mut self, sync_key: &str, delay_ms: Option<i32>) {
        self.delay_overrides.retain(|entry| entry.sync_key != sync_key);
        let Some(delay_ms) = delay_ms.filter(|_| !sync_key.is_empty()) else { return };
        self.delay_overrides.push(DelayOverride { sync_key: sync_key.to_owned(), delay_ms });
        let excess = self.delay_overrides.len().saturating_sub(MAX_DELAY_OVERRIDES);
        self.delay_overrides.drain(..excess);
    }

    fn from_json(value: &Value) -> Self {
        let mut preferences = Self {
            audio: TrackPreference::from_json(at(value, &["audio"])),
            subtitle: TrackPreference::from_json(at(value, &["subtitle"])),
            subtitle_delay_ms: int(at(value, &["subtitleDelayMs"])).unwrap_or(0),
            delay_overrides: Vec::new(),
        };
        for entry in at(value, &["subtitleDelayOverrides"]).as_array().into_iter().flatten() {
            if let Some(delay) = int(at(entry, &["delayMs"])) { preferences.set_delay_override(text(at(entry, &["syncKey"])), Some(delay)); }
        }
        preferences
    }

    fn to_json(&self) -> Value {
        let mut json = json!({ "audio": self.audio.to_json(), "subtitle": self.subtitle.to_json() });
        if self.subtitle_delay_ms != 0 { json["subtitleDelayMs"] = self.subtitle_delay_ms.into(); }
        if !self.delay_overrides.is_empty() {
            json["subtitleDelayOverrides"] = self.delay_overrides.iter().map(|entry| json!({ "syncKey": entry.sync_key, "delayMs": entry.delay_ms })).collect();
        }
        json
    }
}

/// What a preference belongs to. Seasons rather than series, since tracks change between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleKind { Season, Movie }

impl TitleKind {
    const ALL: [Self; 2] = [Self::Season, Self::Movie];
    fn key(self) -> &'static str { match self { Self::Season => "episodes", Self::Movie => "movies" } }
}

/// The saved picks of the active connection. Clones share them. Changes are written after a
/// second, and when the last handle goes.
#[derive(Clone)]
pub struct TrackPreferences(Arc<Owner>);

struct Owner { inner: Arc<Inner>, _connections: Option<Subscription> }

struct Inner { path: PathBuf, config: Option<Config>, timers: Timers, state: Mutex<State>, writing: Mutex<()> }

/// By connection, then by id, for seasons and movies.
#[derive(Default)]
struct State { titles: [BTreeMap<String, BTreeMap<String, TitlePreferences>>; 2], file: OnDisk, dirty: bool, retries: u32, timer: Option<TimerHandle> }

impl TrackPreferences {
    /// Loads the file and follows the active connection of `config`.
    pub fn open(config: Config, timers: Timers) -> Self {
        let inner = Inner::load(config.paths().track_preferences(), Some(config.clone()), timers);
        inner.adopt_pending();
        let changed = Arc::downgrade(&inner);
        let connections = config.changes().subscribe(move |setting| {
            if *setting == Setting::Connections && let Some(inner) = changed.upgrade() { inner.adopt_pending(); }
        });
        Self(Arc::new(Owner { inner, _connections: Some(connections) }))
    }

    /// Without connections, everything in one place.
    pub fn at(path: PathBuf, timers: Timers) -> Self { Self(Arc::new(Owner { inner: Inner::load(path, None, timers), _connections: None })) }

    /// Empty when nothing was picked.
    pub fn get(&self, kind: TitleKind, id: &str) -> TitlePreferences {
        let scope = self.0.inner.scope();
        lock(&self.0.inner.state).titles[kind as usize].get(&scope).and_then(|titles| titles.get(id)).cloned().unwrap_or_default()
    }

    /// Empty preferences remove the entry.
    pub fn set(&self, kind: TitleKind, id: &str, preferences: TitlePreferences) {
        if id.is_empty() { return; }
        let inner = &self.0.inner;
        let scope = inner.scope();
        {
            let mut state = lock(&inner.state);
            let scopes = &mut state.titles[kind as usize];
            if preferences.is_empty() {
                let Some(titles) = scopes.get_mut(&scope) else { return };
                if titles.remove(id).is_none() { return; }
                if titles.is_empty() { scopes.remove(&scope); }
            } else {
                let titles = scopes.entry(scope).or_default();
                if titles.get(id) == Some(&preferences) { return; }
                titles.insert(id.to_owned(), preferences);
            }
        }
        inner.schedule_save();
    }

    pub fn clear(&self, kind: TitleKind, id: &str) { self.set(kind, id, TitlePreferences::default()); }

    /// Writes what is still waiting.
    pub fn flush(&self) { self.0.inner.save_if_dirty(); }
}

impl Drop for Owner { fn drop(&mut self) { self.inner.save_if_dirty(); } }

impl Inner {
    fn load(path: PathBuf, config: Option<Config>, timers: Timers) -> Arc<Self> {
        let inner = Arc::new(Self { path, config, timers, state: Mutex::default(), writing: Mutex::default() });
        let storage = ConfigStorage::new(&inner.path);
        let bytes = match storage.read() {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return inner,
            Err(error) => { inner.protect(&error); return inner; }
        };
        let root: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let section = |value: &Value, kind: TitleKind| -> BTreeMap<String, TitlePreferences> {
            map(at(value, &[kind.key()])).iter().map(|(id, value)| (id.clone(), TitlePreferences::from_json(value))).filter(|(_, preferences)| !preferences.is_empty()).collect()
        };
        let version = int(at(&root, &["version"]));
        // Versions 2 and 3 were from before there could be several connections.
        let scopes: Vec<(String, Value)> = match version {
            Some(VERSION) => map(at(&root, &["scopes"])).into_iter().collect(),
            Some(2 | 3) => vec![(inner.migration_scope(), root)],
            _ => {
                // A newer Bloom may have written it, so it is kept, as app.json is.
                match storage.backup(if version.is_some() { "migratefail" } else { "corrupt" }) {
                    Ok(path) => log::warn!(target: category::CONFIG, "The track preferences are damaged or of another version, starting over; the old ones are {}", path.display()),
                    Err(error) => inner.protect(&error),
                }
                return inner;
            }
        };
        {
            let mut state = lock(&inner.state);
            for (scope, value) in scopes {
                for kind in TitleKind::ALL {
                    let titles = section(&value, kind);
                    if !titles.is_empty() { state.titles[kind as usize].insert(scope.clone(), titles); }
                }
            }
            state.dirty = version != Some(VERSION);
        }
        inner.save_if_dirty();
        inner
    }

    /// The file may hold picks this run does not know: nothing is written over it.
    fn protect(&self, error: &str) {
        let file = OnDisk::protected(error);
        lock(&self.state).file = file.clone();
        let OnDisk::Protected(error) = file else { return };
        log::warn!(target: category::CONFIG, "{error}");
        if let Some(config) = &self.config { config.report_track_error(error); }
    }

    /// Whose picks are read and written now.
    fn scope(&self) -> String {
        let Some(config) = &self.config else { return LOCAL.to_owned() };
        config.active_connection().map_or_else(|| PENDING.to_owned(), |connection| connection.connection_id)
    }

    /// Whose picks an old file holds: the only connection there is, even when signed out.
    fn migration_scope(&self) -> String {
        match (self.scope(), self.config.as_ref().map(Config::connections).as_deref()) {
            (scope, Some([only])) if scope == PENDING => only.connection_id.clone(),
            (scope, _) => scope,
        }
    }

    /// Gives picks made before a server was active to the first one that is. Its own picks win.
    fn adopt_pending(self: &Arc<Self>) {
        let scope = self.scope();
        if scope == PENDING || scope == LOCAL { return; }
        let mut changed = false;
        for scopes in &mut lock(&self.state).titles {
            let Some(pending) = scopes.remove(PENDING) else { continue };
            let titles = scopes.entry(scope.clone()).or_default();
            for (id, preferences) in pending { titles.entry(id).or_insert(preferences); }
            changed = true;
        }
        if changed { self.schedule_save(); }
    }

    fn schedule_save(self: &Arc<Self>) {
        let mut state = lock(&self.state);
        (state.dirty, state.retries) = (true, 0);
        if state.timer.is_none() { state.timer = Some(self.save_after(SAVE_DELAY)); }
    }

    fn save_after(self: &Arc<Self>, delay: Duration) -> TimerHandle {
        let inner = Arc::downgrade(self);
        self.timers.after(delay, move || {
            let Some(inner) = inner.upgrade() else { return };
            lock(&inner.state).timer = None;
            inner.save_if_dirty();
        })
    }

    fn save_if_dirty(self: &Arc<Self>) {
        // Held throughout, so an older snapshot never lands on a newer one.
        let _writing = lock(&self.writing);
        let bytes = {
            let mut state = lock(&self.state);
            if state.file != OnDisk::Known { return; }
            if !std::mem::replace(&mut state.dirty, false) { return; }
            pretty(&state.to_json())
        };
        let Err(error) = ConfigStorage::new(&self.path).write_atomically(&bytes) else { lock(&self.state).retries = 0; return };
        log::warn!(target: category::CONFIG, "Cannot save the track preferences: {error}");
        let mut state = lock(&self.state);
        state.dirty = true;
        if state.timer.is_some() { return; }
        if state.retries == MAX_RETRIES {
            log::warn!(target: category::CONFIG, "Not trying again until the track preferences change");
            return;
        }
        state.timer = Some(self.save_after(SAVE_DELAY * 2_u32.pow(state.retries)));
        state.retries += 1;
    }
}

impl State {
    fn to_json(&self) -> Value {
        let mut scopes = Map::new();
        for scope in self.titles.iter().flat_map(BTreeMap::keys) {
            let section = |kind: TitleKind| -> Map<String, Value> {
                self.titles[kind as usize].get(scope).into_iter().flatten().map(|(id, preferences)| (id.clone(), preferences.to_json())).collect()
            };
            scopes.insert(scope.clone(), json!({ "episodes": section(TitleKind::Season), "movies": section(TitleKind::Movie) }));
        }
        json!({ "version": VERSION, "scopes": scopes })
    }
}

#[cfg(test)]
mod tests;
