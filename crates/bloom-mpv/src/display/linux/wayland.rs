//! A short connection of our own to the compositor. The window's belongs to Rune.

use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};

/// A compositor that does not answer for this long is hung.
const PATIENCE: Duration = Duration::from_secs(3);

pub(super) fn connect<S: Dispatch<WlRegistry, GlobalListContents> + 'static>() -> Result<(Connection, GlobalList, EventQueue<S>), String> {
    introduced(Connection::connect_to_env().map_err(|error| format!("no connection to the compositor: {error}"))?)
}

/// The same through a socket that is not the session's own.
pub(super) fn connect_to<S: Dispatch<WlRegistry, GlobalListContents> + 'static>(socket: &Path) -> Result<(Connection, GlobalList, EventQueue<S>), String> {
    let failed = |error: &dyn std::fmt::Display| format!("no connection to {}: {error}", socket.display());
    let stream = UnixStream::connect(socket).map_err(|error| failed(&error))?;
    introduced(Connection::from_socket(stream).map_err(|error| failed(&error))?)
}

fn introduced<S: Dispatch<WlRegistry, GlobalListContents> + 'static>(connection: Connection) -> Result<(Connection, GlobalList, EventQueue<S>), String> {
    let failed = |error: &dyn std::fmt::Display| format!("the compositor did not introduce itself: {error}");
    // `registry_queue_init` waits for as long as it takes. Hanging up is what ends that.
    let socket = UnixStream::from(connection.backend().poll_fd().try_clone_to_owned().map_err(|error| failed(&error))?);
    let (introduced, silence) = channel::<()>();
    std::thread::Builder::new().name("bloom-wayland".into()).spawn(move || {
        if silence.recv_timeout(PATIENCE) == Err(RecvTimeoutError::Timeout) { let _ = socket.shutdown(Shutdown::Both); }
    }).map_err(|error| failed(&error))?;
    let result = registry_queue_init(&connection);
    drop(introduced);
    let (globals, queue) = result.map_err(|error| failed(&error))?;
    Ok((connection, globals, queue))
}

/// Handles events until `done` holds.
pub(super) fn wait<S>(connection: &Connection, queue: &mut EventQueue<S>, state: &mut S, done: impl Fn(&S) -> bool) -> Result<(), String> {
    let lost = |error: &dyn std::fmt::Display| format!("the compositor hung up: {error}");
    let until = Instant::now() + PATIENCE;
    loop {
        queue.dispatch_pending(state).map_err(|error| lost(&error))?;
        if done(state) { return Ok(()); }
        connection.flush().map_err(|error| lost(&error))?;
        let Some(read) = queue.prepare_read() else { continue };
        let left = until.saturating_duration_since(Instant::now());
        let mut socket = libc::pollfd { fd: read.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one descriptor, open while `read` lives.
        let ready = unsafe { libc::poll(&mut socket, 1, left.as_millis() as libc::c_int) };
        if ready == 0 || left.is_zero() { return Err("the compositor does not answer".into()); }
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted { return Err(lost(&error)); }
        }
        if ready > 0 { read.read().map_err(|error| lost(&error))?; }
    }
}

struct Names;

impl Dispatch<WlRegistry, GlobalListContents> for Names {
    fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as wayland_client::Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

/// The interfaces the compositor offers.
pub(super) fn global_names() -> Result<Vec<String>, String> {
    let (_, globals, _) = connect::<Names>()?;
    Ok(globals.contents().with_list(|list| list.iter().map(|global| global.interface.clone()).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compositor_that_never_answers_is_given_up() {
        let path = std::env::temp_dir().join(format!("bloom-silent-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // Connections wait in its backlog, unanswered.
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let (done, finished) = channel();
        let socket = path.clone();
        std::thread::spawn(move || { let _ = done.send(connect_to::<Names>(&socket).is_err()); });
        let answer = finished.recv_timeout(PATIENCE * 4);
        let _ = std::fs::remove_file(&path);
        assert_eq!(answer, Ok(true));
    }
}
