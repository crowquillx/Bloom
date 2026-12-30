//! The audio output: its plan, checking what mpv really opened, and falling back.

use std::sync::Arc;
use std::time::Duration;

use bloom_config::Setting;
use bloom_models::AudioOutputPlan;
use bloom_mpv::audio::{AudioOutputEvent, AudioSettings};
use bloom_mpv::Properties;
use bloom_policy::audio::{
    AudioDevice, AudioDeviceOption, AudioFallback, AudioFallbacks, AudioVerification, mpv_options, next_fallback, plan_with_fallbacks,
    selected_source, verify,
};
use bloom_policy::tracks::TrackKind;

use super::{Controller, Lane, Timer};
use crate::state::{AudioOutputStatus, PlayerEvent};

/// Unplugging one device makes several events.
const RELOAD_DELAY: Duration = Duration::from_millis(500);
const VERIFY_INTERVAL: Duration = Duration::from_secs(3);
/// A failed open shows sooner than the regular check would find it.
const VERIFY_AFTER_REOPEN: Duration = Duration::from_millis(1200);
const REOPEN_SETTLES: Duration = Duration::from_millis(500);
const RETRY_INTERVAL: Duration = Duration::from_secs(5);
const NOTICE_MS: u32 = 4000;
const AUTO: &str = "auto";

#[derive(Default)]
pub(crate) struct AudioRun {
    pub plan: AudioOutputPlan,
    pub status: Arc<AudioOutputStatus>,
    pub options: Arc<Vec<AudioDeviceOption>>,
    /// The endpoint the plan was made for.
    endpoint: String,
    /// Counts plans, so a check of an earlier one is ignored.
    generation: u64,
    used: AudioFallbacks,
    devices: Vec<AudioDevice>,
    /// mpv's first list only says what is there; the start options took care of it already.
    knows_devices: bool,
    reload_must_reopen: bool,
    reload_timer: Option<Timer>,
    refresh_timer: Option<Timer>,
    verify_timer: Option<Timer>,
    reopen_check: Option<Timer>,
    /// Closing and opening the decoder makes mpv report other tracks for a moment.
    reopening: Option<Timer>,
    retry_after: Duration,
    /// The missing device the viewer was told about.
    told_missing: String,
    actual: AudioVerification,
    driver: String,
}

impl Controller {
    /// A new playback tries exclusive mode, encoded output and every device again.
    pub fn start_audio_run(&mut self) {
        self.audio.used = AudioFallbacks::default();
        self.audio.told_missing.clear();
        self.audio.knows_devices = false;
        self.audio.reload_timer = None;
        self.audio_output.clear_device_failures();
        self.update_audio_plan();
        self.schedule_audio_check();
    }

    pub fn end_audio_run(&mut self) {
        self.audio.generation += 1;
        self.audio.reopening = None;
        self.audio.reopen_check = None;
        self.audio.verify_timer = None;
        self.audio.actual = AudioVerification::default();
        self.audio.driver.clear();
        self.audio_output.set_endpoint_held(false);
        self.update_audio_status();
    }

    fn audio_plan(&self) -> AudioOutputPlan {
        let source = self.part().map(|part| {
            let id = part.audio.map(|index| index.to_string());
            let described = part.descriptor.audio_tracks.iter().find(|track| Some(&track.track_id) == id.as_ref());
            described.map_or_else(|| selected_source(&part.source, part.audio), |track| track.audio.clone())
        });
        plan_with_fallbacks(&source.unwrap_or_default(), &self.audio_output.capabilities(), &self.config.audio_preferences(), self.audio.used)
    }

    pub fn update_audio_plan(&mut self) {
        self.audio.plan = self.audio_plan();
        self.audio.endpoint = self.audio_output.capabilities().endpoint_id;
        self.audio.reopening = None;
        self.audio.generation += 1;
        let plan = &self.audio.plan;
        log::info!(target: "bloom.playback", "Audio plan: {:?} on {}, encoded {:?}, channels {}, exclusive {}", plan.path, plan.device, plan.passthrough_codec, plan.mpv_channels, plan.exclusive_pcm);
        self.update_audio_status();
    }

    /// Another track plays: encoded output may work for it.
    pub fn plan_for_new_track(&mut self) {
        self.audio.used.pcm = false;
        self.update_audio_plan();
    }

    pub fn apply_audio_plan(&self) {
        for (option, value) in mpv_options(&self.audio.plan) { self.mpv.set(option, value); }
    }

    pub fn mpv_audio_track(&self) -> Option<i64> { self.part().and_then(|part| part.mpv_track(TrackKind::Audio, part.audio)) }

    pub fn audio_is_reopening(&self) -> bool { self.audio.reopening.is_some() }

    /// Opens the output again without touching the stream or its server session.
    fn reopen_audio(&mut self) {
        self.audio.reload_timer = None;
        self.audio.reload_must_reopen = false;
        if !self.mpv.is_running() { return; }
        log::info!(target: "bloom.playback", "Opening the audio output again");
        self.update_audio_plan();
        self.apply_audio_plan();
        self.audio.reopening = Some(self.after(REOPEN_SETTLES, |c| c.audio.reopening = None));
        self.audio.reopen_check = Some(self.after(VERIFY_AFTER_REOPEN, Self::request_audio_check));
        if let Some(track) = self.mpv_audio_track() {
            self.mpv.set("aid", "no");
            self.mpv.set("aid", track);
        }
        self.mpv.command(&["ao-reload"]);
    }

    fn reload_audio_soon(&mut self, must_reopen: bool) {
        self.audio.reload_must_reopen |= must_reopen;
        self.audio.reload_timer = Some(self.after(RELOAD_DELAY, |c| {
            let must = std::mem::take(&mut c.audio.reload_must_reopen);
            let (old, new) = (&c.audio.plan, c.audio_plan());
            let same = (&old.device, old.path, &old.passthrough_codec, &old.mpv_channels, old.exclusive_pcm)
                == (&new.device, new.path, &new.passthrough_codec, &new.mpv_channels, new.exclusive_pcm)
                && c.audio.endpoint == c.audio_output.capabilities().endpoint_id;
            // Sound is interrupted only when something really changed.
            if must || !same { c.reopen_audio(); }
        }));
    }

    // --- Checking what mpv opened ---

    fn schedule_audio_check(&mut self) {
        self.audio.verify_timer = Some(self.after(VERIFY_INTERVAL, |c| {
            c.request_audio_check();
            c.schedule_audio_check();
        }));
    }

    fn request_audio_check(&mut self) {
        if self.mpv.is_running() { self.mpv.backend().request_audio_diagnostics(self.audio.generation); }
    }

    /// One step down per check: encoded sound to PCM, exclusive to shared, a device to System
    /// Default, and then trying again every few seconds.
    pub fn verify_audio(&mut self, generation: u64, properties: &Properties) {
        if generation != self.audio.generation || !self.mpv.is_running() { return; }
        let actual = verify(&self.audio.plan, properties);
        let endpoint_available = self.audio_output.capabilities().endpoint_available;
        self.audio.driver = properties.get("current-ao").and_then(|value| value.as_str()).unwrap_or_default().to_owned();
        self.audio_output.set_running_driver(&self.audio.driver);
        self.audio_output.set_endpoint_held(actual.exclusive_active);
        let may_reopen = self.timers.now() >= self.audio.retry_after;
        let fallback = next_fallback(&self.audio.plan, &actual, self.audio.used, endpoint_available, may_reopen);
        // Asked every few seconds, so only what is new is worth a line.
        if self.audio.actual != actual { log::info!(target: "bloom.playback", "Audio output {:?} opened: {actual:?}", self.audio.driver); }
        if let Some(step) = &fallback { log::warn!(target: "bloom.playback", "The audio output did not open as planned, next: {step:?}"); }
        self.audio.actual = actual;
        self.update_audio_status();
        match fallback {
            None => {}
            Some(AudioFallback::Pcm) => {
                self.audio.used.pcm = true;
                self.reopen_audio();
            }
            Some(AudioFallback::SharedMode) => {
                self.audio.used.shared_mode = true;
                self.audio_notice("Exclusive mode is unavailable for this output. Using shared mode.".to_owned());
                self.reopen_audio();
            }
            Some(AudioFallback::SystemDefault) => {
                let failed = self.audio.plan.device.clone();
                self.audio_notice(format!("{} could not be opened. Using System Default.", self.device_label(&failed)));
                self.audio.told_missing = self.config.audio_output().device;
                // The device now resolves to System Default, and the change opens it.
                self.audio_output.mark_device_failed(&failed);
                self.reload_audio_soon(true);
            }
            Some(AudioFallback::Reopen) => {
                self.audio.retry_after = self.timers.now() + RETRY_INTERVAL;
                self.audio_output.refresh();
                self.reopen_audio();
            }
        }
    }

    // --- What changed ---

    pub fn audio_devices_changed(&mut self, devices: Vec<AudioDevice>) {
        let is_first = !std::mem::replace(&mut self.audio.knows_devices, true);
        if self.audio.devices == devices && !is_first { return; }
        self.audio.devices.clone_from(&devices);
        self.audio_output.set_devices(devices);
        self.update_audio_status();
        if is_first || !self.mpv.is_running() { return; }
        // A device that refused exclusive mode may accept it now.
        self.audio.used.shared_mode = false;
        self.reload_audio_soon(true);
    }

    pub fn audio_output_event(&mut self, event: AudioOutputEvent) {
        match event {
            AudioOutputEvent::CapabilitiesChanged => {
                self.audio.used.pcm = false;
                if self.mpv.is_running() { self.reload_audio_soon(false); }
                self.update_audio_status();
            }
            AudioOutputEvent::DevicesChanged => self.update_audio_status(),
            // A running mpv watches the devices itself.
            AudioOutputEvent::SystemOutputsChanged => {
                if self.mpv.is_running() { return; }
                self.audio.refresh_timer = Some(self.after(RELOAD_DELAY, |c| if !c.mpv.is_running() { c.mpv.backend().refresh_audio_devices(); }));
            }
        }
    }

    pub fn audio_setting_changed(&mut self, setting: &Setting) {
        self.apply_audio_settings();
        if *setting == Setting::AudioPassthrough {
            self.audio.used.pcm = false;
            if self.mpv.is_running() { self.reload_audio_soon(false); }
            return self.update_audio_status();
        }
        self.audio.used.shared_mode = false;
        if *setting == Setting::AudioOutputDevice { self.audio.told_missing.clear(); }
        self.update_audio_status();
        self.reopen_audio();
    }

    pub fn apply_audio_settings(&self) {
        let output = self.config.audio_output();
        self.audio_output.set_settings(AudioSettings { device: output.device, device_description: output.description, preferences: self.config.audio_preferences() });
    }

    /// Looks at the system's outputs before the first playback needs them.
    pub fn prepare_audio(&self) {
        let output = self.audio_output.clone();
        self.work(Lane::Server, move || output.prepare(), |c, ()| c.update_audio_status());
    }

    pub fn select_audio_output(&mut self, device: &str) {
        let device = if device.trim().is_empty() { AUTO } else { device.trim() };
        let saved = self.config.audio_output();
        let known = self.audio.devices.iter().find(|known| known.name == device).map(|known| known.description.clone());
        let description = known.filter(|text| !text.is_empty()).unwrap_or_else(|| if saved.device == device { saved.description.clone() } else { String::new() });
        if (saved.device.as_str(), &saved.description) != (device, &description) {
            // The setting's change opens it.
            return self.config.set_audio_output(device, &description);
        }
        // Choosing the same device again gives it another chance.
        self.audio.used.shared_mode = false;
        self.audio.told_missing.clear();
        self.audio_output.clear_device_failures();
        self.reopen_audio();
    }

    pub fn refresh_audio_outputs(&self) {
        self.audio_output.refresh();
        if !self.mpv.is_running() { self.mpv.backend().refresh_audio_devices(); }
    }

    // --- What the viewer sees ---

    fn device_label(&self, device: &str) -> String {
        if let Some(known) = self.audio.devices.iter().find(|known| known.name == device && !known.description.is_empty()) { return known.description.clone(); }
        let saved = self.config.audio_output();
        if saved.device == device && !saved.description.is_empty() { saved.description } else { device.to_owned() }
    }

    pub fn update_audio_status(&mut self) {
        let output = self.audio_output.device_resolution();
        let is_running = self.mpv.is_running();
        let label = |device: &str| if device == AUTO { String::new() } else { self.device_label(device) };
        let actual = &self.audio.actual;
        let status = AudioOutputStatus {
            preferred_description: label(&output.preferred),
            description: label(&output.device),
            preferred_available: output.preferred_available,
            rematched: output.rematched,
            using_fallback: output.preferred != output.device && !output.rematched,
            driver: self.audio_output.active_driver(),
            exclusive_supported: self.audio_output.capabilities().exclusive_mode_supported,
            exclusive_enabled: self.config.audio_exclusive_mode(),
            exclusive_requested: is_running && self.audio.plan.exclusive_pcm,
            exclusive_active: is_running && actual.exclusive_active,
            exclusive_fallback: is_running && self.audio.used.shared_mode,
            output_open: is_running && actual.is_observable && !actual.is_null_output,
            current_ao: if is_running { self.audio.driver.clone() } else { String::new() },
            preferred_device: output.preferred,
            device: output.device,
        };
        if status.preferred_available {
            self.audio.told_missing.clear();
        } else if is_running && self.audio.told_missing != status.preferred_device {
            self.audio.told_missing.clone_from(&status.preferred_device);
            self.audio_notice(format!("{} is unavailable. Using System Default.", self.device_label(&status.preferred_device)));
        }
        let options = self.audio_output.output_options();
        if *self.audio.status != status { self.audio.status = Arc::new(status); }
        if *self.audio.options != options { self.audio.options = Arc::new(options); }
    }

    fn audio_notice(&self, message: String) {
        self.mpv.show_osd(&message, NOTICE_MS);
        self.emit(PlayerEvent::AudioOutputNotice(message));
    }
}
