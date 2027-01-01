//! The daemon's half: how `phone-net` is started.

use std::io::{self, PipeReader, PipeWriter};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use crate::{FROM_DAEMON, TO_DAEMON};

/// The daemon's ends of the two pipes.
#[derive(Debug)]
pub struct Pipe {
    pub to_child: PipeWriter,
    pub from_child: PipeReader,
}

/// `program phone-net` with no environment, nothing on standard input, output
/// and error, and the child's ends of the pipes as [`FROM_DAEMON`] and
/// [`TO_DAEMON`].
///
/// The environment is emptied here because a process that clears its own still
/// has the strings in its memory.
pub fn command(program: &Path, from_daemon: OwnedFd, to_daemon: OwnedFd) -> Command {
    let mut command = Command::new(program);
    command
        .arg("phone-net")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: between fork and exec this only calls `fcntl` and `dup2`, which
    // are async-signal-safe, on descriptors the closure owns.
    unsafe {
        command.pre_exec(move || {
            // First out of the way: each may be at the other's number. These
            // copies close themselves at the exec, and those of `dup2` do not.
            let above = |fd: &OwnedFd| libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10);
            let (from, to) = (above(&from_daemon), above(&to_daemon));
            if from < 0
                || to < 0
                || libc::dup2(from, FROM_DAEMON) < 0
                || libc::dup2(to, TO_DAEMON) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
}

/// Starts `phone-net`. On Linux the daemon passes `/proc/self/exe`, which is
/// still its own build after an upgrade replaced the file.
///
/// What comes through the pipe is to be treated as hostile: bound each length
/// before allocating for it.
pub fn spawn(program: &Path) -> io::Result<(Child, Pipe)> {
    let (from_daemon, to_child) = io::pipe()?;
    let (from_child, to_daemon) = io::pipe()?;
    let child = command(program, from_daemon.into(), to_daemon.into()).spawn()?;
    Ok((
        child,
        Pipe {
            to_child,
            from_child,
        },
    ))
}
