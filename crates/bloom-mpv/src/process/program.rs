//! Splits a launch into a command line and what mpv is told over IPC.
//!
//! Every user of the computer can read a command line, and media addresses and HTTP headers carry
//! credentials. So mpv starts idle and gets those over its private endpoint.

use serde_json::{Value, json};

use super::message;
use super::Launch;
use crate::args::{option_name, strip_value_quotes};

/// Marks the reply to the command that opens the media.
pub(super) const OPENED: u64 = 1 << 41;

pub(super) struct Program {
    pub executable: String,
    pub args: Vec<String>,
    /// Encoded commands that open the media. The last one asks for a reply.
    pub opening: Vec<Vec<u8>>,
}

impl Program {
    /// `None` when a command would exceed `limit`.
    pub fn new(launch: Launch, limit: usize) -> Option<Self> {
        let (mut args, mut idles) = (Vec::with_capacity(launch.args.len() + 1), false);
        // When a stream fails to open, mpv's own script would run yt-dlp with the address on its
        // command line. An mpv without Lua has no such option, and one it does not know on the
        // command line would keep it from starting.
        let mut opening = vec![message::encode(&[json!("set_property"), json!("ytdl"), json!(false)], None, limit)?];
        for arg in launch.args.iter().map(|arg| strip_value_quotes(arg)) {
            let name = option_name(&arg);
            let edit = match name.as_deref() {
                Some("http-header-fields") => "set",
                Some("http-header-fields-append") => "append",
                other => {
                    if other == Some("idle") { idles = matches!(arg.split_once('='), None | Some((_, "yes"))); }
                    args.push(arg);
                    continue;
                }
            };
            let value = arg.split_once('=').map_or("", |(_, value)| value);
            opening.push(message::encode(&["change-list", "http-header-fields", edit, value].map(Value::from), None, limit)?);
        }
        // Ends after the media, as with an address on the command line.
        if !idles { args.push("--idle=once".to_owned()); }
        opening.push(message::encode(&["loadfile", &launch.url, "replace"].map(Value::from), Some(OPENED), limit)?);
        Some(Self { executable: launch.executable, args, opening })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(args: &[&str]) -> Program {
        let args = args.iter().map(|arg| arg.to_string()).collect();
        Program::new(Launch { executable: "mpv".into(), args, url: "https://server.invalid/v?api_key=secret".into() }, 4096).unwrap()
    }

    #[test]
    fn credentials_go_over_ipc() {
        let program = program(&["--title=\"A film\"", "--http-header-fields-append=Authorization: Bearer secret, really"]);
        assert_eq!(program.args, ["--title=A film", "--idle=once"]);
        let commands: Vec<Value> = program.opening.iter().map(|line| serde_json::from_slice::<Value>(line).unwrap()["command"].clone()).collect();
        assert_eq!(commands, [
            json!(["set_property", "ytdl", false]),
            json!(["change-list", "http-header-fields", "append", "Authorization: Bearer secret, really"]),
            json!(["loadfile", "https://server.invalid/v?api_key=secret", "replace"]),
        ]);
    }

    #[test]
    fn a_player_that_stays_open_keeps_doing_so() {
        assert_eq!(program(&["--idle=yes"]).args, ["--idle=yes"]);
        assert_eq!(program(&["--idle=no"]).args, ["--idle=no", "--idle=once"]);
    }

    #[test]
    fn an_address_too_long_to_send_is_refused() {
        assert!(Program::new(Launch { executable: "mpv".into(), args: vec![], url: "x".repeat(200) }, 128).is_none());
    }
}
