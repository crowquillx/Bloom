//! The child window mpv draws into.
//!
//! One thread owns it and pumps its messages, so neither the UI nor mpv ever waits for the other
//! through it. Everyone else only changes the [`Wanted`] state and wakes that thread.

use std::cell::Cell;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcessId, INFINITE, SetEvent};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_LOCATIONCHANGE, GW_OWNER, GWLP_HWNDPARENT, GetClientRect, GetParent, GetWindow,
    GetWindowThreadProcessId, HWND_BOTTOM,
    IsIconic, IsWindow, IsZoomed, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, OBJID_WINDOW, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
    SW_HIDE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINEVENT_OUTOFCONTEXT,
    WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_NOPARENTNOTIFY,
};
use windows_core::w;

use crate::embed::GeometrySync;
use crate::geometry::Viewport;

/// How long starting a playback waits for the window.
const OPEN_DEADLINE: Duration = Duration::from_secs(2);

pub(super) struct HostWindow { shared: Arc<Shared> }

struct Shared { wanted: Mutex<Wanted>, answered: Condvar, wake: Event }

#[derive(Clone, Copy, Default)]
struct Wanted {
    parent: Option<isize>,
    /// Another top-level window, kept over the inside of the parent.
    controls: Option<isize>,
    viewport: Viewport,
    /// From opening a core until it is gone. mpv must not lose its window in between.
    playing: bool,
    closed: bool,
    /// Counts the changes; `seen` is the last one acted upon.
    changes: u64,
    seen: u64,
    window: Option<isize>,
}

struct Event(OwnedHandle);

impl Event {
    fn new() -> windows_core::Result<Self> {
        // SAFETY: the new handle is owned from here on.
        unsafe { Ok(Self(OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None)?.0))) }
    }

    fn handle(&self) -> HANDLE { HANDLE(self.0.as_raw_handle()) }
}

impl HostWindow {
    pub fn new() -> Self {
        let shared = Arc::new(Shared { wanted: Mutex::default(), answered: Condvar::new(), wake: Event::new().expect("create an event") });
        let worker = shared.clone();
        std::thread::Builder::new().name("bloom-video-window".into()).spawn(move || Worker::new(worker).run()).expect("start the video window thread");
        Self { shared }
    }

    pub fn attach(&self, parent: Option<isize>) { self.shared.change(|wanted| wanted.parent = parent); }
    pub fn follow_with(&self, controls: Option<isize>) { self.shared.change(|wanted| wanted.controls = controls); }
    pub fn set_viewport(&self, viewport: Viewport) {
        // Every UI poll reports the viewport. Parent moves arrive separately through the hook.
        let mut wanted = self.shared.lock();
        if wanted.viewport == viewport { return; }
        wanted.viewport = viewport;
        self.shared.notify(&mut wanted);
    }

    /// Called before mpv starts. Returns the window for its `wid` option.
    pub fn open(&self) -> Option<isize> {
        let request = self.shared.change(|wanted| wanted.playing = true);
        let wanted = self.shared.lock();
        let (wanted, waited) = self.shared.answered.wait_timeout_while(wanted, OPEN_DEADLINE, |wanted| wanted.seen < request).unwrap();
        if waited.timed_out() { log::warn!("the video window did not open in time"); }
        wanted.window
    }

    /// mpv no longer uses the window.
    pub fn close(&self) { self.shared.change(|wanted| wanted.playing = false); }
}

impl Drop for HostWindow {
    fn drop(&mut self) { self.shared.change(|wanted| wanted.closed = true); }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Wanted> { self.wanted.lock().unwrap() }

    fn change(&self, change: impl FnOnce(&mut Wanted)) -> u64 {
        let mut wanted = self.lock();
        change(&mut wanted);
        self.notify(&mut wanted)
    }

    fn notify(&self, wanted: &mut Wanted) -> u64 {
        wanted.changes += 1;
        // SAFETY: the event lives as long as `self`.
        if let Err(error) = unsafe { SetEvent(self.wake.handle()) } { log::warn!("could not wake the video window thread: {error}"); }
        wanted.changes
    }
}

thread_local! {
    /// The window whose moves count, and whether it moved. The hook gets no context of its own.
    static WATCHED: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static MOVED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn moved(_: HWINEVENTHOOK, _: u32, window: HWND, object: i32, _: i32, _: u32, _: u32) {
    if object == OBJID_WINDOW.0 && window == WATCHED.get() && !window.is_invalid() { MOVED.set(true); }
}

struct Worker {
    shared: Arc<Shared>,
    started: Instant,
    sync: GeometrySync,
    window: Option<HWND>,
    parent: Option<HWND>,
    hook: Option<HWINEVENTHOOK>,
    /// Minimized, maximized, and the scale factor's bits.
    parent_state: (bool, bool, u64),
}

impl Worker {
    fn new(shared: Arc<Shared>) -> Self {
        Self { shared, started: Instant::now(), sync: GeometrySync::default(), window: None, parent: None, hook: None, parent_state: Default::default() }
    }

    fn now(&self) -> Duration { self.started.elapsed() }

    fn run(mut self) {
        loop {
            self.wait();
            let wanted = *self.shared.lock();
            if wanted.closed && !wanted.playing { break; }
            if wanted.changes != wanted.seen { self.follow(&wanted); }
            if MOVED.take() {
                let state = self.read_parent_state(&wanted);
                let changed = std::mem::replace(&mut self.parent_state, state) != state;
                self.sync.parent_changed(self.now(), changed);
            }
            if self.sync.is_due(self.now()) { self.place(&wanted); }
        }
        self.watch(None);
        self.destroy();
    }

    /// Handles window messages until something changed or an update is due.
    fn wait(&self) {
        let timeout = self.sync.next().map_or(INFINITE, |at| at.saturating_sub(self.now()).as_millis() as u32 + 1);
        let handles = [self.shared.wake.handle()];
        // SAFETY: the event handle is alive; the message is plain data the system fills.
        unsafe {
            MsgWaitForMultipleObjectsEx(Some(&handles), timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    fn follow(&mut self, wanted: &Wanted) {
        // The parent takes its children along when it is destroyed.
        // SAFETY: asking about any handle value is fine, here and below.
        if self.window.is_some_and(|window| unsafe { !IsWindow(Some(window)).as_bool() }) { self.window = None; }
        let parent = wanted.parent.map(|parent| HWND(parent as *mut _)).filter(|parent| unsafe { IsWindow(Some(*parent)).as_bool() });
        if parent != self.parent { self.watch(parent); }
        if let (Some(parent), Some(controls)) = (parent, wanted.controls.map(|window| HWND(window as *mut _))) {
            // Owned: always above its owner, minimized with it, and without a button in the taskbar.
            // SAFETY: both are windows of this process, and a stale handle only fails.
            unsafe { if IsWindow(Some(controls)).as_bool() && GetWindow(controls, GW_OWNER).ok() != Some(parent) { SetWindowLongPtrW(controls, GWLP_HWNDPARENT, parent.0 as isize); } }
        }
        match (parent, self.window) {
            (Some(parent), None) if wanted.playing => self.create(parent),
            (Some(parent), Some(window)) if unsafe { GetParent(window) }.ok() != Some(parent) => {
                // SAFETY: both windows are alive.
                if let Err(error) = unsafe { SetParent(window, Some(parent)) } { log::warn!("could not move the video window: {error}"); }
            }
            (None, Some(window)) => {
                // SAFETY: this thread owns the window.
                let _ = unsafe { ShowWindow(window, SW_HIDE) };
                if !wanted.playing { self.destroy(); }
            }
            _ => {}
        }
        let mut shared = self.shared.lock();
        shared.seen = wanted.changes;
        shared.window = self.window.map(|window| window.0 as isize);
        drop(shared);
        self.shared.answered.notify_all();
        self.sync.now(self.now());
    }

    fn create(&mut self, parent: HWND) {
        // SAFETY: a system window class and a live parent.
        let created = unsafe {
            GetModuleHandleW(None).and_then(|module| CreateWindowExW(
                WS_EX_NOPARENTNOTIFY | WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                0, 0, 1, 1, Some(parent), None, Some(module.into()), None,
            ))
        };
        match created {
            Ok(window) => {
                // SAFETY: this thread owns the window.
                let _ = unsafe { SetWindowPos(window, Some(HWND_BOTTOM), 0, 0, 1, 1, SWP_NOACTIVATE) };
                self.window = Some(window);
            }
            Err(error) => log::warn!("could not create the video window: {error}"),
        }
    }

    fn destroy(&mut self) {
        // SAFETY: this thread owns the window. It may be gone already together with its parent.
        if let Some(window) = self.window.take() { let _ = unsafe { DestroyWindow(window) }; }
    }

    fn watch(&mut self, parent: Option<HWND>) {
        // SAFETY: the hook belongs to this thread.
        if let Some(hook) = self.hook.take() { let _ = unsafe { UnhookWinEvent(hook) }; }
        self.parent = parent;
        WATCHED.set(parent.unwrap_or_default());
        MOVED.set(false);
        let Some(parent) = parent else { return };
        // SAFETY: the callback only touches this thread's cells; events arrive in its message loop.
        self.hook = unsafe {
            let thread = GetWindowThreadProcessId(parent, None);
            let hook = SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(moved), GetCurrentProcessId(), thread, WINEVENT_OUTOFCONTEXT,
            );
            Some(hook).filter(|hook| !hook.is_invalid())
        };
        if self.hook.is_none() { log::warn!("cannot follow the window's moves; the video follows layout changes only"); }
    }

    fn read_parent_state(&self, wanted: &Wanted) -> (bool, bool, u64) {
        let Some(parent) = self.parent else { return self.parent_state };
        // SAFETY: plain queries.
        unsafe { (IsIconic(parent).as_bool(), IsZoomed(parent).as_bool(), wanted.viewport.scale.to_bits()) }
    }

    fn place_controls(&self, wanted: &Wanted) {
        let (Some(controls), Some(parent)) = (wanted.controls.map(|window| HWND(window as *mut _)), self.parent) else { return };
        // SAFETY: plain queries, and a move that is only posted to the thread that owns the window.
        unsafe {
            if !IsWindow(Some(controls)).as_bool() || IsIconic(parent).as_bool() { return; }
            let (mut client, mut corner) = (RECT::default(), POINT::default());
            if GetClientRect(parent, &mut client).is_err() || !ClientToScreen(parent, &mut corner).as_bool() { return; }
            let placed = SetWindowPos(controls, None, corner.x, corner.y, client.right - client.left, client.bottom - client.top, SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS);
            if let Err(error) = placed { log::warn!("could not place the player controls: {error}"); }
        }
    }

    /// Moves the window to the viewport, or hides it while there is nothing to show.
    fn place(&mut self, wanted: &Wanted) {
        self.place_controls(wanted);
        let (Some(window), Some(parent)) = (self.window, self.parent) else { return };
        // SAFETY: this thread owns the window; the parent is only queried.
        unsafe {
            let mut client = RECT::default();
            let size = GetClientRect(parent, &mut client).is_ok().then_some((client.right - client.left, client.bottom - client.top));
            let rect = wanted.viewport.to_native(size);
            if !wanted.playing || wanted.viewport.is_empty() || rect.width < 1 || rect.height < 1 { let _ = ShowWindow(window, SW_HIDE); return; }
            // At the bottom, below everything the UI puts into the same window.
            let placed = SetWindowPos(window, Some(HWND_BOTTOM), rect.x, rect.y, rect.width, rect.height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            if let Err(error) = placed { log::warn!("could not place the video window: {error}"); }
        }
    }
}
