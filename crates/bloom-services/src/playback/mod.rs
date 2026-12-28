//! Playing titles: what can be played, starting and changing streams, reporting progress, and
//! what surrounds a stream (segments, seek previews, subtitles).
//!
//! [`PlaybackService`] hands out a [`Playback`] for the active connection or any other, as
//! [`crate::LibraryService`] does. Its calls block, except the reports and the saved track
//! choices: those are queued, in order.

mod info;
mod reports;
mod segments;
mod start;
mod subtitle_search;
mod subtitle_sync;
mod track_preferences;
mod trickplay;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bloom_config::Config;
use bloom_http::{CancelToken, RequestOptions, Response, UnauthorizedPolicy};
use bloom_models::provider::{PlaybackProvider, PlaybackProviderContext, PlaybackRequest, ProviderKind};
use bloom_models::{HttpMethod, MediaRef, RetrySafety};
use bloom_rt::Signal;
use serde_json::Value;

pub use subtitle_search::{DOWNLOAD_READ_INTERVAL, DOWNLOAD_READS};
pub use subtitle_sync::SubtitleSyncAnswer;

use crate::auth::{ApiRequest, Auth, ConnectionSession};
use crate::error::{Result, ServiceError};
use crate::lanes::Lanes;
use crate::segments::ExternalSegments;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaybackEvent {
    /// The server no longer knows a playback session: it expired, or an administrator ended it
    /// (`ended_by_server`).
    SessionLost { connection_id: String, session_id: String, ended_by_server: bool },
}

/// Clones share the queued reports.
#[derive(Clone)]
pub struct PlaybackService(Arc<Inner>);

struct Inner {
    auth: Auth,
    events: Signal<PlaybackEvent>,
    capabilities: Mutex<start::Capabilities>,
    external_segments: ExternalSegments,
    reports: Lanes<reports::Report>,
    track_preferences: Lanes<track_preferences::Write>,
}

impl PlaybackService {
    pub fn new(auth: Auth) -> Self {
        Self(Arc::new(Inner {
            events: Signal::new(),
            capabilities: Mutex::default(),
            external_segments: ExternalSegments::new(auth.config().clone(), auth.new_transport()),
            reports: Lanes::new("playback-reports", 4, reports::send),
            track_preferences: Lanes::new("track-preferences", 2, track_preferences::send),
            auth,
        }))
    }

    pub fn events(&self) -> &Signal<PlaybackEvent> {
        &self.0.events
    }

    /// Playback on the active connection.
    pub fn active(&self) -> Result<Playback> {
        self.of(None)
    }

    /// Playback on a connection, or on the active one for `None`. Blocks when that connection's
    /// sign-in is not loaded yet.
    pub fn of(&self, connection_id: Option<&str>) -> Result<Playback> {
        self.0.auth.session_or_active(connection_id).map(|session| self.open(session))
    }

    /// Playback on a connection whose sign-in is loaded. Never blocks.
    pub fn loaded(&self, connection_id: &str) -> Option<Playback> {
        self.0.auth.loaded_session(connection_id).map(|session| self.open(session))
    }

    pub fn open(&self, session: ConnectionSession) -> Playback {
        Playback { service: self.clone(), session }
    }

    /// Waits until every queued report is sent, so that quitting does not lose where playback
    /// stopped. False when `limit` ends first.
    pub fn finish_reports(&self, limit: Duration) -> bool {
        reports::finish(&self.0.reports, limit)
    }
}

/// Playback on one connection, for the account and profile it was opened with. Once they change,
/// every call answers [`ServiceError::SessionChanged`] and queued reports are dropped.
#[derive(Clone)]
pub struct Playback {
    service: PlaybackService,
    session: ConnectionSession,
}

impl Playback {
    pub fn connection_id(&self) -> &str {
        self.session.id()
    }

    pub fn session(&self) -> &ConnectionSession {
        &self.session
    }

    /// Names this server, account, profile and device, for what must not outlive a switch.
    pub fn identity(&self) -> String {
        let connection = self.session.connection();
        let context = self.session.context();
        [connection.base_url, connection.account_id, context.profile_id, context.device_id, connection.connection_id]
            .join("\u{1f}")
    }

    fn provider(&self) -> &dyn PlaybackProvider {
        self.session.adapter().playback_provider()
    }

    fn kind(&self) -> ProviderKind {
        self.session.adapter().provider_kind()
    }

    fn config(&self) -> &Config {
        self.service.0.auth.config()
    }

    fn account_id(&self) -> String {
        self.session.connection().account_id
    }

    fn media(&self, item_id: &str) -> MediaRef {
        MediaRef::new(self.connection_id(), item_id)
    }

    fn context(&self) -> Result<PlaybackProviderContext> {
        self.session.playback_context().ok_or_else(|| ServiceError::refused("Playback provider is unavailable."))
    }

    /// Runs a request; the provider says whether it may be repeated.
    fn send(&self, request: &PlaybackRequest, options: RequestOptions, cancel: &CancelToken) -> Result<Response> {
        let safety = if request.replay_safe { RetrySafety::Idempotent } else { RetrySafety::Never };
        self.session.send_with(&RequestOptions { safety, ..options }, cancel, &api_request(request))
    }

    /// Runs a read that may always be repeated.
    fn read(&self, request: PlaybackRequest) -> Result<Response> {
        self.send(&PlaybackRequest { replay_safe: true, ..request }, options(), &CancelToken::new())
    }
}

/// A sign-in that ends during playback is reported once playback is over.
fn options() -> RequestOptions {
    RequestOptions::default().unauthorized(UnauthorizedPolicy::DeferSessionExpiry)
}

/// The body as JSON, `null` when it is not.
fn json(response: &Response) -> Value {
    response.json().unwrap_or_default()
}

fn api_request(request: &PlaybackRequest) -> ApiRequest {
    let body = match (&request.body, request.method) {
        (Some(body), _) => Some(body.to_string().into_bytes()),
        // A write without a body still says so: some servers refuse one without a length.
        (None, HttpMethod::Post | HttpMethod::Put) => Some(b"{}".to_vec()),
        (None, _) => None,
    };
    let headers = request.if_match.iter().map(|etag| ("If-Match".to_owned(), etag.clone())).collect();
    ApiRequest { method: request.method, endpoint: request.endpoint.clone(), body, headers }
}

/// A failed call without text of its own says `fallback`.
fn or_message(error: ServiceError, fallback: &str) -> ServiceError {
    error.with_message(|message| if message.is_empty() { fallback.to_owned() } else { message.to_owned() })
}

fn text_or(text: String, fallback: &str) -> String {
    if text.is_empty() { fallback.to_owned() } else { text }
}
