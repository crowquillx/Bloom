//! Child processes that never block their owner: exits are reported by a waiter thread, output is
//! drained and bounded, and signals cannot hit a recycled process id.

use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(unix)]
#[path = "child/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "child/windows.rs"]
mod platform;

use platform::Isolation;

/// How long to wait for the last output of a process that exited; a grandchild may keep the pipe.
const DRAIN: Duration = Duration::from_millis(250);

/// How a child relates to Bloom.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Placement {
    /// Killing it leaves alone what it started.
    Plain,
    /// Killing it takes the processes it started along.
    Isolated,
    /// Isolated, below the player's priority, and gone when the thread that started it ends (Linux)
    /// or Bloom does (Windows).
    Background,
}

/// A running child. Dropping the handle neither kills nor waits; the waiter thread still reaps it.
#[derive(Clone)]
pub(crate) struct ChildHandle(Arc<Inner>);

struct Inner { child: Mutex<Child>, isolation: Option<Isolation>, exited: OnceLock<()> }

impl ChildHandle {
    /// Starts `command` and calls `on_exit` from a waiter thread once it ended.
    pub fn spawn(mut command: Command, placement: Placement, on_exit: impl FnOnce(ExitStatus) + Send + 'static) -> io::Result<Self> {
        platform::prepare(&mut command, placement);
        let mut child = command.spawn()?;
        // The parent's copies of the output pipes live in the command; the reader needs them gone.
        drop(command);
        let isolation = if placement == Placement::Plain { None } else { Isolation::enter(&child) };
        let wait = match platform::ExitWait::new(&child) {
            Ok(wait) => wait,
            Err(error) => { let _ = child.kill(); let _ = child.wait(); return Err(error); }
        };
        let handle = Self(Arc::new(Inner { child: Mutex::new(child), isolation, exited: OnceLock::new() }));
        let waiter = handle.clone();
        let started = std::thread::Builder::new().name("bloom-child-wait".into()).spawn(move || {
            wait.block();
            let status = {
                let mut child = waiter.0.child.lock().unwrap();
                let status = child.wait();
                let _ = waiter.0.exited.set(());
                status
            };
            // Only fails when something else reaped the child, which leaves no status to report.
            on_exit(status.unwrap_or_else(|_| platform::failed_status()));
        });
        if let Err(error) = started {
            let mut child = handle.0.child.lock().unwrap();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(handle)
    }

    pub fn stdin(&self) -> Option<std::process::ChildStdin> { self.0.child.lock().unwrap().stdin.take() }
    pub fn stdout(&self) -> Option<std::process::ChildStdout> { self.0.child.lock().unwrap().stdout.take() }

    /// Asks the process to end.
    pub fn terminate(&self) {
        let child = self.0.child.lock().unwrap();
        if self.0.exited.get().is_none() { platform::terminate(&child); }
    }

    pub fn kill(&self) {
        let mut child = self.0.child.lock().unwrap();
        if self.0.exited.get().is_some() { return; }
        if let Some(isolation) = &self.0.isolation { isolation.kill(&child); }
        let _ = child.kill();
    }
}

/// Stops a [`run`] from another thread. Clones share the state; once cancelled it stays cancelled.
#[derive(Clone, Default)]
pub(crate) struct Cancel(Arc<(Mutex<CancelState>, Condvar)>);

#[derive(Default)]
struct CancelState { cancelled: bool, child: Option<ChildHandle> }

impl Cancel {
    /// The command is dead when this returns, so whatever replaces it cannot be overtaken.
    pub fn cancel(&self) {
        let child = {
            let mut state = self.0.0.lock().unwrap();
            state.cancelled = true;
            state.child.take()
        };
        if let Some(child) = child { child.kill(); }
        self.0.1.notify_all();
    }

    pub fn is_cancelled(&self) -> bool { self.0.0.lock().unwrap().cancelled }

    /// Lets [`Cancel::cancel`] kill the child, now if that already happened.
    pub fn attach(&self, child: &ChildHandle) {
        let mut state = self.0.0.lock().unwrap();
        if !state.cancelled { state.child = Some(child.clone()); return; }
        drop(state);
        child.kill();
    }

    /// Waits until cancelled, `done` holds or the deadline passes. `done` needs [`Cancel::wake`].
    pub fn wait(&self, deadline: Instant, done: impl Fn() -> bool) -> bool {
        let left = deadline.saturating_duration_since(Instant::now());
        let state = self.0.0.lock().unwrap();
        self.0.1.wait_timeout_while(state, left, |state| !state.cancelled && !done()).unwrap().0.cancelled
    }

    pub fn wake(&self) {
        // Taking the lock orders the wake after a waiter's check, so none is lost.
        drop(self.0.0.lock().unwrap());
        self.0.1.notify_all();
    }
}

#[derive(Clone, Copy)]
pub(crate) struct RunLimits { pub deadline: Duration, pub output: usize, pub placement: Placement }

/// `output` also holds what went to stderr, unless [`run_split`] was used.
pub(crate) struct Finished { pub status: ExitStatus, pub output: Vec<u8>, pub errors: Vec<u8> }

#[derive(Debug)]
pub(crate) enum RunError { Spawn(io::Error), TimedOut, Cancelled }

/// Runs a command to its end, merging stdout and stderr up to the limit.
pub(crate) fn run(mut command: Command, limits: RunLimits, cancel: &Cancel) -> Result<Finished, RunError> {
    let (reader, writer) = io::pipe().map_err(RunError::Spawn)?;
    let errors = writer.try_clone().map_err(RunError::Spawn)?;
    command.stdout(writer).stderr(errors);
    run_reading(command, reader, None, limits, cancel)
}

/// Like [`run`], with separate stdout and stderr that each get the whole limit.
pub(crate) fn run_split(mut command: Command, limits: RunLimits, cancel: &Cancel) -> Result<Finished, RunError> {
    let (output, writer) = io::pipe().map_err(RunError::Spawn)?;
    command.stdout(writer);
    let (errors, writer) = io::pipe().map_err(RunError::Spawn)?;
    command.stderr(writer);
    run_reading(command, output, Some(errors), limits, cancel)
}

fn run_reading(
    mut command: Command, output: io::PipeReader, errors: Option<io::PipeReader>, limits: RunLimits, cancel: &Cancel,
) -> Result<Finished, RunError> {
    let deadline = Instant::now() + limits.deadline;
    command.stdin(Stdio::null());

    let exit = Arc::new(OnceLock::new());
    let (exited, wake) = (exit.clone(), cancel.clone());
    let child = {
        // Held while starting, so a cancel comes either before the child exists or finds it here.
        let mut state = cancel.0.0.lock().unwrap();
        if state.cancelled { return Err(RunError::Cancelled); }
        let child = ChildHandle::spawn(command, limits.placement, move |status| {
            let _ = exited.set(status);
            wake.wake();
        }).map_err(RunError::Spawn)?;
        state.child = Some(child.clone());
        child
    };
    let output = Capture::start(output, limits.output, cancel.clone());
    let errors = errors.map(|errors| Capture::start(errors, limits.output, cancel.clone()));

    let cancelled = cancel.wait(deadline, || exit.get().is_some());
    cancel.0.0.lock().unwrap().child = None;
    if cancelled { child.kill(); return Err(RunError::Cancelled); }
    let Some(status) = exit.get().copied() else {
        child.kill();
        return Err(RunError::TimedOut);
    };
    cancel.wait(Instant::now() + DRAIN, || output.done() && errors.as_ref().is_none_or(Capture::done));
    Ok(Finished { status, output: output.take(), errors: errors.map(|errors| errors.take()).unwrap_or_default() })
}

#[derive(Default)]
struct Captured { bytes: Vec<u8>, done: bool }

struct Capture(Arc<Mutex<Captured>>);

impl Capture {
    fn start(mut from: impl Read + Send + 'static, limit: usize, wake: Cancel) -> Self {
        let shared = Arc::new(Mutex::new(Captured::default()));
        let target = shared.clone();
        let started = std::thread::Builder::new().name("bloom-child-read".into()).spawn(move || {
            let mut chunk = [0; 8192];
            // Reading on past the limit keeps a chatty child from stalling on a full pipe.
            while let Ok(count @ 1..) = read_retrying(&mut from, &mut chunk) {
                let mut captured = target.lock().unwrap();
                let room = limit.saturating_sub(captured.bytes.len()).min(count);
                captured.bytes.extend_from_slice(&chunk[..room]);
            }
            target.lock().unwrap().done = true;
            wake.wake();
        });
        if started.is_err() { shared.lock().unwrap().done = true; }
        Self(shared)
    }

    fn done(&self) -> bool { self.0.lock().unwrap().done }

    fn take(&self) -> Vec<u8> { std::mem::take(&mut self.0.lock().unwrap().bytes) }
}

pub(crate) fn read_retrying(from: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    loop {
        match from.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// Finds a program the way a shell would. Names with a separator are taken as paths.
pub(crate) fn find_executable(name: &str) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(name);
    if path.is_absolute() || name.contains('/') || (cfg!(windows) && name.contains('\\')) {
        return std::path::absolute(path).ok();
    }
    let suffixes: &[&str] = if cfg!(windows) { &["", ".exe", ".com", ".bat", ".cmd"] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?).filter(|dir| !dir.as_os_str().is_empty()).find_map(|dir| {
        suffixes.iter().map(|suffix| dir.join(format!("{name}{suffix}"))).find(|file| platform::is_executable(file))
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    fn limits(deadline: u64, output: usize) -> RunLimits {
        RunLimits { deadline: Duration::from_millis(deadline), output, placement: Placement::Isolated }
    }

    #[test]
    fn output_is_merged_and_bounded() {
        let done = run(shell("echo out; echo err >&2; exit 3"), limits(5000, 64), &Cancel::default()).ok().unwrap();
        assert_eq!((done.status.code(), done.output.as_slice()), (Some(3), &b"out\nerr\n"[..]));
        let done = run(shell("head -c 100000 /dev/zero"), limits(5000, 1000), &Cancel::default()).ok().unwrap();
        assert_eq!((done.output.len(), done.status.success()), (1000, true));
    }

    #[test]
    fn deadline_and_cancel_take_the_whole_tree() {
        let started = Instant::now();
        // The background sleep holds the pipe; only killing the group ends it.
        let error = run(shell("sleep 30 & sleep 30"), limits(100, 64), &Cancel::default()).err();
        assert!(matches!(error, Some(RunError::TimedOut)));
        let cancel = Cancel::default();
        let later = cancel.clone();
        std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(50)); later.cancel(); });
        assert!(matches!(run(shell("sleep 30"), limits(20_000, 64), &cancel).err(), Some(RunError::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn missing_programs_are_reported() {
        assert!(matches!(run(Command::new("/definitely/missing"), limits(1000, 64), &Cancel::default()).err(), Some(RunError::Spawn(_))));
        assert!(find_executable("bloom-definitely-missing").is_none());
        assert!(find_executable("sh").is_some());
    }
}
