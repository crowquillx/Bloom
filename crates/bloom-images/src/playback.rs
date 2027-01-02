use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bloom_config::Config;
use bloom_config::logging::category::GPU_TRIM as LOG;
use log::info;

use crate::ImageCache;

/// Gives image memory back while a video plays. Textures belong to the UI, which has to drop its
/// own; playback state comes from whoever owns the player.
pub struct PlaybackTrimmer { cache: Arc<ImageCache>, config: Config, trimmed: AtomicBool }

impl PlaybackTrimmer {
    pub fn new(cache: Arc<ImageCache>, config: Config) -> Self { Self { cache, config, trimmed: AtomicBool::new(false) } }

    /// Trims once per playback. Afterwards images come back as they are asked for.
    pub fn set_playback_active(&self, active: bool) {
        if self.trimmed.swap(active, Ordering::AcqRel) || !active { return; }
        // In performance mode nothing may load behind the video, so the files go as well.
        let everything = self.config.performance_mode_enabled();
        info!(target: LOG, "Dropping decoded images for playback{}", if everything { " and the disk cache" } else { "" });
        if everything { self.cache.clear(); } else { self.cache.clear_memory(); }
    }
}
