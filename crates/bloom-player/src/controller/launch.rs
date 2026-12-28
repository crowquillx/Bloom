//! Starting mpv: the display first, then its options.

use std::time::Duration;

use bloom_config::config::{DolbyVisionFallback, HdrOutputMode, StartupBufferingMode};
use bloom_models::MediaSource;
use bloom_mpv::{DisplayManager, DisplaySettings, LINUX_LIBMPV, Launch, WINDOWS_LIBMPV};
use bloom_policy::dolby_vision::{DolbyVisionSource, FelCapability, FormatFilterSupport, stripping_filter_args, with_dolby_vision_filter};
use bloom_policy::frame_rate::{display_sync_args, frame_rate};
use bloom_policy::hdr::{HdrInput, HdrKind, HdrOutput};
use bloom_policy::{audio as audio_policy, subtitle_style};

use super::{Controller, lock};
use crate::state::PlaybackState;

/// How much a slow mount gets to read before the picture starts.
pub(crate) const REMOTE_MOUNT_CACHE_SECONDS: f64 = 60.0;

/// The picture the display has to show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Picture {
    frame_rate: Option<f64>,
    is_hdr: bool,
    must_tone_map: bool,
}

/// By default mpv sends HDR only to a screen that says it shows HDR, and describes that screen in
/// its metadata. Where the desktop switches once it sees HDR, that would never happen.
fn send_hdr_unasked(args: &mut Vec<String>) {
    const DYNAMIC: &str = "--target-colorspace-hint-mode=source-dynamic";
    let dynamic = args.iter().any(|arg| arg == DYNAMIC);
    args.retain(|arg| !arg.starts_with("--target-colorspace-hint=") && !arg.starts_with("--target-colorspace-hint-mode="));
    args.extend(["--target-colorspace-hint=yes", if dynamic { DYNAMIC } else { "--target-colorspace-hint-mode=source" }].map(String::from));
}

impl Controller {
    fn picture(&self) -> Picture {
        let Some(part) = self.play.part() else { return Picture::default() };
        let (kind, convert_to_sdr) = (HdrKind::of(&part.source), self.config.dolby_vision_fallback() == DolbyVisionFallback::ToneMapUnsupported);
        Picture { frame_rate: frame_rate(&part.source), is_hdr: kind.is_hdr(), must_tone_map: kind.must_tone_map(convert_to_sdr) }
    }

    fn hdr_output(&self, picture: Picture) -> HdrOutput {
        HdrInput {
            content_is_hdr: picture.is_hdr,
            // The embedded Linux player draws SDR frames into Bloom's window. HDR on the display would
            // only make them wrong.
            content_must_tone_map: picture.must_tone_map || self.backend.name() == LINUX_LIBMPV,
            hdr_enabled: self.config.hdr_enabled(),
            output_tone_maps: self.config.hdr_output_mode() == HdrOutputMode::ToneMapToSdr,
        }
        .output()
    }

    pub fn apply_display_settings(&self) {
        self.display.set_settings(DisplaySettings {
            hdr_command: if cfg!(windows) { self.config.windows_custom_hdr_command() } else { self.config.linux_hdr_command() },
            refresh_rate_command: self.config.linux_refresh_rate_command(),
            skip_compatible_multiple: self.config.skip_refresh_rate_on_compatible_multiple(),
        });
    }

    /// Prepares the display, then starts mpv with the title's stream.
    pub fn start_playback(&mut self) {
        self.cancel_display_restore();
        let picture = self.picture();
        let turn_on = self.hdr_output(picture) == HdrOutput::Hdr;
        // HDR first: switching it can reset the display mode, and with it the refresh rate.
        if turn_on || self.display.needs_hdr_restore() {
            self.display_work(move |display| {
                // HDR may force 60 Hz; what counts is the rate before it.
                if turn_on { display.capture_original_refresh_rate(); }
                display.set_hdr(turn_on)
            }, move |c, result| {
                if let Err(error) = result { log::warn!(target: "bloom.display", "HDR did not switch: {error:?}"); }
                c.match_refresh_rate(picture);
            });
            return;
        }
        self.match_refresh_rate(picture);
    }

    fn match_refresh_rate(&mut self, picture: Picture) {
        if self.state != PlaybackState::Loading || self.play.url.is_empty() { return; }
        if let Some(rate) = picture.frame_rate.filter(|_| self.config.framerate_matching_enabled()) {
            self.display_work(move |display| display.set_refresh_rate(rate), move |c, result| {
                let Ok(switch) = result else { return c.start_mpv(Vec::new()) };
                // Windows calls 23.976 Hz "23"; mpv is told the real rate to pace frames by.
                let sync = display_sync_args(rate, switch.effective_rate, switch.skipped_compatible_multiple);
                let settle = u64::try_from(c.config.framerate_match_delay()).unwrap_or(0);
                if switch.changed && settle > 0 {
                    c.restore.start_timer = Some(c.after(Duration::from_secs(settle), move |c| c.start_mpv(sync)));
                } else {
                    c.start_mpv(sync);
                }
            });
        } else if self.display.needs_refresh_restore() {
            self.display_work(DisplayManager::restore_refresh_rate, |c, _| c.start_mpv(Vec::new()));
        } else {
            self.start_mpv(Vec::new());
        }
    }

    pub fn uses_remote_mount_buffering(&self) -> bool {
        self.config.startup_buffering_mode_for(&self.play.library_id) == StartupBufferingMode::RemoteMount
    }

    fn start_mpv(&mut self, display_sync: Vec<String>) {
        if self.state != PlaybackState::Loading || self.play.url.is_empty() || self.mpv_runs { return; }
        self.restore.display_sync.clone_from(&display_sync);
        let picture = self.picture();
        let profile = self.config.mpv_profile_for(&self.play.library_id, &self.play.series_id);
        log::info!(target: "bloom.playback", "Starting mpv with profile \"{profile}\", HDR {:?}", self.hdr_output(picture));

        let mut args = self.config.mpv_base_args();
        let is_windows_embedded = self.backend.name() == WINDOWS_LIBMPV;
        if is_windows_embedded {
            // That build reads HTTP through libcurl, which gives up on a dropped transfer soon.
            // FFmpeg's client keeps reconnecting.
            args.push("--curl-enabled=no".into());
        }
        let output = self.hdr_output(picture);
        args.extend(self.config.mpv_args_for_profile(&profile, picture.is_hdr, output == HdrOutput::ToneMapToSdr));
        if cfg!(target_os = "linux") && output == HdrOutput::Hdr
            && (self.display.player_must_send_hdr() || self.config.hdr_output_mode() == HdrOutputMode::ForceHdr) { send_hdr_unasked(&mut args); }
        if is_windows_embedded {
            let settings = self.config.mpv_profile(&profile);
            args.push(format!("--bloom-profile-name={profile}"));
            args.push(format!("--bloom-windows-render-api={}", settings.windows_render_api.as_str()));
            args.push(format!("--bloom-windows-10bit-output={}", if settings.windows_10bit_output { "yes" } else { "no" }));
        }
        // After the profile, so the viewer's look wins; what they left alone keeps the profile's.
        let appearance = self.config.subtitle_appearance();
        self.subtitles.appearance_base = args.clone();
        self.subtitles.applied_appearance = subtitle_style::mpv_properties(&appearance, &args);
        args.extend(subtitle_style::mpv_arguments(&appearance));

        self.play.waits_for_initial_cache = self.uses_remote_mount_buffering();
        if self.play.waits_for_initial_cache {
            args.extend([
                "--pause=yes".to_owned(),
                "--cache=yes".into(),
                "--cache-pause=yes".into(),
                "--cache-pause-initial=yes".into(),
                format!("--cache-pause-wait={REMOTE_MOUNT_CACHE_SECONDS:.0}"),
                "--cache-secs=120".into(),
                format!("--demuxer-readahead-secs={REMOTE_MOUNT_CACHE_SECONDS:.0}"),
                "--demuxer-max-bytes=2048M".into(),
                "--demuxer-max-back-bytes=512M".into(),
                "--stream-buffer-size=4MiB".into(),
            ]);
        }
        args.extend(display_sync);
        if let Some(screen) = self.display.player_screen().filter(|_| !args.iter().any(|arg| arg.starts_with("--fs-screen"))) {
            // The film belongs on the screen that was switched for it.
            args.push(format!("--fs-screen-name={screen}"));
        }
        if self.backend.name() == LINUX_LIBMPV {
            // Options of an external player would break rendering into Bloom's window.
            args = bloom_mpv::args::filter_managed(&args).0;
        }
        self.start_audio_run();
        args.extend(audio_policy::mpv_arguments(&self.audio.plan));
        // Last of the filters: a later `--vf=` would drop it.
        args = self.with_dolby_vision_args(args, picture);
        let part = self.play.part();
        if part.is_some_and(|part| !part.carries_source_tracks()) {
            // FFmpeg opens a growing HLS playlist near its live edge.
            args.push("--demuxer-lavf-o-append=live_start_index=0".into());
        }
        log::debug!(target: "bloom.playback", "mpv options: {args:?}");
        // Credentials: only after the log line.
        if let Some(part) = part {
            args.extend(part.descriptor.stream.headers.iter().map(|(name, value)| format!("--http-header-fields-append={name}: {value}")));
        }
        self.mpv_runs = true;
        self.backend.start(Launch { executable: self.mpv.clone(), args, url: self.play.url.clone() });
    }

    fn with_dolby_vision_args(&self, args: Vec<String>, picture: Picture) -> Vec<String> {
        let source = self.play.part().map(|part| part.source.clone()).unwrap_or_default();
        let kind = if source == MediaSource::default() && picture.is_hdr { HdrKind::Hdr } else { HdrKind::of(&source) };
        let renderer = self.backend.renderer_kind(&args);
        let runtime = self.backend.runtime_info();
        let args = with_dolby_vision_filter(args, kind, runtime.format_filter);
        let Some(source) = DolbyVisionSource::of(&source) else { return args };
        let capability = FelCapability::evaluate(&runtime.for_policy(), renderer);
        log::info!(target: "bloom.playback", "Dolby Vision source: {}; {}", source.summary(), capability.summary());
        let stripping = stripping_filter_args(&args);
        if !stripping.is_empty() { log::warn!(target: "bloom.playback", "These options remove Dolby Vision: {stripping:?}"); }
        args
    }

    pub fn log_runtime(&mut self) {
        let runtime = self.backend.runtime_info();
        if runtime.format_filter == FormatFilterSupport::Unknown { return; }
        let args = self.config.mpv_args_for_profile(&self.config.default_mpv_profile(), true, false);
        let capability = FelCapability::evaluate(&runtime.for_policy(), self.backend.renderer_kind(&args));
        log::info!(target: "bloom.playback", "mpv {}: {}", runtime.mpv_version.as_deref().unwrap_or("of unknown version"), capability.summary());
    }

    // --- When the embedded player cannot draw ---

    /// Swaps the embedded Linux backend for external mpv, once. True when that is under way.
    pub fn replace_backend(&mut self) -> bool {
        if self.replacing_backend { return true; }
        if self.backend.name() != LINUX_LIBMPV || std::mem::replace(&mut self.tried_replacing_backend, true) { return false; }
        log::warn!(target: "bloom.playback", "The embedded player cannot draw here, using external mpv");
        self.replacing_backend = true;
        if self.mpv_runs { self.backend.stop(); } else { self.replace_backend_later(); }
        true
    }

    pub fn replace_backend_later(&self) {
        self.later(|c| {
            if !c.replacing_backend { return; }
            c.replacing_backend = false;
            c.backend_events = None;
            c.backend = (c.external_backend)();
            *lock(&c.shared_backend) = c.backend.clone();
            c.connect_backend();
            if c.state == PlaybackState::Loading && !c.play.url.is_empty() {
                let sync = c.restore.display_sync.clone();
                c.start_mpv(sync);
            }
        });
    }
}
