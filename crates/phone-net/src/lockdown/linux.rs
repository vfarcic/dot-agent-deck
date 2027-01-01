//! Linux: Landlock and seccomp.
//!
//! Seccomp alone refuses everything the tests try except TCP to other ports
//! than the relay's, which needs Landlock level 4 (Linux 6.7). Landlock alone
//! keeps file contents out of reach, should the filter have a hole.
//!
//! What stays open: UDP to anywhere, this computer included, and TCP to the
//! relay's port at any address, because Landlock's rule names a port only.

use std::os::fd::{FromRawFd, OwnedFd};
use std::ptr;

use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, NetPort, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetError, RulesetStatus, Scope,
};

use super::seccomp;
use crate::selfcheck;
use crate::{Applied, Layers, PIPE_FD, Refusal, Start, Tcp};

const MAX_ADDRESS_SPACE: u64 = 1 << 30;
const MAX_DESCRIPTORS: u64 = 256;

/// The newest Landlock level used. Level 10 adds rules for UDP, which would
/// refuse iroh every datagram until this module allows them.
const NEWEST_LEVEL: u8 = 9;

pub(crate) fn prepare() -> Result<OwnedFd, Refusal> {
    check_pipe()?;
    close_descriptors()?;
    empty_environment()?;
    // SAFETY: `check_pipe` saw that it is open, and nothing else here owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(PIPE_FD) })
}

/// A stream socket stays with its peer. A datagram socket could be connected
/// to, or send to, any other local socket, and no later rule would stop it.
fn check_pipe() -> Result<(), Refusal> {
    let option = |name| {
        let mut value: libc::c_int = 0;
        let mut len = size_of_val(&value) as libc::socklen_t;
        // SAFETY: the pointers are to locals of the sizes given.
        let got = unsafe {
            libc::getsockopt(
                PIPE_FD,
                libc::SOL_SOCKET,
                name,
                (&raw mut value).cast(),
                &mut len,
            )
        };
        (got == 0).then_some(value)
    };
    // SAFETY: an all-zero address is valid, and the length is its size.
    let connected = unsafe {
        let mut peer: libc::sockaddr_un = std::mem::zeroed();
        let mut len = size_of_val(&peer) as libc::socklen_t;
        libc::getpeername(PIPE_FD, (&raw mut peer).cast(), &mut len) == 0
    };
    if option(libc::SO_DOMAIN) == Some(libc::AF_UNIX)
        && option(libc::SO_TYPE) == Some(libc::SOCK_STREAM)
        && connected
    {
        Ok(())
    } else {
        Err(Refusal::Pipe)
    }
}

fn close_descriptors() -> Result<(), Refusal> {
    // SAFETY: nothing in this process owns a descriptor yet: it is the first
    // thing it does.
    unsafe {
        if libc::close_range(PIPE_FD as u32 + 1, u32::MAX, 0) != 0 {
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

fn empty_environment() -> Result<(), Refusal> {
    unsafe extern "C" {
        static environ: *const *const libc::c_char;
    }
    // SAFETY: there is one thread, so nothing changes the list meanwhile.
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
        seccomp::apply(start.relay_port.is_some(), layers.hole).map_err(|_| Refusal::Seccomp)?;
        selfcheck::all_refused(start, tcp)?;
    }
    Ok(Applied {
        landlock: level,
        tcp,
    })
}

/// Both layers hold for a thread and what it starts, not for its siblings.
fn one_thread() -> Result<(), Refusal> {
    match std::fs::read_dir("/proc/self/task").map(Iterator::count) {
        Ok(1) => Ok(()),
        _ => Err(Refusal::Threads),
    }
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
