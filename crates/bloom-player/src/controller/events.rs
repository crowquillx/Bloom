//! Going from one phase to the next, and what mpv reports.

use bloom_mpv::{BackendEvent, DiagnosticStage, EndFileReason, ErrorKind, redact_network_text};
use bloom_policy::diagnostics::PlaybackDiagnostics;
use bloom_policy::dolby_vision::DolbyVisionSource;
use bloom_policy::sleep_timer::SleepTimer;
use bloom_policy::tracks::TrackKind;

use super::launch::REMOTE_MOUNT_CACHE_SECONDS;
use super::phase::{Event, Failure, Phase, next_state};
use super::position::{PartPosition, TitlePosition};
use super::recovery::KEEPS_FAILING;
use super::terminal::{Ending, Terminal};
use super::title::{Approach, Part};
use super::{BUFFERING_TIMEOUT, Controller, LOADING_TIMEOUT, REMOTE_MOUNT_TIMEOUT, Timer};
use crate::state::{PlaybackState as S, PlayerEvent};

pub(crate) const LOADING_TIMED_OUT: &str = "Loading timed out. Please check your connection and try again.";
pub(crate) const BUFFERING_TIMED_OUT: &str = "Buffering timed out. Network may be too slow.";
pub(crate) const INTERRUPTED: &str = "Playback stream interrupted. Attempting to recover...";

impl Controller {
    pub fn process(&mut self, event: Event) -> bool { self.process_with(event, Failure::default()) }

    /// `failure` matters only when the event is an error.
    pub fn process_with(&mut self, event: Event, failure: Failure) -> bool {
        let (from, to) = (self.state(), next_state(self.state(), event));
        let Some(to) = to else {
            log::debug!(target: "bloom.playback", "{event:?} means nothing while {}", from.as_str());
            return false;
        };
        if from == S::Error { self.cancel_recovery(); }
        // The queue goes with the phase; that the title is on its way there does not.
        if let (Phase::Loading { queued_seek: Some(target), .. }, Some(play)) = (&self.phase, &mut self.play) { play.approach = Some(Approach::new(*target, Some(play.position()))); }
        log::info!(target: "bloom.playback", "Playback: {} -> {}", from.as_str(), to.as_str());
        self.phase = match to {
            S::Idle => Phase::Idle,
            S::Loading => Phase::Loading { _timeout: self.loading_timeout(), queued_seek: None },
            S::Buffering => Phase::Buffering { timeout: self.buffering_timeout(), since: self.timers.now(), percent: 0 },
            S::Playing => Phase::Playing { reports: self.next_report() },
            S::Paused => Phase::Paused { reports: self.next_report(), silent_ticks: 0 },
            S::Error => Phase::Error(failure),
        };
        self.update_sleep_tick();
        self.update_preview_suspension();
        match to {
            // Not a real idle: the display stays as it is for the next title.
            S::Idle if event == Event::Replace => self.forget_title(),
            S::Idle => self.enter_idle(),
            S::Loading => self.start_playback(),
            S::Buffering => {}
            S::Playing => self.enter_playing(),
            S::Paused => self.report_paused(),
            S::Error => self.enter_error(),
        }
        true
    }

    fn loading_timeout(&self) -> Timer {
        self.after(if self.uses_remote_mount_buffering() { REMOTE_MOUNT_TIMEOUT } else { LOADING_TIMEOUT }, |c| c.fail_playback(LOADING_TIMED_OUT.to_owned(), true))
    }

    fn buffering_timeout(&self) -> Timer {
        if self.play.as_ref().is_some_and(|play| play.waits_for_initial_cache) {
            // Whatever arrived until then has to do.
            return self.after(REMOTE_MOUNT_TIMEOUT, Self::finish_initial_cache);
        }
        self.after(BUFFERING_TIMEOUT, |c| c.fail_playback(BUFFERING_TIMED_OUT.to_owned(), true))
    }

    /// mpv opened the file and takes commands from now on.
    fn file_opened(&mut self) {
        let Phase::Loading { queued_seek: seek, .. } = self.phase else { return };
        self.process(Event::LoadComplete);
        self.select_tracks();
        // Not before mpv opened the first part: one that hears of the next earlier starts with it.
        if let Some(play) = &self.play { self.mpv.append(&play.later_urls()); }
        if let Some(target) = seek { self.seek(target); }
        let delay = self.config.audio_delay();
        if delay != 0 { self.mpv.set("audio-delay", f64::from(delay) / 1000.0); }
        self.apply_subtitle_delay();
        self.apply_volume();
        // Paused from the start: by a profile, or by the viewer while it opened.
        if self.play.as_ref().is_some_and(|play| play.is_paused && !play.waits_for_initial_cache) { self.enter_pause(); }
    }

    /// Tells mpv which of the open file's tracks to play.
    pub fn select_tracks(&self) {
        let Some(play) = &self.play else { return };
        if let Some(track) = self.mpv_audio_track() { self.mpv.set("aid", track); }
        match play.subtitle() {
            None => self.mpv.set("sid", "no"),
            index => if let Some(track) = play.part().and_then(|part| part.mpv_track(TrackKind::Subtitle, index)) { self.mpv.set("sid", track); }
        }
    }

    fn enter_playing(&mut self) {
        let Some(play) = &mut self.play else { return };
        // From here on, a track change in mpv is the viewer's.
        let is_first = !std::mem::replace(&mut play.has_begun, true);
        self.apply_pending_external_subtitles();
        self.request_deferred_part();
        if is_first {
            self.save_carried_preferences();
            self.report_start();
        }
    }

    fn enter_error(&mut self) {
        self.clear_pending_autoplay();
        self.next.clear_prefetch();
        self.subtitles.pending_externals.clear();
        if self.recovery.context.is_some() { return self.begin_recovery(); }
        if self.recovery.gave_up() && matches!(&self.phase, Phase::Error(failure) if failure.is_recoverable) { self.phase.set_error(KEEPS_FAILING); }
        self.announce_error();
    }

    /// Ends the running playback with an error.
    pub fn fail_playback(&mut self, message: String, is_recoverable: bool) {
        log::warn!(target: "bloom.playback", "Playback failed: {message}");
        self.request_ending(Ending::Error(Failure { message, is_recoverable }));
    }

    pub fn announce_error(&self) {
        self.emit(PlayerEvent::Error { message: self.phase.error().to_owned(), can_retry: self.can_retry() });
    }

    // --- What mpv reports ---

    pub fn backend_event(&mut self, event: BackendEvent) {
        // The title that mpv still plays was replaced already.
        if matches!(self.terminal, Terminal::MakingRoom(_)) && !matches!(event, BackendEvent::Running(_)) { return; }
        match event {
            BackendEvent::Running(running) => self.backend_running_changed(running),
            BackendEvent::Error { kind, message } => self.backend_error(kind, &message),
            BackendEvent::Position(seconds) => self.position_changed(seconds),
            BackendEvent::Duration(seconds) => self.duration_changed(seconds),
            BackendEvent::Paused(paused) => self.pause_changed(paused),
            BackendEvent::PausedForCache(waiting) => self.starved_changed(waiting),
            BackendEvent::PlaybackEnded { reason, detail } => self.playback_ended(reason, &detail),
            BackendEvent::FileLoaded => self.replaced_file_loaded(),
            BackendEvent::CacheEnd(seconds) => {
                // Still about the file that is being replaced.
                if self.replans.is_reloading() { return; }
                let Some(play) = &mut self.play else { return };
                play.cache_end = seconds;
                if seconds >= REMOTE_MOUNT_CACHE_SECONDS { self.finish_initial_cache(); }
            }
            BackendEvent::Volume(volume) => self.mpv_volume_changed(volume),
            BackendEvent::Muted(muted) => self.mpv_mute_changed(muted),
            BackendEvent::AudioTrack(track) => self.mpv_audio_track_changed(track),
            BackendEvent::SubtitleTrack(track) => self.mpv_subtitle_track_changed(track),
            BackendEvent::AudioDevices(devices) => self.audio_devices_changed(devices),
            BackendEvent::PlaylistPosition(position) => self.playlist_position_changed(position),
            BackendEvent::ScriptMessage { name, args } => self.script_message(&name, &args),
            BackendEvent::RuntimeInfo => self.log_runtime(),
            BackendEvent::Diagnostics { stage: DiagnosticStage::Audio(tag), properties } => self.verify_audio(tag, &properties),
            BackendEvent::Diagnostics { stage, properties } => {
                let source = self.play.as_ref().and_then(|play| play.part()).and_then(|part| DolbyVisionSource::of(&part.source));
                let diagnostics = PlaybackDiagnostics::read(&properties);
                log::info!(target: "bloom.playback", "Playback diagnostics [{stage:?}] backend={} {}", self.mpv.name(), diagnostics.summary(source.as_ref()));
            }
        }
    }

    fn backend_running_changed(&mut self, running: bool) {
        self.mpv.runs = running;
        self.update_audio_status();
        if running { return; }
        if self.mpv.is_being_swapped() { return self.swap_backend_later(); }
        match std::mem::take(&mut self.terminal) {
            Terminal::MakingRoom(next) => self.make_room_for(next),
            ending @ Terminal::Ending(_) => {
                self.terminal = ending;
                self.finish_ending_later();
            }
            // The viewer closed mpv's window.
            Terminal::None => if self.state().is_running() { self.request_ending(Ending::Stop); }
        }
    }

    fn backend_error(&mut self, kind: ErrorKind, message: &str) {
        if kind == ErrorKind::RenderUnavailable && self.swap_backend() { return; }
        self.play_error(kind == ErrorKind::RecoverableStreamEnd || is_recoverable(message), message);
    }

    fn play_error(&mut self, recoverable: bool, message: &str) {
        if let Some(play) = &mut self.play { play.waits_for_initial_cache = false; }
        let message = if recoverable { INTERRUPTED.to_owned() } else { message.to_owned() };
        self.fail_playback(message, recoverable);
    }

    fn position_changed(&mut self, seconds: f64) {
        // While a file is being replaced, the clock is the old one's.
        if self.replans.is_reloading() { return; }
        let is_playing = self.state() == S::Playing;
        let Some(play) = &mut self.play else { return };
        let before = play.at;
        play.moved_to(PartPosition(seconds + play.part().map_or(0.0, Part::timeline_offset)));
        let advanced = play.at.0 - before.0;
        if play.position().ms() >= play.resume_floor_ms { play.resume_floor_ms = 0; }
        if is_playing { self.recovery.played(advanced); }
        self.request_deferred_part();
        if self.state().has_started() && self.play.as_mut().is_some_and(|play| std::mem::take(&mut play.report_on_next_position)) { self.report_progress_now(); }
        self.update_skip_segments();
        if self.state() == S::Loading { return self.file_opened(); }
        if self.state() == S::Buffering {
            // A jump shows a picture. When mpv said it lacks data it also says when it has some.
            let is_waiting = self.play.as_ref().is_some_and(|play| play.is_starved || play.waits_for_initial_cache);
            if advanced > 0.5 && !is_waiting { self.process(Event::BufferComplete); } else { self.still_buffering(); }
        }
        self.prefetch_next_episode();
    }

    /// mpv answers, so it is not stuck.
    fn still_buffering(&mut self) {
        let (now, fresh) = (self.timers.now(), self.buffering_timeout());
        let Phase::Buffering { timeout, since, percent } = &mut self.phase else { return };
        *timeout = fresh;
        *percent = u8::try_from((now.saturating_sub(*since).as_millis() / 100).min(99)).unwrap_or(99);
    }

    fn duration_changed(&mut self, seconds: f64) {
        let Some(play) = &mut self.play else { return };
        let carries = play.part().is_none_or(Part::carries_source_tracks);
        // A server stream reports what it has produced so far; the plan knows the whole.
        if !carries && play.duration > 0.0 { return; }
        let all: i64 = play.parts.iter().map(|part| part.duration_ms).sum();
        play.duration = if play.parts.len() > 1 && all > 0 { TitlePosition::from_ms(all).0 } else { seconds };
    }

    // mpv stands still for two reasons that know nothing of each other: somebody paused it, or
    // it has no data. Paused is paused, whatever the cache does; it shows as waiting for data
    // only once it goes on.

    fn pause_changed(&mut self, paused: bool) {
        let Some(play) = &mut self.play else { return };
        play.is_paused = paused;
        // Bloom's own pause, until enough was read. While the file opens, it counts once it did.
        if play.waits_for_initial_cache || self.state() == S::Loading { return; }
        // Bloom pauses by itself only for the sleep timer. Any other change is the viewer, and
        // the only input Bloom sees from the external mpv window.
        if paused && matches!(self.state(), S::Playing | S::Buffering) {
            if !self.sleep.take_pause_request() { self.note_input(); }
            self.enter_pause();
        } else if !paused && self.state() == S::Paused {
            self.note_input();
            self.report_resumed();
            self.process(Event::Resume);
            if self.play.as_ref().is_some_and(|play| play.is_starved) { self.process(Event::BufferStart); }
        }
    }

    fn enter_pause(&mut self) {
        // The first picture is there, though it stands still.
        if self.state() == S::Buffering && !self.is_watching() { self.process(Event::BufferComplete); }
        self.process(Event::Pause);
    }

    /// mpv ran out of data, or has enough again.
    fn starved_changed(&mut self, starved: bool) {
        let Some(play) = &mut self.play else { return };
        play.is_starved = starved;
        if !starved && play.waits_for_initial_cache { return self.finish_initial_cache(); }
        match (starved, self.state()) {
            (true, S::Playing) => { self.process(Event::BufferStart); }
            (false, S::Buffering) => { self.process(Event::BufferComplete); }
            _ => {}
        }
    }

    fn playback_ended(&mut self, reason: EndFileReason, detail: &str) {
        // A file that could not be read is no natural end: it is not watched and nothing follows.
        if reason == EndFileReason::Error {
            let message = if detail.is_empty() { "Playback failed.".to_owned() } else { format!("Playback failed: {}", redact_network_text(detail)) };
            return self.play_error(is_recoverable(&message), &message);
        }
        // Replacing the stream ends the old file first.
        if self.replans.old_file_ended() { return; }
        if self.play.as_ref().is_some_and(|play| play.active + 1 < play.parts.len()) { return; }
        self.request_ending(Ending::Finished);
    }

    fn finish_initial_cache(&mut self) {
        let Some(play) = self.play.as_mut().filter(|play| play.waits_for_initial_cache) else { return };
        (play.waits_for_initial_cache, play.is_paused, play.is_starved) = (false, false, false);
        self.mpv.set("pause", false);
        if self.state() == S::Buffering { self.process(Event::BufferComplete); }
    }

    fn script_message(&mut self, name: &str, args: &[String]) {
        // Bloom's messages come from key bindings in mpv's window; other scripts talk among
        // themselves and are no sign of a viewer.
        if name.starts_with("bloom-") { self.note_input(); }
        let argument = args.first().map(|argument| argument.trim().to_lowercase()).unwrap_or_default();
        match name {
            "bloom-skip-intro" => self.skip_intro(),
            "bloom-skip-outro" => self.skip_outro(),
            "bloom-next-item" => self.skip_to_next_episode(),
            "bloom-sleep-timer" if self.is_active() => match argument.as_str() {
                "" => self.cycle_sleep_timer(),
                "off" => self.set_sleep_timer(SleepTimer::Off),
                "end" => self.set_sleep_timer(SleepTimer::EndOfItem),
                minutes => {
                    let choice = minutes.parse().map(SleepTimer::Minutes).ok().filter(|choice| SleepTimer::CHOICES.contains(choice));
                    if let Some(choice) = choice { self.set_sleep_timer(choice); }
                }
            },
            "bloom-subtitle-size" => match argument.as_str() {
                "" | "+" => self.adjust_subtitle_size(1),
                "-" => self.adjust_subtitle_size(-1),
                "reset" => self.reset_subtitle_size(),
                _ => {}
            },
            _ => {}
        }
    }
}

/// Whether the connection broke, so that trying again makes sense.
fn is_recoverable(message: &str) -> bool {
    let message = message.to_lowercase();
    ["stream ends prematurely", "http error 5", "i/o error", "io error"].iter().any(|sign| message.contains(sign))
}
