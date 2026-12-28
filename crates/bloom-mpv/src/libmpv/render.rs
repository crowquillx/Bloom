//! mpv's software render API: frames as plain pixels that any UI can draw.

use std::ffi::{c_int, c_void};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use super::api::{RenderContext, RenderParam};
use super::engine::Core;
use crate::backend::{Frames, VideoFrame};

mod param {
    use std::ffi::c_int;
    pub const API_TYPE: c_int = 1;
    pub const SKIP_RENDERING: c_int = 13;
    pub const SW_SIZE: c_int = 17;
    pub const SW_FORMAT: c_int = 18;
    pub const SW_STRIDE: c_int = 19;
    pub const SW_POINTER: c_int = 20;
}

/// `mpv_render_context_update` reports a new frame.
const NEW_FRAME: u64 = 1;

/// The size to render at, shared with whoever knows the layout. Outlives single playbacks.
#[derive(Clone, Default)]
pub(crate) struct Target(Arc<(Mutex<Wanted>, Condvar)>);

#[derive(Default)]
struct Wanted { size: Option<(u32, u32)>, resized: bool, update: bool, quit: bool }

impl Target {
    pub fn resize(&self, size: Option<(u32, u32)>) {
        let mut wanted = self.0.0.lock().unwrap();
        if wanted.size == size { return; }
        (wanted.size, wanted.resized) = (size, true);
        self.0.1.notify_all();
    }
}

struct Context { core: Core, raw: *mut RenderContext }

// SAFETY: the render API may be used from any thread, one at a time; only the render thread does
// until it has been joined.
unsafe impl Send for Context {}

/// Renders into [`Frames`] until dropped.
pub(crate) struct Renderer { target: Target, thread: Option<JoinHandle<()>>, frames: Frames }

impl Renderer {
    pub fn start(core: Core, target: Target, frames: Frames) -> Result<Self, String> {
        {
            let mut wanted = target.0.0.lock().unwrap();
            *wanted = Wanted { size: wanted.size, ..Default::default() };
        }
        let mut raw = std::ptr::null_mut();
        let mut params = [
            RenderParam { kind: param::API_TYPE, data: c"sw".as_ptr().cast_mut().cast() },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        // SAFETY: the core is live and `params` ends with the null entry.
        let created = unsafe { (core.api.render_context_create)(&raw mut raw, core.handle, params.as_mut_ptr()) };
        core.api.check(created).map_err(|error| format!("mpv_render_context_create failed: {error}"))?;
        let context = Context { core, raw };
        // The callback may run until the context is freed, which happens on the render thread; that
        // thread owns this reference.
        let wake = Box::new(target.clone());
        // SAFETY: `wake` stays at its address and lives until after the context is freed.
        unsafe { (core.api.render_context_set_update_callback)(raw, Some(updated), (&raw const *wake).cast_mut().cast()) };

        let (loop_target, loop_frames) = (target.clone(), frames.clone());
        let thread = std::thread::Builder::new().name("bloom-mpv-render".into()).spawn(move || {
            let context = context;
            render_loop(&context, &loop_target, &loop_frames);
            // SAFETY: nobody else uses the context, and this comes before the core is destroyed.
            unsafe { (context.core.api.render_context_free)(context.raw) };
            drop(wake);
        });
        match thread {
            Ok(thread) => Ok(Self { target, thread: Some(thread), frames }),
            Err(error) => {
                // SAFETY: the thread never ran.
                unsafe { (core.api.render_context_free)(raw) };
                Err(format!("no render thread: {error}"))
            }
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.target.0.0.lock().unwrap().quit = true;
        self.target.0.1.notify_all();
        if let Some(thread) = self.thread.take() { let _ = thread.join(); }
        self.frames.update_if(|frame| frame.take().is_some());
    }
}

/// Runs on an mpv thread and must not call back into mpv.
unsafe extern "C" fn updated(target: *mut c_void) {
    // SAFETY: `target` is the boxed `Target` that outlives the context.
    let target = unsafe { &*target.cast::<Target>() };
    if let Ok(mut wanted) = target.0.0.lock() { wanted.update = true; }
    target.0.1.notify_all();
}

fn render_loop(context: &Context, target: &Target, frames: &Frames) {
    let mut spare = Vec::new();
    loop {
        let (size, resized) = {
            let wanted = target.0.0.lock().unwrap();
            let mut wanted = target.0.1.wait_while(wanted, |wanted| !(wanted.quit || wanted.update || wanted.resized)).unwrap();
            if wanted.quit { return; }
            wanted.update = false;
            (wanted.size, std::mem::take(&mut wanted.resized))
        };
        // SAFETY: only this thread uses the context.
        let fresh = unsafe { (context.core.api.render_context_update)(context.raw) } & NEW_FRAME != 0;
        if !fresh && !resized { continue; }
        let Some((width, height)) = size else {
            // Without a place to draw, take the frame anyway so playback keeps its pace.
            if fresh { context.skip(); }
            continue;
        };
        match context.render(width, height, std::mem::take(&mut spare)) {
            Ok(rgba) => {
                let frame = Arc::new(VideoFrame { width, height, rgba });
                let old = frames.update(|current| current.replace(frame));
                // Reuse the buffer once the UI let go of it.
                spare = old.and_then(Arc::into_inner).map(|frame| frame.rgba).unwrap_or_default();
            }
            Err(error) => log::warn!("mpv software rendering failed: {error}"),
        }
    }
}

impl Context {
    fn skip(&self) {
        let mut skip: c_int = 1;
        let mut params = [
            RenderParam { kind: param::SKIP_RENDERING, data: (&raw mut skip).cast() },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        // SAFETY: `params` ends with the null entry and its data outlives the call.
        unsafe { (self.core.api.render_context_render)(self.raw, params.as_mut_ptr()) };
    }

    fn render(&self, width: u32, height: u32, mut rgba: Vec<u8>) -> Result<Vec<u8>, String> {
        let mut size = [width as c_int, height as c_int];
        let mut stride = width as usize * 4;
        rgba.resize(stride * height as usize, 0);
        let mut params = [
            RenderParam { kind: param::SW_SIZE, data: size.as_mut_ptr().cast() },
            RenderParam { kind: param::SW_FORMAT, data: c"rgb0".as_ptr().cast_mut().cast() },
            RenderParam { kind: param::SW_STRIDE, data: (&raw mut stride).cast() },
            RenderParam { kind: param::SW_POINTER, data: rgba.as_mut_ptr().cast() },
            RenderParam { kind: 0, data: std::ptr::null_mut() },
        ];
        // SAFETY: the buffer holds `stride * height` bytes and every pointer outlives the call.
        let status = unsafe { (self.core.api.render_context_render)(self.raw, params.as_mut_ptr()) };
        self.core.api.check(status)?;
        // mpv leaves the fourth byte undefined.
        for pixel in rgba.as_chunks_mut::<4>().0 { pixel[3] = 255; }
        Ok(rgba)
    }
}
