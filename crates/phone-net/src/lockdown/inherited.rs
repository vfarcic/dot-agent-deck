//! What the process got from its parent, the same on every system.

use libc::c_char;

use crate::{FROM_DAEMON, Refusal, TO_DAEMON};

pub(super) fn not_root() -> Result<(), Refusal> {
    // SAFETY: these calls take nothing.
    if unsafe { libc::getuid() == 0 || libc::geteuid() == 0 } {
        return Err(Refusal::Privileged);
    }
    Ok(())
}

pub(super) fn check_pipes() -> Result<(), Refusal> {
    for (fd, mode) in [(FROM_DAEMON, libc::O_RDONLY), (TO_DAEMON, libc::O_WRONLY)] {
        // SAFETY: an all-zero `stat` is valid, and the call fills it.
        let fits = unsafe {
            let mut info: libc::stat = std::mem::zeroed();
            libc::fstat(fd, &mut info) == 0
                && info.st_mode & libc::S_IFMT == libc::S_IFIFO
                && libc::fcntl(fd, libc::F_GETFL) & libc::O_ACCMODE == mode
        };
        if !fits {
            return Err(Refusal::Pipe);
        }
    }
    Ok(())
}

/// # Safety
///
/// No value owns descriptor 0, 1 or 2.
pub(super) unsafe fn standard_streams_to_null() -> Result<(), Refusal> {
    // SAFETY: the caller's promise.
    unsafe {
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        if null < 0 {
            return Err(Refusal::Descriptors);
        }
        for standard in 0..=2 {
            if libc::dup2(null, standard) < 0 {
                return Err(Refusal::Descriptors);
            }
        }
        if null > 2 {
            libc::close(null);
        }
    }
    Ok(())
}

/// # Safety
///
/// `environment` is null or this process's list, and nothing changes it.
pub(super) unsafe fn no_environment(environment: *const *const c_char) -> Result<(), Refusal> {
    // SAFETY: the caller's promise.
    if unsafe { environment.is_null() || (*environment).is_null() } {
        Ok(())
    } else {
        Err(Refusal::Environment)
    }
}
