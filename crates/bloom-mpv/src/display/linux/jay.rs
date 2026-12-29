//! Jay shows its output management only to programs that the user allowed it for. Its own program
//! may always use it, and also does HDR.

use std::collections::HashMap;
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use super::super::desktop::{Desktop, Hdr, Mode, Screen};
use crate::child::{Cancel, Placement, RunLimits, run};

const LIMITS: RunLimits = RunLimits { deadline: Duration::from_secs(2), output: 4 * 1024 * 1024, placement: Placement::Isolated };
const HDR: [&str; 2] = ["bt2020", "pq"];

#[derive(Default)]
pub(super) struct Jay(Mutex<Before>);

/// What Bloom changed, as it was.
#[derive(Default)]
struct Before { colors: HashMap<String, [String; 2]>, protocol_was_off: bool }

/// Whether programs may show HDR at all. Off by default, and read by each when it starts.
const PROTOCOL: &str = "color-management";

impl Jay {
    pub fn is_running() -> bool {
        std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|names| names.split(':').any(|name| name.eq_ignore_ascii_case("jay")))
    }

    fn run(arguments: &[&str]) -> Result<Vec<u8>, String> {
        let mut command = Command::new("jay");
        command.args(arguments);
        match run(command, LIMITS, &Cancel::default()) {
            Ok(done) if done.status.success() => Ok(done.output),
            Ok(done) => Err(format!("jay ended with {}", done.status)),
            Err(_) => Err("jay does not answer".into()),
        }
    }

    fn ask(arguments: &[&str]) -> Result<Value, String> {
        serde_json::from_slice(&Self::run(arguments)?).map_err(|error| format!("jay's answer makes no sense: {error}"))
    }

    fn state() -> Result<Value, String> { Self::ask(&["--json", "randr", "show", "--modes"]) }
}

fn connectors(state: &Value) -> impl Iterator<Item = &Value> {
    state["drm_devices"].as_array().into_iter().flatten().flat_map(|card| card["connectors"].as_array().into_iter().flatten())
}

fn colors(output: &Value) -> [String; 2] { ["current_color_space", "current_eotf"].map(|key| output[key].as_str().unwrap_or("default").to_owned()) }

fn hdr(output: &Value) -> Hdr {
    let offers = |key: &str, value: &str| output[key].as_array().is_some_and(|known| known.iter().any(|known| known == value));
    if colors(output) == HDR { Hdr::On } else if offers("supported_color_spaces", HDR[0]) && offers("supported_eotfs", HDR[1]) { Hdr::Off } else { Hdr::Unsupported }
}

fn mode(value: &Value) -> Option<Mode> {
    let number = |key: &str| value[key].as_u64().and_then(|number| u32::try_from(number).ok());
    Some(Mode { width: i32::try_from(number("width")?).ok()?, height: i32::try_from(number("height")?).ok()?, refresh: number("refresh_rate_millihz")?, id: String::new() })
}

fn screens(state: &Value) -> Vec<Screen> {
    connectors(state).filter(|connector| connector["enabled"] == true && connector["output"].is_object()).filter_map(|connector| {
        let output = &connector["output"];
        Some(Screen {
            name: connector["name"].as_str()?.to_owned(),
            modes: output["modes"].as_array().into_iter().flatten().filter_map(mode).collect(),
            mode: mode(&output["mode"]), hdr: hdr(output), focused: false, primary: false,
        })
    }).collect()
}

impl Desktop for Jay {
    fn name(&self) -> String { "Jay".into() }
    fn screens(&self) -> Result<Vec<Screen>, String> { Ok(screens(&Self::state()?)) }
    /// It calls the screen SDR all along.
    fn announces_hdr(&self) -> bool { false }

    fn set_hdr(&self, screen: &str, on: bool) -> Result<(), String> {
        let mut before = self.0.lock().unwrap();
        let [space, curve] = if on {
            if !before.colors.contains_key(screen) {
                let known = connectors(&Self::state()?).find(|connector| connector["name"] == screen).map(|connector| colors(&connector["output"]));
                before.colors.insert(screen.to_owned(), known.ok_or_else(|| format!("{screen} is gone"))?);
            }
            HDR.map(String::from)
        } else {
            before.colors.get(screen).cloned().unwrap_or_else(|| ["default", "default"].map(String::from))
        };
        // First, because a screen in HDR counts as switched, and without this mpv could not use it.
        if on && Self::ask(&["--json", PROTOCOL, "status"])?["enabled"] == false {
            Self::run(&[PROTOCOL, "enable"])?;
            before.protocol_was_off = true;
        }
        let switched = Self::run(&["randr", "output", screen, "colors", "set", &space, &curve]);
        if on && switched.is_ok() { return Ok(()); }
        // The screen matters more than the protocol, which can go off with the next title.
        if before.protocol_was_off && (on || switched.is_ok()) {
            match Self::run(&[PROTOCOL, "disable"]) {
                Ok(_) => before.protocol_was_off = false,
                Err(error) => log::warn!("Jay still lets programs show HDR: {error}"),
            }
        }
        switched?;
        before.colors.remove(screen);
        Ok(())
    }

    fn set_mode(&self, screen: &str, mode: &Mode) -> Result<(), String> {
        Self::run(&["randr", "output", screen, "mode", &mode.width.to_string(), &mode.height.to_string(), &format!("{:.3}", mode.hz())]).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_jay_tells() {
        let state = serde_json::json!({ "drm_devices": [{ "connectors": [
            { "name": "HDMI-A-1", "enabled": true, "output": {
                "mode": { "width": 3840, "height": 2160, "refresh_rate_millihz": 60000 },
                "modes": [{ "width": 3840, "height": 2160, "refresh_rate_millihz": 60000, "current": true }, { "width": 3840, "height": 2160, "refresh_rate_millihz": 23976 }],
                "supported_color_spaces": ["bt2020"], "supported_eotfs": ["pq"], "current_color_space": "default", "current_eotf": "default" } },
            { "name": "DP-1", "enabled": true }, { "name": "DP-2", "enabled": false, "output": {} },
        ] }] });
        let screens = screens(&state);
        assert_eq!(screens.len(), 1, "one has no display and one is off");
        assert_eq!((screens[0].name.as_str(), screens[0].hdr, screens[0].modes.len()), ("HDMI-A-1", Hdr::Off, 2));
        assert_eq!(screens[0].mode.as_ref(), screens[0].modes.first());
    }

    #[test]
    fn hdr_is_colours_and_curve() {
        let output = |colors: &str, curve: &str| serde_json::json!({ "supported_color_spaces": ["bt2020"], "supported_eotfs": ["pq"], "current_color_space": colors, "current_eotf": curve });
        assert_eq!(hdr(&output("bt2020", "pq")), Hdr::On);
        assert_eq!(hdr(&output("bt2020", "default")), Hdr::Off);
        assert_eq!(hdr(&serde_json::json!({ "current_color_space": "default" })), Hdr::Unsupported);
        assert_eq!(hdr(&Value::Null), Hdr::Unsupported);
    }
}
