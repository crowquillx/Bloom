//! `wlr-output-management` changes modes on wlroots compositors, Hyprland, niri, COSMIC and others.
//! It knows nothing of HDR; where a desktop has a way of its own for that, `ipc` speaks it.

use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1};
use wayland_protocols_wlr::output_management::v1::client::zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1;
use wayland_protocols_wlr::output_management::v1::client::zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1};
use wayland_protocols_wlr::output_management::v1::client::zwlr_output_head_v1::{self, ZwlrOutputHeadV1};
use wayland_protocols_wlr::output_management::v1::client::zwlr_output_manager_v1::{self, ZwlrOutputManagerV1};
use wayland_protocols_wlr::output_management::v1::client::zwlr_output_mode_v1::{self, ZwlrOutputModeV1};

use super::super::desktop::{Desktop, Hdr, Mode, Screen};
use super::ipc::HdrControl;
use super::wayland;

/// Another program may change the outputs in between; the compositor then wants a fresh look.
const ATTEMPTS: usize = 3;

pub(super) struct Wlr(Option<Box<dyn HdrControl>>);

impl Wlr {
    pub fn new(hdr: Option<Box<dyn HdrControl>>) -> Self { Self(hdr) }
}

struct Head { proxy: ZwlrOutputHeadV1, name: String, enabled: bool, current: Option<ZwlrOutputModeV1>, modes: Vec<(ZwlrOutputModeV1, Mode)> }

#[derive(Clone, Copy, PartialEq)]
enum Outcome { Applied, Refused, Outdated }

#[derive(Default)]
struct Window { proxy: Option<ZwlrForeignToplevelHandleV1>, active: bool, outputs: Vec<WlOutput> }

#[derive(Default)]
struct State { heads: Vec<Head>, serial: Option<u32>, outcome: Option<Outcome>, synced: bool, windows: Vec<Window>, outputs: Vec<(WlOutput, String)> }

impl State {
    fn head(&mut self, proxy: &ZwlrOutputHeadV1) -> Option<&mut Head> { self.heads.iter_mut().find(|head| head.proxy == *proxy) }
    fn window(&mut self, proxy: &ZwlrForeignToplevelHandleV1) -> Option<&mut Window> { self.windows.iter_mut().find(|window| window.proxy.as_ref() == Some(proxy)) }

    /// The screen of the window that has the focus. When Bloom switches displays, that is Bloom's.
    fn focused(&self) -> Option<&str> {
        let output = self.windows.iter().find(|window| window.active)?.outputs.first()?;
        self.outputs.iter().find(|(known, _)| known == output).map(|(_, name)| name.as_str())
    }
}

struct Session { connection: Connection, queue: EventQueue<State>, state: State, manager: ZwlrOutputManagerV1 }

impl Session {
    fn open(with_windows: bool) -> Result<Self, String> {
        let (connection, globals, mut queue) = wayland::connect::<State>()?;
        let handle = queue.handle();
        let manager = globals.bind::<ZwlrOutputManagerV1, _, _>(&handle, 1..=4, ()).map_err(|error| error.to_string())?;
        let mut state = State::default();
        wayland::wait(&connection, &mut queue, &mut state, |state| state.serial.is_some())?;
        if with_windows && state.heads.iter().filter(|head| head.enabled).count() > 1 {
            // A window names its outputs only if they are bound already.
            let outputs = globals.contents().with_list(|list| list.iter().filter(|global| global.interface == WlOutput::interface().name && global.version >= 4)
                .map(|global| global.name).collect::<Vec<_>>());
            for name in outputs { state.outputs.push((globals.registry().bind(name, 4, &handle, ()), String::new())); }
            let _ = globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(&handle, 1..=3, ());
            connection.display().sync(&handle, ());
            wayland::wait(&connection, &mut queue, &mut state, |state| state.synced)?;
        }
        Ok(Self { connection, queue, state, manager })
    }

    fn set_mode(mut self, screen: &str, mode: &Mode) -> Result<Outcome, String> {
        let handle = self.queue.handle();
        let configuration = self.manager.create_configuration(self.state.serial.unwrap_or_default(), &handle, ());
        let mut found = false;
        // The protocol wants every head. What is left out about one stays as it is.
        for head in &self.state.heads {
            if !head.enabled { configuration.disable_head(&head.proxy); continue; }
            let settings = configuration.enable_head(&head.proxy, &handle, ());
            if head.name != screen { continue; }
            let (mode, _) = head.modes.iter().find(|(_, known)| known == mode).ok_or_else(|| format!("{screen} no longer has this mode"))?;
            settings.set_mode(mode);
            found = true;
        }
        if !found { return Err(format!("{screen} is gone")); }
        configuration.apply();
        wayland::wait(&self.connection, &mut self.queue, &mut self.state, |state| state.outcome.is_some())?;
        configuration.destroy();
        let _ = self.connection.flush();
        Ok(self.state.outcome.unwrap_or(Outcome::Refused))
    }
}

impl Desktop for Wlr {
    fn name(&self) -> String { self.0.as_ref().map_or_else(|| "wlr-output-management".into(), |hdr| format!("wlr-output-management and {}", hdr.name())) }

    fn screens(&self) -> Result<Vec<Screen>, String> {
        let session = Session::open(true)?;
        let hdr = self.0.as_ref().map(|hdr| hdr.states()).transpose().unwrap_or_else(|error| { log::warn!("no HDR on this desktop: {error}"); None }).unwrap_or_default();
        let focused = session.state.focused();
        Ok(session.state.heads.iter().filter(|head| head.enabled).map(|head| Screen {
            modes: head.modes.iter().map(|(_, mode)| mode.clone()).collect(),
            mode: head.current.as_ref().and_then(|current| head.modes.iter().find(|(proxy, _)| proxy == current)).map(|(_, mode)| mode.clone()),
            hdr: hdr.get(&head.name).copied().unwrap_or(Hdr::Unsupported),
            focused: focused == Some(head.name.as_str()),
            primary: false,
            name: head.name.clone(),
        }).collect())
    }

    /// Sway and Mango tell a window only once it is on the screen.
    fn announces_hdr(&self) -> bool { false }

    fn set_hdr(&self, screen: &str, on: bool) -> Result<(), String> { self.0.as_ref().ok_or("this desktop has no HDR to switch")?.set(screen, on) }

    fn set_mode(&self, screen: &str, mode: &Mode) -> Result<(), String> {
        for _ in 0..ATTEMPTS {
            match Session::open(false)?.set_mode(screen, mode)? {
                Outcome::Applied => return Ok(()),
                Outcome::Refused => return Err("the compositor refused the mode".into()),
                Outcome::Outdated => {}
            }
        }
        Err("the outputs keep changing".into())
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlCallback, ()> for State {
    fn event(state: &mut Self, _: &WlCallback, _: wl_callback::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) { state.synced = true; }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for State {
    fn event(state: &mut Self, _: &ZwlrOutputManagerV1, event: zwlr_output_manager_v1::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            zwlr_output_manager_v1::Event::Head { head } => state.heads.push(Head { proxy: head, name: String::new(), enabled: false, current: None, modes: Vec::new() }),
            zwlr_output_manager_v1::Event::Done { serial } => state.serial = Some(serial),
            _ => {}
        }
    }
    event_created_child!(State, ZwlrOutputManagerV1, [zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ())]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for State {
    fn event(state: &mut Self, proxy: &ZwlrOutputHeadV1, event: zwlr_output_head_v1::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwlr_output_head_v1::Event;
        if matches!(event, Event::Finished) { state.heads.retain(|head| head.proxy != *proxy); return; }
        let Some(head) = state.head(proxy) else { return };
        match event {
            Event::Name { name } => head.name = name,
            Event::Enabled { enabled } => head.enabled = enabled != 0,
            Event::CurrentMode { mode } => head.current = Some(mode),
            Event::Mode { mode } => head.modes.push((mode, Mode::default())),
            _ => {}
        }
    }
    event_created_child!(State, ZwlrOutputHeadV1, [zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ())]);
}

impl Dispatch<ZwlrOutputModeV1, ()> for State {
    fn event(state: &mut Self, proxy: &ZwlrOutputModeV1, event: zwlr_output_mode_v1::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwlr_output_mode_v1::Event;
        for head in &mut state.heads {
            if matches!(event, Event::Finished) { head.modes.retain(|(known, _)| known != proxy); continue; }
            let Some((_, mode)) = head.modes.iter_mut().find(|(known, _)| known == proxy) else { continue };
            match event {
                Event::Size { width, height } => (mode.width, mode.height) = (width, height),
                Event::Refresh { refresh } => mode.refresh = refresh.max(0) as u32,
                _ => {}
            }
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for State {
    fn event(state: &mut Self, _: &ZwlrOutputConfigurationV1, event: zwlr_output_configuration_v1::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        state.outcome = match event {
            zwlr_output_configuration_v1::Event::Succeeded => Some(Outcome::Applied),
            zwlr_output_configuration_v1::Event::Cancelled => Some(Outcome::Outdated),
            _ => Some(Outcome::Refused),
        };
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(state: &mut Self, _: &ZwlrForeignToplevelManagerV1, event: zwlr_foreign_toplevel_manager_v1::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event { state.windows.push(Window { proxy: Some(toplevel), ..Window::default() }); }
    }
    event_created_child!(State, ZwlrForeignToplevelManagerV1, [zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ())]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn event(state: &mut Self, proxy: &ZwlrForeignToplevelHandleV1, event: zwlr_foreign_toplevel_handle_v1::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwlr_foreign_toplevel_handle_v1::{Event, State as Flag};
        let Some(window) = state.window(proxy) else { return };
        match event {
            // An array of 32 bit numbers.
            Event::State { state } => window.active = state.as_chunks::<4>().0.iter().any(|flag| u32::from_ne_bytes(*flag) == Flag::Activated as u32),
            Event::OutputEnter { output } => window.outputs.push(output),
            Event::OutputLeave { output } => window.outputs.retain(|known| *known != output),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(state: &mut Self, proxy: &WlOutput, event: wayland_client::protocol::wl_output::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        let wayland_client::protocol::wl_output::Event::Name { name } = event else { return };
        if let Some((_, known)) = state.outputs.iter_mut().find(|(output, _)| output == proxy) { *known = name; }
    }
}

wayland_client::delegate_noop!(State: ZwlrOutputConfigurationHeadV1);
