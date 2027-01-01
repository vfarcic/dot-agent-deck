//! Tries, at each start, a few of the things the lockdown has to refuse. Only
//! the refusal itself counts: an attempt that fails for another reason, such
//! as a missing file, proves nothing.

use std::ffi::{CStr, CString};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use libc::c_long;

use crate::{Refusal, Start, Tcp};

/// Before the lockdown: the file check needs something that can be opened.
pub(crate) fn target_exists(state_dir: &Path) -> Result<(), Refusal> {
    open(state_dir).map_err(|_| Refusal::CheckNoTarget)
}

pub(crate) fn files_refused(state_dir: &Path, error: i32) -> Result<(), Refusal> {
    refused(open(state_dir), error, Refusal::CheckFiles)
}

/// After the whole lockdown. `EPERM` is the filter's answer.
pub(crate) fn all_refused(start: &Start, tcp: Tcp, local: &[RawFd]) -> Result<(), Refusal> {
    files_refused(start.state_dir, libc::EPERM)?;
    // SAFETY: each call takes numbers, or pointers to what lives through it.
    unsafe {
        refused(use_local_socket(), libc::EPERM, Refusal::CheckLocalSockets)?;
        for fd in local {
            refused(
                result(libc::connect(*fd, std::ptr::null(), 0).into()),
                libc::EPERM,
                Refusal::CheckLocalSockets,
            )?;
        }
        // -1 is every process of this account, the daemon among them. Signal
        // 0 only asks whether it could be sent.
        refused(
            result(libc::kill(-1, 0).into()),
            libc::EPERM,
            Refusal::CheckSignals,
        )?;
        // Its parent too: macOS answers the first with an error of its own
        // where no process may be signalled.
        refused(
            result(libc::kill(libc::getppid(), 0).into()),
            libc::EPERM,
            Refusal::CheckSignals,
        )?;
        refused(fork(), libc::EPERM, Refusal::CheckPrograms)?;
        // An empty name starts nothing anywhere, and answers ENOENT without
        // the lockdown.
        let none: [*const libc::c_char; 1] = [std::ptr::null()];
        refused(
            result(libc::execve(c"".as_ptr(), none.as_ptr(), none.as_ptr()).into()),
            libc::EPERM,
            Refusal::CheckPrograms,
        )?;
        #[cfg(target_os = "macos")]
        {
            // Whatever the port, no service on this computer.
            let _ = tcp;
            for port in [1, start.relay_port.unwrap_or(2)] {
                refused(connect_here(port), libc::EPERM, Refusal::CheckTcp)?;
            }
            Ok(())
        }
        #[cfg(target_os = "linux")]
        match tcp {
            Tcp::Refused => {
                // A socket, should there be one, ends with the process.
                let stream = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
                refused(result(stream.into()), libc::EPERM, Refusal::CheckTcp)
            }
            Tcp::AnyPort => Ok(()),
            Tcp::RelayPort => {
                let other = if start.relay_port == Some(1) { 2 } else { 1 };
                refused(connect_here(other), libc::EACCES, Refusal::CheckTcp)
            }
        }
    }
}

fn refused(got: Result<(), i32>, error: i32, otherwise: Refusal) -> Result<(), Refusal> {
    if got == Err(error) {
        Ok(())
    } else {
        Err(otherwise)
    }
}

fn result(returned: c_long) -> Result<(), i32> {
    if returned < 0 {
        Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0))
    } else {
        Ok(())
    }
}

fn open(path: &Path) -> Result<(), i32> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| libc::EINVAL)?;
    open_c(&path)
}

fn open_c(path: &CStr) -> Result<(), i32> {
    // SAFETY: the path ends in a zero byte, and the descriptor is ours.
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
        let got = result(fd.into());
        if got.is_ok() {
            libc::close(fd);
        }
        got
    }
}

/// On Linux the call itself: the C library's `fork` would run its handlers
/// first.
fn fork() -> Result<(), i32> {
    // SAFETY: a child, should there be one, only exits.
    unsafe {
        #[cfg(target_os = "linux")]
        let pid = libc::syscall(libc::SYS_clone, libc::SIGCHLD, 0, 0, 0, 0);
        #[cfg(target_os = "macos")]
        let pid = c_long::from(libc::fork());
        if pid == 0 {
            libc::_exit(0);
        }
        result(pid)
    }
}

/// On Linux none can be made. macOS refuses what reaches something: to name a
/// path to it. This one exists and is no socket, so the answer would be
/// `ENOTSOCK`.
fn use_local_socket() -> Result<(), i32> {
    // SAFETY: the address is a local of the size given; a socket, should there
    // be one, is ours.
    unsafe {
        let socket = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        let made = result(socket.into());
        #[cfg(target_os = "macos")]
        if made.is_ok() {
            let mut address: libc::sockaddr_un = std::mem::zeroed();
            let length = size_of_val(&address) as libc::socklen_t;
            address.sun_len = length as u8;
            address.sun_family = libc::AF_UNIX as libc::sa_family_t;
            for (to, from) in address.sun_path.iter_mut().zip(b"/dev/null") {
                *to = *from as libc::c_char;
            }
            let got = result(libc::connect(socket, (&raw const address).cast(), length).into());
            libc::close(socket);
            return got;
        }
        made
    }
}

fn connect_here(port: u16) -> Result<(), i32> {
    // SAFETY: the address is a local of the size given; the socket is ours.
    unsafe {
        let socket = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        result(socket.into())?;
        let mut address: libc::sockaddr_in = std::mem::zeroed();
        address.sin_family = libc::AF_INET as libc::sa_family_t;
        address.sin_port = port.to_be();
        address.sin_addr.s_addr = u32::from(std::net::Ipv4Addr::LOCALHOST).to_be();
        let got = result(
            libc::connect(
                socket,
                (&raw const address).cast(),
                size_of_val(&address) as libc::socklen_t,
            )
            .into(),
        );
        libc::close(socket);
        got
    }
}
