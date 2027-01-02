//! Controllers on Linux, straight from `/dev/input`. No library needs to be installed for it.

use super::mapping::{Identity, Layout, Mapping, Reading};
use super::{Button, Pads};
use crate::logging::category;
use evdev::{AbsInfo, Device, EventType};
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const DEVICES: &str = "/dev/input";

#[derive(Default)]
pub(in crate::input) struct Evdev {
    open: Option<Open>,
    /// Devices looked at and found to be something else. Opening them again could wake them.
    others: HashSet<PathBuf>,
}

struct Open { device: Device, mapping: Mapping, state: DeviceState }

struct DeviceState { keys: HashSet<u16>, axes: HashMap<u16, (AbsInfo, i32)> }

impl Reading for DeviceState {
    fn key(&self, code: u16) -> bool { self.keys.contains(&code) }

    fn axis(&self, code: u16) -> f32 {
        let Some((range, value)) = self.axes.get(&code) else { return 0.0 };
        let (low, high) = (range.minimum() as f32, range.maximum() as f32);
        if high <= low { 0.0 } else { ((*value as f32 - low) / (high - low) * 2.0 - 1.0).clamp(-1.0, 1.0) }
    }
}

impl Pads for Evdev {
    fn poll(&mut self) -> Option<Vec<Button>> {
        if self.open.is_none() { self.open = self.search(); }
        let open = self.open.as_mut()?;
        if !open.read() { self.open = None; return None; }
        Some(open.mapping.held(&open.state))
    }
}

impl Evdev {
    fn search(&mut self) -> Option<Open> {
        let mut paths: Vec<(u32, PathBuf)> = std::fs::read_dir(DEVICES).ok()?.flatten()
            .filter_map(|entry| Some((entry.file_name().to_str()?.strip_prefix("event")?.parse().ok()?, entry.path())))
            .collect();
        paths.sort();
        self.others.retain(|path| paths.iter().any(|(_, known)| known == path));
        for (_, path) in paths {
            if self.others.contains(&path) { continue; }
            // A new device is not readable until udev has set its permissions, so that is no
            // reason to stop looking at it. Keyboards and mice never become readable.
            let Ok(device) = Device::open(&path) else { continue };
            match Open::new(device, &path) { Some(open) => return Some(open), None => { self.others.insert(path); } }
        }
        None
    }
}

impl Open {
    fn new(device: Device, path: &Path) -> Option<Self> {
        let id = device.input_id();
        let name = device.name().unwrap_or_default().to_owned();
        let identity = Identity { bus: id.bus_type().0, vendor: id.vendor(), product: id.product(), version: id.version(), name };
        let keys = device.supported_keys().into_iter().flat_map(|keys| keys.iter()).map(|key| key.0);
        let axes: HashMap<u16, (AbsInfo, i32)> = device.get_absinfo().ok()?.map(|(code, info)| (code.0, (info, info.value()))).collect();
        let own = std::env::var("SDL_GAMECONTROLLERCONFIG").unwrap_or_default();
        let mapping = Mapping::find(&identity, &Layout::new(keys, axes.keys().copied()), &own)?;
        device.set_nonblocking(true).ok()?;
        let keys = device.get_key_state().ok()?.iter().map(|key| key.0).collect();
        log::info!(target: category::INPUT_BINDINGS, "Using the controller {} at {}", identity.name, path.display());
        Some(Self { device, mapping, state: DeviceState { keys, axes } })
    }

    /// Takes in what changed. False once the controller is gone.
    fn read(&mut self) -> bool {
        let Self { device, state, .. } = self;
        loop {
            // evdev fills in what the kernel had to drop.
            let events = match device.fetch_events() {
                Ok(events) => events,
                Err(error) if error.kind() == ErrorKind::WouldBlock => return true,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => {
                    log::info!(target: category::INPUT_BINDINGS, "The controller is gone: {error}");
                    return false;
                }
            };
            for event in events {
                if event.event_type() == EventType::KEY {
                    if event.value() == 0 { state.keys.remove(&event.code()); } else { state.keys.insert(event.code()); }
                } else if event.event_type() == EventType::ABSOLUTE && let Some((_, value)) = state.axes.get_mut(&event.code()) {
                    *value = event.value();
                }
            }
        }
    }
}
