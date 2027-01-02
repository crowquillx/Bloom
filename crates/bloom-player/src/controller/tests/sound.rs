//! The audio output: what mpv is started with, and what follows when devices come, go or refuse.

use bloom_config::config::MpvProfile;
use bloom_models::{AudioPassthroughMode, MediaStream};
use bloom_mpv::{BackendEvent, DiagnosticStage, Properties};
use bloom_policy::audio::AudioDevice;
use serde_json::{Value, json};

use super::rig::*;
use crate::state::{AudioOutputStatus, PlaybackState, PlayerEvent};

fn devices(list: &[(&str, &str)]) -> Vec<AudioDevice> {
    list.iter().map(|(name, description)| AudioDevice { name: (*name).into(), description: (*description).into() }).collect()
}

fn with_codec(codec: &str) -> Vec<bloom_models::MediaSource> {
    vec![source("file", vec![video(), MediaStream { codec: codec.into(), channels: if codec == "truehd" { 8 } else { 2 }, ..audio(1, "eng") }])]
}

impl Rig {
    fn status(&self) -> AudioOutputStatus { (*self.state().audio_output).clone() }
    fn listed(&mut self, list: &[(&str, &str)]) { self.emit(BackendEvent::AudioDevices(devices(list))); }
    fn reopened(&self) -> usize { self.mpv.count(&json!(["ao-reload"])) }
    fn notices(&self) -> Vec<String> {
        self.events().into_iter().filter_map(|event| match event { PlayerEvent::AudioOutputNotice(text) => Some(text), _ => None }).collect()
    }

    /// Waits for the next look at mpv's output and answers it.
    fn diagnose(&mut self, properties: Value) {
        let checks = self.mpv.edit(|log| log.audio_checks.len());
        while self.mpv.edit(|log| log.audio_checks.len()) == checks { self.pass_ms(100); }
        let tag = self.mpv.edit(|log| *log.audio_checks.last().unwrap());
        let properties: Properties = properties.as_object().unwrap().clone().into_iter().collect();
        self.emit(BackendEvent::Diagnostics { stage: DiagnosticStage::Audio(tag), properties });
    }

    /// Only the output was opened again: the file and the server's session go on.
    fn assert_stream_untouched(&self) {
        assert_eq!((self.mpv.starts(), self.mpv.stops(), self.playback()), (1, 0, PlaybackState::Playing));
        assert!(self.mpv.named("loadfile").is_empty() && self.mpv.named("seek").is_empty() && self.mpv.named("set").is_empty());
    }
}

fn wants_truehd() -> Rig {
    let rig = Rig::configured(|config| {
        config.set_audio_exclusive_mode(false);
        config.set_audio_passthrough_mode(AudioPassthroughMode::Custom);
        config.set_audio_passthrough_codecs(&["truehd".into()]);
    });
    rig.server.set_info("movie-1", with_codec("truehd"));
    rig
}

#[test]
fn the_plan_comes_after_the_profiles_options() {
    let mut rig = wants_truehd();
    rig.config.set_mpv_profile(&MpvProfile {
        extra_args: ["--audio-spdif=ac3", "--audio-device=profile-device", "--audio-channels=7.1"].map(Into::into).to_vec(), ..MpvProfile::new("Mine")
    });
    rig.config.set_default_mpv_profile("Mine");
    rig.play(movie_request("movie-1"));
    let args = rig.mpv.args();
    let last = |option: &str| args.iter().rfind(|arg| arg.starts_with(option)).unwrap().as_str();
    assert_eq!((last("--audio-spdif="), last("--audio-device="), last("--audio-channels=")), ("--audio-spdif=truehd", "--audio-device=auto", "--audio-channels=auto-safe"));
}

#[test]
fn another_default_device_opens_the_output_again() {
    // Named as mpv names them there: the driver decides whether exclusive access is possible.
    let [speaker, headset] = if cfg!(windows) { ["wasapi/{speaker}", "wasapi/{headset}"] } else { ["pipewire/speaker", "pipewire/headset"] };
    let mut rig = Rig::new();
    rig.watch(movie_request("movie-1"));
    // The first list only says what is there.
    rig.listed(&[(speaker, "")]);
    rig.pass(1);
    assert_eq!(rig.reopened(), 0);
    rig.listed(&[(speaker, ""), (headset, "")]);
    rig.pass(1);
    assert_eq!(rig.reopened(), 1);
    rig.assert_stream_untouched();
}

#[test]
fn a_chosen_device_may_go_and_come_back() {
    let mut rig = Rig::configured(|config| config.set_audio_output_device("alsa/device-1"));
    rig.watch(movie_request("movie-1"));
    rig.listed(&[("alsa/device-1", "")]);
    rig.pass(1);
    assert_eq!(rig.reopened(), 0);
    rig.mpv.take_commands();
    rig.listed(&[]);
    rig.pass(1);
    assert!(rig.reopened() == 1 && rig.mpv.was_set("audio-device", json!("auto")));
    // The choice is kept.
    assert_eq!(rig.config.audio_output().device, "alsa/device-1");
    assert!(!rig.status().preferred_available && rig.status().using_fallback);
    assert_eq!(rig.notices(), ["alsa/device-1 is unavailable. Using System Default."]);
    rig.mpv.take_commands();
    rig.listed(&[("alsa/device-1", "")]);
    rig.pass(1);
    assert!(rig.reopened() == 1 && rig.mpv.was_set("audio-device", json!("alsa/device-1")));
    assert!(rig.status().preferred_available);
}

#[test]
fn a_device_that_refuses_gets_an_easier_offer_each_time() {
    let mut rig = Rig::configured(|config| config.set_audio_output("wasapi/{tv}", "TV"));
    rig.listed(&[("auto", ""), ("wasapi/{tv}", "TV"), ("wasapi/{spk}", "Speakers")]);
    rig.wait_for("the TV", |rig| rig.status().exclusive_supported);
    rig.server.set_info("movie-1", with_codec("aac"));
    rig.watch(movie_request("movie-1"));
    assert!(rig.mpv.has_arg("--audio-exclusive=yes") && rig.mpv.has_arg("--audio-device=wasapi/{tv}"));
    for (exclusive, option) in [(false, "no"), (true, "yes")] {
        rig.mpv.take_commands();
        rig.config.set_audio_exclusive_mode(exclusive);
        rig.pump();
        assert!(rig.reopened() == 1 && rig.mpv.was_set("audio-exclusive", json!(option)));
        assert_eq!(rig.status().exclusive_requested, exclusive);
        rig.assert_stream_untouched();
    }
    let output = |ao: &str, exclusive: bool| json!({"current-ao": ao, "audio-exclusive": exclusive, "audio-out-params": {"format": "s32"}});
    rig.diagnose(output("wasapi", true));
    assert!(rig.status().exclusive_active && rig.status().output_open && rig.notices().is_empty());

    // Another program has the device: mpv plays into nothing.
    rig.mpv.take_commands();
    rig.diagnose(output("null", true));
    assert!(rig.reopened() == 1 && rig.mpv.was_set("audio-exclusive", json!("no")) && rig.mpv.was_set("audio-device", json!("wasapi/{tv}")));
    assert!(rig.status().exclusive_fallback);
    assert_eq!(rig.notices(), ["Exclusive mode is unavailable for this output. Using shared mode."]);
    // Shared mode fails as well.
    rig.mpv.take_commands();
    rig.diagnose(output("null", false));
    rig.pass(1);
    assert!(rig.mpv.was_set("audio-device", json!("auto")));
    assert_eq!(rig.notices(), ["TV could not be opened. Using System Default."]);
    assert_eq!((rig.status().device.as_str(), rig.config.audio_output().device.as_str()), ("auto", "wasapi/{tv}"));
    rig.assert_stream_untouched();
}

#[test]
fn choosing_a_device_only_opens_the_output_again() {
    let mut rig = Rig::new();
    rig.listed(&[("auto", ""), ("pipewire", ""), ("pipewire/dac", "USB DAC"), ("alsa/hw:0", "Raw")]);
    // System Default and what the active driver offers.
    let ids = |rig: &Rig| rig.state().audio_outputs.iter().map(|option| option.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&rig), ["auto", "pipewire/dac"]);
    assert!(!rig.status().exclusive_supported);
    rig.watch(movie_request("movie-1"));
    rig.mpv.take_commands();
    rig.act(|player| player.select_audio_output("pipewire/dac"));
    let saved = rig.config.audio_output();
    assert_eq!((saved.device.as_str(), saved.description.as_str()), ("pipewire/dac", "USB DAC"));
    assert!(rig.reopened() == 1 && rig.mpv.was_set("audio-device", json!("pipewire/dac")));
    rig.assert_stream_untouched();
    assert!(rig.state().audio_outputs[1].is_selected);
    // The same one again is another chance for it.
    rig.act(|player| player.select_audio_output("pipewire/dac"));
    assert_eq!(rig.reopened(), 2);
}

#[test]
fn the_devices_are_listed_before_the_first_playback() {
    let mut rig = Rig::new();
    let refreshes = |rig: &Rig| rig.mpv.edit(|log| log.device_refreshes);
    assert_eq!(refreshes(&rig), 1);
    rig.act(|player| player.refresh_audio_outputs());
    assert_eq!(refreshes(&rig), 2);
    // A running mpv watches them itself.
    rig.watch(movie_request("movie-1"));
    rig.act(|player| player.refresh_audio_outputs());
    assert_eq!(refreshes(&rig), 2);
}

#[test]
fn encoded_sound_falls_back_to_pcm_once() {
    let mut rig = wants_truehd();
    rig.watch(movie_request("movie-1"));
    assert!(rig.mpv.has_arg("--audio-spdif=truehd"));
    rig.mpv.take_commands();
    rig.diagnose(json!({"current-ao": "alsa", "audio-out-params": {"format": "spdif-ac3"}}));
    assert!(rig.reopened() == 1 && rig.mpv.was_set("audio-spdif", json!("")));
    // An output that does not open is tried again, but not all the time.
    let nothing = json!({"current-ao": "null", "audio-out-params": {"format": "s16"}});
    rig.diagnose(nothing.clone());
    assert_eq!(rig.reopened(), 2);
    rig.diagnose(nothing.clone());
    assert_eq!(rig.reopened(), 2);
    rig.pass(5);
    rig.diagnose(nothing);
    assert_eq!(rig.reopened(), 3);
    rig.assert_stream_untouched();
    // Another title tries encoded sound again.
    rig.play(movie_request("movie-1"));
    assert!(rig.mpv.has_arg("--audio-spdif=truehd"));
}

#[test]
fn no_evidence_is_no_reason_to_fall_back() {
    let mut rig = wants_truehd();
    rig.watch(movie_request("movie-1"));
    rig.diagnose(json!({"current-ao": "alsa"}));
    assert_eq!(rig.reopened(), 0);
    assert!(!rig.status().output_open && rig.status().current_ao == "alsa");
    // Nor is an answer to a question about an earlier plan.
    rig.act(|player| player.select_audio_output("auto"));
    let before = rig.reopened();
    let stale = [("current-ao".to_owned(), json!("null"))].into_iter().collect();
    rig.emit(BackendEvent::Diagnostics { stage: DiagnosticStage::Audio(1), properties: stale });
    assert_eq!(rig.reopened(), before);
}
