//! The system calls that `phone-net` may make. Whatever is not here answers
//! `EPERM`; a call in the 32-bit convention ends the process.
//!
//! A filter sees numbers, not what a pointer points to, so a call that takes a
//! path is either open for every path or closed. Here each one is closed:
//! `stat` and `open` included, because even a refused `open` tells by its
//! error whether the file exists.

use std::collections::BTreeMap;
use std::os::fd::RawFd;

use libc::{c_int, c_long};
use seccompiler::{
    BackendError, BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition,
    SeccompFilter, SeccompRule,
};

type Rules = BTreeMap<c_long, Vec<SeccompRule>>;

/// The socket options that QUIC over UDP and the connection to a relay set, as
/// read in noq-udp 1.7.0 and netwatch 0.20.3 and seen with iroh at work.
/// Others reach the firewall. iroh also asks for `SO_KEEPALIVE` and
/// `TCP_USER_TIMEOUT` where it measures a relay, and does without them.
const OPTIONS: &[(c_int, c_int)] = &[
    (libc::SOL_SOCKET, libc::SO_RCVBUF),
    (libc::SOL_SOCKET, libc::SO_SNDBUF),
    (libc::IPPROTO_IP, libc::IP_RECVTOS),
    (libc::IPPROTO_IP, libc::IP_PKTINFO),
    (libc::IPPROTO_IP, libc::IP_MTU_DISCOVER),
    (libc::IPPROTO_IPV6, libc::IPV6_V6ONLY),
    (libc::IPPROTO_IPV6, libc::IPV6_RECVTCLASS),
    (libc::IPPROTO_IPV6, libc::IPV6_RECVPKTINFO),
    (libc::IPPROTO_IPV6, libc::IPV6_MTU_DISCOVER),
    // Without it iroh has no IPv6 socket.
    (libc::IPPROTO_IPV6, libc::IPV6_DONTFRAG),
    (libc::IPPROTO_UDP, libc::UDP_GRO),
    (libc::IPPROTO_TCP, libc::TCP_NODELAY),
];

/// More local sockets than tokio has are not expected.
const MOST_LOCAL_SOCKETS: usize = 8;

/// Calls that are open whatever their arguments.
const OPEN: &[c_long] = &[
    // Descriptors that are already there.
    libc::SYS_read,
    libc::SYS_write,
    libc::SYS_readv,
    libc::SYS_writev,
    libc::SYS_close,
    libc::SYS_fstat,
    // Sockets. `listen` and `accept` are missing on purpose,
    // and the calls that pass a path or a descriptor have rules below.
    libc::SYS_shutdown,
    libc::SYS_getsockname,
    libc::SYS_getpeername,
    libc::SYS_getsockopt,
    libc::SYS_recvfrom,
    // Waiting.
    libc::SYS_epoll_create1,
    libc::SYS_epoll_ctl,
    libc::SYS_epoll_pwait,
    libc::SYS_epoll_pwait2,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_epoll_wait,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_poll,
    libc::SYS_ppoll,
    libc::SYS_eventfd2,
    libc::SYS_futex,
    libc::SYS_nanosleep,
    libc::SYS_clock_nanosleep,
    libc::SYS_restart_syscall,
    // Time and randomness.
    libc::SYS_clock_gettime,
    libc::SYS_clock_getres,
    libc::SYS_gettimeofday,
    libc::SYS_getrandom,
    // Memory.
    libc::SYS_mmap,
    libc::SYS_munmap,
    libc::SYS_mremap,
    libc::SYS_mprotect,
    libc::SYS_madvise,
    libc::SYS_brk,
    // The process itself. Nothing that starts a thread.
    libc::SYS_sched_yield,
    libc::SYS_getpid,
    libc::SYS_gettid,
    libc::SYS_sigaltstack,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_exit,
    libc::SYS_exit_group,
];

/// `local` are the local sockets that are open. `hole` is a call that a test
/// leaves open.
pub(super) fn apply(
    tcp: bool,
    local: &[RawFd],
    hole: Option<c_long>,
) -> Result<(), seccompiler::Error> {
    let mut rules = rules(tcp, std::process::id(), local)?;
    rules.extend(hole.map(|call| (call, vec![])));
    seccompiler::apply_filter_all_threads(&filter(rules)?)
}

fn filter(rules: Rules) -> Result<BpfProgram, BackendError> {
    SeccompFilter::new(
        rules,
        SeccompAction::Errno(libc::EPERM as u32),
        SeccompAction::Allow,
        std::env::consts::ARCH.try_into()?,
    )?
    .try_into()
}

fn rules(tcp: bool, own_pid: u32, local: &[RawFd]) -> Result<Rules, BackendError> {
    if local.len() > MOST_LOCAL_SOCKETS {
        return Err(BackendError::InvalidArgumentNumber);
    }
    // A rule for every descriptor but the local sockets. `bind` and `connect`
    // on one tell by their error whether a path exists, even where they fail,
    // and `bind` can take an abstract name. Copies of one, by `dup` or in a
    // message to itself, would have a number that is not in this list.
    let not_local = |mut conditions: Vec<SeccompCondition>| {
        for fd in local {
            conditions.push(compare(0, SeccompCmpOp::Ne, *fd)?);
        }
        if conditions.is_empty() {
            conditions.push(masked(0, 0, 0)?);
        }
        SeccompRule::new(conditions)
    };
    let mut rules: Rules = OPEN.iter().map(|call| (*call, vec![])).collect();

    // The protocol counts: Landlock's rule on ports does not hold for MPTCP,
    // which reaches ordinary TCP services.
    let mut sockets = vec![(libc::SOCK_DGRAM, 0), (libc::SOCK_DGRAM, libc::IPPROTO_UDP)];
    if tcp {
        sockets.extend([
            (libc::SOCK_STREAM, 0),
            (libc::SOCK_STREAM, libc::IPPROTO_TCP),
        ]);
    }
    let mut socket = Vec::new();
    for family in [libc::AF_INET, libc::AF_INET6] {
        for (kind, protocol) in &sockets {
            socket.push(SeccompRule::new(vec![
                is(0, family)?,
                // The other bits are close-on-exec and non-blocking.
                masked(1, 0xf, *kind)?,
                is(2, *protocol)?,
            ])?);
        }
    }
    rules.insert(libc::SYS_socket, socket);

    for call in [
        libc::SYS_bind,
        libc::SYS_connect,
        libc::SYS_recvmsg,
        libc::SYS_recvmmsg,
    ] {
        rules.insert(call, vec![not_local(vec![])?]);
    }
    // TCP Fast Open connects while it sends. Landlock looks at that only in
    // newer kernels (upstream from 7.2).
    for (call, flags) in [
        (libc::SYS_sendto, 3),
        (libc::SYS_sendmsg, 2),
        (libc::SYS_sendmmsg, 3),
    ] {
        let slow = masked(flags, libc::MSG_FASTOPEN, 0)?;
        rules.insert(call, vec![not_local(vec![slow])?]);
    }
    let options = OPTIONS
        .iter()
        .map(|(level, name)| not_local(vec![is(1, *level)?, is(2, *name)?]));
    rules.insert(libc::SYS_setsockopt, options.collect::<Result<_, _>>()?);

    // Not F_SETOWN and F_SETSIG, which send any signal to any process of the
    // same user. FIOSETOWN and SIOCSPGRP are the same as ioctls.
    let mut commands = any_of(
        1,
        &[libc::F_GETFD, libc::F_SETFD, libc::F_GETFL, libc::F_SETFL],
    )?;
    commands.push(not_local(vec![is(1, libc::F_DUPFD_CLOEXEC)?])?);
    rules.insert(libc::SYS_fcntl, commands);
    rules.insert(libc::SYS_ioctl, one(is(1, libc::FIONBIO as i32)?)?);

    // `abort` signals its own process.
    rules.insert(libc::SYS_tgkill, one(is(0, own_pid as i32)?)?);
    // Reading its own limits, and setting none.
    let no_new_limit = SeccompCondition::new(2, SeccompCmpArgLen::Qword, SeccompCmpOp::Eq, 0)?;
    rules.insert(
        libc::SYS_prlimit64,
        vec![SeccompRule::new(vec![is(0, 0)?, no_new_limit])?],
    );
    Ok(rules)
}

fn is(argument: u8, value: i32) -> Result<SeccompCondition, BackendError> {
    compare(argument, SeccompCmpOp::Eq, value)
}

fn masked(argument: u8, mask: i32, value: i32) -> Result<SeccompCondition, BackendError> {
    compare(
        argument,
        SeccompCmpOp::MaskedEq(u64::from(mask as u32)),
        value,
    )
}

/// Each of these arguments is an `int` or a flag word whose upper half the
/// kernel ignores.
fn compare(argument: u8, how: SeccompCmpOp, value: i32) -> Result<SeccompCondition, BackendError> {
    SeccompCondition::new(
        argument,
        SeccompCmpArgLen::Dword,
        how,
        u64::from(value as u32),
    )
}

fn one(condition: SeccompCondition) -> Result<Vec<SeccompRule>, BackendError> {
    Ok(vec![SeccompRule::new(vec![condition])?])
}

fn any_of(argument: u8, values: &[i32]) -> Result<Vec<SeccompRule>, BackendError> {
    values
        .iter()
        .map(|value| SeccompRule::new(vec![is(argument, *value)?]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The calls the plan names, for those a test process cannot always make
    /// without the filter either: some systems switch them off.
    #[test]
    fn ways_around_the_filter_are_not_on_the_list() {
        let rules = rules(true, 1, &[]).unwrap();
        for call in [
            libc::SYS_io_uring_setup,
            libc::SYS_io_uring_enter,
            libc::SYS_io_uring_register,
            libc::SYS_bpf,
            libc::SYS_userfaultfd,
            libc::SYS_perf_event_open,
            libc::SYS_keyctl,
            libc::SYS_mount,
            libc::SYS_umount2,
            libc::SYS_move_mount,
            libc::SYS_open_tree,
            libc::SYS_fsopen,
            libc::SYS_pivot_root,
            libc::SYS_chroot,
            libc::SYS_setns,
            libc::SYS_process_madvise,
            libc::SYS_kcmp,
            libc::SYS_open_by_handle_at,
            libc::SYS_seccomp,
            libc::SYS_clone,
            libc::SYS_clone3,
        ] {
            assert!(!rules.contains_key(&call), "system call {call} is open");
        }
    }

    /// What the filter answers to one call: true is "allowed". Runs the
    /// compiled program as the kernel would, so that a call is tried alone,
    /// without one before it that is refused first, and without a system that
    /// refuses it in the filter's place.
    fn allows(filter: &BpfProgram, call: c_long, arguments: &[i64]) -> bool {
        // `struct seccomp_data`: the call, the architecture, the instruction
        // pointer and six arguments.
        let mut data = [0u8; 64];
        data[..4].copy_from_slice(&(call as u32).to_ne_bytes());
        let arch: u32 = if cfg!(target_arch = "x86_64") {
            0xc000_003e
        } else {
            0xc000_00b7
        };
        data[4..8].copy_from_slice(&arch.to_ne_bytes());
        for (index, argument) in arguments.iter().enumerate() {
            data[16 + 8 * index..][..8].copy_from_slice(&argument.to_ne_bytes());
        }
        let (mut at, mut accumulator) = (0, 0u32);
        loop {
            let step = &filter[at];
            at += 1;
            let jump = |holds: bool| usize::from(if holds { step.jt } else { step.jf });
            match step.code {
                // A word of the data.
                0x20 => {
                    let word = &data[step.k as usize..][..4];
                    accumulator = u32::from_ne_bytes(word.try_into().unwrap());
                }
                0x54 => accumulator &= step.k,
                0x05 => at += step.k as usize,
                0x15 => at += jump(accumulator == step.k),
                0x25 => at += jump(accumulator > step.k),
                0x35 => at += jump(accumulator >= step.k),
                0x06 if step.k == libc::SECCOMP_RET_ALLOW => return true,
                0x06 => {
                    let refused = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
                    assert_eq!(step.k, refused, "system call {call}");
                    return false;
                }
                code => panic!("unknown instruction {code:#x}"),
            }
        }
    }

    /// Calls that the attempts reach only behind another one, or that some
    /// systems refuse themselves.
    #[test]
    fn each_call_is_refused_on_its_own() {
        const LOCAL: i64 = 7;
        const OTHER: i64 = 9;
        let own = 42;
        let filter = filter(rules(true, own, &[LOCAL as RawFd]).unwrap()).unwrap();
        for (name, call) in [
            ("add_key", libc::SYS_add_key),
            ("request_key", libc::SYS_request_key),
            ("ptrace", libc::SYS_ptrace),
            ("process_vm_readv", libc::SYS_process_vm_readv),
            ("process_vm_writev", libc::SYS_process_vm_writev),
            ("pidfd_open", libc::SYS_pidfd_open),
            ("pidfd_getfd", libc::SYS_pidfd_getfd),
            ("pidfd_send_signal", libc::SYS_pidfd_send_signal),
            ("sched_getaffinity", libc::SYS_sched_getaffinity),
            ("sched_setaffinity", libc::SYS_sched_setaffinity),
            ("sched_setattr", libc::SYS_sched_setattr),
            ("setpriority", libc::SYS_setpriority),
            ("setrlimit", libc::SYS_setrlimit),
            ("kill", libc::SYS_kill),
            ("tkill", libc::SYS_tkill),
            ("rt_sigqueueinfo", libc::SYS_rt_sigqueueinfo),
            ("rt_tgsigqueueinfo", libc::SYS_rt_tgsigqueueinfo),
            ("clone", libc::SYS_clone),
            ("clone3", libc::SYS_clone3),
            ("unshare", libc::SYS_unshare),
            ("memfd_create", libc::SYS_memfd_create),
            ("personality", libc::SYS_personality),
            ("socketpair", libc::SYS_socketpair),
            ("listen", libc::SYS_listen),
            ("accept4", libc::SYS_accept4),
            ("dup", libc::SYS_dup),
            ("dup3", libc::SYS_dup3),
        ] {
            assert!(!allows(&filter, call, &[0; 6]), "{name}");
        }

        let pid = i64::from(own);
        let number = i64::from;
        for (name, call, arguments, allowed) in [
            // One descriptor for the tests that the filter lets anything by.
            ("read", libc::SYS_read, &[OTHER, 0, 0][..], true),
            ("F_GETFL", libc::SYS_fcntl, &[OTHER, 3], true),
            ("F_SETOWN", libc::SYS_fcntl, &[OTHER, 8, 1], false),
            ("F_SETSIG", libc::SYS_fcntl, &[OTHER, 10, 9], false),
            ("F_SETOWN_EX", libc::SYS_fcntl, &[OTHER, 15, 0], false),
            ("F_NOTIFY", libc::SYS_fcntl, &[OTHER, 1026, 1], false),
            ("F_DUPFD", libc::SYS_fcntl, &[OTHER, 0, 0], false),
            ("copy", libc::SYS_fcntl, &[OTHER, 1030, 0], true),
            ("copy local", libc::SYS_fcntl, &[LOCAL, 1030, 0], false),
            // The kernel looks at the lower half of a descriptor only.
            (
                "copy local, long",
                libc::SYS_fcntl,
                &[LOCAL | 1 << 32, 1030, 0],
                false,
            ),
            ("FIONBIO", libc::SYS_ioctl, &[OTHER, 0x5421, 0], true),
            ("FIOSETOWN", libc::SYS_ioctl, &[OTHER, 0x8901, 0], false),
            ("SIOCSPGRP", libc::SYS_ioctl, &[OTHER, 0x8902, 0], false),
            ("read a limit", libc::SYS_prlimit64, &[0, 7, 0, 1], true),
            ("set a limit", libc::SYS_prlimit64, &[0, 7, 1, 0], false),
            (
                "set a limit, high",
                libc::SYS_prlimit64,
                &[0, 7, 1 << 32, 0],
                false,
            ),
            (
                "read another's limit",
                libc::SYS_prlimit64,
                &[1, 7, 0, 1],
                false,
            ),
            (
                "set another's limit",
                libc::SYS_prlimit64,
                &[1, 7, 1, 0],
                false,
            ),
            ("signal itself", libc::SYS_tgkill, &[pid, pid, 6], true),
            ("tgkill", libc::SYS_tgkill, &[1, 1, 6], false),
            ("bind", libc::SYS_bind, &[OTHER, 1, 16], true),
            ("bind local", libc::SYS_bind, &[LOCAL, 1, 16], false),
            ("connect", libc::SYS_connect, &[OTHER, 1, 16], true),
            ("connect local", libc::SYS_connect, &[LOCAL, 1, 16], false),
            ("recvmsg", libc::SYS_recvmsg, &[OTHER, 1, 0], true),
            ("recvmsg local", libc::SYS_recvmsg, &[LOCAL, 1, 0], false),
            (
                "recvmmsg local",
                libc::SYS_recvmmsg,
                &[LOCAL, 1, 1, 0],
                false,
            ),
            ("sendmsg", libc::SYS_sendmsg, &[OTHER, 1, 0], true),
            ("sendmsg local", libc::SYS_sendmsg, &[LOCAL, 1, 0], false),
            (
                "sendmmsg local",
                libc::SYS_sendmmsg,
                &[LOCAL, 1, 1, 0],
                false,
            ),
            ("sendto local", libc::SYS_sendto, &[LOCAL, 1, 1, 0], false),
            (
                "fast open",
                libc::SYS_sendto,
                &[OTHER, 1, 1, number(libc::MSG_FASTOPEN)],
                false,
            ),
            (
                "fast open by message",
                libc::SYS_sendmsg,
                &[OTHER, 1, number(libc::MSG_FASTOPEN | libc::MSG_NOSIGNAL)],
                false,
            ),
            ("TCP_NODELAY", libc::SYS_setsockopt, &[OTHER, 6, 1], true),
            (
                "TCP_NODELAY local",
                libc::SYS_setsockopt,
                &[LOCAL, 6, 1],
                false,
            ),
            (
                "IPT_SO_SET_REPLACE",
                libc::SYS_setsockopt,
                &[OTHER, 0, 64],
                false,
            ),
            ("a datagram socket", libc::SYS_socket, &[2, 2, 0], true),
            ("a stream socket", libc::SYS_socket, &[2, 1, 0], true),
            ("MPTCP", libc::SYS_socket, &[2, 1, 262], false),
            ("a raw socket", libc::SYS_socket, &[2, 3, 0], false),
            ("a local socket", libc::SYS_socket, &[1, 1, 0], false),
            ("netlink", libc::SYS_socket, &[16, 3, 0], false),
        ] {
            assert_eq!(allows(&filter, call, arguments), allowed, "{name}");
        }
    }
}
