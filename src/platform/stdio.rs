//! This process's standard streams as the operating system has them (PRD
//! #2828): outputs with no buffer between a write and the pipe, so a byte a
//! write accepted is one the agent can read, and a stdin that is a connection
//! to the daemon.

use std::fs::File;
use std::io;

use crate::platform::ipc::Duplex;

/// This process's stdout, unbuffered.
pub fn raw_stdout() -> io::Result<File> {
    #[cfg(unix)]
    let own = std::os::fd::AsFd::as_fd(&io::stdout()).try_clone_to_owned();
    #[cfg(windows)]
    let own = std::os::windows::io::AsHandle::as_handle(&io::stdout()).try_clone_to_owned();
    own.map(File::from)
}

/// This process's stderr, unbuffered.
pub fn raw_stderr() -> io::Result<File> {
    #[cfg(unix)]
    let own = std::os::fd::AsFd::as_fd(&io::stderr()).try_clone_to_owned();
    #[cfg(windows)]
    let own = std::os::windows::io::AsHandle::as_handle(&io::stderr()).try_clone_to_owned();
    own.map(File::from)
}

/// The daemon connection this process was given as its stdin.
#[cfg(unix)]
pub fn stdin_connection() -> io::Result<Duplex> {
    std::os::fd::AsFd::as_fd(&io::stdin())
        .try_clone_to_owned()
        .map(Duplex::from)
}

/// The daemon connection this process was given as its stdin, which it has no
/// more afterwards: the daemon sees a pipe end only once every handle to it is
/// closed, so none may be left behind. For one call.
#[cfg(windows)]
pub fn stdin_connection() -> io::Result<Duplex> {
    Duplex::from_handle(take_stdin()?)
}

/// This process's stdin, taken out of it. For one call.
#[cfg(windows)]
pub fn take_stdin() -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE, SetStdHandle};
    // SAFETY: takes a constant and returns what this process was started with.
    let stdin = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if stdin == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    if stdin.is_null() {
        return Err(io::ErrorKind::NotFound.into());
    }
    // SAFETY: takes no pointer; from here nothing finds the handle as stdin.
    if unsafe { SetStdHandle(STD_INPUT_HANDLE, std::ptr::null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: an open handle of this process, which nothing else closes: the
    // standard library never owns stdin's.
    Ok(unsafe { OwnedHandle::from_raw_handle(stdin as RawHandle) })
}
