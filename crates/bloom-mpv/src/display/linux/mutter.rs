//! GNOME, and what else is built on Mutter. It answers on D-Bus and gives Wayland clients nothing.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use zbus::blocking::{Connection, connection};
use zbus::zvariant::{OwnedValue, Value};

use super::super::desktop::{Desktop, Hdr, Mode, Screen};

type Properties = HashMap<String, OwnedValue>;
type Spec = (String, String, String, String);
type ModeInfo = (String, i32, i32, f64, f64, Vec<f64>, Properties);
type Monitor = (Spec, Vec<ModeInfo>, Properties);
type Placed = (i32, i32, f64, u32, bool, Vec<Spec>, Properties);
type State = (u32, Vec<Monitor>, Vec<Placed>, Properties);
type MonitorSetting = (String, String, HashMap<&'static str, Value<'static>>);
type Setting = (i32, i32, f64, u32, bool, Vec<MonitorSetting>);

/// Mutter's colour modes.
const DEFAULT: u32 = 0;
const BT2100: u32 = 1;

/// How `ApplyMonitorsConfig` treats the settings.
#[derive(Clone, Copy)]
#[repr(u32)]
enum Method {
    /// Only says whether they would do.
    #[cfg_attr(not(test), expect(dead_code, reason = "for a check on a real screen that leaves it alone"))]
    Verify = 0,
    /// Never written to `monitors.xml`, so the user's own settings stay the way back.
    Temporary = 1,
}

/// Mutter's service, or that of a fork of it.
#[derive(Clone, Copy)]
struct Service { name: &'static str, path: &'static str, interface: &'static str }

const SERVICES: [Service; 2] = [
    Service { name: "org.gnome.Mutter.DisplayConfig", path: "/org/gnome/Mutter/DisplayConfig", interface: "org.gnome.Mutter.DisplayConfig" },
    Service { name: "org.cinnamon.Muffin.DisplayConfig", path: "/org/cinnamon/Muffin/DisplayConfig", interface: "org.cinnamon.Muffin.DisplayConfig" },
];

pub(super) struct Mutter { service: Service, before: Mutex<HashMap<String, u32>> }

pub(super) fn session_bus() -> zbus::Result<Connection> { connection::Builder::session()?.method_timeout(Duration::from_secs(4)).build() }

fn number(properties: &Properties, key: &str) -> Option<u32> { properties.get(key)?.downcast_ref::<u32>().ok() }
fn flag(properties: &Properties, key: &str) -> bool { properties.get(key).is_some_and(|value| value.downcast_ref::<bool>().unwrap_or(false)) }
fn numbers(properties: &Properties, key: &str) -> Vec<u32> { properties.get(key).and_then(|value| Vec::<u32>::try_from(value.try_clone().ok()?).ok()).unwrap_or_default() }

fn mode((id, width, height, refresh, ..): &ModeInfo) -> Mode { Mode { width: *width, height: *height, refresh: (refresh * 1000.0).round() as u32, id: id.clone() } }
fn is_current(info: &ModeInfo) -> bool { flag(&info.6, "is-current") }
fn is_usable((.., properties): &ModeInfo) -> bool {
    // A film wants its fixed rate, not one the screen may leave.
    let variable = properties.get("refresh-rate-mode").and_then(|value| value.downcast_ref::<&str>().ok()) == Some("variable");
    !variable && !flag(properties, "is-interlaced")
}

fn screens((_, monitors, placed, _): &State) -> Vec<Screen> {
    let place = |connector: &str| placed.iter().find(|place| place.5.iter().any(|spec| spec.0 == connector));
    monitors.iter().filter_map(|((connector, ..), modes, properties)| {
        let place = place(connector)?;
        Some(Screen {
            name: connector.clone(),
            modes: modes.iter().filter(|info| is_usable(info)).map(mode).collect(),
            mode: modes.iter().find(|info| is_current(info)).map(mode),
            hdr: if number(properties, "color-mode") == Some(BT2100) { Hdr::On }
                else if numbers(properties, "supported-color-modes").contains(&BT2100) { Hdr::Off } else { Hdr::Unsupported },
            // Mutter keeps to itself which screen has the focus.
            focused: false,
            primary: place.4,
        })
    }).collect()
}

/// What Bloom changes about one screen.
struct Change<'a> { screen: &'a str, mode: Option<&'a str>, colors: Option<u32> }

/// Mutter takes all screens at once and resets what is left out, so this repeats everything it told.
fn settings((_, monitors, placed, _): &State, change: &Change) -> Result<Vec<Setting>, String> {
    let monitor = |connector: &str| monitors.iter().find(|(spec, ..)| spec.0 == connector).ok_or_else(|| format!("{connector} is gone"));
    monitor(change.screen)?;
    placed.iter().map(|(x, y, scale, transform, primary, shown, _)| {
        let shown = shown.iter().map(|(connector, ..)| {
            let (_, modes, known) = monitor(connector)?;
            let changed = connector == change.screen;
            let current = || modes.iter().find(|info| is_current(info)).map(|info| info.0.as_str());
            let mode = change.mode.filter(|_| changed).or_else(current).ok_or_else(|| format!("{connector} shows nothing"))?;
            let mut properties: HashMap<&'static str, Value<'static>> = HashMap::new();
            if let Some(colors) = change.colors.filter(|_| changed).or_else(|| number(known, "color-mode")) { properties.insert("color-mode", colors.into()); }
            if let Some(range) = number(known, "rgb-range") { properties.insert("rgb-range", range.into()); }
            if flag(known, "is-underscanning") { properties.insert("underscanning", true.into()); }
            Ok((connector.clone(), mode.to_owned(), properties))
        }).collect::<Result<_, String>>()?;
        Ok((*x, *y, *scale, *transform, *primary, shown))
    }).collect()
}

fn general_settings((_, monitors, _, properties): &State) -> HashMap<&'static str, Value<'static>> {
    let mut general: HashMap<&'static str, Value<'static>> = HashMap::new();
    if flag(properties, "supports-changing-layout-mode") && let Some(layout) = number(properties, "layout-mode") { general.insert("layout-mode", layout.into()); }
    let leased: Vec<Spec> = monitors.iter().filter(|(.., known)| flag(known, "is-for-lease")).map(|(spec, ..)| spec.clone()).collect();
    if !leased.is_empty() { general.insert("monitors-for-lease", leased.into()); }
    general
}

impl Mutter {
    pub fn find() -> Option<Self> {
        let bus = session_bus().ok()?;
        SERVICES.into_iter().map(|service| Self { service, before: Mutex::default() }).find(|mutter| mutter.state(&bus).is_ok())
    }

    fn state(&self, bus: &Connection) -> Result<State, String> {
        let answer = bus.call_method(Some(self.service.name), self.service.path, Some(self.service.interface), "GetCurrentState", &());
        answer.and_then(|answer| answer.body().deserialize()).map_err(|error| format!("{} does not answer: {error}", self.service.name))
    }

    fn apply(&self, bus: &Connection, state: &State, change: &Change, method: Method) -> Result<(), String> {
        let request = (state.0, method as u32, settings(state, change)?, general_settings(state));
        bus.call_method(Some(self.service.name), self.service.path, Some(self.service.interface), "ApplyMonitorsConfig", &request)
            .map(drop).map_err(|error| format!("the display settings were refused: {error}"))
    }
}

fn no_bus(error: zbus::Error) -> String { format!("no session bus: {error}") }

impl Desktop for Mutter {
    fn name(&self) -> String { self.service.name.into() }
    fn screens(&self) -> Result<Vec<Screen>, String> { Ok(screens(&self.state(&session_bus().map_err(no_bus)?)?)) }

    fn set_hdr(&self, screen: &str, on: bool) -> Result<(), String> {
        let bus = session_bus().map_err(no_bus)?;
        let state = self.state(&bus)?;
        let mut before = self.before.lock().unwrap();
        let colors = if on {
            let current = state.1.iter().find(|(spec, ..)| spec.0 == screen).and_then(|(.., known)| number(known, "color-mode"));
            before.entry(screen.to_owned()).or_insert(current.unwrap_or(DEFAULT));
            BT2100
        } else {
            before.get(screen).copied().unwrap_or(DEFAULT)
        };
        self.apply(&bus, &state, &Change { screen, mode: None, colors: Some(colors) }, Method::Temporary)?;
        if !on { before.remove(screen); }
        Ok(())
    }

    fn set_mode(&self, screen: &str, mode: &Mode) -> Result<(), String> {
        let bus = session_bus().map_err(no_bus)?;
        let state = self.state(&bus)?;
        self.apply(&bus, &state, &Change { screen, mode: Some(&mode.id), colors: None }, Method::Temporary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(value: impl Into<Value<'static>>) -> OwnedValue { value.into().try_into().unwrap() }
    fn properties(known: Vec<(&str, OwnedValue)>) -> Properties { known.into_iter().map(|(key, value)| (key.to_owned(), value)).collect() }
    fn spec(connector: &str) -> Spec { (connector.into(), "AOC".into(), "TV".into(), "1".into()) }
    fn info(id: &str, refresh: f64, known: Vec<(&str, OwnedValue)>) -> ModeInfo { (id.into(), 3840, 2160, refresh, 2.0, vec![1.0, 2.0], properties(known)) }

    /// A TV in SDR and a laptop's own screen, which has neither HDR nor colour modes.
    fn state() -> State {
        let tv = (spec("HDMI-1"), vec![
            info("4k@60", 59.996_623, vec![("is-current", owned(true))]), info("4k@24", 23.976_025, vec![]),
            info("4k@60+vrr", 59.996_623, vec![("refresh-rate-mode", owned("variable"))]), info("4ki@50", 50.0, vec![("is-interlaced", owned(true))]),
        ], properties(vec![("color-mode", owned(2_u32)), ("supported-color-modes", owned(vec![0_u32, 2, 1])), ("rgb-range", owned(3_u32)), ("is-underscanning", owned(true))]));
        let laptop = (spec("eDP-1"), vec![info("2k@60", 60.0, vec![("is-current", owned(true))])], properties(vec![("is-for-lease", owned(false))]));
        let off = (spec("DP-1"), vec![info("x", 60.0, vec![])], Properties::new());
        (7, vec![tv, laptop, off], vec![(0, 0, 2.0, 0, false, vec![spec("eDP-1")], Properties::new()), (1920, 0, 2.0, 1, true, vec![spec("HDMI-1")], Properties::new())],
            properties(vec![("layout-mode", owned(1_u32)), ("supports-changing-layout-mode", owned(true))]))
    }

    #[test]
    fn reads_what_mutter_tells() {
        let screens = screens(&state());
        assert_eq!(screens.len(), 2, "one is off");
        let tv = &screens[0];
        assert_eq!((tv.name.as_str(), tv.hdr, tv.primary), ("HDMI-1", Hdr::Off, true));
        assert_eq!(tv.modes.iter().map(|mode| (mode.id.as_str(), mode.refresh)).collect::<Vec<_>>(), [("4k@60", 59_997), ("4k@24", 23_976)]);
        assert_eq!(tv.mode.as_ref().map(|mode| mode.id.as_str()), Some("4k@60"));
        assert_eq!((screens[1].hdr, screens[1].primary), (Hdr::Unsupported, false));
    }

    #[test]
    fn a_change_keeps_everything_else() {
        let settings = settings(&state(), &Change { screen: "HDMI-1", mode: Some("4k@24"), colors: Some(BT2100) }).unwrap();
        let (x, y, scale, transform, primary, shown) = &settings[1];
        assert_eq!((*x, *y, *scale, *transform, *primary), (1920, 0, 2.0, 1, true));
        assert_eq!((shown[0].0.as_str(), shown[0].1.as_str()), ("HDMI-1", "4k@24"));
        assert_eq!(shown[0].2, HashMap::from([("color-mode", BT2100.into()), ("rgb-range", 3_u32.into()), ("underscanning", true.into())]));
        assert_eq!(settings[0].5, [("eDP-1".to_owned(), "2k@60".to_owned(), HashMap::new())], "older versions know no colour modes");
        // A new mode alone leaves the colours as they are.
        let settings = super::settings(&state(), &Change { screen: "HDMI-1", mode: Some("4k@24"), colors: None }).unwrap();
        assert_eq!(settings[1].5[0].2["color-mode"], 2_u32.into());
        assert!(super::settings(&state(), &Change { screen: "DP-9", mode: None, colors: None }).is_err());
        assert_eq!(general_settings(&state()), HashMap::from([("layout-mode", 1_u32.into())]));
    }

    #[test]
    #[ignore = "asks this computer's GNOME whether it would switch, and changes nothing"]
    fn this_gnome_would_switch() {
        let (mutter, bus) = (Mutter::find().unwrap(), session_bus().unwrap());
        let state = mutter.state(&bus).unwrap();
        for screen in screens(&state) {
            let film = super::super::super::desktop::mode_for(&screen, 23.976).cloned();
            let change = Change { screen: &screen.name, mode: film.as_ref().map(|mode| mode.id.as_str()), colors: (screen.hdr != Hdr::Unsupported).then_some(BT2100) };
            println!("{} to {:?}, HDR {:?}", screen.name, change.mode, screen.hdr);
            mutter.apply(&bus, &state, &change, Method::Verify).unwrap();
        }
    }
}
