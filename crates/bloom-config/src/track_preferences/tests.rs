//! Ports `tests/TrackPreferencesManagerTest.cpp`.

use super::*;
use crate::Paths;
use bloom_models::provider::ServerConnection;
use tempfile::TempDir;

const SEASON: TitleKind = TitleKind::Season;
const MOVIE: TitleKind = TitleKind::Movie;

struct Fixture { dir: TempDir, timers: Timers }

impl Fixture {
    fn new() -> Self { Self { dir: tempfile::tempdir().unwrap(), timers: Timers::manual() } }
    fn path(&self) -> PathBuf { Paths::under(self.dir.path()).track_preferences() }
    fn open(&self) -> TrackPreferences { TrackPreferences::at(self.path(), self.timers.clone()) }
    fn config(&self) -> Config { Config::open(Paths::under(self.dir.path()), self.timers.clone()) }
    fn write(&self, text: &str) {
        std::fs::create_dir_all(self.path().parent().unwrap()).unwrap();
        std::fs::write(self.path(), text).unwrap();
    }
    fn saved(&self) -> Value { serde_json::from_slice(&std::fs::read(self.path()).unwrap()).unwrap() }
}

fn audio(index: i32) -> TitlePreferences { TitlePreferences { audio: TrackPreference::explicit(index), ..TitlePreferences::default() } }

fn connection(id: &str, base_url: &str) -> ServerConnection {
    ServerConnection {
        connection_id: id.into(), base_url: base_url.into(), account_id: "user-1".into(),
        credential_reference: ServerConnection::create_credential_reference(id), ..ServerConnection::default()
    }
}

#[test]
fn a_missing_file_loads_as_empty() {
    let fixture = Fixture::new();
    let preferences = fixture.open();
    assert!(preferences.get(SEASON, "season-1").is_empty());
    assert!(preferences.get(MOVIE, "movie-1").is_empty());
    drop(preferences);
    assert!(!fixture.path().exists());
}

#[test]
fn unusable_files_are_kept_aside() {
    for (text, reason) in [(r#"{"season-1": {"audio": 2, "subtitle": -1}}"#, "corrupt"), ("{ invalid json", "corrupt"), ("[]", "corrupt"),
        (r#"{"version": 5, "scopes": {}}"#, "migratefail")] {
        let fixture = Fixture::new();
        fixture.write(text);
        let preferences = fixture.open();
        assert!(preferences.get(SEASON, "season-1").is_empty());
        assert!(!fixture.path().exists(), "{text}");
        let kept: Vec<_> = std::fs::read_dir(fixture.path().parent().unwrap()).unwrap().map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().contains(&format!("track_preferences.json.{reason}-"))).collect();
        assert_eq!(kept.len(), 1, "{text}");
        assert_eq!(std::fs::read_to_string(&kept[0]).unwrap(), text);
        // New picks are saved as usual.
        preferences.set(MOVIE, "movie-1", audio(1));
        preferences.flush();
        assert_eq!(fixture.open().get(MOVIE, "movie-1"), audio(1));
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_file_is_left_alone() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let config = fixture.config();
    let text = r#"{"version": 4, "scopes": {}}"#;
    fixture.write(text);
    let allow = |mode| std::fs::set_permissions(fixture.path(), std::fs::Permissions::from_mode(mode)).unwrap();
    allow(0o000);
    if std::fs::read(fixture.path()).is_ok() { return; } // Root reads everything.
    let preferences = TrackPreferences::open(config.clone(), fixture.timers.clone());
    preferences.set(MOVIE, "movie-1", audio(1));
    preferences.flush();
    assert_eq!(preferences.get(MOVIE, "movie-1"), audio(1));
    // Saving the settings does not hide it.
    assert!(config.save());
    assert!(config.last_persistence_error().unwrap().contains("track_preferences.json"));
    drop(preferences);
    allow(0o600);
    assert_eq!(std::fs::read_to_string(fixture.path()).unwrap(), text);
}

#[test]
fn version_2_loads_without_subtitle_delay() {
    let fixture = Fixture::new();
    fixture.write(r#"{"version": 2, "episodes": {"season-1": {"subtitle": {"mode": "explicit", "streamIndex": 6}}}, "movies": {}}"#);
    let preferences = fixture.open().get(SEASON, "season-1");
    assert_eq!(preferences.subtitle.pick, TrackPick::Explicit(Some(6)));
    assert_eq!(preferences.subtitle_delay_ms, 0);
    assert_eq!(fixture.saved()["version"], 4);
}

#[test]
fn explicit_off_and_delay_round_trip() {
    let fixture = Fixture::new();
    let season = TitlePreferences {
        audio: TrackPreference::explicit(4), subtitle: TrackPreference { pick: TrackPick::Off, ..TrackPreference::default() }, subtitle_delay_ms: -125, ..TitlePreferences::default()
    };
    let movie = TitlePreferences { subtitle: TrackPreference::explicit(7), subtitle_delay_ms: 250, ..TitlePreferences::default() };
    let preferences = fixture.open();
    preferences.set(SEASON, "season-42", season.clone());
    preferences.set(MOVIE, "movie-7", movie.clone());
    preferences.flush();

    let reloaded = fixture.open();
    assert_eq!(reloaded.get(SEASON, "season-42"), season);
    assert_eq!(reloaded.get(MOVIE, "movie-7"), movie);
}

#[test]
fn delay_overrides_round_trip_and_are_bounded() {
    let fixture = Fixture::new();
    let preferences = fixture.open();
    let mut season = TitlePreferences { subtitle_delay_ms: 400, ..TitlePreferences::default() };
    season.set_delay_override("stored-17", Some(0));
    season.set_delay_override("stored-18", Some(-90));
    preferences.set(SEASON, "season-42", season);
    // An override alone keeps the entry.
    let mut movie = TitlePreferences::default();
    movie.set_delay_override("stored-5", Some(0));
    assert!(!movie.is_empty());
    preferences.set(MOVIE, "movie-7", movie);
    preferences.flush();

    let reloaded = fixture.open();
    let mut season = reloaded.get(SEASON, "season-42");
    assert_eq!(season.subtitle_delay_ms, 400);
    let entry = |key: &str, delay_ms| DelayOverride { sync_key: key.into(), delay_ms };
    assert_eq!(season.delay_overrides(), [entry("stored-17", 0), entry("stored-18", -90)]);
    assert_eq!(reloaded.get(MOVIE, "movie-7").delay_override("stored-5"), Some(0));

    // Setting again moves the entry last; clearing removes it.
    season.set_delay_override("stored-17", Some(30));
    assert_eq!(season.delay_overrides().last(), Some(&entry("stored-17", 30)));
    season.set_delay_override("stored-18", None);
    assert_eq!(season.delay_overrides().len(), 1);

    // The list is bounded; the oldest goes first.
    for i in 0..MAX_DELAY_OVERRIDES + 5 { season.set_delay_override(&format!("stored-{}", 100 + i), Some(0)); }
    assert_eq!(season.delay_overrides().len(), MAX_DELAY_OVERRIDES);
    assert_eq!(season.delay_overrides()[0].sync_key, "stored-105");
}

#[test]
fn what_a_picked_track_was_round_trips() {
    let fixture = Fixture::new();
    // What a pick was (so it finds the same track in another file) survives a restart; a pick
    // without it stays index-only.
    let picked = TitlePreferences {
        audio: TrackPreference { language: "ja".into(), title: "Japanese 5.1".into(), codec: "eac3".into(), channels: Some(6), ..TrackPreference::explicit(2) },
        subtitle: TrackPreference {
            language: "en".into(), title: "Signs & Songs".into(), codec: "ass".into(), forced_only: true, hearing_impaired: true, ..TrackPreference::explicit(5)
        },
        ..TitlePreferences::default()
    };
    // A downloaded subtitle that is no stream of the source is saved by its language and kind
    // alone; an explicit pick with nothing at all is none.
    let nowhere = TrackPreference { pick: TrackPick::Explicit(None), ..TrackPreference::default() };
    let language_only = TitlePreferences { subtitle: TrackPreference { language: "en".into(), hearing_impaired: true, ..nowhere.clone() }, ..TitlePreferences::default() };
    let preferences = fixture.open();
    preferences.set(SEASON, "season-ja", picked.clone());
    preferences.set(MOVIE, "movie-1", audio(1));
    preferences.set(SEASON, "season-downloaded", language_only.clone());
    preferences.set(SEASON, "season-empty", TitlePreferences { subtitle: nowhere, ..TitlePreferences::default() });
    preferences.flush();

    let reloaded = fixture.open();
    assert_eq!(reloaded.get(SEASON, "season-ja"), picked);
    assert_eq!(reloaded.get(MOVIE, "movie-1"), audio(1));
    assert_eq!(reloaded.get(SEASON, "season-downloaded"), language_only);
    assert_eq!(reloaded.get(SEASON, "season-empty").subtitle.pick, TrackPick::Unset);
    assert_eq!(fixture.saved()["scopes"]["_local"]["movies"]["movie-1"]["audio"], json!({ "mode": "explicit", "streamIndex": 1 }));
}

#[test]
fn saving_waits_a_moment_and_writes_the_version() {
    let fixture = Fixture::new();
    let preferences = fixture.open();
    preferences.set(SEASON, "season-9", audio(9));
    fixture.timers.advance(Duration::from_millis(999));
    assert!(!fixture.path().exists());
    fixture.timers.advance(Duration::from_millis(1));
    let saved = fixture.saved();
    assert_eq!(saved["version"], 4);
    assert!(saved["scopes"]["_local"]["episodes"]["season-9"].is_object());

    preferences.clear(SEASON, "season-9");
    drop(preferences);
    assert_eq!(fixture.saved(), json!({ "version": 4, "scopes": {} }));
}

#[test]
fn a_failed_save_is_tried_again_a_few_times() {
    let fixture = Fixture::new();
    let preferences = fixture.open();
    // A file where the directory should be.
    let dir = fixture.path().parent().unwrap().to_owned();
    std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
    std::fs::write(&dir, "").unwrap();
    preferences.set(MOVIE, "movie-1", audio(1));
    fixture.timers.advance(Duration::from_secs(1 + 1));
    std::fs::remove_file(&dir).unwrap();
    fixture.timers.advance(Duration::from_secs(2));
    assert!(fixture.path().exists());

    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::write(&dir, "").unwrap();
    preferences.set(MOVIE, "movie-1", audio(2));
    fixture.timers.advance(Duration::from_secs(1 + 1 + 2 + 4));
    std::fs::remove_file(&dir).unwrap();
    fixture.timers.advance(Duration::from_secs(60));
    assert!(!fixture.path().exists());
    // The next change, or quitting, saves everything.
    preferences.flush();
    assert_eq!(fixture.open().get(MOVIE, "movie-1"), audio(2));
}

#[test]
fn identical_ids_are_isolated_by_connection() {
    let fixture = Fixture::new();
    let config = fixture.config();
    config.upsert_connection(connection("connection-1", "https://one.example.test"), true).unwrap();
    config.upsert_connection(connection("connection-2", "https://two.example.test"), false).unwrap();
    let preferences = TrackPreferences::open(config.clone(), fixture.timers.clone());
    preferences.set(MOVIE, "shared-item", audio(2));

    assert!(config.set_active_connection("connection-2"));
    assert!(preferences.get(MOVIE, "shared-item").is_empty());
    preferences.set(MOVIE, "shared-item", audio(7));

    assert!(config.set_active_connection("connection-1"));
    assert_eq!(preferences.get(MOVIE, "shared-item"), audio(2));
    assert!(config.set_active_connection("connection-2"));
    assert_eq!(preferences.get(MOVIE, "shared-item"), audio(7));
}

#[test]
fn picks_made_before_signing_in_are_adopted() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let preferences = TrackPreferences::open(config.clone(), fixture.timers.clone());
    preferences.set(MOVIE, "movie-1", audio(4));
    config.upsert_connection(connection("connection-1", "https://one.example.test"), true).unwrap();
    assert_eq!(preferences.get(MOVIE, "movie-1"), audio(4));
}

#[test]
fn an_old_file_goes_to_the_only_connection_even_when_signed_out() {
    let fixture = Fixture::new();
    fixture.write(r#"{"version": 3, "episodes": {}, "movies": {"shared-item": {"audio": {"mode": "explicit", "streamIndex": 5}}}}"#);
    let config = fixture.config();
    config.upsert_connection(connection("connection-1", "https://one.example.test"), false).unwrap();
    let preferences = TrackPreferences::open(config.clone(), fixture.timers.clone());
    assert!(preferences.get(MOVIE, "shared-item").is_empty());
    assert!(config.set_active_connection("connection-1"));
    assert_eq!(preferences.get(MOVIE, "shared-item"), audio(5));
}
