//! Tries, at each start, a few of the things the lockdown has to refuse. Only
//! the refusal itself counts: an attempt that fails for another reason, such
//! as a missing file, proves nothing.

use std::ffi::{CStr, CString};
#[cfg(target_os = "linux")]
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use libc::c_long;

use crate::Refusal;
#[cfg(target_os = "linux")]
use crate::Tcp;
use crate::pipe::Lockdown;

/// Before the lockdown: the file check needs something that can be opened.
pub(crate) fn target_exists(state_dir: &Path) -> Result<(), Refusal> {
    open(state_dir).map_err(|_| Refusal::CheckNoTarget)
}

pub(crate) fn files_refused(state_dir: &Path, error: i32) -> Result<(), Refusal> {
    refused(open(state_dir), error, Refusal::CheckFiles)
}

/// After the whole lockdown. `EPERM` is the filter's answer.
#[cfg(target_os = "linux")]
pub(crate) fn all_refused(
    start: &Lockdown,
    parent: Parent,
    tcp: Tcp,
    local: &[RawFd],
) -> Result<(), Refusal> {
    files_refused(&start.state_dir, libc::EPERM)?;
    // SAFETY: each call takes numbers, or pointers to what lives through it.
    unsafe {
        refused(
            result(libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0).into()),
            libc::EPERM,
            Refusal::CheckLocalSockets,
        )?;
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
    }
    parent_refused(parent)?;
    fork_refused()?;
    exec_refused()?;
    match tcp {
        Tcp::Refused => {
            // A socket, should there be one, ends with the process.
            // SAFETY: numbers only.
            let stream = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
            refused(result(stream.into()), libc::EPERM, Refusal::CheckTcp)
        }
        Tcp::AnyPort => Ok(()),
        Tcp::RelayPort => {
            let other = if start.relay_port == Some(1) { 2 } else { 1 };
            refused(connect_here(other), libc::EACCES, Refusal::CheckTcp)
        }
    }
}

/// One attempt of the self-check, and its name.
#[cfg(target_os = "macos")]
pub(crate) type Part<'a> = (&'static str, Box<dyn Fn() -> Result<(), Refusal> + 'a>);

/// What has to be refused after the whole lockdown, in this order. A signal to
/// everybody is not among it: macOS answers that it was sent when it reached
/// nobody.
#[cfg(target_os = "macos")]
pub(crate) fn parts<'a>(
    start: &'a Lockdown,
    parent: Parent,
    listener: &'a libc::sockaddr_un,
) -> [Part<'a>; 7] {
    // Whatever the port, no service on this computer.
    let tcp = |port| refused(connect_here(port), libc::EPERM, Refusal::CheckTcp);
    [
        ("socket", Box::new(|| local_sockets_refused(listener))),
        (
            "file",
            Box::new(|| files_refused(&start.state_dir, libc::EPERM)),
        ),
        ("signal", Box::new(move || parent_refused(parent))),
        ("fork", Box::new(fork_refused)),
        ("exec", Box::new(exec_refused)),
        ("tcp", Box::new(move || tcp(1))),
        (
            "relay-port",
            Box::new(move || tcp(start.relay_port.unwrap_or(2))),
        ),
    ]
}

/// The process that started this one.
#[derive(Clone, Copy)]
pub(crate) struct Parent(libc::pid_t);

/// Before the lockdown, where asking for it may be refused. It has to be one
/// that a signal reaches now, or a refusal later says nothing.
pub(crate) fn parent() -> Result<Parent, Refusal> {
    // SAFETY: it takes nothing.
    let parent = Parent(unsafe { libc::getppid() });
    // To 0 and to negative numbers it would go to more than one process.
    if parent.0 > 0 && ask(parent) == Ok(()) {
        Ok(parent)
    } else {
        Err(Refusal::CheckNoTarget)
    }
}

/// Signal 0 sends nothing.
fn ask(parent: Parent) -> Result<(), i32> {
    // SAFETY: numbers only.
    result(unsafe { libc::kill(parent.0, 0) }.into())
}

fn parent_refused(parent: Parent) -> Result<(), Refusal> {
    refused(ask(parent), libc::EPERM, Refusal::CheckSignals)
}

fn fork_refused() -> Result<(), Refusal> {
    refused(fork(), libc::EPERM, Refusal::CheckPrograms)
}

/// An empty name starts nothing anywhere, and answers `ENOENT` without the
/// lockdown.
fn exec_refused() -> Result<(), Refusal> {
    let none: [*const libc::c_char; 1] = [std::ptr::null()];
    // SAFETY: the name ends in a zero byte, and the lists end with null.
    let started = unsafe { libc::execve(c"".as_ptr(), none.as_ptr(), none.as_ptr()) };
    refused(result(started.into()), libc::EPERM, Refusal::CheckPrograms)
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

/// macOS lets a process make a local socket, whatever the profile says, so what
/// has to be refused is its use. Something listens at `path`, and a connection
/// was made before the lockdown: any answer but `EPERM` is a hole.
#[cfg(target_os = "macos")]
fn local_sockets_refused(path: &libc::sockaddr_un) -> Result<(), Refusal> {
    refused(connect_local(path), libc::EPERM, Refusal::CheckLocalSockets)
}

#[cfg(target_os = "macos")]
pub(crate) fn connect_local(path: &libc::sockaddr_un) -> Result<(), i32> {
    // SAFETY: the address has the size given.
    unsafe {
        let length = size_of_val(path) as libc::socklen_t;
        connect(libc::AF_UNIX, (&raw const *path).cast(), length)
    }
}

/// Without waiting: whatever would wait for an answer is an error at once.
///
/// # Safety
///
/// `address` points to an address of that length.
unsafe fn connect(
    family: libc::c_int,
    address: *const libc::sockaddr,
    length: libc::socklen_t,
) -> Result<(), i32> {
    // SAFETY: the socket is ours, and the caller promises the rest.
    unsafe {
        let socket = libc::socket(family, libc::SOCK_STREAM, 0);
        result(socket.into())?;
        let got = result(libc::fcntl(socket, libc::F_SETFL, libc::O_NONBLOCK).into())
            // Not an answer about the connection, whatever the number.
            .map_err(|_| -1)
            .and_then(|()| result(libc::connect(socket, address, length).into()));
        libc::close(socket);
        got
    }
}

fn connect_here(port: u16) -> Result<(), i32> {
    // SAFETY: an all-zero address is valid, and it has the size given.
    unsafe {
        let mut address: libc::sockaddr_in = std::mem::zeroed();
        address.sin_family = libc::AF_INET as libc::sa_family_t;
        address.sin_port = port.to_be();
        address.sin_addr.s_addr = u32::from(std::net::Ipv4Addr::LOCALHOST).to_be();
        let length = size_of_val(&address) as libc::socklen_t;
        connect(libc::AF_INET, (&raw const address).cast(), length)
    }
}
