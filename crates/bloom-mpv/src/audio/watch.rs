//! Notices when the system's outputs change.

use std::time::Duration;

use crate::child::Cancel;

/// Watches until dropped.
pub(super) struct SystemWatch(Cancel);

impl SystemWatch {
    /// `changed` runs on another thread, possibly several times per change.
    pub fn start(changed: impl Fn() + Send + Sync + 'static) -> Self {
        let cancel = Cancel::default();
        let stop = cancel.clone();
        let started = std::thread::Builder::new().name("bloom-audio-watch".into()).spawn(move || watch(changed, &stop));
        if let Err(error) = started { log::warn!("cannot watch the audio outputs: {error}"); }
        Self(cancel)
    }
}

impl Drop for SystemWatch {
    fn drop(&mut self) { self.0.cancel(); }
}

#[cfg(windows)]
fn watch(changed: impl Fn() + Send + Sync + 'static, stop: &Cancel) {
    let done = || while !stop.wait(std::time::Instant::now() + Duration::from_secs(3600), || false) {};
    if let Err(error) = super::wasapi::listen(changed, done) { log::warn!("cannot watch the audio outputs: {error}"); }
}

/// Asks PulseAudio, or PipeWire in its place, through the tool that comes with it. Without it Bloom
/// still learns of changes from mpv while something plays.
#[cfg(not(windows))]
fn watch(changed: impl Fn() + Send + Sync + 'static, stop: &Cancel) {
    use std::io::BufRead;
    use std::process::{Command, Stdio};

    use crate::child::{ChildHandle, Placement, find_executable};

    /// Before asking a sound server again that went away.
    const RETRY: Duration = Duration::from_secs(30);

    let Some(tool) = find_executable("pactl") else { log::info!("no pactl; audio output changes are only noticed during playback"); return };
    while !stop.is_cancelled() {
        let mut command = Command::new(&tool);
        command.arg("subscribe").env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let (exited, exit) = std::sync::mpsc::channel();
        // This thread stays until the tool ended, as `Background` demands.
        let child = match ChildHandle::spawn(command, Placement::Background, move |_| { let _ = exited.send(()); }) {
            Ok(child) => child,
            Err(error) => { log::warn!("cannot watch the audio outputs: {error}"); return; }
        };
        stop.attach(&child);
        if let Some(output) = child.stdout() {
            for line in std::io::BufReader::new(output).lines().map_while(Result::ok) { if is_output_change(&line) { changed(); } }
        }
        let _ = exit.recv();
        stop.wait(std::time::Instant::now() + RETRY, || false);
    }
}

/// Lines look like `Event 'new' on sink #52`. A sink also "changes" with its volume, which does not
/// matter here; a new default output is a change of the server.
#[cfg_attr(windows, allow(dead_code))]
fn is_output_change(line: &str) -> bool {
    let Some((kind, object)) = line.strip_prefix("Event '").and_then(|line| line.split_once("' on ")) else { return false };
    match object.split(' ').next() {
        Some("sink") => matches!(kind, "new" | "remove"),
        Some("server" | "card") => kind == "change",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changed_outputs_count() {
        for line in ["Event 'new' on sink #52", "Event 'remove' on sink #52", "Event 'change' on server", "Event 'change' on server #N/A", "Event 'change' on card #3"] {
            assert!(is_output_change(line), "{line}");
        }
        for line in ["Event 'change' on sink #52", "Event 'new' on sink-input #9", "Event 'new' on client #1", "Event 'new' on source #1", "", "Connection failure"] {
            assert!(!is_output_change(line), "{line}");
        }
    }
}
