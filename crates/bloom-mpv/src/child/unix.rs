use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus};

use super::Placement;

/// The child leads its own process group.
pub(crate) struct Isolation;

impl Isolation {
    pub fn enter(_: &Child) -> Option<Self> { Some(Self) }

    pub fn kill(&self, child: &Child) {
        // SAFETY: plain system call. The caller holds the lock under which the leader gets reaped,
        // so the group id still belongs to this child.
        unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
    }
}

pub(super) fn prepare(command: &mut Command, placement: Placement) {
    if placement != Placement::Plain { command.process_group(0); }
    if placement == Placement::Background { run_in_background(command); }
}

fn run_in_background(command: &mut Command) {
    let parent = std::process::id();
    // SAFETY: only async-signal-safe calls run between fork and exec.
    unsafe {
        command.pre_exec(move || {
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            #[cfg(target_os = "linux")]
            {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                // Bloom may have died before the request took effect.
                if libc::getppid() as u32 != parent { libc::_exit(1); }
            }
            #[cfg(not(target_os = "linux"))]
            let _ = parent;
            Ok(())
        });
    }
}

pub(super) struct ExitWait(libc::id_t);

impl ExitWait {
    pub fn new(child: &Child) -> io::Result<Self> { Ok(Self(child.id())) }

    /// Returns when the child ended but leaves it unreaped, so its id stays valid for signals.
    pub fn block(&self) {
        loop {
            // SAFETY: `info` is plain data the kernel fills.
            let result = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                libc::waitid(libc::P_PID, self.0, &mut info, libc::WEXITED | libc::WNOWAIT)
            };
            if result == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted { return; }
        }
    }
}

pub(super) fn terminate(child: &Child) {
    // SAFETY: plain system call on a child that is not reaped yet.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
}

pub(super) fn failed_status() -> ExitStatus { ExitStatus::from_raw(1 << 8) }

pub(super) fn is_executable(path: &std::path::Path) -> bool {
    path.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}
