//! The system calls that `phone-net` may make. Whatever is not here answers
//! `EPERM`; a call in the 32-bit convention ends the process.
//!
//! A filter sees numbers, not what a pointer points to, so a call that takes a
//! path is either open for every path or closed. Here each one is closed:
//! `stat` and `open` included, because even a refused `open` tells by its
//! error whether the file exists.

use std::collections::BTreeMap;

use libc::c_long;
use seccompiler::{
    BackendError, BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition,
    SeccompFilter, SeccompRule,
};

type Rules = BTreeMap<c_long, Vec<SeccompRule>>;

const NAMESPACES: libc::c_int = libc::CLONE_NEWNS
    | libc::CLONE_NEWCGROUP
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUSER
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET;

/// Calls that are open whatever their arguments.
const OPEN: &[c_long] = &[
    // Descriptors that are already there.
    libc::SYS_read,
    libc::SYS_write,
    libc::SYS_readv,
    libc::SYS_writev,
    libc::SYS_close,
    libc::SYS_fstat,
    // Sockets. `listen` and `accept` are missing on purpose.
    libc::SYS_bind,
    libc::SYS_connect,
    libc::SYS_shutdown,
    libc::SYS_getsockname,
    libc::SYS_getpeername,
    libc::SYS_getsockopt,
    libc::SYS_setsockopt,
    libc::SYS_recvfrom,
    libc::SYS_recvmsg,
    libc::SYS_recvmmsg,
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
    libc::SYS_membarrier,
    // Threads and the process itself.
    libc::SYS_set_robust_list,
    libc::SYS_rseq,
    libc::SYS_sched_yield,
    libc::SYS_getpid,
    libc::SYS_gettid,
    libc::SYS_sigaltstack,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_exit,
    libc::SYS_exit_group,
    // The other filter answers this one.
    libc::SYS_clone3,
];

/// Adds both filters. Of two answers the kernel takes the stricter one. `hole`
/// is a call that a test leaves open.
pub(super) fn apply(tcp: bool, hole: Option<c_long>) -> Result<(), seccompiler::Error> {
    let mut rules = rules(tcp, std::process::id())?;
    rules.extend(hole.map(|call| (call, vec![])));
    for filter in [no_clone3()?, allowed(rules)?] {
        seccompiler::apply_filter_all_threads(&filter)?;
    }
    Ok(())
}

/// `clone3` passes its flags in memory, where a filter cannot see them. For
/// `ENOSYS`, unlike `EPERM`, the C library goes back to `clone`.
fn no_clone3() -> Result<BpfProgram, BackendError> {
    SeccompFilter::new(
        BTreeMap::from([(libc::SYS_clone3, vec![])]),
        SeccompAction::Allow,
        SeccompAction::Errno(libc::ENOSYS as u32),
        std::env::consts::ARCH.try_into()?,
    )?
    .try_into()
}

fn allowed(rules: Rules) -> Result<BpfProgram, BackendError> {
    SeccompFilter::new(
        rules,
        SeccompAction::Errno(libc::EPERM as u32),
        SeccompAction::Allow,
        std::env::consts::ARCH.try_into()?,
    )?
    .try_into()
}

fn rules(tcp: bool, own_pid: u32) -> Result<Rules, BackendError> {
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

    // TCP Fast Open connects while it sends. Landlock looks at that only in
    // newer kernels (upstream from 7.2).
    for (call, flags) in [
        (libc::SYS_sendto, 3),
        (libc::SYS_sendmsg, 2),
        (libc::SYS_sendmmsg, 3),
    ] {
        rules.insert(call, one(masked(flags, libc::MSG_FASTOPEN, 0)?)?);
    }

    // Not F_SETOWN and F_SETSIG, which send any signal to any process of the
    // same user. FIOSETOWN and SIOCSPGRP are the same as ioctls.
    let commands = [
        libc::F_GETFD,
        libc::F_SETFD,
        libc::F_GETFL,
        libc::F_SETFL,
        libc::F_DUPFD_CLOEXEC,
    ];
    rules.insert(libc::SYS_fcntl, any_of(1, &commands)?);
    rules.insert(libc::SYS_ioctl, one(is(1, libc::FIONBIO as i32)?)?);

    // Threads, and no processes or namespaces.
    let thread = masked(0, libc::CLONE_THREAD | NAMESPACES, libc::CLONE_THREAD)?;
    rules.insert(libc::SYS_clone, one(thread)?);
    rules.insert(libc::SYS_prctl, one(is(0, libc::PR_SET_NAME)?)?);

    // `abort` signals its own process.
    rules.insert(libc::SYS_tgkill, one(is(0, own_pid as i32)?)?);
    rules.insert(libc::SYS_sched_getaffinity, one(is(0, 0)?)?);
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
        let rules = rules(true, 1).unwrap();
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
        ] {
            assert!(!rules.contains_key(&call), "system call {call} is open");
        }
    }
}
