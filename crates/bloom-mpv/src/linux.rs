//! The experimental `linux-libmpv-opengl` backend: libmpv renders in software and the UI shows the
//! pixels. Its name comes from the OpenGL renderer it once had and is part of saved settings.

use std::ffi::CStr;
use std::sync::Arc;

use bloom_rt::{Observable, Signal};
use serde_json::Value;

use crate::backend::{BackendOptions, Frames, PlayerBackend, VideoOutput};
use crate::event::BackendEvent;
use crate::factory::LINUX_LIBMPV;
use crate::geometry::Viewport;
use crate::libmpv::render::{Renderer, Target};
use crate::libmpv::{Api, Core, Engine, Host, Surface};
use crate::process::Launch;
use crate::runtime::{MpvRuntimeInfo, RendererKind};

/// Layouts pass through tiny sizes while they settle; rendering those would only waste time.
const MIN_VIEWPORT: f64 = 16.0;

pub struct LinuxMpvBackend { engine: Engine, target: Target, frames: Frames }

struct SoftwareHost { target: Target, frames: Frames }

impl LinuxMpvBackend {
    /// Fails when no usable libmpv is installed.
    pub fn new(options: BackendOptions) -> Result<Self, &'static str> {
        let (target, frames) = (Target::default(), Observable::new(None, options.notifier));
        let host = Arc::new(SoftwareHost { target: target.clone(), frames: frames.clone() });
        Ok(Self { engine: Engine::new(Api::load()?, host, options.config_dir), target, frames })
    }
}

impl Host for SoftwareHost {
    fn name(&self) -> &'static str { LINUX_LIBMPV }

    fn log_level(&self) -> &'static CStr {
        let on = |key: &str| std::env::var(key).is_ok_and(|value| value.trim() == "1");
        match (on("BLOOM_LINUX_LIBMPV_DEBUG"), on("BLOOM_LINUX_LIBMPV_MPV_DEBUG")) {
            (true, true) => c"debug",
            (true, false) => c"info",
            _ => c"warn",
        }
    }

    fn recovers_errors(&self) -> bool { true }
    fn options(&self, _args: &[String]) -> Vec<(&'static str, String)> { Vec::new() }

    /// The render API needs its own output, and software frames need decoded pictures in memory.
    fn forced_options(&self) -> &'static [(&'static str, &'static str)] { &[("hwdec", "no"), ("vo", "libmpv")] }

    fn attach(&self, core: Core) -> Result<Surface, String> {
        Ok(Box::new(Renderer::start(core, self.target.clone(), self.frames.clone())?))
    }
}

impl PlayerBackend for LinuxMpvBackend {
    fn name(&self) -> &'static str { LINUX_LIBMPV }
    fn events(&self) -> &Signal<BackendEvent> { self.engine.events() }
    fn start(&self, launch: Launch) { self.engine.start(launch); }
    fn append(&self, urls: &[String]) { self.engine.append(urls); }
    fn stop(&self) { self.engine.stop(); }
    fn is_running(&self) -> bool { self.engine.is_running() }
    fn send(&self, command: Vec<Value>) { self.engine.send(command); }

    fn video_output(&self) -> VideoOutput { VideoOutput::Frames }

    fn set_viewport(&self, viewport: Viewport) {
        if viewport.width < MIN_VIEWPORT || viewport.height < MIN_VIEWPORT { return; }
        let native = viewport.to_native(None);
        self.target.resize(Some((native.width as u32, native.height as u32)));
    }

    fn frames(&self) -> Option<&Frames> { Some(&self.frames) }

    fn request_audio_diagnostics(&self, tag: u64) { self.engine.request_audio_diagnostics(tag); }
    fn refresh_audio_devices(&self) { self.engine.refresh_audio_devices(); }
    fn prepare_runtime(&self, _executable: &str) { self.engine.prepare_runtime(); }
    fn runtime_info(&self) -> MpvRuntimeInfo { self.engine.runtime_info() }
    fn renderer_kind(&self, _args: &[String]) -> RendererKind { RendererKind::LibmpvRenderApi }
}
