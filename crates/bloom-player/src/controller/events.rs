//! The state machine, and what mpv reports.

use bloom_mpv::{BackendEvent, DiagnosticStage, EndFileReason, ErrorKind, redact_network_text};
use bloom_policy::diagnostics::PlaybackDiagnostics;
use bloom_policy::dolby_vision::DolbyVisionSource;
use bloom_policy::sleep_timer::SleepTimer;
use bloom_policy::tracks::TrackKind;

use super::launch::REMOTE_MOUNT_CACHE_SECONDS;
use super::terminal::Ending;
use super::{BUFFERING_TIMEOUT, Controller, LOADING_TIMEOUT, MAX_VOLUME, REMOTE_MOUNT_TIMEOUT};
use crate::state::{PlaybackState as S, PlayerEvent};

pub(crate) const LOADING_TIMED_OUT: &str = "Loading timed out. Please check your connection and try again.";
pub(crate) const BUFFERING_TIMED_OUT: &str = "Buffering timed out. Network may be too slow.";
pub(crate) const INTERRUPTED: &str = "Playback stream interrupted. Attempting to recover...";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Play,
    LoadComplete,
    BufferComplete,
    BufferStart,
    Pause,
    Resume,
    Stop,
    PlaybackEnd,
    ErrorOccurred,
    Recover,
}

fn next_state(state: S, event: Event) -> Option<S> {
    use Event as E;
    Some(match (state, event) {
        (S::Idle | S::Error | S::Paused, E::Play) => S::Loading,
        (S::Loading, E::LoadComplete) | (S::Playing, E::BufferStart) => S::Buffering,
        (S::Buffering, E::BufferComplete) | (S::Paused, E::Resume) => S::Playing,
        (S::Buffering | S::Playing, E::Pause) => S::Paused,
        (S::Error, E::Recover | E::Stop) => S::Idle,
        (S::Loading | S::Buffering | S::Playing | S::Paused, E::Stop | E::PlaybackEnd) => S::Idle,
        (S::Idle | S::Loading | S::Buffering | S::Playing | S::Paused, E::ErrorOccurred) => S::Error,
        _ => return None,
    })
}

impl Controller {
    pub fn process(&mut self, event: Event) -> bool {
        let Some(state) = next_state(self.state, event) else {
            log::debug!(target: "bloom.playback", "{event:?} means nothing while {}", self.state.as_str());
            return false;
        };
        match self.state {
            S::Loading => self.loading_timer = None,
            S::Buffering => self.buffering_timer = None,
            S::Playing | S::Paused => self.reports.timer = None,
            S::Error => {
                self.error.clear();
                self.error_is_recoverable = false;
                self.cancel_recovery();
            }
            S::Idle => {}
        }
        log::info!(target: "bloom.playback", "Playback: {} -> {}", self.state.as_str(), state.as_str());
        self.state = state;
        self.update_sleep_tick();
        self.update_preview_suspension();
        match state {
            S::Idle => self.enter_idle(),
            S::Loading => self.enter_loading(),
            S::Buffering => self.enter_buffering(),
            S::Playing => self.enter_playing(),
            S::Paused => {
                self.start_progress_timer();
                self.report_paused();
            }
            S::Error => self.enter_error(),
        }
        true
    }

    fn enter_loading(&mut self) {
        let remote = self.uses_remote_mount_buffering();
        self.loading_timer = Some(self.after(if remote { REMOTE_MOUNT_TIMEOUT } else { LOADING_TIMEOUT }, |c| {
            c.fail_playback(LOADING_TIMED_OUT.to_owned(), true);
        }));
        self.play.reported_start = false;
        self.play.waits_for_position = true;
        // mpv picks tracks by itself while it opens the file.
        self.play.applying_initial_tracks = true;
        self.buffering_percent = 0;
        if !self.play.url.is_empty() { self.start_playback(); }
    }

    fn enter_buffering(&mut self) {
        self.buffering_since = self.timers.now();
        self.arm_buffering_timeout();
        let (audio, subtitle) = (self.mpv_audio_track(), self.play.subtitle());
        if let Some(track) = audio { self.set_mpv("aid", track); }
        match subtitle {
            None => self.set_mpv("sid", "no"),
            Some(_) => {
                if let Some(track) = self.play.part().and_then(|part| part.mpv_track(TrackKind::Subtitle, subtitle)) { self.set_mpv("sid", track); }
            }
        }
        if let Some(target) = self.play.queued_seek.take() { self.seek_to_source(target); }
        let delay = self.config.audio_delay();
        if delay != 0 { self.set_mpv("audio-delay", f64::from(delay) / 1000.0); }
        self.apply_subtitle_delay();
        self.set_mpv("volume", self.volume);
        self.set_mpv("mute", self.muted);
    }

    fn arm_buffering_timeout(&mut self) {
        let timeout = if self.play.waits_for_initial_cache { REMOTE_MOUNT_TIMEOUT } else { BUFFERING_TIMEOUT };
        self.buffering_timer = Some(self.after(timeout, |c| {
            if c.play.waits_for_initial_cache {
                // Whatever arrived until now has to do.
                return c.finish_initial_cache();
            }
            c.fail_playback(BUFFERING_TIMED_OUT.to_owned(), true);
        }));
    }

    fn enter_playing(&mut self) {
        // From here on, a track change in mpv is the viewer's.
        self.play.applying_initial_tracks = false;
        self.apply_pending_external_subtitles();
        self.request_deferred_part();
        self.save_carried_preferences();
        if !self.play.reported_start && !self.play.item_id.is_empty() {
            self.report_start();
            self.play.reported_start = true;
        }
        self.start_progress_timer();
        self.buffering_percent = 100;
    }

    fn enter_error(&mut self) {
        self.loading_timer = None;
        self.buffering_timer = None;
        self.reports.timer = None;
        self.clear_pending_autoplay();
        self.next.clear_prefetch();
        self.subtitles.pending_externals.clear();
        if self.recovery.context.is_some() { self.begin_recovery(); } else { self.announce_error(); }
    }

    /// Ends the running playback with an error.
    pub fn fail_playback(&mut self, message: String, recoverable: bool) {
        log::warn!(target: "bloom.playback", "Playback failed: {message}");
        self.error_is_recoverable = recoverable;
        self.error = message;
        self.request_ending(Ending::Error);
    }

    pub fn announce_error(&self) {
        self.emit(PlayerEvent::Error { message: self.error.clone(), can_retry: self.can_retry() });
    }

    // --- What mpv reports ---

    pub fn backend_event(&mut self, event: BackendEvent) {
        // The title that mpv still plays was replaced already.
        if self.terminal.awaits_replacement_stop && !matches!(event, BackendEvent::Running(_)) { return; }
        match event {
            BackendEvent::Running(running) => self.backend_running_changed(running),
            BackendEvent::Error { kind, message } => self.backend_error(kind, &message),
            BackendEvent::Position(seconds) => self.position_changed(seconds),
            BackendEvent::Duration(seconds) => self.duration_changed(seconds),
            BackendEvent::Paused(paused) => self.pause_changed(paused),
            BackendEvent::PausedForCache(waiting) => {
                if !waiting && self.play.waits_for_initial_cache {
                    self.finish_initial_cache();
                } else if waiting && self.state == S::Playing {
                    self.process(Event::BufferStart);
                } else if !waiting && self.state == S::Buffering {
                    self.process(Event::BufferComplete);
                }
            }
            BackendEvent::PlaybackEnded { reason, detail } => self.playback_ended(reason, &detail),
            BackendEvent::FileLoaded => self.replaced_file_loaded(),
            BackendEvent::CacheEnd(seconds) => {
                self.play.cache_end = seconds;
                let waits = self.play.waits_for_initial_cache && matches!(self.state, S::Loading | S::Buffering);
                if waits && seconds >= REMOTE_MOUNT_CACHE_SECONDS { self.finish_initial_cache(); }
            }
            // Until playback runs mpv reports its own defaults.
            BackendEvent::Volume(volume) if !matches!(self.state, S::Loading | S::Buffering) => {
                let volume = volume.clamp(0, MAX_VOLUME);
                if std::mem::replace(&mut self.volume, volume) != volume { self.save_volume_soon(); }
            }
            BackendEvent::Muted(muted) if !matches!(self.state, S::Loading | S::Buffering) => {
                if std::mem::replace(&mut self.muted, muted) != muted { self.save_volume_soon(); }
            }
            BackendEvent::Volume(_) | BackendEvent::Muted(_) => {}
            BackendEvent::AudioTrack(track) => self.mpv_audio_track_changed(track),
            BackendEvent::SubtitleTrack(track) => self.mpv_subtitle_track_changed(track),
            BackendEvent::AudioDevices(devices) => self.audio_devices_changed(devices),
            BackendEvent::PlaylistPosition(position) => self.playlist_position_changed(position),
            BackendEvent::ScriptMessage { name, args } => self.script_message(&name, &args),
            BackendEvent::RuntimeInfo => self.log_runtime(),
            BackendEvent::Diagnostics { stage: DiagnosticStage::Audio(tag), properties } => self.verify_audio(tag, &properties),
            BackendEvent::Diagnostics { stage, properties } => {
                let source = self.play.part().and_then(|part| DolbyVisionSource::of(&part.source));
                let diagnostics = PlaybackDiagnostics::read(&properties);
                log::info!(target: "bloom.playback", "Playback diagnostics [{stage:?}] backend={} {}", self.backend.name(), diagnostics.summary(source.as_ref()));
            }
        }
    }

    fn backend_running_changed(&mut self, running: bool) {
        if running && !self.play.append_urls.is_empty() { self.backend.append(&std::mem::take(&mut self.play.append_urls)); }
        if !running { self.mpv_runs = false; }
        self.update_audio_status();
        if running { return; }
        if self.replacing_backend { return self.replace_backend_later(); }
        if self.terminal.awaits_replacement_stop { return self.finish_replacement_stop(); }
        if self.terminal.is_active() { return self.finish_ending_later(); }
        // The viewer closed mpv's window.
        if self.state.is_running() { self.request_ending(Ending::Stop); }
    }

    fn backend_error(&mut self, kind: ErrorKind, message: &str) {
        if kind == ErrorKind::RenderUnavailable && self.replace_backend() { return; }
        self.play.waits_for_initial_cache = false;
        self.play_error(kind == ErrorKind::RecoverableStreamEnd || is_recoverable(message), message);
    }

    fn play_error(&mut self, recoverable: bool, message: &str) {
        let message = if recoverable { INTERRUPTED.to_owned() } else { message.to_owned() };
        self.fail_playback(message, recoverable);
    }

    fn position_changed(&mut self, seconds: f64) {
        // While a file is being replaced, the clock is the old one's.
        if self.replans.awaiting_reload { return; }
        let previous = self.play.position;
        self.play.part_position = seconds + self.play.part().map_or(0.0, super::Part::timeline_offset);
        self.request_deferred_part();
        self.play.position = self.play.part_offset() + self.play.part_position;
        if self.play.position_ms() >= self.play.resume_floor_ms { self.play.resume_floor_ms = 0; }
        if self.play.report_on_next_position && self.state.has_started() {
            self.report_progress_now();
            self.play.report_on_next_position = false;
        }
        self.update_skip_segments();
        if self.state == S::Loading && std::mem::take(&mut self.play.waits_for_position) {
            self.process(Event::LoadComplete);
            return;
        }
        if self.state == S::Buffering {
            // mpv answers, so it is not stuck.
            if self.buffering_timer.is_some() { self.arm_buffering_timeout(); }
            if self.play.position > previous + 0.5 {
                self.process(Event::BufferComplete);
            } else {
                let waited = (self.timers.now().saturating_sub(self.buffering_since)).as_millis() / 100;
                self.buffering_percent = u8::try_from(waited.min(99)).unwrap_or(99);
            }
        }
        self.prefetch_next_episode();
    }

    fn duration_changed(&mut self, seconds: f64) {
        let carries = self.play.part().is_none_or(super::Part::carries_source_tracks);
        // A server stream reports what it has produced so far; the plan knows the whole.
        if !carries && self.play.duration > 0.0 { return; }
        let all: i64 = self.play.parts.iter().map(|part| part.duration_ms).sum();
        self.play.duration = if self.play.parts.len() > 1 && all > 0 { all as f64 / 1000.0 } else { seconds };
    }

    fn pause_changed(&mut self, paused: bool) {
        if self.play.item_id.is_empty() { return; }
        // Bloom pauses by itself only for the sleep timer. Any other change is the viewer, and
        // the only input Bloom sees from the external mpv window.
        if paused && self.state == S::Playing {
            if !self.sleep.take_pause_request() { self.note_input(); }
            self.process(Event::Pause);
        } else if !paused && self.state == S::Paused {
            self.note_input();
            self.report_resumed();
            self.process(Event::Resume);
        }
    }

    fn playback_ended(&mut self, reason: EndFileReason, detail: &str) {
        // A file that could not be read is no natural end: it is not watched and nothing follows.
        if reason == EndFileReason::Error {
            self.replans.ignore_next_end = false;
            let message = if detail.is_empty() { "Playback failed.".to_owned() } else { format!("Playback failed: {}", redact_network_text(detail)) };
            self.play.waits_for_initial_cache = false;
            return self.play_error(is_recoverable(&message), &message);
        }
        // Replacing the stream ends the old file first.
        if std::mem::take(&mut self.replans.ignore_next_end) { return; }
        if self.play.active + 1 < self.play.parts.len() { return; }
        self.request_ending(Ending::Finished);
    }

    pub fn finish_initial_cache(&mut self) {
        if !std::mem::take(&mut self.play.waits_for_initial_cache) { return; }
        self.set_mpv("pause", false);
        if self.state == S::Buffering { self.process(Event::BufferComplete); }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions() {
        use Event as E;
        for (state, event, next) in [
            (S::Idle, E::Play, Some(S::Loading)),
            (S::Loading, E::LoadComplete, Some(S::Buffering)),
            (S::Loading, E::Pause, None),
            (S::Buffering, E::Pause, Some(S::Paused)),
            (S::Playing, E::BufferStart, Some(S::Buffering)),
            (S::Paused, E::Play, Some(S::Loading)),
            (S::Playing, E::Play, None),
            (S::Error, E::ErrorOccurred, None),
            (S::Error, E::Recover, Some(S::Idle)),
            (S::Error, E::PlaybackEnd, None),
            (S::Idle, E::Stop, None),
        ] {
            assert_eq!(next_state(state, event), next, "{state:?} {event:?}");
        }
    }
}
