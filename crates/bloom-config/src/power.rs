//! Restarting Bloom, and restarting or shutting down the computer from the sofa.

use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Text for the user.
pub type PowerError = String;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerAction { Restart, ShutDown }

const FINISH_LIMIT: Duration = Duration::from_secs(5);

/// The sandbox cannot reach the host's power controls.
pub fn is_flatpak() -> bool {
    ["FLATPAK_ID", "BLOOM_FLATPAK"].iter().any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

pub fn host_actions_available() -> bool { !is_flatpak() }

/// Asks the operating system. Blocks for up to five seconds, so call it from an executor, and
/// flush the settings first.
pub fn run(action: PowerAction) -> Result<(), PowerError> {
    if is_flatpak() {
        return Err(match action {
            PowerAction::Restart => "Restarting the computer is unavailable in the Flatpak build.",
            PowerAction::ShutDown => "Shutting down the computer is unavailable in the Flatpak build.",
        }.to_owned());
    }
    let (program, args) = command(action);
    run_checked(program, args, FINISH_LIMIT)
}

fn command(action: PowerAction) -> (&'static str, &'static [&'static str]) {
    let restart = action == PowerAction::Restart;
    if cfg!(windows) {
        ("shutdown", if restart { &["/r", "/t", "0"] } else { &["/s", "/t", "0"] })
    } else if cfg!(target_os = "macos") {
        ("/sbin/shutdown", if restart { &["-r", "now"] } else { &["-h", "now"] })
    } else {
        ("systemctl", if restart { &["reboot"] } else { &["poweroff"] })
    }
}

fn run_checked(program: &str, args: &[&str], limit: Duration) -> Result<(), PowerError> {
    let mut child = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|error| format!("Failed to start {program}: {error}"))?;
    // Read on threads: a full pipe would keep the child from finishing.
    let (stdout, stderr) = (collect(child.stdout.take()), collect(child.stderr.take()));
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} did not finish. Check system power permissions."));
            }
        }
    };
    if status.success() { return Ok(()); }
    let Some(code) = status.code() else { return Err(format!("{program} crashed before completing the power request.")) };
    let said = [stderr, stdout].into_iter().filter_map(|reader| reader.join().ok()).find(|text| !text.is_empty());
    Err(said.unwrap_or_else(|| format!("{program} failed with exit code {code}.")))
}

fn collect(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = pipe { let _ = pipe.take(16 * 1024).read_to_end(&mut bytes); }
        String::from_utf8_lossy(&bytes).trim().to_owned()
    })
}

/// Starts a second Bloom with this one's arguments. The caller flushes the settings before and
/// quits after.
pub fn relaunch() -> Result<(), PowerError> {
    let program = std::env::current_exe().map_err(|_| "Cannot restart Bloom because the executable path is unavailable.")?;
    let mut command = Command::new(program);
    command.args(std::env::args_os().skip(1)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // Its own process group, so quitting this one's terminal job does not take it along.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command.spawn().map(drop).map_err(|_| "Failed to launch a new Bloom process.".to_owned())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str, limit: Duration) -> Result<(), PowerError> { run_checked("sh", &["-c", script], limit) }

    #[test]
    fn failures_say_what_the_command_said() {
        let limit = Duration::from_secs(5);
        assert_eq!(sh("exit 0", limit), Ok(()));
        assert_eq!(sh("echo out; echo ' denied ' >&2; exit 1", limit), Err("denied".into()));
        assert_eq!(sh("echo out; exit 1", limit), Err("out".into()));
        assert_eq!(sh("exit 3", limit), Err("sh failed with exit code 3.".into()));
        assert_eq!(sh("kill -9 $$", limit), Err("sh crashed before completing the power request.".into()));
        assert!(run_checked("/nonexistent/x", &[], limit).unwrap_err().starts_with("Failed to start /nonexistent/x: "));
    }

    #[test]
    fn a_hanging_command_is_stopped() {
        assert_eq!(sh("exec sleep 30", Duration::from_millis(50)), Err("sh did not finish. Check system power permissions.".into()));
    }
}
