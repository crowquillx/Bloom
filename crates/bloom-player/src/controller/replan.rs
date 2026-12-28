//! Seeking, and asking the server for another stream of the same session.
//!
//! A server stream holds only the tracks it was made with, from the position it was made for.
//! One new stream is asked for at a time, because each request names the one it replaces; what
//! the viewer wants meanwhile is merged into the next.

use bloom_models::provider::{PlaybackReplan, PlaybackReplanOperation};
use bloom_models::{NetworkError, PlaybackDescriptor};
use bloom_policy::seek::{Seek, StreamWindow};
use bloom_policy::tracks::TrackKind;
use serde_json::json;

use super::{Controller, Part};
use crate::state::PlaybackState;

#[derive(Default)]
pub(crate) struct Replans {
    /// Counts requests, so an answer to an earlier one is recognised.
    counter: u64,
    in_flight: Option<InFlight>,
    queued: Option<Queued>,
    /// What to go back to when the server refuses. `None` when there is nothing to undo.
    pub previous_audio: Option<Option<i32>>,
    pub previous_subtitle: Option<Option<i32>>,
    /// mpv is opening the new stream.
    pub awaiting_reload: bool,
    /// The old file's end is part of replacing it.
    pub ignore_next_end: bool,
}

struct InFlight { id: u64, is_seek: bool, audio: Option<i32>, subtitle: Option<i32> }

struct Queued {
    is_seek: bool,
    /// `None` for wherever playback is by then.
    position: Option<f64>,
    /// Set when the viewer picked another track since the request in flight.
    audio: Option<Option<i32>>,
    subtitle: Option<Option<i32>>,
}

impl Replans {
    pub fn is_in_flight(&self) -> bool { self.in_flight.is_some() }

    /// The stream is gone; answers still under way mean nothing any more.
    pub fn forget(&mut self) { *self = Self { counter: self.counter, ..Self::default() }; }
}

impl Controller {
    // --- Seeking ---

    /// Seeks within the title.
    pub fn seek(&mut self, seconds: f64) {
        let target = (seconds - self.play.part_offset()).max(0.0);
        match self.state {
            // An intro at the start may be skipped before mpv can seek.
            PlaybackState::Loading | PlaybackState::Buffering => self.play.queued_seek = Some(target),
            PlaybackState::Playing | PlaybackState::Paused => {
                self.seek_to_source(target);
                self.play.report_on_next_position = true;
            }
            _ => {}
        }
    }

    pub fn seek_relative(&mut self, seconds: f64) {
        match self.state {
            PlaybackState::Buffering => self.play.queued_seek = Some((self.play.part_position + seconds).max(0.0)),
            PlaybackState::Playing | PlaybackState::Paused => {
                if self.play.part().is_some_and(|part| part.descriptor.stream.seek_requires_reanchor) {
                    self.seek_to_source(self.play.part_position + seconds);
                } else {
                    self.backend.send(vec![json!("seek"), json!(seconds), json!("relative")]);
                }
                self.play.report_on_next_position = true;
            }
            _ => {}
        }
    }

    /// Seeks to a position of the active part's file.
    pub fn seek_to_source(&mut self, seconds: f64) {
        let offset = self.play.part().map_or(0.0, Part::timeline_offset);
        let window = StreamWindow {
            needs_reanchor: self.play.part().is_some_and(|part| part.descriptor.stream.seek_requires_reanchor),
            offset,
            start: self.play.part().map_or(0.0, Part::player_start),
            position: self.play.part_position - offset,
            cache_end: self.play.cache_end,
        };
        let target = match window.seek_to(seconds) {
            Seek::Local(target) => target,
            Seek::Reanchor { source, .. } if self.request_replan(true, Some(source)) => return,
            Seek::Reanchor { fallback, .. } => fallback,
        };
        self.backend.send(vec![json!("seek"), json!(target), json!("absolute")]);
    }

    /// How far mpv has read, in the title.
    pub fn cache_end_in_title(&self) -> f64 {
        if self.play.cache_end <= 0.0 { return 0.0; }
        self.play.part_offset() + self.play.part().map_or(0.0, Part::timeline_offset) + self.play.cache_end
    }

    // --- Another stream ---

    /// Asks for a stream with the tracks now selected. False when the server has no such thing.
    pub fn request_track_replan(&mut self) -> bool { self.request_replan(false, Some(self.play.part_position)) }

    fn request_replan(&mut self, is_seek: bool, position: Option<f64>) -> bool {
        if self.play.play_session_id().is_empty() || !self.api.can_replan() { return false; }
        let (audio, subtitle) = (self.play.audio(), self.play.subtitle());
        if let Some(running) = &self.replans.in_flight {
            let earlier = self.replans.queued.take();
            // A change of tracks also moves the stream, so both become one change of tracks.
            let mut queued = Queued { is_seek: is_seek && earlier.as_ref().is_none_or(|queued| queued.is_seek), position: None, audio: None, subtitle: None };
            if let Some(earlier) = earlier { (queued.position, queued.audio, queued.subtitle) = (earlier.position, earlier.audio, earlier.subtitle); }
            if is_seek {
                queued.position = position;
            } else {
                // The answer under way overwrites the selection, so the new choice is kept here.
                queued.audio = (audio != running.audio).then_some(audio);
                queued.subtitle = (subtitle != running.subtitle).then_some(subtitle);
            }
            self.replans.queued = Some(queued);
            return true;
        }
        let Some(part) = self.play.part() else { return false };
        let replan = PlaybackReplan {
            operation: if is_seek { PlaybackReplanOperation::SeekReanchor } else { PlaybackReplanOperation::TrackChange },
            audio_track_index: audio,
            subtitle_track_index: subtitle,
            subtitle_track_id: subtitle.and_then(|index| part.subtitle_track(index)).map(|track| track.track_id.clone()).unwrap_or_default(),
            position_ms: (position.unwrap_or(self.play.part_position) * 1000.0).round().max(0.0) as i64,
        };
        let (item, session) = (part.item_id.clone(), part.descriptor.playback_session_id.clone());
        self.replans.counter += 1;
        let id = self.replans.counter;
        self.replans.in_flight = Some(InFlight { id, is_seek, audio, subtitle });
        self.ask({ let session = session.clone(); move |api| api.replan(&item, &session, &replan) }, move |c, result| c.replan_answered(id, &session, result));
        true
    }

    fn replan_answered(&mut self, id: u64, session: &str, result: Result<PlaybackDescriptor, NetworkError>) {
        let Some(request) = self.replans.in_flight.take_if(|request| request.id == id) else { return };
        let previous = (self.replans.previous_audio.take(), self.replans.previous_subtitle.take());
        let is_current = session == self.play.play_session_id();
        match result {
            Ok(descriptor) if is_current && descriptor.stream.is_valid() && self.state.is_running() && self.state != PlaybackState::Loading => {
                self.use_new_stream(descriptor, &request);
            }
            Err(error) if is_current => {
                log::warn!(target: "bloom.playback", "The server did not change the stream: {}", error.user_message);
                self.undo_replan(previous);
            }
            _ => {
                self.replans.queued = None;
                self.drop_held_picks();
            }
        }
    }

    fn undo_replan(&mut self, (audio, subtitle): (Option<Option<i32>>, Option<Option<i32>>)) {
        if let Some(audio) = audio.filter(|&audio| audio != self.play.audio()) {
            if let Some(part) = self.play.part_mut() { part.audio = audio; }
            self.update_audio_plan();
            if self.backend.is_running() { self.apply_audio_plan(); }
            self.undo_pick(TrackKind::Audio, audio);
        }
        if let Some(subtitle) = subtitle.filter(|&subtitle| subtitle != self.play.subtitle()) {
            if let Some(part) = self.play.part_mut() { part.subtitle = subtitle; }
            self.undo_pick(TrackKind::Subtitle, subtitle);
        }
        self.check_pending_download();
        self.send_queued_replan(self.play.part_position);
        self.release_held_picks();
    }

    fn use_new_stream(&mut self, descriptor: PlaybackDescriptor, request: &InFlight) {
        let start_ms = descriptor.start_position_ms;
        let Some(part) = self.play.part_mut() else { return };
        let kept = part.subtitle;
        // The last stream may have turned entries into files of their own, or dropped some.
        part.list_subtitles();
        // A change of tracks shows what the server granted. A seek keeps the viewer's subtitle,
        // which may be a file only Bloom knows.
        part.subtitle = if request.is_seek { kept } else { None };
        part.use_descriptor(descriptor);
        if request.is_seek { part.subtitle = kept; }
        part.restore_downloads(if request.is_seek { kept } else { request.subtitle });
        if let Ok(audio) = part.descriptor.selected_audio_track_id.trim().parse() { part.audio = Some(audio); }
        let stream = part.descriptor.stream.clone();
        let start = part.player_start().max(0.0);
        let Some(url) = &stream.url else { return };
        self.play.url = url.to_string();

        // mpv drops every subtitle file with the old stream; they are added again with the new.
        self.clear_external_subtitles(true);
        self.subtitles.pending_externals.clear();
        self.update_preview_stream();
        self.plan_for_new_track();
        self.apply_audio_plan();
        // The old credentials must not reach another server. Embedded mpv takes lists only entry
        // by entry.
        self.command(&["change-list", "http-header-fields", "clr", ""]);
        for (name, value) in stream.headers.iter() { self.command(&["change-list", "http-header-fields", "append", &format!("{name}: {value}")]); }
        if stream.seek_requires_reanchor { self.command(&["change-list", "demuxer-lavf-o", "append", "live_start_index=0"]); }
        self.play.queued_seek = None;
        self.replans.awaiting_reload = true;
        self.replans.ignore_next_end = true;
        // mpv's playlist now holds only the active part; the later ones come back once it loaded.
        self.play.playlist_offset = self.play.active;
        self.backend.send(vec![json!("loadfile"), json!(self.play.url), json!("replace"), json!(-1), json!(format!("start={start:.3}"))]);
        self.undo_ungranted_picks(request.audio, request.subtitle);
        self.check_pending_download();
        // The new stream has no position yet: it starts here.
        self.send_queued_replan(start_ms as f64 / 1000.0);
        self.release_held_picks();
    }

    fn send_queued_replan(&mut self, position: f64) {
        let Some(queued) = self.replans.queued.take() else { return };
        let position = Some(queued.position.unwrap_or(position));
        if queued.audio.is_none() && queued.subtitle.is_none() {
            self.request_replan(queued.is_seek, position);
            return;
        }
        // A refusal goes back to what the stream carries now.
        let granted = (self.play.audio(), self.play.subtitle());
        if let Some(part) = self.play.part_mut() {
            if let Some(audio) = queued.audio { part.audio = audio; }
            if let Some(subtitle) = queued.subtitle { part.subtitle = subtitle; }
        }
        if !self.request_replan(queued.is_seek, position) {
            if let Some(part) = self.play.part_mut() { (part.audio, part.subtitle) = granted; }
            if queued.audio.is_some() { self.undo_pick(TrackKind::Audio, granted.0); }
            if queued.subtitle.is_some() { self.undo_pick(TrackKind::Subtitle, granted.1); }
            return;
        }
        (self.replans.previous_audio, self.replans.previous_subtitle) = (Some(granted.0), Some(granted.1));
        // A refused change before this one may have undone the choice, which holds again.
        if queued.audio.is_some() { self.save_pick(TrackKind::Audio, self.play.audio(), granted.0, true); }
        if let Some(subtitle) = queued.subtitle.filter(|index| index.is_none_or(|index| index >= 0)) {
            self.save_pick(TrackKind::Subtitle, subtitle, granted.1, true);
        }
    }

    /// mpv opened the new stream.
    pub fn replaced_file_loaded(&mut self) {
        if !std::mem::take(&mut self.replans.awaiting_reload) { return; }
        self.replans.ignore_next_end = false;
        if let Some(track) = self.mpv_audio_track() { self.set_mpv("aid", track); }
        match self.play.subtitle() {
            None => self.set_mpv("sid", "no"),
            index => {
                if let Some(track) = self.play.part().and_then(|part| part.mpv_track(TrackKind::Subtitle, index)) { self.set_mpv("sid", track); }
            }
        }
        self.queue_external_subtitles();
        self.apply_subtitle_delay();
        self.play.report_on_next_position = true;
        let later = self.play.later_urls();
        if !later.is_empty() { self.backend.append(&later); }
    }
}
