//! How loud, kept for the next title.

use std::time::Duration;

use bloom_config::Config;

use super::{Controller, Timer};
use crate::state::PlaybackState as S;

const SAVE_DELAY: Duration = Duration::from_millis(250);
pub(crate) const MAX_VOLUME: i32 = 200;

pub(crate) struct Volume {
    pub level: i32,
    pub is_muted: bool,
    /// Runs while a change is not saved.
    save: Option<Timer>,
}

impl Volume {
    pub fn saved_in(config: &Config) -> Self { Self { level: config.playback_volume(), is_muted: config.playback_muted(), save: None } }
}

impl Controller {
    pub fn set_volume(&mut self, volume: i32) {
        self.volume.level = volume.clamp(0, MAX_VOLUME);
        // Turning it up is wanting to hear something.
        if self.volume.level > 0 { self.volume.is_muted = false; }
        if self.state().is_running() {
            self.mpv.set("volume", self.volume.level);
            if self.volume.level > 0 { self.mpv.set("mute", false); }
        }
        self.save_volume_soon();
    }

    pub fn set_muted(&mut self, muted: bool) {
        if self.state().is_running() { self.mpv.set("mute", muted); }
        self.muted_is(muted);
    }

    pub fn apply_volume(&self) {
        self.mpv.set("volume", self.volume.level);
        self.mpv.set("mute", self.volume.is_muted);
    }

    /// Until playback runs mpv reports its own defaults.
    fn mpv_has_the_volume(&self) -> bool { !matches!(self.state(), S::Loading | S::Buffering) }

    pub fn mpv_volume_changed(&mut self, volume: i32) {
        if !self.mpv_has_the_volume() { return; }
        let volume = volume.clamp(0, MAX_VOLUME);
        if std::mem::replace(&mut self.volume.level, volume) != volume { self.save_volume_soon(); }
    }

    pub fn mpv_mute_changed(&mut self, muted: bool) { if self.mpv_has_the_volume() { self.muted_is(muted); } }

    fn muted_is(&mut self, muted: bool) { if std::mem::replace(&mut self.volume.is_muted, muted) != muted { self.save_volume_soon(); } }

    fn save_volume_soon(&mut self) { self.volume.save = Some(self.after(SAVE_DELAY, Self::save_volume)); }

    pub fn save_volume(&mut self) {
        if self.volume.save.take().is_none() { return; }
        self.config.set_playback_volume(self.volume.level);
        self.config.set_playback_muted(self.volume.is_muted);
    }
}
