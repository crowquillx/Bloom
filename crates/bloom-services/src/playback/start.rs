//! Starting a stream and changing a running one.

use std::collections::HashMap;
use std::time::Duration;

use bloom_config::logging::category::PLAYBACK;
use bloom_http::{CancelToken, RequestOptions, UnauthorizedPolicy};
use bloom_models::provider::{
    PlaybackProviderContext, PlaybackReplan, PlaybackReport, PlaybackReportEvent, PlaybackSelection, ProviderKind,
};
use bloom_models::{MediaRef, MediaSource, PlaybackDescriptor};
use serde_json::Value;

use super::{Playback, json, options, text_or};
use crate::auth::ApiRequest;
use crate::error::{Result, ServiceError};
use crate::sync::lock;

/// Silo's stream URLs carry the access token for the whole title, so playback starts with one that
/// outlives a long movie.
const TOKEN_LIFETIME: Duration = Duration::from_secs(4 * 60 * 60);

const MAX_DOCUMENTS: usize = 32;

const INVALID_STREAM: &str = "The playback provider returned an invalid stream request.";

/// The last capability document of each identity, with its ETag.
pub(super) type Capabilities = HashMap<String, (Option<String>, Value)>;

impl Playback {
    /// Opens a stream. Without a server-side start (Jellyfin) `playback_session_id` is the one the
    /// playback info came with. The caller plans the audio output.
    ///
    /// `cancel` does not abort a start already on its way: the server would keep a session that
    /// nobody knows about. It is stopped once the answer names it.
    pub fn start(
        &self,
        item_id: &str,
        source: &MediaSource,
        selection: PlaybackSelection,
        playback_session_id: &str,
        cancel: &CancelToken,
    ) -> Result<PlaybackDescriptor> {
        let provider = self.provider();
        let context = self.context()?;
        let media = self.media(item_id);
        match self.may_play(&context, cancel) {
            Ok(true) => {}
            // A server that is away says nothing about the profile.
            Err(error) if !matches!(error.http_status(), Some(403 | 404)) => return Err(error),
            Ok(false) | Err(_) => return Err(ServiceError::refused("Playback is unavailable for this profile.")),
        }
        let Some(request) = provider.create_playback_start_request(&context, &media, source, selection) else {
            return provider
                .create_descriptor(&context, &media, source, selection, playback_session_id)
                .filter(PlaybackDescriptor::is_valid)
                .ok_or_else(|| ServiceError::refused(INVALID_STREAM));
        };
        self.session.ensure_token_valid_for(TOKEN_LIFETIME);
        if cancel.is_canceled() {
            return Err(ServiceError::SessionChanged);
        }
        let answer = json(&self.send(&request, options(), &CancelToken::new())?);
        // The token may have been renewed meanwhile, but it is still the same attempt.
        let context = PlaybackProviderContext { playback_attempt_id: context.playback_attempt_id, ..self.context()? };
        let descriptor = match provider.parse_playback_start_response(&context, &media, &answer, source) {
            Ok(descriptor) if descriptor.is_valid() => descriptor,
            refused => {
                self.stop_unused(&media, opened_session(&answer));
                let reason = refused.err().map(|error| error.0).unwrap_or_default();
                return Err(ServiceError::refused(text_or(reason, INVALID_STREAM)));
            }
        };
        if cancel.is_canceled() {
            self.abandon(&descriptor);
            return Err(ServiceError::SessionChanged);
        }
        Ok(descriptor)
    }

    /// Ends the server session of a stream that will not be played.
    pub fn abandon(&self, descriptor: &PlaybackDescriptor) {
        self.stop_unused(&descriptor.media, &descriptor.playback_session_id);
    }

    fn stop_unused(&self, media: &MediaRef, playback_session_id: &str) {
        if !playback_session_id.is_empty() {
            self.report(PlaybackReport {
                event: PlaybackReportEvent::Stop,
                media: media.clone(),
                playback_session_id: playback_session_id.to_owned(),
                ..PlaybackReport::default()
            });
        }
    }

    /// Whether [`Self::replan`] is worth asking for.
    pub fn can_replan(&self) -> bool {
        self.kind() == ProviderKind::Silo
    }

    /// Changes the tracks of a running stream, or moves it on the timeline. Refused when the
    /// provider or the session cannot; then a new start is needed.
    pub fn replan(&self, playback_session_id: &str, replan: &PlaybackReplan) -> Result<PlaybackDescriptor> {
        let request = self
            .provider()
            .create_replan_request(&self.context()?, playback_session_id, replan)
            .ok_or_else(|| ServiceError::refused("The server cannot change this stream."))?;
        let answer = json(&self.send(&request, options(), &CancelToken::new())?);
        self.provider()
            .parse_replan_response(&self.context()?, &answer)
            .map_err(|error| ServiceError::refused(text_or(error.0, "The server could not change this stream.")))
    }

    /// Asks the server what this profile may play, which the provider also needs to describe a
    /// start. True when the provider has no such document.
    pub(super) fn may_play(&self, context: &PlaybackProviderContext, cancel: &CancelToken) -> Result<bool> {
        let Some(endpoint) = self.provider().capabilities_endpoint() else { return Ok(true) };
        let identity = self.identity();
        let known = lock(&self.service.0.capabilities).get(&identity).cloned();
        let mut request = ApiRequest::get(endpoint);
        if let Some((Some(etag), _)) = &known {
            request = request.header("If-None-Match", etag);
        }
        let options = RequestOptions::idempotent().unauthorized(UnauthorizedPolicy::DeferSessionExpiry);
        let response = self.session.send_with(&options, cancel, &request).inspect_err(|error| {
            log::warn!(target: PLAYBACK, "Could not read the playback capabilities: {error}");
        })?;
        let document = match known {
            Some((_, document)) if response.is_not_modified() => document,
            _ => {
                let document = json(&response);
                let mut documents = lock(&self.service.0.capabilities);
                if documents.len() >= MAX_DOCUMENTS {
                    documents.clear();
                }
                documents.insert(identity, (response.header("ETag").map(str::to_owned), document.clone()));
                document
            }
        };
        Ok(self.provider().accept_capabilities(context, &document))
    }
}

/// The session a refused start still opened. `PlaybackParseError` does not carry it.
fn opened_session(answer: &Value) -> &str {
    answer["session_id"].as_str().or_else(|| answer["playback_plan"]["session_id"].as_str()).unwrap_or_default()
}
