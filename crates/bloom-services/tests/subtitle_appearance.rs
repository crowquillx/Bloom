//! Keeping the subtitle look and a Silo profile's copy of it in step.

mod support;

use std::sync::Arc;
use std::time::Duration;

use bloom_http::Request;
use bloom_http::testing::Reply;
use bloom_models::{SubtitleAppearance, SubtitleAppearancePatch, SubtitleBackground, SubtitleFont};
use bloom_services::{LibraryService, SubtitleAppearanceSync, WRITE_DEBOUNCE};
use serde_json::{Value, json};
use support::*;

const ACCOUNT: &str = r#"{"id":"42","username":"Alice","role":"user","permissions":[],"download_allowed":true}"#;
const SETTING: &str = "/api/v2/settings/device/subtitle-appearance";

/// The app signed in to Silo with a sync, and nothing read yet.
struct Fixture {
    queue: Queue,
    app: Arc<App>,
    library: LibraryService,
    sync: SubtitleAppearanceSync,
}

impl Fixture {
    fn new() -> Self {
        let (queue, app) = silo_app();
        Self::over(queue, app)
    }

    fn over(queue: Queue, app: App) -> Self {
        let library = LibraryService::new(app.auth.clone());
        let sync = SubtitleAppearanceSync::new(&app.auth, library.clone());
        Self { queue, app: Arc::new(app), library, sync }
    }

    fn scope(&self) -> String {
        self.library.active().unwrap().subtitle_appearance_scope().unwrap()
    }

    fn look(&self) -> SubtitleAppearance {
        self.app.config.subtitle_appearance()
    }

    /// Requests about the look since the last call.
    fn sent(&self) -> Vec<&'static str> {
        let requests = self.queue.requests();
        self.queue.http.clear_requests();
        requests.iter().filter_map(kind).collect()
    }

    fn read(&self, document: &Value) {
        self.queue.push(document_reply(document));
        self.sync.refresh();
    }

    fn is_write_marked(&self) -> bool {
        self.app.config.is_subtitle_write_pending(&self.scope())
    }

    /// Signs in to the same server as another account, and leaves what that announces unhandled.
    fn switch_account(&self) {
        replace_silo_account(&self.queue, &self.app);
        self.queue.http.clear_requests();
    }
}

fn kind(request: &Request) -> Option<&'static str> {
    let path = path_of(request);
    match request.method.as_str() {
        "GET" if path.contains("subtitle") => Some("read"),
        "PUT" if path == SETTING => Some("write"),
        "DELETE" if path == SETTING => Some("remove"),
        _ => None,
    }
}

fn document_reply(document: &Value) -> Reply {
    let value = if document.is_null() { String::new() } else { document.to_string() };
    let body = json!({
        "key": "subtitle_appearance", "profile_id": "profile-1", "global_value": "",
        "effective_value": value, "has_device_override": false,
    });
    answer(200, body.to_string())
}

fn size(size: &str) -> Value {
    json!({ "fontSize": size })
}

fn failure() -> Reply {
    answer(404, NOT_FOUND)
}

fn resize(percent: i32) -> SubtitleAppearancePatch {
    SubtitleAppearancePatch { size_percent: Some(percent), ..SubtitleAppearancePatch::default() }
}

fn serif() -> SubtitleAppearancePatch {
    SubtitleAppearancePatch { font: Some(SubtitleFont::Serif), ..SubtitleAppearancePatch::default() }
}

/// The document a write carries.
fn written(request: &Request) -> Value {
    serde_json::from_str(body_of(request)["value"].as_str().expect("a document")).unwrap()
}

#[test]
fn the_servers_look_is_adopted_until_the_user_changes_it() {
    let fixture = Fixture::new();
    let config = &fixture.app.config;
    fixture.read(&json!({"fontSize": "xxlarge", "backgroundStyle": "box", "backgroundOpacity": 75}));
    assert_eq!(fixture.look().size_percent, 150);
    assert_eq!(fixture.look().background, SubtitleBackground::Box);
    assert_eq!(config.subtitle_appearance_source(), fixture.scope());
    assert!(!config.is_subtitle_appearance_user_modified());
    // Adopting is no change by the user, so nothing is written back.
    assert!(!fixture.sync.write_pending());
    assert_eq!(fixture.sent(), ["read"]);

    // A profile without a look gets the defaults, not the one adopted before.
    fixture.switch_account();
    fixture.read(&Value::Null);
    assert_eq!(fixture.look(), SubtitleAppearance::default());
    assert_eq!(config.subtitle_appearance_source(), fixture.scope());

    // After a change by the user no other look is adopted.
    config.edit_subtitle_appearance(&resize(90));
    assert_eq!(config.subtitle_appearance_source(), "");
    fixture.queue.push(answer(204, ""));
    fixture.sync.flush_pending_write();
    for document in [size("xxlarge"), Value::Null] {
        fixture.queue.clear();
        fixture.read(&document);
        assert_eq!(fixture.look().size_percent, 90);
    }
}

#[test]
fn changes_go_out_together_and_in_order() {
    let fixture = Fixture::new();
    let config = fixture.app.config.clone();
    fixture.read(&size("large"));
    assert_eq!(fixture.sent(), ["read"]);

    config.edit_subtitle_appearance(&resize(130));
    fixture.app.timers.advance(WRITE_DEBOUNCE - Duration::from_millis(1));
    config.edit_subtitle_appearance(&resize(150));
    assert!(fixture.sync.write_pending() && fixture.is_write_marked());
    fixture.app.timers.advance(WRITE_DEBOUNCE - Duration::from_millis(1));
    assert_eq!(fixture.sent(), [""; 0]);

    // A change during the write is sent after it, and the first answer does not clear its mark.
    let (edited, sync, app, scope) = (config.clone(), fixture.sync.clone(), fixture.app.clone(), fixture.scope());
    fixture.queue.during(
        move || {
            edited.edit_subtitle_appearance(&serif());
            sync.flush_pending_write();
            assert!(app.config.is_subtitle_write_pending(&scope));
        },
        document_reply(&size("xxlarge")),
    );
    let (app, scope) = (fixture.app.clone(), fixture.scope());
    let still_marked = move || assert!(app.config.is_subtitle_write_pending(&scope));
    fixture.queue.during(still_marked, document_reply(&size("xxlarge")));
    fixture.app.timers.advance(Duration::from_millis(1));
    let requests = fixture.queue.requests();
    assert_eq!(fixture.sent(), ["write", "write"]);
    assert_eq!(written(&requests[0])["fontSize"], "xxlarge");
    assert_eq!(written(&requests[0])["fontFamily"], "sans-serif");
    assert_eq!(written(&requests[1])["fontFamily"], "serif");
    assert!(!fixture.is_write_marked());
}

#[test]
fn the_document_is_read_before_the_first_write() {
    let fixture = Fixture::new();
    // The read goes out during the debounce, so that the write knows the fields Bloom does not. A
    // failed one keeps the change here and unwritten.
    fixture.queue.push(failure());
    fixture.app.config.edit_subtitle_appearance(&resize(150));
    assert_eq!(fixture.sent(), ["read"]);
    fixture.queue.push(failure());
    fixture.sync.flush_pending_write();
    assert_eq!(fixture.sent(), ["read"]);
    assert_eq!(fixture.look().size_percent, 150);
    assert!(fixture.is_write_marked());

    // At the next chance the answer is not adopted over the change, and the write follows.
    let document = json!({"fontSize": "small", "futureField": "kept"});
    fixture.queue.push(document_reply(&document)).push(document_reply(&document));
    fixture.sync.refresh();
    assert_eq!(fixture.look().size_percent, 150);
    let written = written(&fixture.queue.last());
    assert_eq!((&written["fontSize"], &written["futureField"]), (&"xxlarge".into(), &"kept".into()));
    assert_eq!(fixture.sent(), ["read", "write"]);
}

#[test]
fn a_failed_write_keeps_the_change() {
    let fixture = Fixture::new();
    fixture.read(&size("large"));
    fixture.sent();
    fixture.app.config.edit_subtitle_appearance(&serif());
    fixture.queue.push(failure());
    fixture.sync.flush_pending_write();
    assert_eq!(fixture.sent(), ["write"]);
    assert_eq!(fixture.look().font, SubtitleFont::Serif);
    assert!(fixture.app.config.is_subtitle_appearance_user_modified());
    assert!(fixture.is_write_marked());
    assert!(!fixture.sync.write_pending());
}

/// The app started again over the same settings.
fn restarted(fixture: Fixture) -> Fixture {
    let Fixture { queue, app, library, sync } = fixture;
    drop((library, sync));
    let mut app = Arc::into_inner(app).expect("the only owner");
    app.restart();
    queue.clear();
    queue.reply(200, ACCOUNT).reply(200, ONE_PROFILE);
    app.auth.restore().unwrap();
    queue.clear();
    queue.http.clear_requests();
    Fixture::over(queue, app)
}

#[test]
fn a_lost_write_is_sent_after_a_restart() {
    let fixture = Fixture::new();
    fixture.read(&size("large"));
    fixture.app.config.edit_subtitle_appearance(&resize(150));
    fixture.queue.push(failure());
    fixture.sync.flush_pending_write();

    let fixture = restarted(fixture);
    assert!(fixture.is_write_marked());
    // A read for the document, never adopted over the change, then the write.
    fixture.queue.push(document_reply(&size("small"))).push(document_reply(&size("xxlarge")));
    fixture.sync.refresh();
    assert_eq!(fixture.look().size_percent, 150);
    assert_eq!(written(&fixture.queue.last())["fontSize"], "xxlarge");
    // That read was the refresh's own, so there is no other.
    assert_eq!(fixture.sent(), ["read", "write"]);
    assert!(!fixture.is_write_marked());
}

#[test]
fn a_change_goes_to_the_profile_in_use() {
    let fixture = Fixture::new();
    let first = fixture.scope();
    fixture.read(&size("large"));
    fixture.app.config.edit_subtitle_appearance(&resize(150));
    fixture.queue.push(document_reply(&size("xxlarge")));
    fixture.sync.flush_pending_write();

    fixture.switch_account();
    fixture.read(&size("small"));
    assert_eq!(fixture.look().size_percent, 150);
    // This device's look with the change becomes the second profile's override.
    fixture.app.config.edit_subtitle_appearance(&serif());
    fixture.queue.push(document_reply(&size("xxlarge")));
    fixture.sync.flush_pending_write();
    let written = written(&fixture.queue.last());
    assert_eq!((&written["fontSize"], &written["fontFamily"]), (&"xxlarge".into(), &"serif".into()));
    assert_eq!(token_of(&fixture.queue.last()), "access-2");
    assert!(!fixture.is_write_marked());
    assert!(!fixture.app.config.is_subtitle_write_pending(&first));
}

#[test]
fn a_change_waits_for_its_own_profile() {
    let fixture = Fixture::new();
    let first = fixture.scope();
    let id = fixture.app.auth.active().unwrap().id().to_owned();
    fixture.read(&size("large"));
    fixture.app.config.edit_subtitle_appearance(&resize(150));
    fixture.switch_account();
    assert_ne!(fixture.scope(), first);
    // Not sent to the other profile, but once the first is back.
    fixture.sync.flush_pending_write();
    assert_eq!(fixture.sent(), [""; 0]);
    assert!(fixture.app.config.is_subtitle_write_pending(&first));
    fixture.queue.clear();
    fixture.queue.reply(200, ACCOUNT).reply(200, ONE_PROFILE);
    fixture.app.auth.activate(&id).unwrap();
    assert_eq!(fixture.scope(), first);
    fixture.queue.clear();
    fixture.queue.http.clear_requests();
    fixture.queue.push(document_reply(&size("xxlarge"))).push(document_reply(&size("small")));
    fixture.sync.refresh();
    // The read the refresh wanted comes after it, and changes nothing here.
    assert_eq!(fixture.sent(), ["write", "read"]);
    assert_eq!(fixture.look().size_percent, 150);
    assert!(!fixture.app.config.is_subtitle_write_pending(&first));
}

#[test]
fn a_reset_removes_the_override_and_adopts_again() {
    let fixture = Fixture::new();
    fixture.read(&size("large"));
    fixture.sent();
    fixture.app.config.edit_subtitle_appearance(&resize(150));
    let (app, scope) = (fixture.app.clone(), fixture.scope());
    let marked = move || {
        assert!(!app.config.is_subtitle_write_pending(&scope));
        assert!(app.config.is_subtitle_delete_pending(&scope));
    };
    fixture.queue.during(marked, answer(204, "")).push(document_reply(&json!({"fontFamily": "monospace"})));
    fixture.app.config.reset_subtitle_appearance();
    assert!(!fixture.sync.write_pending());
    assert!(!fixture.app.config.is_subtitle_delete_pending(&fixture.scope()));
    // The profile's own look becomes the starting point.
    assert_eq!(fixture.sent(), ["remove", "read"]);
    assert_eq!(fixture.look().font, SubtitleFont::Monospace);
    assert!(!fixture.app.config.is_subtitle_appearance_user_modified());
}

#[test]
fn a_failed_removal_is_repeated_before_anything_else() {
    let fixture = Fixture::new();
    fixture.read(&size("large"));
    fixture.sent();
    fixture.app.config.edit_subtitle_appearance(&resize(150));
    fixture.queue.push(failure()).push(failure());
    fixture.app.config.reset_subtitle_appearance();
    assert!(fixture.app.config.is_subtitle_delete_pending(&fixture.scope()));
    // Reading now would bring the old override back.
    fixture.sync.refresh();
    assert_eq!(fixture.sent(), ["remove", "remove"]);

    let fixture = restarted(fixture);
    fixture.queue.push(answer(204, "")).push(document_reply(&Value::Null));
    fixture.sync.refresh();
    assert_eq!(fixture.sent(), ["remove", "read"]);
    assert!(!fixture.app.config.is_subtitle_delete_pending(&fixture.scope()));
}

#[test]
fn a_reset_waits_for_the_write_on_its_way() {
    let fixture = Fixture::new();
    fixture.read(&size("large"));
    fixture.sent();
    let config = fixture.app.config.clone();
    config.edit_subtitle_appearance(&resize(150));
    // The removal must reach the server last, or the write brings the override back. A change made
    // during the removal is written after it, over a fresh read.
    let (reset, queue) = (config.clone(), fixture.queue.clone());
    let during_write = move || {
        let before = queue.requests().len();
        reset.reset_subtitle_appearance();
        assert_eq!(queue.requests().len(), before);
    };
    let (edited, sync) = (config.clone(), fixture.sync.clone());
    let during_removal = move || {
        edited.edit_subtitle_appearance(&serif());
        sync.flush_pending_write();
    };
    fixture
        .queue
        .during(during_write, document_reply(&size("xxlarge")))
        .during(during_removal, answer(204, ""))
        .push(document_reply(&json!({"fontFamily": "monospace"})))
        .push(document_reply(&json!({"fontFamily": "serif"})));
    fixture.sync.flush_pending_write();
    assert_eq!(fixture.sent(), ["write", "remove", "read", "write"]);
    assert_eq!(fixture.look().font, SubtitleFont::Serif);
}

#[test]
fn a_switch_during_a_read_reads_again() {
    let fixture = Fixture::new();
    let (app, queue) = (fixture.app.clone(), fixture.queue.clone());
    fixture.queue.during(move || replace_silo_account(&queue, &app), document_reply(&size("xxlarge")));
    fixture.sync.refresh();
    // The late answer belongs to nobody.
    assert_eq!(fixture.look(), SubtitleAppearance::default());
    fixture.queue.http.clear_requests();
    fixture.queue.push(document_reply(&size("xxlarge")));
    fixture.app.timers.advance(Duration::ZERO);
    assert_eq!(fixture.sent(), ["read"]);
    assert_eq!(fixture.look().size_percent, 150);
}

#[test]
fn signing_in_reads_once() {
    let queue = Queue::new();
    let app = App::new(&queue.http);
    let library = LibraryService::new(app.auth.clone());
    let _sync = SubtitleAppearanceSync::new(&app.auth, library);
    sign_in_to_silo(&queue, &app);
    queue.push(document_reply(&size("xxlarge")));
    app.timers.advance(Duration::ZERO);
    assert_eq!(queue.requests().iter().filter_map(kind).collect::<Vec<_>>(), ["read"]);
    assert_eq!(app.config.subtitle_appearance().size_percent, 150);
}

#[test]
fn the_look_stays_here_without_a_server_that_keeps_it() {
    let (queue, app) = jellyfin_app();
    let sync = SubtitleAppearanceSync::new(&app.auth, LibraryService::new(app.auth.clone()));
    sync.refresh();
    app.config.edit_subtitle_appearance(&resize(120));
    app.config.reset_subtitle_appearance();
    assert!(!sync.write_pending());
    app.timers.advance(WRITE_DEBOUNCE);
    assert_eq!(queue.requests(), []);
}
