//! Frames for the scrubber: the server's trickplay images, or ones Bloom makes from the stream.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bloom_models::TrickplayInfo;
use bloom_mpv::LINUX_LIBMPV;
use bloom_mpv::seek_preview::{INTERVAL, LocalSeekPreview, SeekPreviewEvent};
use bloom_mpv::trickplay::{TrickplayError, TrickplayFrames, TrickplayProcessor};
use bloom_policy::hdr::HdrKind;

use super::{Controller, Lane, Play, Timer, lock};

/// Starting or seeking needs the whole connection for a moment.
const SETTLE: Duration = Duration::from_secs(5);
const PREFERRED_WIDTH: i32 = 320;
/// About one screen of the filmstrip and what lies beside it.
const KEPT_FRAMES: usize = 32;

/// One frame to draw above the scrubber.
#[derive(Clone, Debug, PartialEq)]
pub enum PreviewFrame {
    /// An image file.
    File(PathBuf),
    Bgra { width: u32, height: u32, pixels: Arc<Vec<u8>> },
}

/// The frames as the UI thread reads them, without asking the player thread.
#[derive(Clone, Default)]
pub(crate) struct SharedPreviews(Arc<Mutex<Shared>>);

#[derive(Default)]
struct Shared {
    source: Source,
    /// Where the active part starts within the title.
    offset: f64,
    revision: u64,
    kept: HashMap<u32, Arc<Vec<u8>>>,
    order: VecDeque<u32>,
}

#[derive(Default)]
enum Source {
    #[default]
    None,
    Server(TrickplayFrames),
    Local(Arc<LocalSeekPreview>),
}

pub(crate) struct Previews {
    pub shared: SharedPreviews,
    trickplay: Arc<TrickplayProcessor>,
    local: Arc<LocalSeekPreview>,
    resume_timer: Option<Timer>,
}

impl Previews {
    pub fn new(trickplay: Arc<TrickplayProcessor>, local: Arc<LocalSeekPreview>) -> Self {
        local.set_suspended(true);
        Self { shared: SharedPreviews::default(), trickplay, local, resume_timer: None }
    }

    pub fn are_available(&self) -> bool { !matches!(lock(&self.shared.0).source, Source::None) }
    pub fn revision(&self) -> u64 { lock(&self.shared.0).revision }

    pub fn interval_ms(&self) -> i64 {
        match &lock(&self.shared.0).source {
            Source::None => 0,
            Source::Server(frames) => i64::from(frames.interval_ms),
            Source::Local(_) => INTERVAL.as_millis() as i64,
        }
    }

    pub fn share(&self, play: &Play) { lock(&self.shared.0).offset = play.part_offset(); }

    fn set_source(&self, source: Source) {
        let mut shared = lock(&self.shared.0);
        shared.source = source;
        shared.kept.clear();
        shared.order.clear();
        shared.revision += 1;
    }
}

/// What the caller has to do to get a frame that is not there yet.
pub(crate) enum Missing { Nothing, Read(TrickplayFrames, u32) }

impl SharedPreviews {
    /// The frame at a position of the title, if it is there.
    pub fn frame(&self, seconds: f64) -> Result<PreviewFrame, Missing> {
        let mut shared = lock(&self.0);
        let seconds = seconds - shared.offset;
        match &shared.source {
            Source::None => Err(Missing::Nothing),
            Source::Local(local) => {
                let local = local.clone();
                drop(shared);
                // Only frames somebody looks at are made.
                local.request(seconds);
                local.frame_at(seconds).map(PreviewFrame::File).ok_or(Missing::Nothing)
            }
            Source::Server(frames) => {
                if seconds < 0.0 || frames.interval_ms == 0 { return Err(Missing::Nothing); }
                let index = (seconds * 1000.0) as u64 / u64::from(frames.interval_ms);
                let Some(index) = u32::try_from(index).ok().filter(|&index| index < frames.count) else { return Err(Missing::Nothing) };
                let frames = frames.clone();
                match shared.kept.get(&index) {
                    Some(pixels) => Ok(PreviewFrame::Bgra { width: frames.width, height: frames.height, pixels: pixels.clone() }),
                    None => {
                        // Asked for every time the filmstrip draws; read once.
                        if shared.order.contains(&index) { return Err(Missing::Nothing); }
                        shared.order.push_back(index);
                        if shared.order.len() > KEPT_FRAMES && let Some(oldest) = shared.order.pop_front() { shared.kept.remove(&oldest); }
                        Err(Missing::Read(frames, index))
                    }
                }
            }
        }
    }

    fn keep(&self, frames: &TrickplayFrames, index: u32, pixels: Vec<u8>) {
        let mut shared = lock(&self.0);
        if !matches!(&shared.source, Source::Server(current) if current == frames) || !shared.order.contains(&index) { return; }
        shared.kept.insert(index, Arc::new(pixels));
        shared.revision += 1;
    }
}

fn enabled_on(backend: &str) -> bool {
    backend != LINUX_LIBMPV || std::env::var("BLOOM_LINUX_LIBMPV_ENABLE_TRICKPLAY").is_ok_and(|value| value.trim() == "1")
}

impl Controller {
    /// Looks for the active part's frames: the server's first.
    pub fn request_previews(&mut self) {
        self.clear_previews();
        let Some(part) = self.play.part() else { return };
        if !self.config.server_trickplay_enabled() || !enabled_on(self.backend.name()) { return self.use_local_previews(); }
        let (item, source, attempt) = (part.item_id.clone(), part.source.id.clone(), self.attempt);
        self.ask({ let (item, source) = (item.clone(), source.clone()); move |api| api.trickplay_info(&item, &source) }, move |c, info| {
            if c.attempt != attempt || c.play.part_item_id() != item || c.terminal.is_active() { return; }
            c.load_trickplay(item, source, &info.unwrap_or_default());
        });
    }

    fn load_trickplay(&mut self, item: String, source: String, info: &TrickplayInfo) {
        // A small image is enough above the scrubber, and quick to load.
        let wanted = info.range(..=PREFERRED_WIDTH).next_back().or_else(|| info.iter().next()).map(|(_, info)| *info);
        let Some(info) = wanted.filter(|info| info.interval > 0 && info.thumbnail_count > 0 && info.width > 0 && info.height > 0) else { return self.use_local_previews() };
        let (trickplay, api, attempt) = (self.previews.trickplay.clone(), self.api.clone(), self.attempt);
        let id = item.clone();
        self.work(
            Lane::Previews,
            move || trickplay.process(&id, &info, |tile| api.trickplay_tile(&id, &source, &info, tile).map_err(|error| error.user_message)),
            move |c, result| {
                if c.attempt != attempt || c.play.part_item_id() != item || c.terminal.is_active() { return; }
                match result {
                    Ok(frames) if frames.count > 0 && frames.interval_ms > 0 => c.previews.set_source(Source::Server(frames)),
                    Err(TrickplayError::Superseded) => {}
                    Ok(_) => c.use_local_previews(),
                    Err(TrickplayError::Failed(error)) => {
                        log::info!(target: "bloom.playback", "No trickplay images: {error}");
                        c.use_local_previews();
                    }
                }
            },
        );
    }

    fn use_local_previews(&mut self) {
        self.previews.set_source(Source::None);
        let Some(part) = self.play.part() else { return };
        let kind = HdrKind::of(&part.source);
        // The helper cannot turn that kind of Dolby Vision into normal colours.
        if !self.config.local_seek_previews_enabled() || kind == HdrKind::DolbyVisionUnsupported { return; }
        self.previews.local.set_source(&part.descriptor, kind.is_hdr());
        if enabled_on(self.backend.name()) && self.previews.local.is_available() { self.previews.set_source(Source::Local(self.previews.local.clone())); }
    }

    pub fn clear_previews(&mut self) {
        self.previews.set_source(Source::None);
        self.previews.local.clear();
        self.previews.trickplay.clear();
    }

    /// The server gave the same file another address.
    pub fn update_preview_stream(&self) {
        if let Some(part) = self.play.part() { self.previews.local.update_stream(&part.descriptor.stream); }
    }

    pub fn seek_preview_event(&mut self, event: SeekPreviewEvent) {
        match event {
            SeekPreviewEvent::FramesChanged => lock(&self.previews.shared.0).revision += 1,
            SeekPreviewEvent::Unavailable => {
                if matches!(lock(&self.previews.shared.0).source, Source::Local(_)) { self.previews.set_source(Source::None); }
            }
            SeekPreviewEvent::Finished { .. } => {}
        }
    }

    /// Bloom's own frames read the stream too, so they wait while playback needs all of it.
    pub fn update_preview_suspension(&mut self) {
        if !self.state.has_started() {
            self.previews.resume_timer = None;
            self.previews.local.set_suspended(true);
        } else if self.previews.local.is_suspended() && self.previews.resume_timer.is_none() {
            self.previews.resume_timer = Some(self.after(SETTLE, |c| {
                c.previews.resume_timer = None;
                if c.state.has_started() { c.previews.local.set_suspended(false); }
            }));
        }
    }

    pub fn read_preview(&self, frames: TrickplayFrames, index: u32) {
        let shared = self.previews.shared.clone();
        self.work(Lane::Previews, move || {
            if let Some(pixels) = frames.read(index) { shared.keep(&frames, index, pixels); }
        }, |_, ()| {});
    }
}
