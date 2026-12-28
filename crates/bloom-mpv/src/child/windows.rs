use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus};

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, INFINITE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE};
use windows_core::BOOL;

use super::Placement;

/// A job object that ends its processes when it is terminated or its last handle closes.
pub(crate) struct Isolation(OwnedHandle);

impl Isolation {
    pub fn enter(child: &Child) -> Option<Self> {
        // SAFETY: the job handle is owned from here on; the structure matches its information class.
        unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let owned = OwnedHandle::from_raw_handle(job.0);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32).ok()?;
            AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())).ok()?;
            Some(Self(owned))
        }
    }

    pub fn kill(&self, _: &Child) {
        // SAFETY: the job handle is alive.
        let _ = unsafe { TerminateJobObject(HANDLE(self.0.as_raw_handle()), 1) };
    }
}

pub(super) fn prepare(command: &mut Command, placement: Placement) {
    let flags = match placement {
        Placement::Plain => return,
        Placement::Isolated => CREATE_NO_WINDOW,
        Placement::Background => CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS,
    };
    command.creation_flags(flags.0);
}

pub(super) struct ExitWait(OwnedHandle);

impl ExitWait {
    pub fn new(child: &Child) -> io::Result<Self> { child.as_handle().try_clone_to_owned().map(Self) }

    pub fn block(&self) {
        // SAFETY: the handle is owned and has synchronize access.
        unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), INFINITE) };
    }
}

/// Asks every top-level window of the process to close, as the task bar would.
pub(super) fn terminate(child: &Child) {
    unsafe extern "system" fn close(window: HWND, process: LPARAM) -> BOOL {
        let mut owner = 0;
        // SAFETY: called by EnumWindows with a live window.
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut owner));
            if owner as isize == process.0 { let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)); }
        }
        true.into()
    }
    // SAFETY: the callback only uses its arguments.
    let _ = unsafe { EnumWindows(Some(close), LPARAM(child.id() as isize)) };
}

pub(super) fn failed_status() -> ExitStatus { ExitStatus::from_raw(1) }

pub(super) fn is_executable(path: &std::path::Path) -> bool { path.is_file() }
