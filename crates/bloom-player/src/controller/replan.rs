//! Seeking, also into another part of the title, and asking the server for another stream of the
//! same session.
//!
//! A server stream holds only the tracks it was made with, from the position it was made for.
//! One new stream is asked for at a time, because each request names the one it replaces; what
//! the viewer wants meanwhile is merged into the next.

use bloom_models::provider::{PlaybackReplan, PlaybackReplanOperation};
use bloom_models::{NetworkError, PlaybackDescriptor};
use bloom_policy::seek::{Seek, StreamWindow};
use bloom_policy::tracks::TrackKind;
use serde_json::json;

use super::phase::Phase;
use super::position::{PartPosition, TitlePosition};
use super::terminal::Terminal;
use super::title::{Approach, Heading, Jump, Part, Play, lay_out};
use super::Controller;
use crate::state::PlaybackState;

#[derive(Default)]
pub(crate) struct Replans {
    in_flight: Option<InFlight>,
    queued: Option<Queued>,
    /// What to go back to when the server refuses. `None` when there is nothing to undo.
    pub previous_audio: Option<Option<i32>>,
    pub previous_subtitle: Option<Option<i32>>,
    reload: Option<Reload>,
}

/// mpv replaces the file it plays, one at a time: its events do not say which file they are about.
#[derive(Default)]
struct Reload { has_ended_old: bool, then: Then }

/// What waits until mpv opened the new file, as it takes no seeks before. On the stream's clock.
#[derive(Default)]
enum Then {
    #[default]
    Nothing,
    Seek(f64),
    /// The stream changed again meanwhile.
    Load(f64),
}

struct InFlight { is_seek: bool, audio: Option<i32>, subtitle: Option<i32> }

struct Queued {
    is_seek: bool,
    /// `None` for wherever playback is by then.
    position: Option<PartPosition>,
    /// Set when the viewer picked another track since the request in flight.
    audio: Option<Option<i32>>,
    subtitle: Option<Option<i32>>,
    /// mpv went to `position` already, in the stream it has.
    is_there: bool,
}

impl Replans {
    pub fn is_in_flight(&self) -> bool { self.in_flight.is_some() }

    /// The stream is gone; answers still under way mean nothing any more.
    pub fn forget(&mut self) { *self = Self::default(); }

    /// Another part plays. What was asked for the one before means nothing any more, but mpv may
    /// still be opening a file.
    pub fn forget_part(&mut self) {
        let reload = self.reload.take().map(|reload| Reload { then: Then::Nothing, ..reload });
        *self = Self { reload, ..Self::default() };
    }

    /// What mpv says about its clock and playlist is still about the old file.
    pub fn is_reloading(&self) -> bool { self.reload.is_some() }

    /// A file ended. True when that is only the one being replaced.
    pub fn old_file_ended(&mut self) -> bool {
        self.reload.as_mut().is_some_and(|reload| !std::mem::replace(&mut reload.has_ended_old, true))
    }
}

impl Controller {
    // --- Seeking ---

    /// Seeks within the title, into another part when the position is there.
    pub fn seek(&mut self, target: TitlePosition) {
        let target = target.moved(0.0);
        // mpv takes no seeks before it has a file.
        if let Phase::Loading { queued_seek, .. } = &mut self.phase { return *queued_seek = Some(target); }
        let Some((part, within)) = self.play.as_ref().map(|play| play.find(target)) else { return };
        if self.play.as_ref().is_some_and(|play| play.active != part) { return self.ask_for_part(part, within, target); }
        self.seek_in_part(within);
    }

    /// Seeks within the part that plays, whatever is asked for otherwise.
    pub fn seek_in_part(&mut self, within: PartPosition) {
        let running = self.state().is_running();
        let Some(play) = &mut self.play else { return };
        let target = play.in_title(within);
        if let Phase::Loading { queued_seek, .. } = &mut self.phase { return *queued_seek = Some(target); }
        if !running { return; }
        let waits = self.replans.is_reloading();
        let needs_stream = self.seek_to_source(within.0);
        let Some(play) = &mut self.play else { return };
        // Until the server gave that stream, playback is where it was.
        if needs_stream { play.heads_for(target, true); } else { play.goes_to(target, waits); }
    }

    /// Where playback is, or will be after the seeks that are under way.
    pub fn bound_for(&self) -> TitlePosition {
        self.play.as_ref().and_then(|play| play.jump.map(|jump| jump.target).or(play.heading.as_ref().map(|heading| heading.target))).unwrap_or_else(|| self.place())
    }

    pub fn seek_relative(&mut self, seconds: f64) {
        let target = self.bound_for().moved(seconds);
        if self.state() == PlaybackState::Loading { return self.seek(target); }
        if !self.state().is_running() { return; }
        let Some(play) = &mut self.play else { return };
        // A stream that is on its way replaces this one, which only a seek to a place outlives.
        let needs_reanchor = self.replans.is_in_flight() || play.part().is_some_and(|part| part.descriptor.stream.seek_requires_reanchor);
        if play.jump.is_some() || needs_reanchor || self.replans.is_reloading() || play.find(target).0 != play.active { return self.seek(target); }
        // mpv knows better where it is.
        play.goes_to(target, false);
        self.mpv.send(vec![json!("seek"), json!(seconds), json!("relative")]);
    }

    /// Seeks to a second of the active part's file, or asks for a stream that has it. True when
    /// it asked.
    fn seek_to_source(&mut self, seconds: f64) -> bool {
        let Some(play) = &self.play else { return false };
        let offset = play.part().map_or(0.0, Part::timeline_offset);
        let window = StreamWindow {
            needs_reanchor: play.part().is_some_and(|part| part.descriptor.stream.seek_requires_reanchor),
            offset,
            start: play.part().map_or(0.0, Part::player_start),
            // A file mpv has yet to open starts there, whatever the old one said.
            position: if self.replans.is_reloading() { play.part().map_or(0.0, Part::player_start) } else { play.at.0 - offset },
            cache_end: play.cache_end,
        };
        let target = match window.seek_to(seconds) {
            Seek::Local(target) => {
                // The stream that was asked for replaces this one, and has to go there too.
                if self.replans.is_in_flight() && self.request_replan(true, Some(PartPosition(seconds))) && let Some(queued) = &mut self.replans.queued { queued.is_there = true; }
                target
            }
            Seek::Reanchor { source, .. } if self.request_replan(true, Some(PartPosition(source))) => return true,
            Seek::Reanchor { fallback, .. } => fallback,
        };
        if let Some(Reload { then, .. }) = &mut self.replans.reload {
            *then = if matches!(then, Then::Load(_)) { Then::Load(target) } else { Then::Seek(target) };
            return false;
        }
        self.mpv.send(vec![json!("seek"), json!(target), json!("absolute")]);
        false
    }

    /// How far mpv has read, in the title.
    pub fn cache_end_in_title(&self) -> f64 {
        let Some(play) = self.play.as_ref().filter(|play| play.cache_end > 0.0) else { return 0.0 };
        play.part_offset() + play.part().map_or(0.0, Part::timeline_offset) + play.cache_end
    }

    // --- Another part ---

    /// Goes on in another part. Its session may be over, and a server stream has to start at the
    /// right place, so the server is asked for the part anew. Until it answered this one plays.
    fn ask_for_part(&mut self, index: usize, within: PartPosition, target: TitlePosition) {
        // Something else is about to play.
        if !matches!(self.terminal, Terminal::None) { return; }
        let sessions_expire = self.api.queued_sessions_expire();
        let Some(play) = self.play.as_mut().filter(|_| self.phase.state().is_running()) else { return };
        let Some(mut call) = play.parts.get(index).map(|part| part.descriptor_request(within)) else { return };
        if sessions_expire { call.play_session_id.clear(); }
        play.jumps += 1;
        let id = play.jumps;
        play.jump = Some(Jump { id, target });
        self.ask_about(self.title(), move |api| api.descriptor(&call), move |c, answer| {
            if !matches!(c.terminal, Terminal::None) || !c.state().is_running() { return; }
            if c.play.as_mut().and_then(|play| play.jump.take_if(|jump| jump.id == id)).is_none() { return; }
            let is_valid = answer.as_ref().is_ok_and(|descriptor| descriptor.stream.is_valid());
            // It stays where it is, so that is the place to report again.
            if !is_valid && let Some(play) = &mut c.play { play.stays_in_part(); }
            match answer {
                Ok(descriptor) if is_valid => c.go_on_in_part(index, within, descriptor, sessions_expire),
                Ok(_) => log::warn!(target: "bloom.playback", "The server has no stream for part {}", index + 1),
                Err(error) => log::warn!(target: "bloom.playback", "Part {} cannot be opened: {}", index + 1, error.user_message),
            }
        });
    }

    fn go_on_in_part(&mut self, index: usize, within: PartPosition, descriptor: PlaybackDescriptor, sessions_expire: bool) {
        self.report_part_left();
        let Some(play) = &mut self.play else { return };
        // The sessions of the others are not kept alive.
        if sessions_expire { for part in &mut play.parts { part.is_deferred = true; } }
        let Some(part) = play.parts.get_mut(index) else { return };
        part.use_descriptor(descriptor);
        part.is_deferred = false;
        let start = (within.0 - part.timeline_offset()).max(0.0);
        lay_out(&mut play.parts);
        self.activate_part(index);
        if let Some(play) = &mut self.play {
            play.at = within;
            play.approach = Some(Approach::new(play.position(), None));
        }
        self.load_stream(start);
        if self.is_watching() { self.report_start(); }
    }

    // --- Another stream ---

    /// Asks for a stream with the tracks now selected. False when the server has no such thing.
    pub fn request_track_replan(&mut self) -> bool { self.request_replan(false, None) }

    /// `position` is `None` for wherever playback is.
    fn request_replan(&mut self, is_seek: bool, position: Option<PartPosition>) -> bool {
        if !self.api.can_replan() { return false; }
        let Some(play) = self.play.as_ref().filter(|play| !play.play_session_id().is_empty()) else { return false };
        let (audio, subtitle) = (play.audio(), play.subtitle());
        if let Some(running) = &self.replans.in_flight {
            let earlier = self.replans.queued.take();
            // A change of tracks also moves the stream, so both become one change of tracks.
            let mut queued = Queued { is_seek: is_seek && earlier.as_ref().is_none_or(|queued| queued.is_seek), position: None, audio: None, subtitle: None, is_there: false };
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
        let Some(part) = play.part() else { return false };
        let replan = PlaybackReplan {
            operation: if is_seek { PlaybackReplanOperation::SeekReanchor } else { PlaybackReplanOperation::TrackChange },
            audio_track_index: audio,
            subtitle_track_index: subtitle,
            subtitle_track_id: subtitle.and_then(|index| part.subtitle_track(index)).map(|track| track.track_id.clone()).unwrap_or_default(),
            position_ms: position.unwrap_or(play.at).ms().max(0),
        };
        let (item, session) = (part.item_id.clone(), part.descriptor.playback_session_id.clone());
        self.replans.in_flight = Some(InFlight { is_seek, audio, subtitle });
        self.ask_about(self.active_part(), move |api| api.replan(&item, &session, &replan), Self::replan_answered);
        true
    }

    fn replan_answered(&mut self, result: Result<PlaybackDescriptor, NetworkError>) {
        let Some(request) = self.replans.in_flight.take() else { return };
        let previous = (self.replans.previous_audio.take(), self.replans.previous_subtitle.take());
        match result {
            Ok(descriptor) if descriptor.stream.is_valid() && self.state().is_running() && self.state() != PlaybackState::Loading => {
                self.use_new_stream(descriptor, &request);
            }
            Err(error) => {
                log::warn!(target: "bloom.playback", "The server did not change the stream: {}", error.user_message);
                self.undo_replan(previous);
            }
            Ok(_) if self.state().is_running() && self.state() != PlaybackState::Loading => {
                log::warn!(target: "bloom.playback", "The server answered without a stream");
                self.undo_replan(previous);
            }
            Ok(_) => {
                self.replans.queued = None;
                self.forget_refused_seek();
                self.drop_held_picks();
            }
        }
    }

    fn undo_replan(&mut self, (audio, subtitle): (Option<Option<i32>>, Option<Option<i32>>)) {
        if let Some(audio) = audio.filter(|&audio| audio != self.audio_track()) {
            if let Some(part) = self.part_mut() { part.audio = audio; }
            self.update_audio_plan();
            if self.mpv.is_running() { self.apply_audio_plan(); }
            self.undo_pick(TrackKind::Audio, audio);
        }
        if let Some(subtitle) = subtitle.filter(|&subtitle| subtitle != self.subtitle_track()) {
            if let Some(part) = self.part_mut() { part.subtitle = subtitle; }
            self.undo_pick(TrackKind::Subtitle, subtitle);
        }
        self.check_pending_download();
        // This stream stays, and is where the viewer wants it.
        self.replans.queued.take_if(|queued| queued.is_seek && queued.is_there);
        self.forget_refused_seek();
        self.send_queued_replan(self.play.as_ref().map_or_else(PartPosition::default, |play| play.at));
        self.release_held_picks();
    }

    /// The server gave no stream for the last seek, unless the next request still asks for it.
    fn forget_refused_seek(&mut self) {
        if self.replans.queued.as_ref().is_some_and(|queued| queued.position.is_some()) { return; }
        if let Some(play) = &mut self.play { play.heading.take_if(|heading| heading.needs_stream); }
    }

    fn use_new_stream(&mut self, descriptor: PlaybackDescriptor, request: &InFlight) {
        let start_ms = descriptor.start_position_ms;
        let Some(part) = self.part_mut() else { return };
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
        let start = part.player_start().max(0.0);
        let still_asked = self.replans.queued.as_ref().is_some_and(|queued| queued.position.is_some());
        if let Some(play) = &mut self.play {
            // What was read of the old stream says nothing about this one.
            play.cache_end = 0.0;
            // Also a seek mpv made in the old stream now waits for one that has the place.
            if let Some(heading) = &mut play.heading { heading.needs_stream = still_asked; }
        }
        // mpv drops every subtitle file with the old stream; they are added again with the new.
        self.clear_external_subtitles(true);
        self.subtitles.pending_externals.clear();
        self.update_preview_stream();
        self.plan_for_new_track();
        self.apply_audio_plan();
        self.load_stream(start);
        self.undo_ungranted_picks(request.audio, request.subtitle);
        self.check_pending_download();
        // The new stream has no position yet: it starts here.
        self.send_queued_replan(PartPosition::from_ms(start_ms));
        self.release_held_picks();
    }

    /// Has mpv play the active part's stream instead of the file it has, from a second of the
    /// stream's own clock.
    fn load_stream(&mut self, start: f64) {
        if let Some(reload) = &mut self.replans.reload { return reload.then = Then::Load(start); }
        let Some(play) = &mut self.play else { return };
        let Some((stream, url)) = play.part().and_then(|part| Some((part.descriptor.stream.clone(), part.descriptor.stream.url.as_ref()?.to_string()))) else { return };
        // The old credentials must not reach another server. Embedded mpv takes lists only entry
        // by entry.
        self.mpv.command(&["change-list", "http-header-fields", "clr", ""]);
        for (name, value) in stream.headers.iter() { self.mpv.command(&["change-list", "http-header-fields", "append", &format!("{name}: {value}")]); }
        if stream.seek_requires_reanchor { self.mpv.command(&["change-list", "demuxer-lavf-o", "append", "live_start_index=0"]); }
        self.replans.reload = Some(Reload::default());
        // mpv's playlist now holds only the active part; the later ones come back once it loaded.
        play.playlist_offset = play.active;
        self.mpv.send(vec![json!("loadfile"), json!(url), json!("replace"), json!(-1), json!(format!("start={start:.3}"))]);
        play.url = url;
    }

    fn send_queued_replan(&mut self, position: PartPosition) {
        let Some(queued) = self.replans.queued.take() else { return };
        let position = Some(queued.position.unwrap_or(position));
        if queued.audio.is_none() && queued.subtitle.is_none() {
            // The new stream may hold every place.
            if let Some(to) = queued.position.filter(|_| self.part().is_some_and(|part| !part.descriptor.stream.seek_requires_reanchor)) {
                let needs_stream = self.seek_to_source(to.0);
                if let Some(heading) = self.play.as_mut().and_then(|play| play.heading.as_mut()) { heading.needs_stream = needs_stream; }
                return;
            }
            self.request_replan(queued.is_seek, position);
            return;
        }
        // A refusal goes back to what the stream carries now.
        let granted = (self.audio_track(), self.subtitle_track());
        if let Some(part) = self.part_mut() {
            if let Some(audio) = queued.audio { part.audio = audio; }
            if let Some(subtitle) = queued.subtitle { part.subtitle = subtitle; }
        }
        if !self.request_replan(queued.is_seek, position) {
            if let Some(part) = self.part_mut() { (part.audio, part.subtitle) = granted; }
            if queued.audio.is_some() { self.undo_pick(TrackKind::Audio, granted.0); }
            if queued.subtitle.is_some() { self.undo_pick(TrackKind::Subtitle, granted.1); }
            return;
        }
        (self.replans.previous_audio, self.replans.previous_subtitle) = (Some(granted.0), Some(granted.1));
        // A refused change before this one may have undone the choice, which holds again.
        if queued.audio.is_some() { self.save_pick(TrackKind::Audio, self.audio_track(), granted.0, true); }
        if let Some(subtitle) = queued.subtitle.filter(|index| index.is_none_or(|index| index >= 0)) {
            self.save_pick(TrackKind::Subtitle, subtitle, granted.1, true);
        }
    }

    /// mpv opened a file. Only one that replaced another needs anything.
    pub fn replaced_file_loaded(&mut self) {
        let Some(reload) = self.replans.reload.take() else { return };
        if let Then::Load(start) = reload.then { return self.load_stream(start); }
        self.select_tracks();
        self.queue_external_subtitles();
        self.apply_subtitle_delay();
        let Some(play) = &mut self.play else { return };
        play.report_on_next_position = true;
        self.mpv.append(&play.later_urls());
        if let Then::Seek(target) = reload.then { self.mpv.send(vec![json!("seek"), json!(target), json!("absolute")]); }
    }
}

impl Play {
    /// Another part cannot be opened, so playback is not on its way there any more.
    fn stays_in_part(&mut self) {
        let target = self.approach.as_ref().map(|approach| approach.target);
        if target.is_some_and(|target| self.find(target).0 != self.active) { self.approach = None; }
    }

    /// The viewer goes somewhere: what was asked for before does not matter any more.
    /// `waits` when mpv has no file to do it in yet.
    fn goes_to(&mut self, target: TitlePosition, waits: bool) {
        self.heads_for(target, false);
        if waits {
            self.at = PartPosition(target.0).moved(-self.part_offset());
            self.approach = Some(Approach::new(target, None));
        } else if self.approach.is_some() { self.approach = Some(Approach::new(target, Some(self.position()))); }
    }

    fn heads_for(&mut self, target: TitlePosition, needs_stream: bool) {
        self.jump = None;
        self.heading = Some(Heading::new(target, self.position(), needs_stream));
        self.report_on_next_position = true;
    }
}
