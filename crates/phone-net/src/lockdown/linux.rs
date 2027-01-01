//! Linux: Landlock and seccomp.
//!
//! Seccomp alone refuses everything the tests try except TCP to other ports
//! than the relay's, which needs Landlock level 4 (Linux 6.7). Landlock alone
//! keeps file contents out of reach, should the filter have a hole.
//!
//! What stays open: UDP to anywhere, this computer included, and TCP to the
//! relay's port at any address, because Landlock's rule names a port only.

use std::io;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::ptr;

use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, NetPort, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetError, RulesetStatus, Scope,
};

use super::seccomp;
use crate::selfcheck;
use crate::{Applied, FROM_DAEMON, Layers, Refusal, Start, TO_DAEMON, Tcp};

const MAX_ADDRESS_SPACE: u64 = 1 << 30;
const MAX_DESCRIPTORS: u64 = 256;

/// The newest Landlock level used. Level 10 adds rules for UDP, which would
/// refuse iroh every datagram until this module allows them.
const NEWEST_LEVEL: u8 = 9;

/// # Safety
///
/// As [`crate::prepare`].
pub(crate) unsafe fn prepare() -> Result<(OwnedFd, OwnedFd), Refusal> {
    one_thread()?;
    unprivileged()?;
    check_pipes()?;
    // SAFETY: there is one thread, and the caller promises the rest.
    unsafe {
        close_descriptors()?;
        empty_environment()?;
        Ok((
            OwnedFd::from_raw_fd(FROM_DAEMON),
            OwnedFd::from_raw_fd(TO_DAEMON),
        ))
    }
}

/// `no_new_privs` keeps a process from getting privileges, and takes none
/// away. With the right ones it could change this computer's firewall through
/// an ordinary socket.
fn unprivileged() -> Result<(), Refusal> {
    // SAFETY: these calls take nothing.
    if unsafe { libc::getuid() == 0 || libc::geteuid() == 0 } {
        return Err(Refusal::Privileged);
    }
    if !may_be_given_up(held_capabilities()?) {
        return Err(Refusal::Privileged);
    }
    capabilities(libc::SYS_capset, &mut [0; 6])?;
    if held_capabilities()? == [0, 0] {
        Ok(())
    } else {
        Err(Refusal::Privileged)
    }
}

/// Lets a program wake the computer from sleep. systemd gives it to ordinary
/// graphical sessions, so it is given up and not refused.
const WAKE_ALARM: u64 = 1 << 35;

fn may_be_given_up(held: [u64; 2]) -> bool {
    held.iter().all(|set| set & !WAKE_ALARM == 0)
}

/// The effective and the permitted set.
fn held_capabilities() -> Result<[u64; 2], Refusal> {
    let mut sets = [u32::MAX; 6];
    capabilities(libc::SYS_capget, &mut sets)?;
    let set = |kind: usize| u64::from(sets[kind]) | u64::from(sets[kind + 3]) << 32;
    Ok([set(0), set(1)])
}

/// `capget` or `capset`. Twice effective, permitted and inheritable: first the
/// lower 32 capabilities, then the upper ones.
fn capabilities(call: libc::c_long, sets: &mut [u32; 6]) -> Result<(), Refusal> {
    // _LINUX_CAPABILITY_VERSION_3, and 0 for this process.
    let mut header = [0x2008_0522u32, 0];
    // SAFETY: both point to locals of the size this version has.
    match unsafe { libc::syscall(call, header.as_mut_ptr(), sets.as_mut_ptr()) } {
        0 => Ok(()),
        _ => Err(Refusal::Privileged),
    }
}

fn check_pipes() -> Result<(), Refusal> {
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
/// No value owns a descriptor.
unsafe fn close_descriptors() -> Result<(), Refusal> {
    // SAFETY: the caller's promise.
    unsafe {
        if libc::close_range(TO_DAEMON as u32 + 1, u32::MAX, 0) != 0 {
            return Err(Refusal::Descriptors);
        }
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
/// There is one thread, and nothing points into the environment.
unsafe fn empty_environment() -> Result<(), Refusal> {
    unsafe extern "C" {
        static environ: *const *const libc::c_char;
    }
    // SAFETY: the caller's promise.
    unsafe {
        if !environ.is_null() && !(*environ).is_null() {
            return Err(Refusal::Environment);
        }
        if libc::clearenv() != 0 {
            return Err(Refusal::Environment);
        }
    }
    Ok(())
}

pub(crate) fn confine(start: &Start, layers: Layers) -> Result<Applied, Refusal> {
    one_thread()?;
    // While `/proc` can still be read. Nothing opens another one below.
    let local = local_sockets().map_err(|_| Refusal::Descriptors)?;
    limits()?;
    let level = landlock_level(layers)?;
    if level > 0 {
        selfcheck::target_exists(start.state_dir)?;
        match landlock(level, start.relay_port) {
            Ok(RulesetStatus::FullyEnforced) => {}
            _ => return Err(Refusal::Landlock),
        }
        // Now, because later seccomp answers in Landlock's place.
        selfcheck::files_refused(start.state_dir, libc::EACCES)?;
    }
    let tcp = match start.relay_port {
        None if layers.seccomp => Tcp::Refused,
        Some(_) if level >= 4 => Tcp::RelayPort,
        _ => Tcp::AnyPort,
    };
    if layers.seccomp {
        seccomp::apply(start.relay_port.is_some(), &local, layers.hole)
            .map_err(|_| Refusal::Seccomp)?;
        selfcheck::all_refused(start, tcp, &local)?;
    }
    Ok(Applied {
        landlock: level,
        tcp,
    })
}

/// Landlock holds for a thread and what it starts, not for its siblings.
fn one_thread() -> Result<(), Refusal> {
    let threads = std::fs::read_dir("/proc/self/task").and_then(count);
    match threads {
        Ok(1) => Ok(()),
        _ => Err(Refusal::Threads),
    }
}

/// An entry that could not be read is an error, not one more or one less.
fn count<T>(mut entries: impl Iterator<Item = io::Result<T>>) -> io::Result<usize> {
    entries.try_fold(0, |so_far, entry| entry.map(|_| so_far + 1))
}

/// The local sockets that are open, which are tokio's.
fn local_sockets() -> io::Result<Vec<RawFd>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc/self/fd")? {
        let name = entry?.file_name();
        let fd: RawFd = name
            .to_str()
            .and_then(|name| name.parse().ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        let mut domain: libc::c_int = 0;
        let mut len = size_of_val(&domain) as libc::socklen_t;
        // SAFETY: the pointers are to locals of the sizes given.
        let asked = unsafe {
            let value = (&raw mut domain).cast();
            libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_DOMAIN, value, &mut len)
        };
        match (asked, domain) {
            (0, libc::AF_INET | libc::AF_INET6) => {}
            (0, _) => found.push(fd),
            _ => {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ENOTSOCK) {
                    return Err(error);
                }
            }
        }
    }
    Ok(found)
}

/// The limits, and two settings that last: no new privileges, and not
/// dumpable. The second is needed beside the core size, which the kernel does
/// not apply to a core that it pipes to a program. It also keeps other
/// programs of this account from reading this process's memory.
fn limits() -> Result<(), Refusal> {
    for (what, most) in [
        (libc::RLIMIT_CORE, 0),
        (libc::RLIMIT_AS, MAX_ADDRESS_SPACE),
        (libc::RLIMIT_NOFILE, MAX_DESCRIPTORS),
        // No thread and no process, should the filter let one through. The
        // kernel compares it with all of this user's, so nothing between 0 and
        // "no limit" would hold on a busy computer.
        (libc::RLIMIT_NPROC, 0),
    ] {
        let mut now = libc::rlimit {
            rlim_cur: u64::MAX,
            rlim_max: u64::MAX,
        };
        // SAFETY: the pointers are to a local.
        let set = unsafe {
            libc::getrlimit(what, &mut now) == 0 && {
                let limit = now.rlim_max.min(most);
                let new = libc::rlimit {
                    rlim_cur: limit,
                    rlim_max: limit,
                };
                libc::setrlimit(what, &new) == 0 && libc::getrlimit(what, &mut now) == 0
            }
        };
        if !set || now.rlim_cur > most || now.rlim_max > most {
            return Err(Refusal::Limits);
        }
    }
    // SAFETY: these calls take numbers only.
    let set = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0
            && libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) == 1
            && libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) == 0
            && libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) == 0
    };
    if set { Ok(()) } else { Err(Refusal::Limits) }
}

/// The level to use, or 0 when a test leaves Landlock out.
fn landlock_level(layers: Layers) -> Result<u8, Refusal> {
    if layers.landlock_at_most == 0 {
        return Ok(0);
    }
    // SAFETY: the kernel's documented way to ask for its level.
    let level = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            ptr::null::<libc::c_void>(),
            0usize,
            1u32, // LANDLOCK_CREATE_RULESET_VERSION
        )
    };
    if level < 1 {
        return Err(Refusal::NoLandlock);
    }
    Ok(level.min(NEWEST_LEVEL.min(layers.landlock_at_most).into()) as u8)
}

/// Refuses everything that `level` knows, except TCP to the relay.
fn landlock(level: u8, relay_port: Option<u16>) -> Result<RulesetStatus, RulesetError> {
    let abi = ABI::from(i32::from(level));
    // The kernel said that it has this level, so anything less is an error.
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(abi))?;
    if level >= 4 {
        ruleset = ruleset.handle_access(AccessNet::from_all(abi))?;
    }
    if level >= 6 {
        ruleset = ruleset.scope(Scope::from_all(abi))?;
    }
    let mut ruleset = ruleset.create()?;
    if let Some(port) = relay_port
        && level >= 4
    {
        ruleset = ruleset.add_rule(NetPort::new(port, AccessNet::ConnectTcp))?;
    }
    Ok(ruleset.restrict_self()?.ruleset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capability_is_refused_in_either_set() {
        const NET_ADMIN: u64 = 1 << 12;
        assert!(may_be_given_up([0, 0]));
        assert!(may_be_given_up([WAKE_ALARM, WAKE_ALARM]));
        assert!(!may_be_given_up([NET_ADMIN, 0]));
        assert!(!may_be_given_up([0, NET_ADMIN | WAKE_ALARM]));
    }

    #[test]
    fn a_thread_that_cannot_be_read_is_not_counted_as_one() {
        let broken = || io::Error::other("broken");
        assert_eq!(count([Ok(())].into_iter()).unwrap(), 1);
        assert!(count([Err::<(), _>(broken())].into_iter()).is_err());
        assert!(count([Ok(()), Err(broken())].into_iter()).is_err());
    }
}
