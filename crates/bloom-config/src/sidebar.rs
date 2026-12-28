//! Two interface preferences the Qt app kept in its own `Bloom.ini` instead of `app.json`.

use crate::Paths;
use crate::json::lock;
use crate::logging::category;
use bloom_rt::Signal;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SidebarState { pub reduce_motion: bool, pub library_order: Vec<String> }

pub struct SidebarSettings { path: PathBuf, state: Mutex<SidebarState>, pub changed: Signal<SidebarState> }

const REDUCE_MOTION: &str = "reduceMotion";
const LIBRARY_ORDER: &str = "libraryOrder";

impl SidebarSettings {
    pub fn load(paths: &Paths) -> Self {
        let path = paths.sidebar_ini();
        let ini = std::fs::read_to_string(&path).unwrap_or_default();
        let state = SidebarState {
            reduce_motion: value(&ini, REDUCE_MOTION).is_some_and(|text| matches!(text, "true" | "1")),
            library_order: value(&ini, LIBRARY_ORDER).map(decode_list).unwrap_or_default(),
        };
        Self { path, state: Mutex::new(state), changed: Signal::new() }
    }

    pub fn get(&self) -> SidebarState { lock(&self.state).clone() }

    pub fn set_reduce_motion(&self, on: bool) { self.set(|state| state.reduce_motion = on, REDUCE_MOTION, &on.to_string()); }

    pub fn set_library_order(&self, order: Vec<String>) {
        let encoded = encode_list(&order);
        self.set(|state| state.library_order = order, LIBRARY_ORDER, &encoded);
    }

    fn set(&self, edit: impl FnOnce(&mut SidebarState), key: &str, encoded: &str) {
        let after = {
            let mut state = lock(&self.state);
            let before = state.clone();
            edit(&mut state);
            if *state == before { return; }
            // Written under the lock so two edits cannot lose one another's key.
            let ini = with_value(&std::fs::read_to_string(&self.path).unwrap_or_default(), key, encoded);
            let written = self.path.parent().map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| crate::storage::write_atomically(&self.path, ini.as_bytes()));
            if let Err(error) = written { log::warn!(target: category::CONFIG, "Could not save {}: {error}", self.path.display()); }
            state.clone()
        };
        self.changed.emit(after);
    }
}

/// The saved order with the libraries it does not know at its end. Libraries of other servers keep
/// their places.
pub fn with_new_libraries(saved: &[String], ids: &[String]) -> Vec<String> {
    let mut order = saved.to_vec();
    for id in ids { if !order.contains(id) { order.push(id.clone()); } }
    order
}

/// The saved order after the libraries on screen were put in the order `shown`. Hidden ones keep
/// their places.
pub fn with_moved_libraries(saved: &[String], shown: &[String]) -> Vec<String> {
    let mut next = shown.iter();
    let mut order: Vec<String> = saved.iter().map(|id| if shown.contains(id) { next.next().unwrap_or(id).clone() } else { id.clone() }).collect();
    order.extend(next.cloned());
    order
}

const SECTION: &str = "[ui]";

/// Line indices of the `[ui]` section's body.
fn section(lines: &[&str]) -> Option<std::ops::Range<usize>> {
    let start = lines.iter().position(|line| line.trim() == SECTION)? + 1;
    let length = lines[start..].iter().position(|line| line.trim_start().starts_with('[')).unwrap_or(lines.len() - start);
    Some(start..start + length)
}

fn value<'a>(ini: &'a str, key: &str) -> Option<&'a str> {
    let lines: Vec<&str> = ini.lines().collect();
    lines[section(&lines)?].iter().filter_map(|line| line.split_once('=')).find(|(name, _)| name.trim() == key).map(|(_, value)| value.trim())
}

/// The file with one key of `[ui]` set and every other line untouched.
fn with_value(ini: &str, key: &str, encoded: &str) -> String {
    let mut lines: Vec<&str> = ini.lines().collect();
    let entry = format!("{key}={encoded}");
    match section(&lines) {
        Some(body) => match lines[body.clone()].iter().position(|line| line.split_once('=').is_some_and(|(name, _)| name.trim() == key)) {
            Some(at) => lines[body.start + at] = &entry,
            None => lines.insert(body.start, &entry),
        },
        None => lines.extend([SECTION, &entry]),
    }
    lines.join("\n") + "\n"
}

/// QSettings' list form: comma-separated, quoted when an entry needs it.
fn encode_list(list: &[String]) -> String {
    if list.is_empty() { return "@Invalid()".to_owned(); }
    let quoted = list.iter().map(|entry| {
        let plain = !entry.is_empty() && !entry.starts_with('@') && entry.trim() == entry && !entry.contains(['"', '\\', ',', ';', '=', '\n', '\r', '\t']);
        if plain { return entry.clone(); }
        // A leading `@` marks a typed value, so Qt doubles a literal one.
        let at = if entry.starts_with('@') { "@" } else { "" };
        format!("\"{at}{}\"", entry.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t"))
    });
    quoted.collect::<Vec<_>>().join(", ")
}

fn decode_list(text: &str) -> Vec<String> {
    if text.is_empty() || text == "@Invalid()" { return Vec::new(); }
    let (mut list, mut entry, mut quoted, mut was_quoted) = (Vec::new(), String::new(), false, false);
    let mut chars = text.chars().peekable();
    let finish = |entry: &mut String, was_quoted: &mut bool| {
        let raw = std::mem::take(entry);
        let raw = if std::mem::take(was_quoted) { raw } else { raw.trim().to_owned() };
        raw.strip_prefix("@@").map_or(raw.clone(), |rest| format!("@{rest}"))
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => { quoted = !quoted; if quoted { entry.clear(); } was_quoted = true; }
            '\\' => match chars.next() {
                Some('n') => entry.push('\n'),
                Some('r') => entry.push('\r'),
                Some('t') => entry.push('\t'),
                Some('x') => {
                    let mut code = 0;
                    while let Some(digit) = chars.peek().and_then(|c| c.to_digit(16)) { code = code * 16 + digit; chars.next(); }
                    entry.extend(char::from_u32(code));
                }
                Some(other) => entry.push(other),
                None => {}
            },
            ',' if !quoted => list.push(finish(&mut entry, &mut was_quoted)),
            // Blanks between a closing quote and the comma are not part of the entry.
            c if was_quoted && !quoted && c.is_whitespace() => {}
            c => entry.push(c),
        }
    }
    list.push(finish(&mut entry, &mut was_quoted));
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_qsettings_wrote_and_keeps_the_rest_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(paths.sidebar_ini(), "[General]\nkeep=1\n\n[ui]\nlibraryOrder=lib-1, \"silo,2\", 3\nreduceMotion=true\n\n[z]\na=b\n").unwrap();
        let sidebar = SidebarSettings::load(&paths);
        assert_eq!(sidebar.get(), SidebarState { reduce_motion: true, library_order: vec!["lib-1".into(), "silo,2".into(), "3".into()] });

        sidebar.set_reduce_motion(false);
        sidebar.set_library_order(vec!["b".into(), "@x \"y\"\\".into()]);
        let text = std::fs::read_to_string(paths.sidebar_ini()).unwrap();
        assert!(text.contains("[General]\nkeep=1") && text.contains("[z]\na=b") && text.contains("reduceMotion=false"));
        assert_eq!(SidebarSettings::load(&paths).get(), sidebar.get());

        sidebar.set_library_order(Vec::new());
        assert_eq!(SidebarSettings::load(&paths).get(), SidebarState::default());
    }

    #[test]
    fn hidden_and_foreign_libraries_keep_their_places() {
        let ids = |text: &str| text.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(with_new_libraries(&ids("other b"), &ids("a b c")), ids("other b a c"));
        assert_eq!(with_moved_libraries(&ids("a hidden b other c"), &ids("c a b")), ids("c hidden a other b"));
        assert_eq!(with_moved_libraries(&ids("a"), &ids("b a")), ids("b a"));
    }

    #[test]
    fn starts_without_a_file_and_signals_only_changes() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let sidebar = SidebarSettings::load(&paths);
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = count.clone();
        let _subscription = sidebar.changed.subscribe(move |_| { seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed); });
        sidebar.set_reduce_motion(false);
        sidebar.set_reduce_motion(true);
        sidebar.set_reduce_motion(true);
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(SidebarSettings::load(&paths).get().reduce_motion);
    }
}
