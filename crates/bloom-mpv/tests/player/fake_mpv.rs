//! Enough of mpv's command line and JSON IPC to exercise the client side.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

const FEL_VERSION: &str = "mpv v0.42.0-269-gafd386480 Copyright \u{a9} 2000-2026 mpv/MPlayer/mplayer2 projects\n\
libplacebo version: v7.414.0\nFFmpeg version: 9.0.2\nFFmpeg library versions:\n   libavcodec      63.1.102\n   libavformat     63.1.102\n";
const PRE_FEL_VERSION: &str = "mpv v0.41.0 Copyright \u{a9} 2000-2025 mpv/MPlayer/mplayer2 projects\n built on Jan  1 1980 00:00:00\n\
libplacebo version: v7.360.1\nFFmpeg version: 8.1\nFFmpeg library versions:\n   libavcodec      62.28.100\n";

fn hang() -> i32 { std::thread::sleep(Duration::from_secs(30)); 0 }

pub fn run(args: &[String]) -> i32 {
    let has = |name: &str| args.iter().any(|arg| arg == name);
    let value = |prefix: &str| args.iter().find_map(|arg| arg.strip_prefix(prefix)).map(str::to_owned);

    if has("--version") { return version_probe(args, value("--fake-probe=").as_deref(), value("--fake-probe-ready=")); }
    if has("--audio-device=help") {
        if has("--fake-devices-hang") { return hang(); }
        println!("List of detected audio devices:\n  'auto' (Autoselect device)\n  'pipewire/hdmi' (HDMI (AV))");
        return 0;
    }
    if has("--fake-ignore-terminate") {
        // SAFETY: ignoring a signal runs no handler.
        unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
    }
    if has("--fake-crash") { std::process::abort(); }
    if has("--fake-no-ipc") { return hang(); }

    let Some(path) = value("--input-ipc-server=") else { return 40 };
    let Ok(server) = UnixListener::bind(path) else { return 41 };
    static CONNECTIONS: AtomicUsize = AtomicUsize::new(0);
    for socket in server.incoming() {
        let first = CONNECTIONS.fetch_add(1, Ordering::SeqCst) == 0;
        let (socket, args) = (socket.unwrap(), args.to_vec());
        std::thread::spawn(move || serve(&socket, &args, first));
    }
    0
}

/// Like mpv, refuses unknown filter options before it prints a version.
fn version_probe(args: &[String], mode: Option<&str>, ready: Option<String>) -> i32 {
    if ready.is_some_and(|file| !std::path::Path::new(&file).exists()) { return 1; }
    if mode == Some("hang") { return hang(); }
    let asks = |option: &str| args.iter().any(|arg| arg.contains(option));
    if (asks("enhancement-layer=") && mode != Some("el")) || (asks("dolbyvision=") && mode == Some("none")) {
        eprintln!("Option vf: format doesn't have a enhancement-layer parameter.");
        return 1;
    }
    print!("{}", if mode == Some("el") { FEL_VERSION } else { PRE_FEL_VERSION });
    0
}

/// Notes what mpv would play.
fn log_media(args: &[String], url: &Value) {
    let Some(log) = args.iter().find_map(|arg| arg.strip_prefix("--fake-log=")) else { return };
    let mut file = std::fs::OpenOptions::new().append(true).create(true).open(log).unwrap();
    writeln!(file, "{}", url.as_str().unwrap()).unwrap();
}

fn send(mut socket: &UnixStream, message: &Value) { let _ = writeln!(socket, "{message}"); }

fn serve(socket: &UnixStream, args: &[String], first: bool) {
    let has = |name: &str| args.iter().any(|arg| arg == name);
    let position = |at: Value| json!({"event": "property-change", "name": "time-pos", "data": at});
    if has("--fake-send-events") {
        let _ = { socket }.write_all(b"{bad-json}\n[]\n");
        send(socket, &position(json!(12.5)));
    }
    if has("--fake-end-file-error") {
        send(socket, &json!({"event": "end-file", "reason": "error", "file_error": "loading failed https://server.invalid/v?ApiKey=secret"}));
    }
    if has("--fake-file-loaded") { send(socket, &json!({"event": "file-loaded"})); }
    if has("--fake-send-burst") { for at in 0..100 { send(socket, &position(json!(at))); } }
    if has("--fake-disconnect-once") && first {
        std::thread::sleep(Duration::from_millis(20));
        let _ = socket.shutdown(std::net::Shutdown::Both);
        return;
    }
    for line in BufReader::new(socket).lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        let command = message["command"].as_array().cloned().unwrap_or_default();
        match command.first().and_then(Value::as_str) {
            Some("quit") if !has("--fake-ignore-quit") => {
                send(socket, &json!({"event": "end-file", "reason": "quit"}));
                std::process::exit(0);
            }
            Some("loadfile") => {
                log_media(args, &command[1]);
                send(socket, &json!({"request_id": message["request_id"], "data": {"playlist_entry_id": 1}, "error": "success"}));
            }
            Some("get_property") if has("--fake-answer-properties") => {
                let data = match command[1].as_str() {
                    Some("mpv-version") => json!("mpv v0.42.0-269-gafd386480"),
                    Some("vo-passes") => json!({"fresh": [{"desc": "decoding (dovi) + enhancement layer"}]}),
                    _ => Value::Null,
                };
                let error = if data.is_null() { "property unavailable" } else { "success" };
                send(socket, &json!({"request_id": message["request_id"], "data": data, "error": error}));
            }
            Some("script-message") if has("--fake-ack-commands") => send(socket, &json!({"event": "client-message", "args": ["command-ack"]})),
            Some("observe_property") if has("--fake-list-devices") && command[2] == "audio-device-list" => {
                send(socket, &json!({"event": "property-change", "name": "audio-device-list", "data": [{"name": "live", "description": "Live"}]}));
            }
            _ => {}
        }
    }
}
