//! The byte stream to mpv's IPC server. Reading and writing happen on different threads, and
//! closing it from a third ends both.

use std::io;
use std::path::Path;

#[cfg(unix)]
pub(super) struct IpcStream(std::os::unix::net::UnixStream);

#[cfg(unix)]
impl IpcStream {
    pub fn connect(path: &Path) -> io::Result<Self> { std::os::unix::net::UnixStream::connect(path).map(Self) }

    pub fn read(&self, buffer: &mut [u8]) -> io::Result<usize> { crate::child::read_retrying(&mut &self.0, buffer) }

    pub fn write_all(&self, data: &[u8]) -> io::Result<()> { io::Write::write_all(&mut &self.0, data) }

    pub fn close(&self) { let _ = self.0.shutdown(std::net::Shutdown::Both); }
}

#[cfg(windows)]
pub(super) use pipe::IpcStream;

#[cfg(windows)]
mod pipe {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING, ReadFile, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT, WriteFile,
    };
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Threading::CreateEventW;
    use windows_core::HSTRING;

    use super::*;

    /// A named pipe opened for overlapped I/O: a synchronous handle would let a waiting read block
    /// every write.
    pub(in super::super) struct IpcStream { pipe: OwnedHandle, closed: AtomicBool }

    impl IpcStream {
        pub fn connect(path: &Path) -> io::Result<Self> {
            // SAFETY: the handle is owned from here on. The pipe server may only identify Bloom, not
            // act as it.
            unsafe {
                let pipe = CreateFileW(
                    &HSTRING::from(path.as_os_str()), (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_NONE, None, OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, None,
                )?;
                Ok(Self { pipe: OwnedHandle::from_raw_handle(pipe.0), closed: AtomicBool::new(false) })
            }
        }

        fn handle(&self) -> HANDLE { HANDLE(self.pipe.as_raw_handle()) }

        /// Issues one overlapped operation and waits for it or for [`IpcStream::close`].
        fn transfer(&self, start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> windows_core::Result<()>) -> io::Result<usize> {
            // SAFETY: the event and OVERLAPPED outlive the operation because this waits for its end.
            unsafe {
                let event = CreateEventW(None, true, false, None)?;
                let _event = OwnedHandle::from_raw_handle(event.0);
                let mut state = OVERLAPPED { hEvent: event, ..Default::default() };
                if let Err(error) = start(self.handle(), &raw mut state) && error.code() != ERROR_IO_PENDING.to_hresult() {
                    return Err(error.into());
                }
                // Either `close` cancels this operation or it is visible here that it already ran.
                if self.closed.load(Ordering::SeqCst) { let _ = CancelIoEx(self.handle(), Some(&raw const state)); }
                let mut count = 0;
                GetOverlappedResult(self.handle(), &raw const state, &mut count, true)?;
                Ok(count as usize)
            }
        }

        pub fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
            // SAFETY: `transfer` waits, so the buffer outlives the read.
            match self.transfer(|pipe, state| unsafe { ReadFile(pipe, Some(buffer), None, Some(state)) }) {
                Err(error) if error.raw_os_error() == Some(ERROR_BROKEN_PIPE.to_hresult().0) => Ok(0),
                other => other,
            }
        }

        pub fn write_all(&self, mut data: &[u8]) -> io::Result<()> {
            while !data.is_empty() {
                // SAFETY: `transfer` waits, so the data outlives the write.
                let count = self.transfer(|pipe, state| unsafe { WriteFile(pipe, Some(data), None, Some(state)) })?;
                if count == 0 { return Err(io::ErrorKind::WriteZero.into()); }
                data = &data[count..];
            }
            Ok(())
        }

        pub fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
            // SAFETY: the pipe handle is alive; no pending operation is not an error worth reporting.
            let _ = unsafe { CancelIoEx(self.handle(), None) };
        }
    }
}
