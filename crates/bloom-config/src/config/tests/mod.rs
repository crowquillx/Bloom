//! Ports `ConfigManagerThemeTest`, the connection half of `ConnectionPersistenceTest`, and the
//! config half of `SubtitleAppearanceTest`, plus what is new here.

mod connections;
mod migrations;
mod profiles;
mod values;

use super::*;
use serde_json::json;
use std::path::PathBuf;
use tempfile::TempDir;

/// A home directory of its own and a clock that only moves when told.
struct Home { dir: TempDir, timers: Timers }

impl Home {
    fn new() -> Self { Self { dir: tempfile::tempdir().unwrap(), timers: Timers::manual() } }

    fn with(doc: &Value) -> Self {
        let home = Self::new();
        home.write(doc);
        home
    }

    fn paths(&self) -> Paths { Paths::under(self.dir.path()) }
    fn open(&self) -> Config { Config::open(self.paths(), self.timers.clone()) }

    fn write(&self, doc: &Value) {
        std::fs::create_dir_all(self.paths().config_dir()).unwrap();
        std::fs::write(self.paths().app_json(), serde_json::to_vec_pretty(doc).unwrap()).unwrap();
    }

    fn text(&self) -> String { std::fs::read_to_string(self.paths().app_json()).unwrap() }
    fn saved(&self) -> Value { serde_json::from_str(&self.text()).unwrap() }

    /// Edits the settings on disk between two runs.
    fn edit(&self, change: impl FnOnce(&mut Value)) {
        let mut doc = self.saved();
        change(&mut doc["settings"]);
        self.write(&doc);
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    }
}

/// Everything a signal said, in order.
struct Seen<E>(Arc<Mutex<Vec<E>>>);

impl<E: Clone + PartialEq + Send + Sync + 'static> Seen<E> {
    fn on(signal: &Signal<E>) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        signal.subscribe({ let seen = seen.clone(); move |event: &E| lock(&seen).push(event.clone()) }).forever();
        Self(seen)
    }

    fn count(&self, event: &E) -> usize { lock(&self.0).iter().filter(|seen| *seen == event).count() }
    fn take(&self) -> Vec<E> { std::mem::take(&mut lock(&self.0)) }
}
