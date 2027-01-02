//! HDR on the `wlr-output-management` desktops that can switch it while running, each through its
//! own socket.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::super::desktop::Hdr;
use super::edid;

const PATIENCE: Duration = Duration::from_secs(2);
/// No answer is anywhere near this long.
const LONGEST_ANSWER: u64 = 4 * 1024 * 1024;

pub(super) trait HdrControl: Send + Sync {
    fn name(&self) -> &'static str;
    /// The screens by connector.
    fn states(&self) -> Result<HashMap<String, Hdr>, String>;
    fn set(&self, screen: &str, on: bool) -> Result<(), String>;
}

/// The control of the desktop Bloom was started in.
pub(super) fn find() -> Option<Box<dyn HdrControl>> {
    let path = |name| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let runtime = path("XDG_RUNTIME_DIR");
    if let Some(instance) = path("HYPRLAND_INSTANCE_SIGNATURE") {
        let socket = runtime?.join("hypr").join(instance).join(".socket.sock");
        return Some(Box::new(Hyprland { socket, takes_hdr: edid::takes_hdr, before: Mutex::default() }));
    }
    if let Some(socket) = path("MANGO_INSTANCE_SIGNATURE") { return Some(Box::new(Mango { socket, takes_hdr: edid::takes_hdr, only_promises: AtomicBool::new(false) })); }
    if let Some(socket) = path("UMBRIEL_SOCKET") { return Some(Box::new(Umbriel { socket, before: Mutex::default(), told: AtomicBool::new(false) })); }
    path("SWAYSOCK").map(|socket| Box::new(Sway(socket)) as Box<dyn HdrControl>)
}

fn open(socket: &Path) -> Result<UnixStream, String> {
    let stream = UnixStream::connect(socket).map_err(|error| format!("no answer from {}: {error}", socket.display()))?;
    stream.set_read_timeout(Some(PATIENCE)).and_then(|()| stream.set_write_timeout(Some(PATIENCE))).map_err(|error| error.to_string())?;
    Ok(stream)
}

fn lost(error: std::io::Error) -> String { format!("the desktop's socket failed: {error}") }
fn parsed(text: &[u8]) -> Result<Value, String> { serde_json::from_slice(text).map_err(|error| format!("the desktop's answer makes no sense: {error}")) }
fn named(screen: &Value) -> Option<String> { Some(screen["name"].as_str()?.to_owned()) }

/// One line there, one line of JSON back.
fn ask_line(socket: &Path, request: &str) -> Result<Value, String> {
    use std::io::BufRead;
    let mut stream = open(socket)?;
    stream.write_all(format!("{request}\n").as_bytes()).map_err(lost)?;
    let mut answer = Vec::new();
    std::io::BufReader::new(stream.take(LONGEST_ANSWER)).read_until(b'\n', &mut answer).map_err(lost)?;
    parsed(&answer)
}

/// Sway from 1.12, and the i3 protocol it speaks.
struct Sway(PathBuf);

impl Sway {
    fn ask(&self, kind: u32, text: &str) -> Result<Value, String> {
        const MAGIC: &[u8] = b"i3-ipc";
        let mut stream = open(&self.0)?;
        let message = [MAGIC, &(text.len() as u32).to_ne_bytes(), &kind.to_ne_bytes(), text.as_bytes()].concat();
        stream.write_all(&message).map_err(lost)?;
        let mut head = [0; 14];
        stream.read_exact(&mut head).map_err(lost)?;
        let length = u32::from_ne_bytes([head[6], head[7], head[8], head[9]]);
        if !head.starts_with(MAGIC) || u64::from(length) > LONGEST_ANSWER { return Err("this is not Sway's socket".into()); }
        let mut answer = vec![0; length as usize];
        stream.read_exact(&mut answer).map_err(lost)?;
        parsed(&answer)
    }
}

impl HdrControl for Sway {
    fn name(&self) -> &'static str { "Sway" }

    fn states(&self) -> Result<HashMap<String, Hdr>, String> {
        const GET_OUTPUTS: u32 = 3;
        let outputs = self.ask(GET_OUTPUTS, "")?;
        Ok(outputs.as_array().into_iter().flatten().filter_map(|output| {
            // `features` counts the renderer in: only the Vulkan one does HDR.
            let hdr = match (output["hdr"].as_bool(), output["features"]["hdr"].as_bool()) { (Some(true), _) => Hdr::On, (_, Some(true)) => Hdr::Off, _ => Hdr::Unsupported };
            Some((named(output)?, hdr))
        }).collect())
    }

    fn set(&self, screen: &str, on: bool) -> Result<(), String> {
        const RUN_COMMAND: u32 = 0;
        let answer = self.ask(RUN_COMMAND, &format!("output \"{screen}\" hdr {}", if on { "on" } else { "off" }))?;
        match answer[0]["success"].as_bool() { Some(true) => Ok(()), _ => Err(format!("Sway refused: {}", answer[0]["error"].as_str().unwrap_or("no reason"))) }
    }
}

/// Hyprland from 0.50 turns HDR on by itself for a full-screen window that shows it, and off after
/// it. That is `render:cm_auto_hdr`, on by default. Bloom relies on it and, where the user has it
/// off, turns it on for the film: rewriting their monitor's rule could lose parts of it.
struct Hyprland { socket: PathBuf, takes_hdr: fn(&str) -> bool, before: Mutex<Option<i64>> }

impl Hyprland {
    fn ask(&self, request: &str) -> Result<String, String> {
        let mut stream = open(&self.socket)?;
        stream.write_all(request.as_bytes()).map_err(lost)?;
        let mut answer = String::new();
        stream.take(LONGEST_ANSWER).read_to_string(&mut answer).map_err(lost)?;
        Ok(answer)
    }

    /// `None` before Hyprland had it.
    fn automatic(&self) -> Result<Option<i64>, String> { Ok(parsed(self.ask("j/getoption render:cm_auto_hdr")?.as_bytes()).ok().and_then(|option| option["int"].as_i64())) }

    fn set_automatic(&self, value: i64) -> Result<(), String> {
        // The settings are either in Hyprland's old format or in Lua, and each has its own request.
        let answer = self.ask(&format!("/keyword render:cm_auto_hdr {value}"))?;
        if answer.trim() == "ok" { return Ok(()); }
        let answer = self.ask(&format!("/eval hl.config({{ render = {{ cm_auto_hdr = {value} }} }})"))?;
        if answer.trim() == "ok" { Ok(()) } else { Err(format!("Hyprland refused: {}", answer.trim())) }
    }
}

impl HdrControl for Hyprland {
    fn name(&self) -> &'static str { "Hyprland" }

    fn states(&self) -> Result<HashMap<String, Hdr>, String> {
        let monitors = parsed(self.ask("j/monitors")?.as_bytes())?;
        let automatic = self.automatic()?;
        Ok(monitors.as_array().into_iter().flatten().filter_map(|monitor| {
            let name = named(monitor)?;
            let hdr = match monitor["colorManagementPreset"].as_str() {
                Some("hdr" | "hdredid") => Hdr::On,
                _ => match automatic { Some(value) if (self.takes_hdr)(&name) => if value != 0 { Hdr::Automatic } else { Hdr::Off }, _ => Hdr::Unsupported },
            };
            Some((name, hdr))
        }).collect())
    }

    fn set(&self, _: &str, on: bool) -> Result<(), String> {
        let mut before = self.before.lock().unwrap();
        if on {
            let current = self.automatic()?.ok_or("this Hyprland is too old for HDR")?;
            self.set_automatic(1)?;
            before.get_or_insert(current);
        } else if let Some(value) = *before {
            self.set_automatic(value)?;
            *before = None;
        }
        Ok(())
    }
}

/// Mango. Only its `wl-only` edition with the Vulkan renderer does HDR. The usual one calls the same
/// command a success and leaves the screen alone, and nothing else tells the two apart.
struct Mango { socket: PathBuf, takes_hdr: fn(&str) -> bool, only_promises: AtomicBool }

/// How long Mango gets for the switch it reported.
const MANGO_SWITCH: Duration = Duration::from_millis(800);

impl HdrControl for Mango {
    fn name(&self) -> &'static str { "Mango" }

    fn states(&self) -> Result<HashMap<String, Hdr>, String> {
        let answer = ask_line(&self.socket, "get all-monitors")?;
        let no_hdr = self.only_promises.load(Ordering::Relaxed);
        Ok(answer["monitors"].as_array().into_iter().flatten().filter_map(|monitor| {
            let name = named(monitor)?;
            let hdr = match monitor["is_hdr"].as_bool() { Some(true) => Hdr::On, Some(false) if !no_hdr && (self.takes_hdr)(&name) => Hdr::Off, _ => Hdr::Unsupported };
            Some((name, hdr))
        }).collect())
    }

    fn set(&self, screen: &str, on: bool) -> Result<(), String> {
        let answer = ask_line(&self.socket, &format!("dispatch togglehdr,{},{screen}", if on { "on" } else { "off" }))?;
        if let Some(error) = answer["error"].as_str() { return Err(format!("Mango refused: {error}")); }
        if !on { return Ok(()); }
        let until = Instant::now() + MANGO_SWITCH;
        while self.states()?.get(screen) != Some(&Hdr::On) {
            if Instant::now() >= until {
                // Every film would wait for this in vain.
                self.only_promises.store(true, Ordering::Relaxed);
                return Err("this Mango has no HDR; that needs its wl-only edition and WLR_RENDERER=vulkan".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }
}

/// Umbriel turns HDR on by itself for full-screen HDR where the screen's `hdr` is `auto`. It is
/// `off` by default, so Bloom sets it to `auto` for the film. From 1.1 on, a setting can be changed
/// until Umbriel exits, without touching the user's file.
struct Umbriel { socket: PathBuf, before: Mutex<Option<Changed>>, told: AtomicBool }

/// The setting Bloom changed, and what an earlier such change had made of it.
struct Changed { key: String, earlier: Option<String> }

impl Umbriel {
    fn ask(&self, command: &str, args: &[&str]) -> Result<Value, String> {
        let mut answer = ask_line(&self.socket, &serde_json::json!({ "cmd": command, "args": args }).to_string())?;
        match answer.get("err") { Some(error) => Err(error.as_str().unwrap_or("no reason").to_owned()), None => Ok(answer["ok"].take()) }
    }

    /// The `[output]` sections of the settings. An error means that they cannot be changed.
    fn sections(&self) -> Result<Vec<String>, String> {
        match self.ask("config-get", &["output"]) {
            Ok(answer) => Ok(answer["value"].as_object().map(|sections| sections.keys().cloned().collect()).unwrap_or_default()),
            // There is none yet.
            Err(error) if error.starts_with("unknown config key") => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// A section named after the monitor beats one named after its connector, whatever each says.
    fn key(&self, screen: &str) -> Result<String, String> {
        let outputs = self.ask("outputs", &[])?;
        let monitor = outputs.as_array().into_iter().flatten().find(|output| output["name"] == screen).and_then(|output| output["config_name"].as_str());
        let sections = self.sections()?;
        let section = |name: &str| sections.iter().find(|section| section.eq_ignore_ascii_case(name));
        let name = monitor.and_then(section).or_else(|| section(screen)).map_or(screen, String::as_str);
        // TOML quotes and escapes like JSON.
        Ok(format!("output.{}.hdr", Value::from(name)))
    }
}

impl HdrControl for Umbriel {
    fn name(&self) -> &'static str { "Umbriel" }

    fn states(&self) -> Result<HashMap<String, Hdr>, String> {
        let colours = self.ask("color", &[])?;
        let renders = colours["renderer"]["output_color_transform"] == true;
        let mut can_change = None;
        Ok(colours["outputs"].as_array().into_iter().flatten().filter_map(|output| {
            let name = named(output)?;
            let has = |list: &str, name: &str| output[list].as_array().is_some_and(|list| list.iter().any(|known| known == name));
            let takes_hdr = renders && has("supported_transfer_functions", "PQ") && has("supported_primaries", "BT.2020");
            let hdr = match (output["hdr_active"].as_bool(), output["hdr_mode"].as_str()) {
                (Some(true), _) => Hdr::On,
                _ if !takes_hdr => Hdr::Unsupported,
                (_, Some("auto" | "fullscreen")) => Hdr::Automatic,
                (_, Some("off")) if *can_change.get_or_insert_with(|| self.sections().is_ok()) => Hdr::Off,
                (_, Some("off")) => {
                    if !self.told.swap(true, Ordering::Relaxed) { log::info!("this Umbriel cannot switch HDR for a film; set hdr = \"auto\" for {name} in its settings"); }
                    Hdr::Unsupported
                }
                // Asked for, and yet not on.
                _ => Hdr::Unsupported,
            };
            Some((name, hdr))
        }).collect())
    }

    fn set(&self, screen: &str, on: bool) -> Result<(), String> {
        let refused = |error| format!("Umbriel refused: {error}");
        let mut before = self.before.lock().unwrap();
        if on {
            let key = self.key(screen).map_err(refused)?;
            let known = self.ask("config-get", &[&key]).ok();
            let earlier = known.filter(|known| known["override"] == true).map(|known| known["value"].to_string());
            self.ask("config-set", &[&key, "\"auto\""]).map_err(refused)?;
            before.get_or_insert(Changed { key, earlier });
        } else if let Some(Changed { key, earlier }) = &*before {
            match earlier { Some(value) => self.ask("config-set", &[key, value]), None => self.ask("config-unset", &[key]) }.map_err(refused)?;
            *before = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;

    use super::*;

    /// A desktop's socket. `answer` gets each request, once `complete`.
    struct Server { path: PathBuf, asked: Arc<Mutex<Vec<String>>> }

    impl Server {
        fn new(name: &str, complete: fn(&[u8]) -> bool, answer: impl Fn(&[u8]) -> Vec<u8> + Send + 'static) -> Self {
            let path = std::env::temp_dir().join(format!("bloom-ipc-{}-{name}", std::process::id()));
            let _ = std::fs::remove_file(&path);
            let (listener, asked) = (UnixListener::bind(&path).unwrap(), Arc::new(Mutex::new(Vec::new())));
            let log = asked.clone();
            std::thread::spawn(move || for stream in listener.incoming() {
                let (Ok(mut stream), mut request) = (stream, Vec::new()) else { return };
                let mut part = [0; 512];
                while !complete(&request) { match stream.read(&mut part) { Ok(length) if length > 0 => request.extend(&part[..length]), _ => break } }
                log.lock().unwrap().push(String::from_utf8_lossy(&request).into_owned());
                let _ = stream.write_all(&answer(&request));
            });
            Self { path, asked }
        }
        fn asked(&self) -> Vec<String> { std::mem::take(&mut self.asked.lock().unwrap()) }
    }

    impl Drop for Server {
        fn drop(&mut self) { let _ = std::fs::remove_file(&self.path); }
    }

    fn states(control: &dyn HdrControl) -> Vec<(String, Hdr)> {
        let mut states: Vec<_> = control.states().unwrap().into_iter().collect();
        states.sort_by(|a, b| a.0.cmp(&b.0));
        states
    }

    fn known(expected: &[(&str, Hdr)]) -> Vec<(String, Hdr)> { expected.iter().map(|(name, hdr)| ((*name).to_owned(), *hdr)).collect() }

    #[test]
    fn sway_tells_and_switches() {
        let complete = |request: &[u8]| request.len() >= 14 && request.len() == 14 + u32::from_ne_bytes(request[6..10].try_into().unwrap()) as usize;
        let server = Server::new("sway", complete, |request| {
            let body = match request[10] {
                3 => r#"[{"name":"DP-1","hdr":false,"features":{"hdr":true}},{"name":"DP-2","hdr":true,"features":{"hdr":true}},{"name":"DP-3","hdr":false,"features":{"hdr":false}},{"name":"DP-4"}]"#,
                _ if request.ends_with(b"off") => r#"[{"success":false,"error":"no"}]"#,
                _ => r#"[{"success":true}]"#,
            };
            [&request[..6], &(body.len() as u32).to_ne_bytes(), &request[10..14], body.as_bytes()].concat()
        });
        let sway = Sway(server.path.clone());
        assert_eq!(states(&sway), known(&[("DP-1", Hdr::Off), ("DP-2", Hdr::On), ("DP-3", Hdr::Unsupported), ("DP-4", Hdr::Unsupported)]));
        server.asked();
        assert_eq!(sway.set("DP-1", true), Ok(()));
        assert!(server.asked()[0].ends_with("output \"DP-1\" hdr on"));
        assert_eq!(sway.set("DP-1", false), Err("Sway refused: no".into()));
    }

    fn hyprland(server: &Server) -> Hyprland { Hyprland { socket: server.path.clone(), takes_hdr: |name| name != "DP-2", before: Mutex::default() } }

    /// Hyprland with `cm_auto_hdr` at `value`, set up in Lua or not.
    fn hyprland_server(name: &str, lua: bool, value: Option<i64>) -> Server {
        let value = Mutex::new(value);
        Server::new(name, |request| !request.is_empty(), move |request| {
            let request = String::from_utf8_lossy(request);
            let mut value = value.lock().unwrap();
            match (&*request, lua) {
                ("j/monitors", _) => r#"[{"name":"DP-1","colorManagementPreset":"srgb"},{"name":"DP-2","colorManagementPreset":"srgb"},{"name":"DP-3","colorManagementPreset":"hdr"}]"#.into(),
                ("j/getoption render:cm_auto_hdr", _) => value.map_or("no such option".into(), |value| format!(r#"{{"option":"render:cm_auto_hdr","int":{value},"set":true}}"#)).into(),
                (keyword, false) if keyword.starts_with("/keyword render:cm_auto_hdr ") => { *value = keyword.rsplit(' ').next().unwrap().parse().ok(); "ok".into() }
                (eval, true) if eval.starts_with("/eval hl.config") => { *value = Some(eval.contains("= 1").into()); "ok".into() }
                _ => "keyword can't work with non-legacy parsers. Use eval.".into(),
            }
        })
    }

    #[test]
    fn hyprland_switches_by_itself() {
        let server = hyprland_server("hyprland-on", false, Some(1));
        assert_eq!(states(&hyprland(&server)), known(&[("DP-1", Hdr::Automatic), ("DP-2", Hdr::Unsupported), ("DP-3", Hdr::On)]));
        let server = hyprland_server("hyprland-old", false, None);
        assert_eq!(states(&hyprland(&server))[0].1, Hdr::Unsupported);
    }

    #[test]
    fn hyprland_gets_its_own_setting_back() {
        for lua in [false, true] {
            let server = hyprland_server(if lua { "hyprland-lua" } else { "hyprland-legacy" }, lua, Some(0));
            let hyprland = hyprland(&server);
            assert_eq!(states(&hyprland)[0].1, Hdr::Off);
            hyprland.set("DP-1", true).unwrap();
            hyprland.set("DP-1", true).unwrap();
            assert_eq!(states(&hyprland)[0].1, Hdr::Automatic);
            hyprland.set("DP-1", false).unwrap();
            assert_eq!(states(&hyprland)[0].1, Hdr::Off);
            server.asked();
            hyprland.set("DP-1", false).unwrap();
            assert!(server.asked().is_empty(), "nothing left to give back");
        }
    }

    /// Mango with a first screen that switches only if `keeps_word`.
    fn mango(name: &str, keeps_word: bool) -> (Server, Mango) {
        let on = AtomicBool::new(false);
        let server = Server::new(name, |request| request.ends_with(b"\n"), move |request| match request {
            b"get all-monitors\n" => format!("{{\"monitors\":[{{\"name\":\"DP-1\",\"is_hdr\":{}}},{{\"name\":\"DP-2\",\"is_hdr\":false}},{{\"name\":\"DP-4\"}}]}}\n", on.load(Ordering::Relaxed)).into_bytes(),
            b"dispatch togglehdr,on,DP-1\n" => { on.store(keeps_word, Ordering::Relaxed); b"{\"success\":true}\n".into() }
            _ => b"{\"error\":\"unknown function\"}\n".into(),
        });
        let mango = Mango { socket: server.path.clone(), takes_hdr: |name| name != "DP-2", only_promises: AtomicBool::new(false) };
        (server, mango)
    }

    #[test]
    fn mango_tells_and_switches() {
        let (_server, mango) = mango("mango", true);
        assert_eq!(states(&mango), known(&[("DP-1", Hdr::Off), ("DP-2", Hdr::Unsupported), ("DP-4", Hdr::Unsupported)]));
        assert_eq!(mango.set("DP-1", true), Ok(()));
        assert_eq!(states(&mango)[0].1, Hdr::On);
        assert_eq!(mango.set("DP-1", false), Err("Mango refused: unknown function".into()));
    }

    #[test]
    fn a_mango_without_hdr_is_asked_once() {
        let (_server, mango) = mango("mango-usual", false);
        assert_eq!(states(&mango)[0].1, Hdr::Off);
        assert!(mango.set("DP-1", true).is_err());
        assert_eq!(states(&mango)[0].1, Hdr::Unsupported);
    }

    /// Umbriel with a first screen whose `hdr` is `off` in the file, and `set` for now.
    fn umbriel(name: &str, sections: &'static str, set: Option<&str>) -> (Server, Umbriel) {
        let set = Mutex::new(set.map(str::to_owned));
        let server = Server::new(name, |request| request.ends_with(b"\n"), move |request| {
            let request: Value = serde_json::from_slice(request).unwrap();
            let (mut set, arg) = (set.lock().unwrap(), |at: usize| request["args"][at].as_str().unwrap_or_default().to_owned());
            let answer = match (request["cmd"].as_str().unwrap(), &*arg(0)) {
                ("color", _) => {
                    let output = |name: &str, mode: &str, active: bool, curves: &str| format!(r#"{{"name":"{name}","hdr_mode":"{mode}","hdr_active":{active},"supported_transfer_functions":[{curves}],"supported_primaries":["BT.2020"]}}"#);
                    let mode = set.as_deref().unwrap_or("off");
                    let outputs = [output("DP-1", mode, false, r#""PQ""#), output("DP-2", "auto", false, r#""PQ""#), output("DP-3", "on", true, r#""PQ""#), output("DP-4", "on", false, r#""PQ""#), output("DP-5", "auto", false, "")];
                    format!(r#"{{"ok":{{"outputs":[{}],"renderer":{{"output_color_transform":true}}}}}}"#, outputs.join(","))
                }
                ("outputs", _) => r#"{"ok":[{"name":"DP-1","config_name":"Maker \"One\" 1"}]}"#.into(),
                _ if sections.is_empty() => r#"{"err":"unknown command: config-get"}"#.into(),
                ("config-get", "output") => format!(r#"{{"ok":{{"value":{sections},"override":false}}}}"#),
                ("config-get", _) => format!(r#"{{"ok":{{"value":"{}","override":{}}}}}"#, set.as_deref().unwrap_or("off"), set.is_some()),
                ("config-set", _) => { *set = serde_json::from_str(&arg(1)).ok(); r#"{"ok":null}"#.into() }
                ("config-unset", _) => { *set = None; r#"{"ok":null}"#.into() }
                other => panic!("{other:?}"),
            };
            format!("{answer}\n").into_bytes()
        });
        let umbriel = Umbriel { socket: server.path.clone(), before: Mutex::default(), told: AtomicBool::new(false) };
        (server, umbriel)
    }

    #[test]
    fn umbriel_switches_by_itself_for_a_film() {
        let (server, umbriel) = umbriel("umbriel", r#"{"dp-1":{}}"#, None);
        assert_eq!(states(&umbriel), known(&[("DP-1", Hdr::Off), ("DP-2", Hdr::Automatic), ("DP-3", Hdr::On), ("DP-4", Hdr::Unsupported), ("DP-5", Hdr::Unsupported)]));
        umbriel.set("DP-1", true).unwrap();
        umbriel.set("DP-1", true).unwrap();
        assert_eq!(states(&umbriel)[0].1, Hdr::Automatic);
        server.asked();
        umbriel.set("DP-1", false).unwrap();
        assert!(server.asked()[0].contains(r#"{"args":["output.\"dp-1\".hdr"],"cmd":"config-unset"}"#));
        assert_eq!(states(&umbriel)[0].1, Hdr::Off);
        server.asked();
        umbriel.set("DP-1", false).unwrap();
        assert!(server.asked().is_empty(), "nothing left to give back");
    }

    #[test]
    fn umbriel_gets_an_earlier_change_back() {
        let (server, umbriel) = umbriel("umbriel-earlier", r#"{"DP-1":{},"maker \"one\" 1":{}}"#, Some("off"));
        umbriel.set("DP-1", true).unwrap();
        assert!(server.asked().last().unwrap().contains(r#"output.\"maker \\\"one\\\" 1\".hdr"#), "the monitor's own section counts");
        umbriel.set("DP-1", false).unwrap();
        assert!(server.asked()[0].contains(r#""\"off\""],"cmd":"config-set""#));
    }

    #[test]
    fn an_old_umbriel_only_does_what_its_settings_say() {
        let (_server, umbriel) = umbriel("umbriel-old", "", None);
        assert_eq!(states(&umbriel)[..2], known(&[("DP-1", Hdr::Unsupported), ("DP-2", Hdr::Automatic)]));
        assert!(umbriel.set("DP-1", true).is_err());
    }

    #[test]
    fn a_socket_that_is_gone_is_an_error() {
        assert!(Sway("/nonexistent/sway".into()).states().is_err());
    }
}
