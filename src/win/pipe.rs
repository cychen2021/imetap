//! The client end of a named pipe, as the Doubao and Mingkuai servers offer one.

use std::time::Duration;

use anyhow::{Result, bail};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE,
    WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{HSTRING, Result as WinResult};

/// How long one read or write waits for the server by default. A call makes a write and two reads,
/// so it can take three times as long. A hung server would otherwise hold the thread for good.
const CALL_TIMEOUT: Duration = Duration::from_secs(1);

/// An open pipe, closed on drop.
pub struct Pipe {
    handle: HANDLE,
    /// Signalled when a read or a write ends.
    event: HANDLE,
    /// How long a read or a write waits, in milliseconds, or `INFINITE`.
    timeout_ms: u32,
    /// The server's name, for error messages.
    server: &'static str,
}

impl Pipe {
    /// Opens the pipe at `path` (`\\.\pipe\...`). When the server is busy with another client, waits
    /// for it once. Reads and writes give up after `CALL_TIMEOUT`, unless `wait_forever` lifts it.
    pub fn open(path: &str, server: &'static str) -> Result<Pipe> {
        let name = HSTRING::from(path);
        for _ in 0..2 {
            // SAFETY: `name` outlives the call. The handle is owned by the returned `Pipe`.
            let opened = unsafe {
                CreateFileW(
                    &name,
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_MODE(0),
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    None,
                )
            };
            match opened {
                Ok(handle) => {
                    // SAFETY: a manual-reset event, owned by the returned `Pipe`.
                    let event = match unsafe { CreateEventW(None, true, false, None) } {
                        Ok(event) => event,
                        Err(e) => {
                            // SAFETY: the handle was just opened and is closed only here.
                            unsafe { CloseHandle(handle).ok() };
                            return Err(e.into());
                        }
                    };
                    return Ok(Pipe {
                        handle,
                        event,
                        timeout_ms: CALL_TIMEOUT.as_millis() as u32,
                        server,
                    });
                }
                Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                    // SAFETY: `name` outlives the call.
                    let _ = unsafe { WaitNamedPipeW(&name, 300) };
                }
                Err(e) => return Err(e.into()),
            }
        }
        bail!("the {server} pipe stayed busy")
    }

    /// Lets reads and writes wait as long as it takes, for a connection that waits for news.
    pub fn wait_forever(mut self) -> Pipe {
        self.timeout_ms = INFINITE;
        self
    }

    /// Writes all of `data`.
    pub fn write(&self, data: &[u8]) -> Result<()> {
        // SAFETY: `data` and the `OVERLAPPED` outlive the operation, since `transfer` waits for it
        // to end, also when it cancels it.
        self.transfer(|overlapped| unsafe {
            WriteFile(self.handle, Some(data), None, Some(overlapped))
        })?;
        Ok(())
    }

    /// Fills `buf`, reading as often as needed.
    pub fn read_exact(&self, buf: &mut [u8]) -> Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let rest = &mut buf[done..];
            // SAFETY: `rest` and the `OVERLAPPED` outlive the operation, since `transfer` waits for
            // it to end, also when it cancels it.
            let got = self.transfer(|overlapped| unsafe {
                ReadFile(self.handle, Some(rest), None, Some(overlapped))
            })?;
            if got == 0 {
                bail!("the {} server closed the pipe", self.server);
            }
            done += got as usize;
        }
        Ok(())
    }

    /// Starts a read or a write with `start` and waits for it, for at most `timeout_ms`. Cancels it
    /// when the time is up. Returns the number of bytes moved.
    fn transfer(&self, start: impl FnOnce(*mut OVERLAPPED) -> WinResult<()>) -> Result<u32> {
        let mut overlapped = OVERLAPPED {
            hEvent: self.event,
            ..Default::default()
        };
        match start(&mut overlapped) {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                // SAFETY: waits on the event this pipe owns.
                if unsafe { WaitForSingleObject(self.event, self.timeout_ms) } != WAIT_OBJECT_0 {
                    // SAFETY: cancels the operation that `overlapped` names, then waits until it
                    // has ended, so that nothing writes to `overlapped` or the buffer afterwards.
                    unsafe {
                        let _ = CancelIoEx(self.handle, Some(&overlapped));
                        let mut moved = 0;
                        let _ = GetOverlappedResult(self.handle, &overlapped, &mut moved, true);
                    }
                    bail!(
                        "the {} server did not answer within {} ms",
                        self.server,
                        self.timeout_ms
                    );
                }
            }
            Err(e) => return Err(e.into()),
        }
        // An operation that ended at once has filled in `overlapped` too, so its count comes from
        // the same place as that of one that was pending.
        let mut moved = 0;
        // SAFETY: the operation has ended, and the count goes into a local.
        unsafe { GetOverlappedResult(self.handle, &overlapped, &mut moved, false)? };
        Ok(moved)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        // SAFETY: both handles came from `open` and are closed only here.
        unsafe {
            CloseHandle(self.handle).ok();
            CloseHandle(self.event).ok();
        }
    }
}
