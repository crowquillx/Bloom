//! `app.json`: a JSON document with typed getters and setters over it.
//!
//! Setters keep the document as it is around the key they change, so keys from a newer Bloom
//! survive. Steppers and sliders save after a short pause; everything else saves at once.

mod assets;
mod connections;
mod migrate;
mod mpv;
mod schema;
mod settings;
mod subtitles;

pub use connections::LegacySession;
pub use mpv::{BUILT_IN_PROFILES, HdrMetadata, MpvImport, MpvProfile, RenderApi};
pub use settings::*;

use crate::json::{at, empty, lock, object_mut, pretty, put};
use crate::logging::category;
use crate::storage::{ConfigStorage, OnDisk};
use crate::{Paths, logging::Logger};
use bloom_rt::{Signal, Subscription, TimerHandle, Timers};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SAVE_DELAY: Duration = Duration::from_millis(350);

/// Bloom's settings. Clones share them.
#[derive(Clone)]
pub struct Config(Arc<Inner>);

struct Inner {
    paths: Paths,
    storage: ConfigStorage,
    timers: Timers,
    state: Mutex<State>,
    /// Held while writing, so an older snapshot never lands on a newer one.
    writing: Mutex<()>,
    changes: Signal<Setting>,
    persistence: Signal<PersistenceEvent>,
}

struct State {
    doc: Value,
    /// Whether `doc` may replace the file.
    file: OnDisk,
    dirty: bool,
    timer: Option<TimerHandle>,
    last_error: Option<String>,
    /// Why the track preferences are in memory only. Apart, so that saving the settings does not clear it.
    track_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PersistenceEvent {
    Saved,
    /// The settings, or the track preferences, are in memory only. The next change or flush tries
    /// again, unless the file could not be read: then only another start does.
    Failed(String),
    /// [`Config::last_persistence_error`] changed.
    ErrorChanged,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Save { Now, Later }

impl Config {
    /// The defaults, in memory. [`Config::load`] reads the file.
    pub fn new(paths: Paths, timers: Timers) -> Self {
        Self(Arc::new(Inner {
            storage: ConfigStorage::new(paths.app_json()),
            paths,
            timers,
            state: Mutex::new(State { doc: schema::default_document(), file: OnDisk::Known, dirty: false, timer: None, last_error: None, track_error: None }),
            writing: Mutex::default(),
            changes: Signal::new(),
            persistence: Signal::new(),
        }))
    }

    /// The saved settings, or the defaults when there are none.
    pub fn open(paths: Paths, timers: Timers) -> Self {
        let config = Self::new(paths, timers);
        config.load();
        config
    }

    pub fn paths(&self) -> &Paths { &self.0.paths }

    /// Says which setting changed, after it was saved or its save was scheduled.
    pub fn changes(&self) -> &Signal<Setting> { &self.0.changes }

    pub fn persistence(&self) -> &Signal<PersistenceEvent> { &self.0.persistence }

    /// Why the settings or the track preferences could not be read or saved, for the settings screen.
    pub fn last_persistence_error(&self) -> Option<String> {
        let state = lock(&self.0.state);
        state.last_error.clone().or_else(|| state.track_error.clone())
    }

    /// The track preferences have no screen of their own to say this on.
    pub(crate) fn report_track_error(&self, error: String) {
        lock(&self.0.state).track_error = Some(error.clone());
        self.0.persistence.emit(PersistenceEvent::Failed(error));
        self.0.persistence.emit(PersistenceEvent::ErrorChanged);
    }

    /// Reads `app.json`, bringing older versions up to date. A file that cannot be understood is
    /// moved aside and replaced by the defaults; one that cannot be read or moved stays untouched, whatever is changed until a load
    /// succeeds.
    pub fn load(&self) {
        let inner = &*self.0;
        assets::prepare_dirs(&inner.paths);
        {
            let mut state = lock(&inner.state);
            (state.doc, state.dirty, state.timer) = (schema::default_document(), false, None);
        }
        let bytes = match inner.storage.read() {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                log::info!(target: category::CONFIG, "No settings yet, writing the defaults to {}", inner.storage.path().display());
                lock(&inner.state).file = OnDisk::Known;
                self.save();
                return;
            }
            Err(error) => return inner.protect(&error),
        };
        inner.set_error(None);
        let loaded = serde_json::from_slice::<Value>(&bytes).map_err(|error| ("corrupt", error.to_string()))
            .and_then(|doc| if doc.is_object() { Ok(doc) } else { Err(("corrupt", "not a JSON object".to_owned())) })
            .and_then(|doc| {
                let migrated = migrate::migrate(doc.clone()).ok_or(("migratefail", "unknown version".to_owned()))?;
                if schema::is_valid(&migrated) { Ok((doc, migrated)) } else { Err(("badschema", "unexpected structure".to_owned())) }
            });
        match loaded {
            Ok((doc, migrated)) => {
                let changed = doc != migrated;
                {
                    let mut state = lock(&inner.state);
                    (state.doc, state.file) = (migrated, OnDisk::Known);
                }
                if changed { self.save(); }
            }
            Err((reason, detail)) => {
                log::warn!(target: category::CONFIG, "Cannot use the settings file ({detail}), going back to the defaults");
                match inner.storage.backup(reason) {
                    Ok(path) => {
                        lock(&inner.state).file = OnDisk::Known;
                        log::warn!(target: category::CONFIG, "Kept the old settings as {}", path.display());
                        self.save();
                    }
                    Err(error) => inner.protect(&error),
                }
            }
        }
    }

    /// Writes now, changed or not.
    pub fn save(&self) -> bool { self.0.persist(true) }

    /// Writes what is still waiting to be saved. Call before quitting; dropping the last handle
    /// does it too.
    pub fn flush(&self) -> bool { self.0.persist(false) }

    /// Keeps the log level and rules in step with the settings, starting now.
    pub fn follow_logging(&self, logger: &Logger) -> Subscription {
        logger.apply(self.log_level(), &self.log_rules());
        let (config, logger) = (Arc::downgrade(&self.0), logger.clone());
        self.changes().subscribe(move |setting| {
            if *setting != Setting::LogLevel { return; }
            if let Some(config) = config.upgrade().map(Config) { logger.apply(config.log_level(), &config.log_rules()); }
        })
    }

    /// Runs `f` on the `settings` object.
    fn read<T>(&self, f: impl FnOnce(&Value) -> T) -> T { f(at(&lock(&self.0.state).doc, &["settings"])) }

    /// Runs `f` on the `settings` object and saves if it returns what changed.
    fn edit(&self, save: Save, f: impl FnOnce(&mut Value) -> Vec<Setting>) -> bool {
        let changed = {
            let mut state = lock(&self.0.state);
            // Every loaded document has the object; this also covers one edited by hand to null.
            object_mut(&mut state.doc, &["settings"]);
            f(&mut state.doc["settings"])
        };
        if changed.is_empty() { return false; }
        self.commit(save);
        for setting in changed { self.0.changes.emit(setting); }
        true
    }

    fn commit(&self, save: Save) {
        if save == Save::Now { self.save(); return; }
        let mut state = lock(&self.0.state);
        state.dirty = true;
        let inner = Arc::downgrade(&self.0);
        state.timer = Some(self.0.timers.after(SAVE_DELAY, move || {
            if let Some(inner) = inner.upgrade() { inner.persist(false); }
        }));
    }

    /// The one-key setter: nothing happens when `current` already reads as `new`.
    fn store<T: PartialEq + Into<Value>>(&self, path: &[&str], new: T, current: impl FnOnce(&Value) -> T, save: Save, setting: Setting) {
        self.edit(save, |settings| {
            if current(at(settings, path)) == new { return Vec::new(); }
            put(settings, path, new.into());
            vec![setting]
        });
    }
}

impl Inner {
    fn persist(&self, force: bool) -> bool {
        let writing = lock(&self.writing);
        let doc = {
            let mut state = lock(&self.state);
            state.timer = None;
            if !force && !state.dirty { return true; }
            if let OnDisk::Protected(error) = &state.file {
                let error = error.clone();
                state.dirty = true;
                drop(state);
                drop(writing);
                self.fail(error);
                return false;
            }
            state.dirty = false;
            state.doc.clone()
        };
        // Repair belongs to loading. A document some setter broke must not replace the last good one.
        let result = if schema::is_valid(&doc) { self.storage.write_atomically(&pretty(&doc)) } else {
            Err("Refusing to persist an invalid configuration document".to_owned())
        };
        if result.is_err() { lock(&self.state).dirty = true; }
        drop(writing);
        match result {
            Ok(()) => {
                self.set_error(None);
                self.persistence.emit(PersistenceEvent::Saved);
                true
            }
            Err(error) => { self.fail(error); false }
        }
    }

    /// Keeps everything in memory from here on: the file holds what `doc` lacks.
    fn protect(&self, error: &str) {
        let file = OnDisk::protected(error);
        lock(&self.state).file = file.clone();
        if let OnDisk::Protected(error) = file { self.fail(error); }
    }

    fn fail(&self, error: String) {
        log::warn!(target: category::CONFIG, "{error}");
        self.set_error(Some(error.clone()));
        self.persistence.emit(PersistenceEvent::Failed(error));
    }

    fn set_error(&self, error: Option<String>) {
        let changed = {
            let mut state = lock(&self.state);
            let changed = state.last_error != error;
            state.last_error = error;
            changed
        };
        if changed { self.persistence.emit(PersistenceEvent::ErrorChanged); }
    }
}

impl Drop for Inner {
    fn drop(&mut self) { self.persist(false); }
}

/// The parts of the settings kept as JSON because another crate owns their meaning.
impl Config {
    /// The spaces, for the profile repository.
    pub fn bloom_profiles(&self) -> Value { self.read(|settings| Value::Object(crate::json::map(at(settings, &["bloom_profiles"])))) }

    pub fn set_bloom_profiles(&self, profiles: Value) {
        let mut profiles = if profiles.is_object() { profiles } else { empty() };
        profiles["version"] = 1.into();
        if !profiles["active_profile_id"].is_string() { profiles["active_profile_id"] = "".into(); }
        if !profiles["items"].is_array() { profiles["items"] = Value::Array(Vec::new()); }
        {
            let mut state = lock(&self.0.state);
            put(&mut state.doc, &["settings", "bloom_profiles"], profiles);
        }
        self.save();
    }

    /// `{schema, keyboard, gamepad}`, for the input bindings.
    pub fn input_bindings(&self) -> Value { self.read(|settings| Value::Object(crate::json::map(at(settings, &["input_bindings"])))) }

    pub fn set_input_bindings(&self, bindings: Value) {
        let mut bindings = if bindings.is_object() { bindings } else { empty() };
        if !bindings["schema"].is_number() { bindings["schema"] = 1.into(); }
        for device in ["keyboard", "gamepad"] { if !bindings[device].is_object() { bindings[device] = empty(); } }
        self.edit(Save::Now, |settings| {
            if *at(settings, &["input_bindings"]) == bindings { return Vec::new(); }
            put(settings, &["input_bindings"], bindings);
            vec![Setting::InputBindings]
        });
    }
}

#[cfg(test)]
mod tests;
