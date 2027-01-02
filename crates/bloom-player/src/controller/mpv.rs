//! The running mpv as the player uses it, and swapping an embedded one that cannot draw.

use std::sync::{Arc, Mutex};

use bloom_mpv::{LINUX_LIBMPV, Launch, PlayerBackend, VideoOutput};
use bloom_rt::Subscription;
use serde_json::{Value, json};

use super::{Queue, lock};

pub(crate) type MakeBackend = Box<dyn Fn() -> Arc<dyn PlayerBackend> + Send>;

pub(crate) struct Mpv {
    backend: Arc<dyn PlayerBackend>,
    make_external: MakeBackend,
    /// The backend as the handle's callers see it.
    pub shared: Arc<Mutex<Arc<dyn PlayerBackend>>>,
    /// The mpv program: a name to find on `PATH` or a path.
    program: String,
    queue: Queue,
    events: Option<Subscription>,
    /// From starting mpv until it reported its end, whatever it still reports before that.
    pub runs: bool,
    swap: Swap,
}

/// Whether external mpv took over from an embedded one that cannot draw. That happens once.
#[derive(Clone, Copy, PartialEq)]
enum Swap { NotNeeded, UnderWay, Done }

impl Mpv {
    pub fn new(backend: Arc<dyn PlayerBackend>, make_external: MakeBackend, program: String, queue: Queue) -> Self {
        let mut mpv = Self { shared: Arc::new(Mutex::new(backend.clone())), backend, make_external, program, queue, events: None, runs: false, swap: Swap::NotNeeded };
        mpv.connect();
        mpv
    }

    fn connect(&mut self) {
        let queue = self.queue.clone();
        self.events = Some(self.backend.events().subscribe(move |event| {
            let event = event.clone();
            queue.post(move |c| c.backend_event(event));
        }));
        // Probes mpv, and lists audio devices, so the first playback plans for real ones.
        self.backend.prepare_runtime(&self.program);
        if !self.backend.is_running() { self.backend.refresh_audio_devices(); }
    }

    // --- Talking to it ---

    pub fn backend(&self) -> &dyn PlayerBackend { &*self.backend }
    pub fn name(&self) -> &'static str { self.backend.name() }
    pub fn is_running(&self) -> bool { self.backend.is_running() }
    pub fn is_embedded_on_linux(&self) -> bool { self.name() == LINUX_LIBMPV }
    pub fn has_own_window(&self) -> bool { self.backend.video_output() == VideoOutput::OwnWindow }

    pub fn start(&mut self, args: Vec<String>, url: String) {
        self.runs = true;
        self.backend.start(Launch { executable: self.program.clone(), args, url });
    }

    pub fn stop(&self) { self.backend.stop(); }
    pub fn append(&self, urls: &[String]) { if !urls.is_empty() { self.backend.append(urls); } }
    pub fn send(&self, command: Vec<Value>) { self.backend.send(command); }
    pub fn set(&self, property: &str, value: impl Into<Value>) { self.send(vec![json!("set_property"), json!(property), value.into()]); }
    pub fn command(&self, words: &[&str]) { self.send(words.iter().map(|word| json!(word)).collect()); }

    /// Text on mpv's own screen. An embedded video has Bloom's overlay for that.
    pub fn show_osd(&self, text: &str, milliseconds: u32) {
        if self.has_own_window() && self.is_running() { self.send(vec![json!("show-text"), json!(text), json!(milliseconds)]); }
    }

    // --- When the embedded player cannot draw ---

    pub fn is_being_swapped(&self) -> bool { self.swap == Swap::UnderWay }

    /// Begins to swap the embedded Linux backend for external mpv. False when that is no way out.
    /// The swap itself is [`Self::finish_swap`], once the embedded one stopped.
    pub fn begin_swap(&mut self) -> bool {
        if self.swap != Swap::NotNeeded || !self.is_embedded_on_linux() { return false; }
        log::warn!(target: "bloom.playback", "The embedded player cannot draw here, using external mpv");
        self.swap = Swap::UnderWay;
        true
    }

    /// False when none is under way.
    pub fn finish_swap(&mut self) -> bool {
        if !self.is_being_swapped() { return false; }
        self.swap = Swap::Done;
        self.events = None;
        self.backend = (self.make_external)();
        *lock(&self.shared) = self.backend.clone();
        self.connect();
        true
    }
}
