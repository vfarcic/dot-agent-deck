//! The daemon's half: how `phone-net` is started.

use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use crate::PIPE_FD;

/// `program phone-net` with no environment, nothing on standard input, output
/// and error, and `pipe` as descriptor [`PIPE_FD`].
///
/// The environment is emptied here because a process that clears its own still
/// has the strings in its memory.
pub fn command(program: &Path, pipe: UnixStream) -> Command {
    let mut command = Command::new(program);
    command
        .arg("phone-net")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: between fork and exec this only calls `dup2` and `fcntl`, which
    // are async-signal-safe, on a descriptor the closure owns.
    unsafe {
        command.pre_exec(move || {
            let fd = pipe.as_raw_fd();
            let done = if fd == PIPE_FD {
                // `dup2` onto itself would leave close-on-exec set.
                libc::fcntl(fd, libc::F_SETFD, 0)
            } else {
                libc::dup2(fd, PIPE_FD)
            };
            if done < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
}

/// Starts `phone-net` and returns the daemon's end of the pipe. On Linux the
/// daemon passes `/proc/self/exe`, which is still its own build after an
/// upgrade replaced the file.
pub fn spawn(program: &Path) -> io::Result<(Child, UnixStream)> {
    let (ours, theirs) = UnixStream::pair()?;
    let child = command(program, theirs).spawn()?;
    Ok((child, ours))
}
