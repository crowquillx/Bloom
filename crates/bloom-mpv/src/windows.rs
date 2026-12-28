//! The `win-libmpv` backend: libmpv draws into a native child window behind the UI's surface.

mod host_window;

use std::ffi::CStr;
use std::sync::Arc;

use bloom_rt::Signal;
use serde_json::Value;

use self::host_window::HostWindow;
use crate::backend::{BackendOptions, PlayerBackend, VideoOutput};
use crate::embed::{log_level, render_options};
use crate::event::{BackendEvent, ErrorKind};
use crate::factory::WINDOWS_LIBMPV;
use crate::geometry::Viewport;
use crate::libmpv::{Api, Core, Engine, Host, Surface};
use crate::process::Launch;
use crate::runtime::{MpvRuntimeInfo, RendererKind};

pub struct WindowsMpvBackend { engine: Engine, window: Arc<HostWindow> }

/// Stands in when libmpv cannot be loaded, so Bloom still starts and says why nothing plays.
pub struct MissingBackend { reason: &'static str, events: Signal<BackendEvent> }

struct ChildWindowHost(Arc<HostWindow>);

impl WindowsMpvBackend {
    /// Fails when libmpv is not next to Bloom.
    pub fn new(options: BackendOptions) -> Result<Self, &'static str> {
        let window = Arc::new(HostWindow::new());
        let host = Arc::new(ChildWindowHost(window.clone()));
        Ok(Self { engine: Engine::new(Api::load()?, host, options.config_dir), window })
    }
}

impl MissingBackend {
    pub fn new(reason: &'static str) -> Self { Self { reason, events: Signal::new() } }
}

impl PlayerBackend for MissingBackend {
    fn name(&self) -> &'static str { WINDOWS_LIBMPV }
    fn events(&self) -> &Signal<BackendEvent> { &self.events }

    fn start(&self, _: Launch) {
        let (events, reason) = (self.events.clone(), self.reason);
        // Like a real backend: never from inside the call.
        std::thread::spawn(move || {
            events.emit(BackendEvent::error(ErrorKind::Startup, format!("Failed to load libmpv: {reason}")));
            events.emit(BackendEvent::Running(false));
        });
    }

    fn append(&self, _: &[String]) {}
    fn stop(&self) {}
    fn is_running(&self) -> bool { false }
    fn send(&self, _: Vec<Value>) {}
    fn request_audio_diagnostics(&self, _: u64) {}
    fn refresh_audio_devices(&self) {}
    fn prepare_runtime(&self, _: &str) {}
    fn runtime_info(&self) -> MpvRuntimeInfo { MpvRuntimeInfo { backend: WINDOWS_LIBMPV.to_owned(), ..Default::default() } }
}

impl Host for ChildWindowHost {
    fn name(&self) -> &'static str { WINDOWS_LIBMPV }

    fn log_level(&self) -> &'static CStr {
        let value = |key: &str| std::env::var(key).ok();
        log_level(value("BLOOM_WINDOWS_LIBMPV_MPV_LOG").as_deref(), value("BLOOM_WINDOWS_LIBMPV_DEBUG").as_deref())
    }

    fn recovers_errors(&self) -> bool { false }

    fn options(&self, args: &[String]) -> Vec<(&'static str, String)> {
        let mut options = render_options(args);
        match self.0.open() {
            Some(window) => options.push(("wid", window.to_string())),
            None => log::warn!("no window to embed mpv in; it will open its own"),
        }
        options
    }

    fn attach(&self, _: Core) -> Result<Surface, String> { Ok(Box::new(())) }
    fn closed(&self) { self.0.close(); }
}

impl PlayerBackend for WindowsMpvBackend {
    fn name(&self) -> &'static str { WINDOWS_LIBMPV }
    fn events(&self) -> &Signal<BackendEvent> { self.engine.events() }
    fn start(&self, launch: Launch) { self.engine.start(launch); }
    fn append(&self, urls: &[String]) { self.engine.append(urls); }
    fn stop(&self) { self.engine.stop(); }
    fn is_running(&self) -> bool { self.engine.is_running() }
    fn send(&self, command: Vec<Value>) { self.engine.send(command); }

    fn video_output(&self) -> VideoOutput { VideoOutput::ChildWindow }
    fn attach_window(&self, parent: isize) -> bool { self.window.attach((parent != 0).then_some(parent)); parent != 0 }
    fn detach_window(&self) { self.window.attach(None); }
    fn follow_with(&self, controls: Option<isize>) { self.window.follow_with(controls); }
    fn set_viewport(&self, viewport: Viewport) { self.window.set_viewport(viewport); }

    fn request_audio_diagnostics(&self, tag: u64) { self.engine.request_audio_diagnostics(tag); }
    fn refresh_audio_devices(&self) { self.engine.refresh_audio_devices(); }
    fn prepare_runtime(&self, _executable: &str) { self.engine.prepare_runtime(); }
    fn runtime_info(&self) -> MpvRuntimeInfo { self.engine.runtime_info() }
    fn renderer_kind(&self, _args: &[String]) -> RendererKind { RendererKind::GpuNext }
}

/// Lets a program without a console of its own print to the one it was started from, if any.
pub fn use_parent_console() {
    use ::windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: it takes no pointers. It fails when there is no such console, or already one.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}
