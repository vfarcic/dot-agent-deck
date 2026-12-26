//! One connection to the daemon that is read on one thread while another
//! writes it (PRD #2828), as the inbox's receivers use a `UnixStream`.
//!
//! [`Duplex`] answers to the same method names as the `UnixStream` it stands
//! in for ([`super::super::Duplex`] is that type on Unix), so the receivers
//! are written once. What differs underneath:
//!
//! - **One lock per direction.** A read and a write run at the same time. Two
//!   clones that read, or two that write, take turns: each direction has one
//!   event, and an event shared by two operations loses one of the wake-ups.
//! - **A wait is made of steps** of at most [`STEP`]. [`Duplex::shutdown`] can
//!   cancel only an operation that has started, so one that starts just after
//!   it ends at its step and sees that the stream is closed.
//! - **A cancelled operation is collected before anything else happens**, and
//!   bytes the kernel had already moved are returned, never dropped.
//! - **There is no half-close.** `shutdown(Write)` does nothing. The daemon
//!   reads its requests line by line, and sees the end of the connection when
//!   the last clone of the stream, in whichever process, is dropped.
//! - **Deadlines belong to a clone**, not to the connection.

use std::io;
use std::net::Shutdown;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, OwnedHandle};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, HANDLE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};
use windows_sys::Win32::System::Threading::{INFINITE, ResetEvent};

use super::{create_manual_reset_event, duration_to_ms, eof_or_err};

/// The longest one operation waits before the stream looks again at whether
/// it was closed.
const STEP: Duration = Duration::from_millis(250);

/// The connection every clone of one [`Duplex`] shares.
#[derive(Debug)]
struct Pipe {
    /// The pipe, opened overlapped.
    handle: OwnedHandle,
    /// The event of the read under way, held for that one operation.
    reading: Mutex<OwnedHandle>,
    /// The same for a write.
    writing: Mutex<OwnedHandle>,
    closed: AtomicBool,
}

/// See the module documentation.
#[derive(Debug)]
pub struct Duplex {
    pipe: Arc<Pipe>,
    /// Milliseconds, [`INFINITE`] for none.
    read_timeout: AtomicU32,
    write_timeout: AtomicU32,
}

/// What one step of an operation moved, or why it moved nothing.
enum Step {
    Moved(usize),
    /// The time given to the step was up, or someone cancelled it.
    Nothing,
}

impl Duplex {
    /// A stream over `handle`, a pipe opened with `FILE_FLAG_OVERLAPPED`:
    /// this process's own connection, or one another process handed over.
    pub fn from_handle(handle: OwnedHandle) -> io::Result<Self> {
        Ok(Self {
            pipe: Arc::new(Pipe {
                handle,
                reading: Mutex::new(create_manual_reset_event()?),
                writing: Mutex::new(create_manual_reset_event()?),
                closed: AtomicBool::new(false),
            }),
            read_timeout: AtomicU32::new(INFINITE),
            write_timeout: AtomicU32::new(INFINITE),
        })
    }

    /// The same connection, with deadlines of its own that start as these.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            pipe: Arc::clone(&self.pipe),
            read_timeout: AtomicU32::new(self.read_timeout.load(Ordering::Relaxed)),
            write_timeout: AtomicU32::new(self.write_timeout.load(Ordering::Relaxed)),
        })
    }

    /// How long a read may wait, for ever with `None`.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.read_timeout
            .store(timeout.map_or(INFINITE, duration_to_ms), Ordering::Relaxed);
        Ok(())
    }

    /// How long a write may wait, for ever with `None`.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.write_timeout
            .store(timeout.map_or(INFINITE, duration_to_ms), Ordering::Relaxed);
        Ok(())
    }

    /// Close the stream in this process: a read or a write waiting in any
    /// clone ends, and later ones find the stream over. The daemon sees the
    /// end once every clone is dropped. `Shutdown::Write` alone does nothing:
    /// see the module documentation.
    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        if how != Shutdown::Write {
            self.pipe.closed.store(true, Ordering::SeqCst);
            // SAFETY: the handle is this stream's own, open for the call. A
            // null `OVERLAPPED` cancels what this process has under way on
            // it, which is the clones of this stream and nothing else.
            unsafe { CancelIoEx(self.raw(), ptr::null()) };
        }
        Ok(())
    }

    fn raw(&self) -> HANDLE {
        self.pipe.handle.as_raw_handle() as HANDLE
    }

    fn closed(&self) -> bool {
        self.pipe.closed.load(Ordering::SeqCst)
    }

    /// Run `start` again and again, each time for at most [`STEP`], until it
    /// moves something, the stream is closed (`Ok(None)`) or `timeout` is up.
    fn run(
        &self,
        timeout: u32,
        turn: &Mutex<OwnedHandle>,
        mut start: impl FnMut(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<Option<usize>> {
        let deadline = (timeout != INFINITE)
            .then(|| Instant::now() + Duration::from_millis(u64::from(timeout)));
        loop {
            // Taken per step, so a second clone gets its turn.
            let event = lock(turn);
            if self.closed() {
                return Ok(None);
            }
            let left = deadline.map(|at| at.saturating_duration_since(Instant::now()));
            let step = self.step(&event, left.map_or(STEP, |left| left.min(STEP)), &mut start)?;
            drop(event);
            match step {
                Step::Moved(n) => return Ok(Some(n)),
                Step::Nothing if deadline.is_some_and(|at| Instant::now() >= at) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("named-pipe I/O timed out after {timeout}ms"),
                    ));
                }
                Step::Nothing => {}
            }
        }
    }

    /// One overlapped operation, for at most `wait`, finished or cancelled
    /// and collected before this returns: the kernel is done with the buffer
    /// and with the `OVERLAPPED` by then.
    fn step(
        &self,
        event: &OwnedHandle,
        wait: Duration,
        start: &mut impl FnMut(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<Step> {
        let pipe = self.raw();
        let event = event.as_raw_handle() as HANDLE;
        // SAFETY: a live manual-reset event, used by this operation alone
        // while the caller holds its lock.
        if unsafe { ResetEvent(event) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a plain C struct of integers and pointers, for which zeroes
        // are the documented fresh state.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event;
        if start(pipe, &mut overlapped) == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return aborted_is_nothing(error);
            }
        }
        let mut moved = 0;
        // SAFETY: `overlapped` is the operation started above on `pipe`.
        let done = unsafe {
            GetOverlappedResultEx(pipe, &overlapped, &mut moved, duration_to_ms(wait), 0)
        };
        if done != 0 {
            return Ok(Step::Moved(moved as usize));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(WAIT_TIMEOUT as i32) {
            return aborted_is_nothing(error);
        }
        // Cancelling only asks. Until the operation is collected the kernel
        // may still write into the buffer, and it may have moved bytes before
        // the cancel reached it: those count.
        // SAFETY: the same handle and operation as above.
        unsafe { CancelIoEx(pipe, &overlapped) };
        // SAFETY: as above; the last argument waits for it to finish.
        let done = unsafe { GetOverlappedResult(pipe, &overlapped, &mut moved, 1) };
        if moved > 0 || done != 0 {
            return Ok(Step::Moved(moved as usize));
        }
        aborted_is_nothing(io::Error::last_os_error())
    }
}

/// A poisoned lock guards only an event, which the next operation resets.
fn lock(turn: &Mutex<OwnedHandle>) -> MutexGuard<'_, OwnedHandle> {
    turn.lock().unwrap_or_else(|e| e.into_inner())
}

/// A cancelled operation moved nothing; whether that ends the stream is for
/// its loop to say.
fn aborted_is_nothing(error: io::Error) -> io::Result<Step> {
    if error.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) {
        Ok(Step::Nothing)
    } else {
        Err(error)
    }
}

impl io::Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let (at, len) = (buf.as_mut_ptr(), buf.len().min(u32::MAX as usize) as u32);
        let timeout = self.read_timeout.load(Ordering::Relaxed);
        let read = self.run(timeout, &self.pipe.reading, |pipe, overlapped| {
            // SAFETY: `at` is valid for `len` writable bytes and stays
            // borrowed by this call, which collects the operation before it
            // returns. No byte count is asked for, as overlapped reads need.
            unsafe { ReadFile(pipe, at, len, ptr::null_mut(), overlapped) }
        });
        match read {
            // Closed here: over, as a `UnixStream` shut down reads.
            Ok(read) => Ok(read.unwrap_or(0)),
            Err(error) => eof_or_err(error),
        }
    }
}

impl io::Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let (at, len) = (buf.as_ptr(), buf.len().min(u32::MAX as usize) as u32);
        let timeout = self.write_timeout.load(Ordering::Relaxed);
        self.run(timeout, &self.pipe.writing, |pipe, overlapped| {
            // SAFETY: as in `read`, with the bytes only read.
            unsafe { WriteFile(pipe, at, len, ptr::null_mut(), overlapped) }
        })?
        .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))
    }

    /// Nothing to push: a finished write is in the pipe already, and
    /// `FlushFileBuffers` would wait for the daemon to read it.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl AsHandle for Duplex {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.pipe.handle.as_handle()
    }
}
