//! Reading the poster badge layouts: the badge cases of `tests/WorkspaceRoutingTest.cpp`, under
//! the same names, and what the rewrite adds. Layouts and texts are tested in `bloom-silo` and
//! `bloom-models`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bloom_http::testing::Reply;
use bloom_models::MediaItem;
use bloom_profiles::{PosterBadges, SourceState};
use bloom_rt::{Executor, Notifier};
use serde_json::{Value, json};

use crate::support::{App, app, lock};

const SETTINGS: &str = "/api/v2/settings/values/effective";
const DEFAULTS: &str = "/api/v2/settings/overlay-config";

/// What the settings routes answer.
#[derive(Clone)]
struct Preferences {
    settings: Arc<Mutex<(u16, Value)>>,
    defaults: Arc<Mutex<(u16, Value)>>,
}

fn overlays(items: Value) -> Value {
    json!({
        "revision": 15,
        "items": [{
            "key": "ui.card_overlays",
            "value": {"version": 2, "preset": "classic", "order": [], "items": items},
        }],
    })
}

fn preferences(app: &App) -> Preferences {
    let imdb = json!({"rating_imdb": {"enabled": true, "position": "top-right"}});
    let preferences = Preferences {
        settings: Arc::new(Mutex::new((200, overlays(imdb)))),
        defaults: Arc::new(Mutex::new((200, json!({"enabled": true})))),
    };
    let answers = preferences.clone();
    app.servers.hook(move |request| {
        let (status, body) = match request.path.as_str() {
            SETTINGS => lock(&answers.settings).clone(),
            DEFAULTS => lock(&answers.defaults).clone(),
            _ => return None,
        };
        Some(Reply::json(status, body.to_string()))
    });
    preferences
}

fn badges(app: &App) -> PosterBadges {
    PosterBadges::new(
        app.auth.clone(),
        app.library.clone(),
        app.spaces.clone(),
        app.timers.clone(),
        Executor::inline(),
        Notifier::new(),
    )
}

fn item(connection_id: &str) -> MediaItem {
    let mut item = MediaItem::default();
    item.media.connection_id = connection_id.into();
    item.media_summary.resolution = "2160p".into();
    item.ratings.imdb = 7.0;
    item
}

fn texts(badges: &PosterBadges, connection_id: &str) -> Vec<String> {
    let badges = badges.state().read(|state| state.badges_for(&item(connection_id)));
    badges.into_iter().map(|badge| badge.text).collect()
}

fn reads(app: &App) -> usize {
    app.servers.to(SETTINGS).len()
}

#[test]
fn poster_badges_follow_each_silo_members_preferences() {
    let app = app();
    app.add_erin();
    preferences(&app);
    app.merged("Mixed", &["alice", "erin"]);
    app.servers.clear();
    let badges = badges(&app);
    assert!(badges.state().read(|state| state.available && state.enabled));

    // Only the Silo source is asked, with its own token.
    let sent: Vec<_> = app.servers.requests().into_iter().map(|request| (request.host, request.token)).collect();
    assert_eq!(sent, vec![("silo.test".to_owned(), "erin-a1".to_owned()); 2]);
    assert!(badges.state().read(|state| state.layout_for("alice").is_none()));
    // Reading preferences says nothing about the source.
    assert_eq!(app.source_state("erin"), SourceState::Loading);
    assert_eq!(texts(&badges, "erin"), ["4K", "IMDb 7.0"]);
    assert!(texts(&badges, "alice").is_empty());

    // The switch hides them without forgetting the layout.
    let version = badges.state().version();
    app.config.set_server_poster_badges_enabled(false);
    assert_eq!(badges.state().version(), version + 1);
    assert!(texts(&badges, "erin").is_empty());
    app.config.set_server_poster_badges_enabled(true);
    assert_eq!(texts(&badges, "erin").len(), 2);
    assert_eq!(reads(&app), 1);
}

#[test]
fn failed_poster_badge_read_leaves_source_alone() {
    let app = app();
    app.add_erin();
    let preferences = preferences(&app);
    lock(&preferences.settings).0 = 503;
    app.merged("Mixed", &["alice", "erin"]);
    app.catalog.libraries(|_| {}).unwrap();
    assert_eq!(app.source_state("erin"), SourceState::Ready);
    app.servers.clear();
    let badges = badges(&app);
    assert!(reads(&app) > 1, "a safe read is tried again");
    assert!(texts(&badges, "erin").is_empty());
    assert_eq!(app.source_state("erin"), SourceState::Ready);
}

#[test]
fn refreshing_reads_again_after_a_minute() {
    let app = app();
    app.add_erin();
    let preferences = preferences(&app);
    app.merged("Mixed", &["alice", "erin"]);
    app.servers.clear();
    let badges = badges(&app);
    let year = json!({"resolution": {"enabled": false}, "rating_imdb": {"enabled": false}});
    lock(&preferences.settings).1 = overlays(year);
    badges.refresh();
    assert_eq!(reads(&app), 1);
    app.timers.advance(Duration::from_secs(60));
    badges.refresh();
    assert_eq!(reads(&app), 2);
    assert!(!texts(&badges, "erin").contains(&"IMDb 7.0".into()));

    // A failure keeps what is there, and waits as long.
    let before = texts(&badges, "erin");
    lock(&preferences.settings).0 = 503;
    app.timers.advance(Duration::from_secs(60));
    badges.refresh();
    assert_eq!(texts(&badges, "erin"), before);
    let after = reads(&app);
    badges.refresh();
    assert_eq!(reads(&app), after);
    app.config.set_server_poster_badges_enabled(false);
    app.timers.advance(Duration::from_secs(60));
    badges.refresh();
    assert_eq!(reads(&app), after);
}

#[test]
fn shipped_defaults_stand_in_for_missing_ones() {
    let app = app();
    app.add_erin();
    let preferences = preferences(&app);
    *lock(&preferences.settings) = (200, json!({"revision": 1, "items": []}));
    *lock(&preferences.defaults) = (404, Value::Null);
    app.merged("Mixed", &["alice", "erin"]);
    let badges = badges(&app);
    assert!(texts(&badges, "erin").contains(&"4K".into()));
}

#[test]
fn layouts_follow_the_space() {
    let app = app();
    let own = app.spaces.active().unwrap().id;
    let badges = badges(&app);
    assert!(!badges.state().read(|state| state.available));
    app.add_erin();
    preferences(&app);
    // A saved Silo account offers the switch, but is not read outside the space.
    assert!(badges.state().read(|state| state.available));
    assert_eq!(reads(&app), 0);
    let mixed = app.merged("Mixed", &["alice", "erin"]);
    assert_eq!(texts(&badges, "erin").len(), 2);
    app.workspace.switch(&own).unwrap();
    assert!(texts(&badges, "erin").is_empty());
    app.workspace.switch(&mixed).unwrap();
    assert_eq!((texts(&badges, "erin").len(), reads(&app)), (2, 2));

    // Erin had no profile until now, and the one that is chosen has a layout of its own.
    app.workspace.route("erin").unwrap();
    assert_eq!((texts(&badges, "erin").len(), reads(&app)), (2, 3));
    app.workspace.route("alice").unwrap();
    app.workspace.route("erin").unwrap();
    assert_eq!((texts(&badges, "erin").len(), reads(&app)), (2, 3));
    app.workspace.remove_connection("erin").unwrap();
    assert!(texts(&badges, "erin").is_empty() && !badges.state().read(|state| state.available));
}

#[test]
fn another_profile_does_not_see_the_badges_of_the_last_one() {
    let app = app();
    app.add_erin();
    let preferences = preferences(&app);
    app.merged("Mixed", &["alice", "erin"]);
    let badges = badges(&app);
    assert_eq!(texts(&badges, "erin").len(), 2);
    // The next read fails, so that nothing takes the old layout's place.
    lock(&preferences.settings).0 = 503;
    let mut erin = app.config.connection("erin").unwrap();
    erin.profile_id = "another".into();
    app.config.upsert_connection(erin, false);
    assert!(texts(&badges, "erin").is_empty());
}
