//! KDE Plasma. KWin takes its display settings over Wayland, also from sandboxed programs.

use std::collections::HashMap;
use std::sync::Mutex;

use wayland_client::backend::ObjectId;
use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};

use self::protocol::device::kde_output_device_mode_v2::{self, KdeOutputDeviceModeV2};
use self::protocol::device::kde_output_device_registry_v2::{self, KdeOutputDeviceRegistryV2};
use self::protocol::device::kde_output_device_v2::{self, Capability, KdeOutputDeviceV2};
use self::protocol::management::kde_mode_list_v2::KdeModeListV2;
use self::protocol::management::kde_output_configuration_v2::{self, KdeOutputConfigurationV2};
use self::protocol::management::kde_output_management_v2::KdeOutputManagementV2;
use super::super::desktop::{Desktop, Hdr, Mode, Screen};
use super::wayland;

/// Generated here because the published bindings end before Plasma 6.8, which lists its outputs
/// through a registry object and no longer as globals.
#[allow(dead_code, non_camel_case_types, unused_imports, clippy::all)]
mod protocol {
    pub mod device {
        use wayland_client;
        use wayland_client::protocol::*;
        pub mod __interfaces {
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/kde-output-device-v2.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_client_code!("protocols/kde-output-device-v2.xml");
    }
    pub mod management {
        use super::device::*;
        use wayland_client;
        use wayland_client::protocol::*;
        pub mod __interfaces {
            use super::super::device::__interfaces::*;
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/kde-output-management-v2.xml");
        }
        use self::__interfaces::*;
        wayland_scanner::generate_client_code!("protocols/kde-output-management-v2.xml");
    }
}

/// The versions of the vendored protocol files.
const DEVICE: u32 = 26;
const MANAGEMENT: u32 = 22;
/// KWin refuses the registry below this version, and has no output globals from it on.
const REGISTRY_FROM: u32 = 21;
/// `set_high_dynamic_range` and `set_wide_color_gamut`.
const HDR_FROM: u32 = 4;

/// Holds which screens had wide colours before Bloom turned HDR on.
#[derive(Default)]
pub(super) struct Kde(Mutex<HashMap<String, bool>>);

struct Output {
    proxy: KdeOutputDeviceV2,
    name: String,
    enabled: bool,
    capable: bool,
    hdr: bool,
    wide: bool,
    priority: Option<u32>,
    current: Option<ObjectId>,
}

struct OutputMode { proxy: KdeOutputDeviceModeV2, output: ObjectId, mode: Mode }

#[derive(Default)]
struct State { outputs: Vec<Output>, modes: Vec<OutputMode>, synced: bool, applied: Option<Result<(), String>> }

impl State {
    fn output(&mut self, proxy: &KdeOutputDeviceV2) -> &mut Output {
        let at = self.outputs.iter().position(|output| output.proxy == *proxy).unwrap_or_else(|| {
            self.outputs.push(Output {
                proxy: proxy.clone(), name: String::new(), enabled: false, capable: false, hdr: false, wide: false, priority: None, current: None,
            });
            self.outputs.len() - 1
        });
        &mut self.outputs[at]
    }

    fn mode(&mut self, proxy: &KdeOutputDeviceModeV2) -> Option<&mut Mode> {
        self.modes.iter_mut().find(|known| known.proxy == *proxy).map(|known| &mut known.mode)
    }
}

struct Session { connection: Connection, queue: EventQueue<State>, state: State, manager: KdeOutputManagementV2 }

impl Session {
    fn open() -> Result<Self, String> {
        let (connection, globals, mut queue) = wayland::connect::<State>()?;
        let handle = queue.handle();
        let manager = globals.bind::<KdeOutputManagementV2, _, _>(&handle, 1..=MANAGEMENT, ()).map_err(|error| error.to_string())?;
        if globals.bind::<KdeOutputDeviceRegistryV2, _, _>(&handle, REGISTRY_FROM..=DEVICE, ()).is_err() {
            let old = globals.contents().with_list(|list| list.iter().filter(|global| global.interface == KdeOutputDeviceV2::interface().name)
                .map(|global| (global.name, global.version)).collect::<Vec<_>>());
            for (name, version) in old { globals.registry().bind::<KdeOutputDeviceV2, _, _>(name, version.min(DEVICE), &handle, ()); }
        }
        // KWin describes an output as soon as it is bound.
        connection.display().sync(&handle, ());
        let mut state = State::default();
        wayland::wait(&connection, &mut queue, &mut state, |state| state.synced)?;
        Ok(Self { connection, queue, state, manager })
    }

    fn output(&self, name: &str) -> Result<&Output, String> { self.state.outputs.iter().find(|output| output.name == name).ok_or_else(|| format!("{name} is gone")) }

    fn apply(mut self, configuration: &KdeOutputConfigurationV2) -> Result<(), String> {
        configuration.apply();
        wayland::wait(&self.connection, &mut self.queue, &mut self.state, |state| state.applied.is_some())?;
        self.state.applied.unwrap_or(Ok(()))
    }
}

impl Desktop for Kde {
    fn name(&self) -> String { "KWin".into() }

    fn screens(&self) -> Result<Vec<Screen>, String> {
        let session = Session::open()?;
        let can_switch = session.manager.version() >= HDR_FROM;
        let on: Vec<&Output> = session.state.outputs.iter().filter(|output| output.enabled).collect();
        let active = if on.len() > 1 { active_output() } else { None };
        Ok(on.into_iter().map(|output| {
            Screen {
                modes: session.state.modes.iter().filter(|known| known.output == output.proxy.id()).map(|known| known.mode.clone()).collect(),
                mode: session.state.modes.iter().find(|known| Some(known.proxy.id()) == output.current).map(|known| known.mode.clone()),
                hdr: match (output.hdr, output.capable && can_switch) { (true, _) => Hdr::On, (_, true) => Hdr::Off, _ => Hdr::Unsupported },
                focused: active.as_ref() == Some(&output.name),
                primary: output.priority == Some(1),
                name: output.name.clone(),
            }
        }).collect())
    }

    fn set_hdr(&self, screen: &str, on: bool) -> Result<(), String> {
        let session = Session::open()?;
        let output = session.output(screen)?;
        let mut wide = self.0.lock().unwrap();
        // Plasma's settings move the two together: HDR without wide colours shows pale ones.
        let colors = if on { wide.insert(screen.to_owned(), output.wide); true } else { wide.get(screen).copied().unwrap_or(false) };
        let configuration = session.manager.create_configuration(&session.queue.handle(), ());
        configuration.set_high_dynamic_range(&output.proxy, on.into());
        configuration.set_wide_color_gamut(&output.proxy, colors.into());
        session.apply(&configuration)?;
        // Not before: a refused restore is tried again.
        if !on { wide.remove(screen); }
        Ok(())
    }

    fn set_mode(&self, screen: &str, mode: &Mode) -> Result<(), String> {
        let session = Session::open()?;
        let output = session.output(screen)?;
        let known = session.state.modes.iter().find(|known| known.output == output.proxy.id() && known.mode == *mode)
            .ok_or_else(|| format!("{screen} no longer has this mode"))?;
        let configuration = session.manager.create_configuration(&session.queue.handle(), ());
        configuration.mode(&output.proxy, &known.proxy);
        session.apply(&configuration)
    }
}

/// Where the user works. Inside a sandbox KWin is not on the bus, and the first screen has to do.
fn active_output() -> Option<String> {
    let bus = super::mutter::session_bus().ok()?;
    bus.call_method(Some("org.kde.KWin"), "/KWin", Some("org.kde.KWin"), "activeOutputName", &()).ok()?.body().deserialize().ok()
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlCallback, ()> for State {
    fn event(state: &mut Self, _: &WlCallback, _: wl_callback::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) { state.synced = true; }
}

impl Dispatch<KdeOutputDeviceRegistryV2, ()> for State {
    fn event(state: &mut Self, _: &KdeOutputDeviceRegistryV2, event: kde_output_device_registry_v2::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        if let kde_output_device_registry_v2::Event::Output { output } = event { state.output(&output); }
    }
    event_created_child!(State, KdeOutputDeviceRegistryV2, [kde_output_device_registry_v2::EVT_OUTPUT_OPCODE => (KdeOutputDeviceV2, ())]);
}

impl Dispatch<KdeOutputDeviceV2, ()> for State {
    fn event(state: &mut Self, proxy: &KdeOutputDeviceV2, event: kde_output_device_v2::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        use kde_output_device_v2::Event;
        let output = state.output(proxy);
        match event {
            Event::Name { name } => output.name = name,
            Event::Enabled { enabled } => output.enabled = enabled != 0,
            Event::Capabilities { flags } => {
                let flags = u32::from(flags);
                output.capable = flags & u32::from(Capability::HighDynamicRange) != 0;
            }
            Event::HighDynamicRange { hdr_enabled } => output.hdr = hdr_enabled != 0,
            Event::WideColorGamut { wcg_enabled } => output.wide = wcg_enabled != 0,
            Event::Priority { priority } => output.priority = Some(priority),
            Event::CurrentMode { mode } => output.current = Some(mode.id()),
            Event::Mode { mode } => state.modes.push(OutputMode { proxy: mode, output: proxy.id(), mode: Mode::default() }),
            _ => {}
        }
    }

    event_created_child!(State, KdeOutputDeviceV2, [kde_output_device_v2::EVT_MODE_OPCODE => (KdeOutputDeviceModeV2, ())]);
}

impl Dispatch<KdeOutputDeviceModeV2, ()> for State {
    fn event(state: &mut Self, proxy: &KdeOutputDeviceModeV2, event: kde_output_device_mode_v2::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        use kde_output_device_mode_v2::Event;
        if matches!(event, Event::Removed) { state.modes.retain(|known| known.proxy != *proxy); return; }
        let Some(mode) = state.mode(proxy) else { return };
        match event {
            Event::Size { width, height } => (mode.width, mode.height) = (width, height),
            Event::Refresh { refresh } => mode.refresh = refresh.max(0) as u32,
            _ => {}
        }
    }
}

impl Dispatch<KdeOutputConfigurationV2, ()> for State {
    fn event(state: &mut Self, _: &KdeOutputConfigurationV2, event: kde_output_configuration_v2::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        use kde_output_configuration_v2::Event;
        match event {
            Event::Applied => state.applied = Some(Ok(())),
            // The reason comes before `failed`, from version 12 on.
            Event::FailureReason { reason } => state.applied = Some(Err(format!("KWin refused: {reason}"))),
            Event::Failed if state.applied.is_none() => state.applied = Some(Err("KWin refused the display settings".into())),
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(State: KdeOutputManagementV2);
wayland_client::delegate_noop!(State: ignore KdeModeListV2);
