//! The player's controls in a window of their own.
//!
//! On Windows mpv draws into a child window, which covers everything Bloom draws in the same place.
//! So while a video plays, a second, see-through window lies exactly over the main one. It has the
//! keyboard and runs the app; the main window only waits for it to close.

use super::engine;
use crate::app::{self, Bloom, Page};
use bloom_config::input::GamepadEvent;
use bloom_mpv::VideoOutput;
use rune::raw_window_handle::RawWindowHandle;
use rune::{CloseResponse, Cx, El, KeyEvent, SharedWindowSpec, Tx, WindowHandle, WindowOptions, el};
use std::collections::VecDeque;
use std::cell::Cell;

pub const KEY: &str = "controls";

#[derive(Default)]
pub struct Controls {
    /// The window everything else is in, once it is on screen.
    main: Option<WindowHandle>,
    open: Option<WindowHandle>,
    /// The controls window knows what has focus, and the video window knows about it.
    ready: bool,
    placed: bool,
    /// What needs the other window's turn.
    full_screen: bool,
    refocus: bool,
    presses: VecDeque<GamepadEvent>,
}

impl Controls {
    pub fn is_open(&self) -> bool { self.open.is_some() }
}

/// The system's own name for a window, where mpv needs one.
fn native(window: &WindowHandle) -> Option<isize> {
    window.with_raw_handle(|handle| match handle.as_raw() { RawWindowHandle::Win32(window) => Some(window.hwnd.get()), _ => None }).ok().flatten()
}

/// Bloom's window is there.
pub fn main_window(s: &mut Bloom, window: WindowHandle) { s.controls.main = Some(window); attach(s); }

/// mpv may ask for its window as soon as something is about to play.
pub fn attach(s: &Bloom) {
    if let (Some(window), Some(player)) = (s.controls.main.as_ref().and_then(native), engine::player(s)) { player.attach_window(window); }
}

fn wanted(s: &Bloom) -> bool {
    // On Linux there is no such video; this is for trying the second window there.
    let forced = cfg!(debug_assertions) && std::env::var_os("BLOOM_CONTROLS_WINDOW").is_some();
    s.page == Page::Player && engine::player(s).is_some_and(|player| forced || player.video_output() == VideoOutput::ChildWindow)
}

/// The main window's turn. While the controls are open they do all the work.
pub fn poll_main(s: &mut Bloom, clock: f64, tx: &mut Tx) -> bool {
    if std::mem::take(&mut s.controls.full_screen) { tx.toggle_full_screen(); }
    if s.controls.is_open() { return false; }
    if wanted(s) {
        let place = s.controls.main.as_ref().and_then(WindowHandle::placement);
        let options = WindowOptions {
            transparent: true, borderless: true, resizable: false, min_size: Some((0.0, 0.0)),
            position: place.as_ref().map(|place| place.content_position), physical_size: place.map(|place| place.content_size), ..Default::default()
        };
        let spec = SharedWindowSpec::new(KEY, "Bloom", s.window.get(), view).options(options).poll(poll).on_key(key)
            .on_close_request(|s: &mut Bloom, tx: &mut Tx| { s.config.flush(); tx.quit(); CloseResponse::Close })
            // The keys then still work, without anything to see.
            .on_open_failed(|_: &mut Bloom, reason: &str, _: &mut Tx| log::warn!("The player controls did not open: {reason}"));
        let open = tx.open_shared_window(spec);
        s.controls = Controls { main: s.controls.main.take(), open: Some(open), ..Controls::default() };
        return true;
    }
    if std::mem::take(&mut s.controls.refocus) {
        if s.focused.is_empty() { s.enter_page(tx); } else { s.focus(s.focused.clone(), tx); }
    }
    s.poll(clock, tx)
}

fn poll(s: &mut Bloom, clock: f64, tx: &mut Tx) -> bool {
    if !wanted(s) {
        if let Some(player) = engine::player(s) { player.follow_with(None); }
        s.controls = Controls { main: s.controls.main.take(), full_screen: s.controls.full_screen, refocus: true, ..Controls::default() };
        tx.close_window();
        return true;
    }
    if !std::mem::replace(&mut s.controls.ready, true) { s.enter_page(tx); }
    if !s.controls.placed && let Some(window) = s.controls.open.as_ref().and_then(native) {
        s.controls.placed = true;
        if let Some(player) = engine::player(s) { player.follow_with(Some(window)); }
    }
    while let Some(event) = s.controls.presses.pop_front() { s.pad(event, tx); }
    s.poll(clock, tx)
}

thread_local! {
    /// The key or button at hand repeats because it is held.
    static HELD: Cell<bool> = const { Cell::new(false) };
}

pub fn held() -> bool { HELD.get() }
pub fn hold(on: bool) { HELD.set(on); }

fn key(s: &mut Bloom, ev: &KeyEvent, tx: &mut Tx) -> bool { s.key(ev, tx) }

fn view(s: &Bloom, cx: &mut Cx<Bloom>) -> El { if s.page == Page::Player { app::view(s, cx) } else { el() } }

/// A controller reaches the window that has the keyboard.
pub fn pressed(s: &mut Bloom, event: GamepadEvent, tx: &mut Tx) {
    if s.controls.is_open() { s.controls.presses.push_back(event); } else { s.pad(event, tx); }
}

/// Fills the screen with the main window, which the controls follow.
pub fn toggle_full_screen(s: &mut Bloom, tx: &mut Tx) {
    if s.controls.is_open() { s.controls.full_screen = true; } else { tx.toggle_full_screen(); }
}
