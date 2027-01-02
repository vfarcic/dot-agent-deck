//! macOS: Seatbelt, with a profile of our own.
//!
//! Apple documents neither the call nor the language of the profile for
//! others, so an update can take both away. What counts is the self-check at
//! each start: without the lockdown the process does not run.
//!
//! The profile starts from "refuse everything". The system leaves some things
//! open all the same, and where a rule can close them, there is one.
//!
//! What the process can still do on macOS, where it differs from Linux or is
//! easily overlooked:
//!
//! - Send UDP to any address and receive it at any address and port of this
//!   computer, services on this computer included, and ping. One more rule
//!   would refuse what goes to this computer
//!   (`a_rule_could_refuse_datagrams_to_this_computer`). Without a relay,
//!   nothing on this computer would then get an answer either.
//! - Connect by TCP to the relay's port at any address but this computer's.
//! - Make a TCP or a local socket. Neither can be connected or bound, apart
//!   from the connection to the relay's port.
//! - On a version of macOS whose sandbox does not know `file-test-existence`,
//!   learn from the error of a local socket, `link` or `clonefile` whether
//!   something is at a path that it guesses. macOS 27 knows it.
//! - Make some system calls that are not on the list below. The system applies
//!   the list to most calls and not to all, `kill` among these, so it is a
//!   second layer: what has to be refused needs a rule of its own.
//! - Use Mach's system calls, for its own memory and ports. Those of Mach's
//!   calls that are messages to the kernel, for threads among others, are
//!   refused. Not shown is that the lockdown keeps it from another process's
//!   task port and memory, and from tracing one: where our tests run, the
//!   system refuses these without the lockdown as well.
//!
//! Before the sandbox the process gives back its rights to send to other
//! processes by Mach. Without that it could still post a notification of the
//! system (`notify_post`): the rule against that does not stop a process that
//! can already reach the service.

use std::ffi::{CStr, CString, OsStr, c_char, c_int};
use std::fmt::Write;
use std::io::PipeWriter;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::ptr;

use super::inherited::{check_pipes, no_environment, not_root, standard_streams_to_null};
use crate::pipe::Lockdown;
use crate::{Applied, FROM_DAEMON, Refusal, TO_DAEMON, Tcp, selfcheck, start_waiting_thread};
use tokio::runtime::Runtime;

const MAX_DESCRIPTORS: u64 = 256;

/// The lockdown with more allowed, so that tests can open a hole. The two that
/// switch something off exist only in a build with the test controls.
#[derive(Clone, Copy, Debug)]
pub struct Layers<'a> {
    /// Added at the end of the profile.
    pub rules: &'a str,
    /// Gets what the system says about a profile that it does not accept.
    pub explain: fn(&str),
    #[cfg(feature = "test-controls")]
    pub check: Check,
    /// False leaves out the sandbox, as if the call did nothing.
    #[cfg(feature = "test-controls")]
    pub sandbox: bool,
}

/// A build without the test controls has nothing else in `Layers`: this names
/// all of its fields, so it does not compile when there is another one.
#[cfg(not(feature = "test-controls"))]
const _: () = {
    let Layers { rules, explain: _ } = Layers::ALL;
    assert!(rules.is_empty());
};

/// What a test does with the self-check.
#[cfg(feature = "test-controls")]
#[derive(Clone, Copy, Debug)]
pub enum Check {
    AsAlways,
    /// So that the attempts can show what it would have found.
    LeftOut,
    /// Each part runs, whatever the others found, and `explain` gets its name
    /// and its result.
    Reported,
}

impl Layers<'_> {
    pub(crate) const ALL: Self = Self {
        rules: "",
        explain: |_| (),
        #[cfg(feature = "test-controls")]
        check: Check::AsAlways,
        #[cfg(feature = "test-controls")]
        sandbox: true,
    };

    /// The numbers on the list of system calls.
    #[cfg(feature = "test-controls")]
    pub fn listed_calls() -> Vec<u16> {
        SYSTEM_CALLS.iter().map(|(number, _)| *number).collect()
    }
}

/// The system calls that the process needs, by their numbers in
/// `bsd/kern/syscalls.master` of Apple's kernel. Not a protection by itself:
/// see the limits above.
const SYSTEM_CALLS: &[(u16, &str)] = &[
    // Descriptors that are already there.
    (3, "read"),
    (396, "read_nocancel"),
    (4, "write"),
    (397, "write_nocancel"),
    (120, "readv"),
    (411, "readv_nocancel"),
    (121, "writev"),
    (412, "writev_nocancel"),
    (6, "close"),
    (399, "close_nocancel"),
    (189, "fstat"),
    (339, "fstat64"),
    (92, "fcntl"),
    (406, "fcntl_nocancel"),
    // `ioctl` is missing on purpose: the system does not hold it to the
    // commands that a profile names, and one of them (`FIOSETOWN`) makes a
    // socket send signals to any process. tokio and socket2 do without it. The
    // standard library's own sockets do not.
    // Sockets. `listen`, `accept`, `connectx` and `socketpair` are missing on
    // purpose. Which sockets, addresses and options is in the profile.
    (97, "socket"),
    (98, "connect"),
    (409, "connect_nocancel"),
    (104, "bind"),
    (134, "shutdown"),
    (31, "getpeername"),
    (32, "getsockname"),
    (105, "setsockopt"),
    (118, "getsockopt"),
    (27, "recvmsg"),
    (401, "recvmsg_nocancel"),
    (28, "sendmsg"),
    (402, "sendmsg_nocancel"),
    (29, "recvfrom"),
    (403, "recvfrom_nocancel"),
    (133, "sendto"),
    (413, "sendto_nocancel"),
    (480, "recvmsg_x"),
    (481, "sendmsg_x"),
    // Waiting.
    (362, "kqueue"),
    (363, "kevent"),
    (369, "kevent64"),
    (374, "kevent_qos"),
    (230, "poll"),
    (417, "poll_nocancel"),
    (93, "select"),
    (407, "select_nocancel"),
    (334, "semwait_signal"),
    (423, "semwait_signal_nocancel"),
    // Memory.
    (197, "mmap"),
    (73, "munmap"),
    (74, "mprotect"),
    (75, "madvise"),
    // Locks between its threads.
    (301, "psynch_mutexwait"),
    (302, "psynch_mutexdrop"),
    (303, "psynch_cvbroad"),
    (304, "psynch_cvsignal"),
    (305, "psynch_cvwait"),
    (306, "psynch_rw_rdlock"),
    (307, "psynch_rw_wrlock"),
    (308, "psynch_rw_unlock"),
    (312, "psynch_cvclrprepost"),
    (515, "ulock_wait"),
    (516, "ulock_wake"),
    (544, "ulock_wait2"),
    // Time, identity and random numbers.
    (116, "gettimeofday"),
    (500, "getentropy"),
    (20, "getpid"),
    (39, "getppid"),
    (24, "getuid"),
    (25, "geteuid"),
    (43, "getegid"),
    (47, "getgid"),
    (327, "issetugid"),
    (372, "thread_selfid"),
    (194, "getrlimit"),
    // The process itself. Nothing that starts a thread.
    (46, "sigaction"),
    (48, "sigprocmask"),
    (53, "sigaltstack"),
    (184, "sigreturn"),
    (328, "pthread_kill"),
    (329, "pthread_sigmask"),
    (331, "disable_threadsignal"),
    (361, "bsdthread_terminate"),
    (478, "bsdthread_ctl"),
    (521, "abort_with_payload"),
    (529, "os_fault_with_payload"),
    (1, "exit"),
];

/// Levels and names of the socket options that QUIC over UDP and the
/// connection to a relay set, as read in noq-udp 1.7.0 and netwatch 0.20.3.
const OPTIONS: &[(c_int, &[c_int])] = &[
    (
        libc::SOL_SOCKET,
        &[
            libc::SO_RCVBUF,
            libc::SO_SNDBUF,
            libc::SO_NOSIGPIPE,
            // SO_RECV_ANYIF, which libc does not have.
            0x1104,
        ],
    ),
    (
        libc::IPPROTO_IP,
        // The last is IP_DONTFRAG.
        &[libc::IP_RECVTOS, libc::IP_RECVDSTADDR, 28],
    ),
    (
        libc::IPPROTO_IPV6,
        // IPV6_RECVTCLASS, IPV6_RECVPKTINFO and IPV6_DONTFRAG.
        &[libc::IPV6_V6ONLY, 35, 61, 62],
    ),
    (libc::IPPROTO_TCP, &[libc::TCP_NODELAY]),
];

/// # Safety
///
/// As [`crate::prepare`].
pub(crate) unsafe fn prepare() -> Result<(OwnedFd, OwnedFd), Refusal> {
    one_thread()?;
    not_root()?;
    check_pipes()?;
    // SAFETY: there is one thread, and the caller promises the rest.
    unsafe {
        close_descriptors()?;
        standard_streams_to_null()?;
        forget_core_foundations_variable()?;
        no_environment((*libc::_NSGetEnviron()).cast_const().cast())?;
        Ok((
            OwnedFd::from_raw_fd(FROM_DAEMON),
            OwnedFd::from_raw_fd(TO_DAEMON),
        ))
    }
}

/// CoreFoundation, which the deck's binary links, sets this variable when it is
/// loaded, before `main`. It holds the account's number and a text encoding.
const CORE_FOUNDATIONS: &CStr = c"__CF_USER_TEXT_ENCODING";

/// Any other variable stays, and the process is refused for it.
///
/// # Safety
///
/// There is one thread, and nothing points into the environment.
unsafe fn forget_core_foundations_variable() -> Result<(), Refusal> {
    // SAFETY: the name ends in a zero byte, and the caller promises the rest.
    match unsafe { libc::unsetenv(CORE_FOUNDATIONS.as_ptr()) } {
        0 => Ok(()),
        _ => Err(Refusal::Environment),
    }
}

/// Every open descriptor, apart from the one it lists them with.
fn descriptors() -> Result<Vec<RawFd>, Refusal> {
    let listed = || -> std::io::Result<Vec<RawFd>> {
        let mut all = Vec::new();
        for entry in std::fs::read_dir("/dev/fd")? {
            let name = entry?.file_name();
            let fd = name.to_str().and_then(|name| name.parse().ok());
            all.push(fd.ok_or(std::io::ErrorKind::InvalidData)?);
        }
        Ok(all)
    };
    let mut all = listed().map_err(|_| Refusal::Descriptors)?;
    // SAFETY: it asks about a number.
    all.retain(|fd| unsafe { libc::fcntl(*fd, libc::F_GETFD) } >= 0);
    Ok(all)
}

/// # Safety
///
/// No value owns a descriptor.
unsafe fn close_descriptors() -> Result<(), Refusal> {
    for fd in descriptors()? {
        if fd > TO_DAEMON {
            // SAFETY: the caller's promise.
            unsafe { libc::close(fd) };
        }
    }
    // The system keeps a few kinds from being closed.
    if descriptors()?.iter().any(|fd| *fd > TO_DAEMON) {
        return Err(Refusal::Descriptors);
    }
    Ok(())
}

pub(crate) fn confine(
    start: &Lockdown,
    layers: Layers,
    runtime: &Runtime,
) -> Result<Applied, Refusal> {
    one_thread()?;
    no_local_sockets()?;
    selfcheck::target_exists(&start.state_dir)?;
    let parent = selfcheck::parent()?;
    let listener = Listener::new()?;
    // After the cleaner is split off, which takes one thread, and before the
    // sandbox, which holds for all threads and lets none start.
    give_back_rights()?;
    start_waiting_thread(runtime, || Ok(()))?;
    limits()?;
    #[cfg(feature = "test-controls")]
    if layers.sandbox {
        sandbox(start.relay_port, layers)?;
    }
    #[cfg(not(feature = "test-controls"))]
    sandbox(start.relay_port, layers)?;
    let tcp = match start.relay_port {
        None => Tcp::Refused,
        Some(_) => Tcp::RelayPort,
    };
    let parts = selfcheck::parts(start, parent, &listener.address);
    #[cfg(feature = "test-controls")]
    match layers.check {
        Check::AsAlways => (),
        Check::LeftOut => return Ok(Applied { landlock: 0, tcp }),
        Check::Reported => {
            for (name, part) in &parts {
                (layers.explain)(&format!("{name} {:?}", part()));
            }
            return Ok(Applied { landlock: 0, tcp });
        }
    }
    for (_, part) in &parts {
        part()?;
    }
    Ok(Applied { landlock: 0, tcp })
}

/// A local socket for the self-check to try. It listens in a directory of its
/// own, and both are gone soon after the value is dropped or the process ends.
/// A process that is killed before the cleaner runs leaves an empty directory.
struct Listener {
    address: libc::sockaddr_un,
    _socket: UnixListener,
    /// Closing it tells the cleaner.
    _hold: PipeWriter,
}

impl Listener {
    fn new() -> Result<Self, Refusal> {
        Self::made().map_err(|_| Refusal::CheckNoTarget)
    }

    fn made() -> std::io::Result<Self> {
        // Not in the state directory, whose path can be too long for an
        // address. Not `/tmp`, which is a link: the lockdown refuses to read
        // the link, with the same error, and the check would find no hole.
        // `mkdtemp` makes it for this account alone.
        let template = format!("/private/tmp/phone-net-{}-XXXXXX", std::process::id());
        let dir = CString::new(template)?.into_raw();
        // SAFETY: the text is writable and ends in a zero byte. It is taken
        // back once.
        let (made, dir) = unsafe { (!libc::mkdtemp(dir).is_null(), CString::from_raw(dir)) };
        if !made {
            return Err(std::io::Error::last_os_error());
        }
        let dir = Directory(dir);
        let mut path = dir.0.as_bytes().to_vec();
        path.extend(b"/s");
        let hold = clean_up_later(&dir.0, &CString::new(path.clone())?)?;
        // The cleaner's now.
        std::mem::forget(dir);

        let path = Path::new(OsStr::from_bytes(&path));
        let socket = UnixListener::bind(path)?;
        // SAFETY: an all-zero address is valid.
        let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        address.sun_len = size_of_val(&address) as u8;
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (to, from) in address.sun_path.iter_mut().zip(path.as_os_str().as_bytes()) {
            *to = *from as c_char;
        }
        // It works now, so a refusal later is the lockdown's.
        selfcheck::connect_local(&address).map_err(std::io::Error::from_raw_os_error)?;
        Ok(Self {
            address,
            _socket: socket,
            _hold: hold,
        })
    }
}

/// Removes the directory, as long as nobody else does.
struct Directory(CString);

impl Drop for Directory {
    fn drop(&mut self) {
        // SAFETY: the path ends in a zero byte.
        unsafe { libc::rmdir(self.0.as_ptr()) };
    }
}

/// The locked-down process can remove nothing, so a process that is split off
/// before does it: it waits until the pipe closes, removes the two and ends.
/// It is not this process's child, because that could not be waited for.
fn clean_up_later(dir: &CStr, socket: &CStr) -> std::io::Result<PipeWriter> {
    let (wait, hold) = std::io::pipe()?;
    let others = descriptors().map_err(|_| std::io::ErrorKind::Other)?;
    // SAFETY: this process has one thread, and each new one makes system calls
    // only, on texts and numbers that it has a copy of.
    unsafe {
        match libc::fork() {
            -1 => return Err(std::io::Error::last_os_error()),
            0 => {
                match libc::fork() {
                    -1 => libc::_exit(1),
                    0 => (),
                    _ => libc::_exit(0),
                }
                // The daemon's pipes too: it has to see when this one ends.
                for fd in &others {
                    if *fd != wait.as_raw_fd() {
                        libc::close(*fd);
                    }
                }
                let mut byte = 0u8;
                while libc::read(wait.as_raw_fd(), (&raw mut byte).cast(), 1) < 0
                    && *libc::__error() == libc::EINTR
                {}
                libc::unlink(socket.as_ptr());
                libc::rmdir(dir.as_ptr());
                libc::_exit(0);
            }
            child => {
                let mut status = 0;
                if libc::waitpid(child, &mut status, 0) != child || status != 0 {
                    return Err(std::io::ErrorKind::Other.into());
                }
            }
        }
    }
    Ok(hold)
}

/// Seatbelt holds for the whole process, also for threads it has already. One
/// that runs now could still do something in between.
fn one_thread() -> Result<(), Refusal> {
    // SAFETY: an all-zero value is valid, and the call fills it.
    let (size, info) = unsafe {
        let mut info: libc::proc_taskinfo = std::mem::zeroed();
        let wanted = size_of_val(&info) as c_int;
        let got = libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            (&raw mut info).cast(),
            wanted,
        );
        (got == wanted, info)
    };
    if size && info.pti_threadnum == 1 {
        Ok(())
    } else {
        Err(Refusal::Threads)
    }
}

/// Puts `/dev/null` in the place of each open local socket. Those are tokio's,
/// for signals, which this process does not use. `bind` and `connect` on one
/// would look up a path, and the profile cannot tell one descriptor from
/// another as seccomp can.
fn no_local_sockets() -> Result<(), Refusal> {
    for fd in descriptors()? {
        // SAFETY: an all-zero address is valid, and the calls get its size.
        // Descriptor 0 is `/dev/null`, and the number keeps its owner.
        unsafe {
            let mut address: libc::sockaddr_storage = std::mem::zeroed();
            let mut length = size_of_val(&address) as libc::socklen_t;
            let asked = libc::getsockname(fd, (&raw mut address).cast(), &mut length);
            if asked != 0 {
                let error = std::io::Error::last_os_error().raw_os_error();
                if error == Some(libc::ENOTSOCK) {
                    continue;
                }
                return Err(Refusal::Descriptors);
            }
            let family = c_int::from(address.ss_family);
            if family != libc::AF_INET
                && family != libc::AF_INET6
                && (libc::dup2(0, fd) < 0 || libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0)
            {
                return Err(Refusal::Descriptors);
            }
        }
    }
    Ok(())
}

unsafe extern "C" {
    static mach_task_self_: u32;
    fn mach_thread_self() -> u32;
    fn mach_host_self() -> u32;
    fn mach_port_deallocate(task: u32, name: u32) -> c_int;
    fn mach_port_names(
        task: u32,
        names: *mut *mut u32,
        count: *mut u32,
        types: *mut *mut u32,
        types_count: *mut u32,
    ) -> c_int;
}

/// Gives back every right to send by Mach but those to the kernel for this
/// process, its one thread and the computer. Others lead to services that the
/// system's libraries found before: the look-up of services itself and the one
/// for notifications. What the libraries keep of them is dead then.
fn give_back_rights() -> Result<(), Refusal> {
    // SAFETY: numbers only.
    let kept = unsafe { [mach_task_self_, mach_thread_self(), mach_host_self()] };
    // A right can be held more than once, and one round gives back one of each.
    for _ in 0..1000 {
        let others = rights_to_send()?;
        let mut others = others.iter().filter(|name| !kept.contains(name)).peekable();
        if others.peek().is_none() {
            return Ok(());
        }
        for name in others {
            // SAFETY: numbers only, and there is one thread.
            if unsafe { mach_port_deallocate(mach_task_self_, *name) } != 0 {
                return Err(Refusal::Descriptors);
            }
        }
    }
    Err(Refusal::Descriptors)
}

/// The names of the ports where somebody else receives.
fn rights_to_send() -> Result<Vec<u32>, Refusal> {
    const SEND: u32 = 1 << 16;
    const RECEIVE: u32 = 1 << 17;
    let (mut names, mut kinds) = (ptr::null_mut(), ptr::null_mut());
    let (mut count, mut kinds_count) = (0, 0);
    // SAFETY: the system makes both lists, of the lengths that it says. They
    // are never freed.
    unsafe {
        let task = mach_task_self_;
        if mach_port_names(task, &mut names, &mut count, &mut kinds, &mut kinds_count) != 0
            || count != kinds_count
            || count == 0
        {
            return Err(Refusal::Descriptors);
        }
        let names = std::slice::from_raw_parts(names, count as usize);
        let kinds = std::slice::from_raw_parts(kinds, count as usize);
        let sends = names.iter().zip(kinds);
        let sends = sends.filter(|(_, kind)| **kind & (SEND | RECEIVE) == SEND);
        Ok(sends.map(|(name, _)| *name).collect())
    }
}

fn limits() -> Result<(), Refusal> {
    // macOS does not enforce a limit on addresses. The daemon samples the
    // memory. RLIMIT_NPROC counts processes, not threads.
    for (limit, value) in [
        (libc::RLIMIT_CORE, 0),
        (libc::RLIMIT_NOFILE, MAX_DESCRIPTORS),
        (libc::RLIMIT_NPROC, 0),
    ] {
        let wanted = libc::rlimit {
            rlim_cur: value,
            rlim_max: value,
        };
        // SAFETY: both point to locals.
        unsafe {
            let mut got: libc::rlimit = std::mem::zeroed();
            if libc::setrlimit(limit, &wanted) != 0
                || libc::getrlimit(limit, &mut got) != 0
                || got.rlim_cur != value
                || got.rlim_max != value
            {
                return Err(Refusal::Limits);
            }
        }
    }
    // No debugger of this user looks into it.
    // SAFETY: the call takes numbers only here.
    if unsafe { libc::ptrace(libc::PT_DENY_ATTACH, 0, ptr::null_mut(), 0) } != 0 {
        return Err(Refusal::Limits);
    }
    Ok(())
}

/// Operations that `(deny default)` leaves open on macOS 27. A name that the
/// system does not know would make it refuse the whole profile, and not every
/// version knows these.
const OPEN_BY_DEFAULT: &[&str] = &[
    "asr-parser-enter",
    "coalition-info",
    "consume-extension",
    // `notify_post`. See `give_back_rights`.
    "darwin-notification-post",
    "dynamic-code-generation",
    "exception-entitlement",
    "file-clone",
    "file-graft",
    "file-link",
    "file-lock",
    "file-map-executable",
    // Without this one the error for a path tells whether something is there.
    "file-test-existence",
    "file-ungraft",
    "fs-info",
    "fs-quota*",
    "fs-snapshot-mount",
    "iokit-open-service",
    "isp-command-send",
    "mach-bootstrap",
    "mach-cross-domain-lookup",
    "mach-derive-port",
    "mach-task-exception-port-set",
    "mach-task-special-port*",
    "necp-client-open",
    "process-codesigning*",
    "process-exec-update-label",
    "process-info-codesignature",
    "process-info-sandbox-container",
    "process-iopolicy*",
    "sandbox-check",
    "system-mac-syscall",
    "system-memorystatus-control",
    "system-necp-client-action",
    "system-privilege",
];

fn profile(relay_port: Option<u16>) -> String {
    let mut profile = String::from(
        "(version 1)
(deny default)
; Some of these are allowed by default in some versions.
(deny file-ioctl process-info* socket-ioctl socket-option-get socket-option-set)
(deny sysctl* syscall-unix system-fcntl system-socket)
(deny iokit-get-properties nvram* distributed-notification-post)
; Mach's own calls for threads and for the memory of a process.
(deny syscall-mig)
(deny mach-register (local-name-prefix \"\"))
(deny mach-lookup (xpc-service-name-prefix \"\"))
(allow system-socket (socket-domain AF_INET) (socket-domain AF_INET6))
(allow system-fcntl (fcntl-command F_GETFD F_SETFD F_GETFL F_SETFL F_DUPFD_CLOEXEC))
(allow socket-option-get (socket-option-level SOL_SOCKET))
; IPV6_V6ONLY, which iroh asks an IPv6 socket for and otherwise does without it.
(allow socket-option-get (require-all (socket-option-level 41) (socket-option-name 27)))
(allow network-bind network-inbound (local udp))
(allow network-outbound (remote udp))
",
    );
    for name in OPEN_BY_DEFAULT {
        let _ = writeln!(profile, "(when (defined? '{name}) (deny {name}))");
    }
    for (level, names) in OPTIONS {
        let names: Vec<_> = names.iter().map(c_int::to_string).collect();
        let _ = writeln!(
            profile,
            "(allow socket-option-set (require-all (socket-option-level {level}) (socket-option-name {})))",
            names.join(" ")
        );
    }
    if let Some(port) = relay_port {
        let _ = writeln!(
            profile,
            "(allow network-outbound (remote tcp \"*:{port}\"))
(deny network-outbound (remote tcp \"localhost:*\"))"
        );
    }
    let calls: Vec<_> = SYSTEM_CALLS.iter().map(|(n, _)| n.to_string()).collect();
    let _ = writeln!(
        profile,
        "(allow syscall-unix (syscall-number {}))",
        calls.join(" ")
    );
    profile
}

type Init =
    unsafe extern "C" fn(*const c_char, u64, *const *const c_char, *mut *mut c_char) -> c_int;

fn sandbox(relay_port: Option<u16>, layers: Layers) -> Result<(), Refusal> {
    // Looked up, not linked: the deck's binary has to start on a macOS that
    // no longer has it.
    // SAFETY: the name ends in a zero byte.
    let found =
        unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"sandbox_init_with_parameters".as_ptr()) };
    if found.is_null() {
        return Err(Refusal::Seatbelt);
    }
    // SAFETY: this is its type, as in Chromium's `sandbox/mac/seatbelt.cc`.
    let init: Init = unsafe { std::mem::transmute(found) };
    let profile =
        CString::new(profile(relay_port) + layers.rules).map_err(|_| Refusal::Seatbelt)?;
    let no_parameters = [ptr::null()];
    let mut error: *mut c_char = ptr::null_mut();
    // SAFETY: the strings and the list, which ends with null, outlive the
    // call. An error is a string that is never freed: the process ends.
    unsafe {
        if init(profile.as_ptr(), 0, no_parameters.as_ptr(), &mut error) != 0 {
            if !error.is_null() {
                (layers.explain)(&CStr::from_ptr(error).to_string_lossy());
            }
            return Err(Refusal::Seatbelt);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Also the calls that an attempt reaches only behind another one.
    #[test]
    fn no_listed_call_takes_a_path_or_reaches_another_process() {
        for (call, name) in [
            (2, "fork"),
            (5, "open"),
            (9, "link"),
            (10, "unlink"),
            (12, "chdir"),
            (15, "chmod"),
            (26, "ptrace"),
            (30, "accept"),
            (33, "access"),
            (37, "kill"),
            (41, "dup"),
            (54, "ioctl"),
            (59, "execve"),
            (66, "vfork"),
            (90, "dup2"),
            (96, "setpriority"),
            (100, "getpriority"),
            (106, "listen"),
            (135, "socketpair"),
            (188, "stat"),
            (195, "setrlimit"),
            (202, "sysctl"),
            (244, "posix_spawn"),
            (266, "shm_open"),
            (268, "sem_open"),
            (336, "proc_info"),
            (338, "stat64"),
            (360, "bsdthread_create"),
            (398, "open_nocancel"),
            (447, "connectx"),
            (463, "openat"),
        ] {
            let listed = SYSTEM_CALLS.iter().any(|(number, _)| *number == call);
            assert!(!listed, "{name}");
        }
    }

    /// Every rule that allows something, so that no change to one passes
    /// unseen where another refuses the attempt first.
    #[test]
    fn nothing_else_is_allowed() {
        let allowed = |relay_port| {
            let all: Vec<String> = profile(relay_port)
                .lines()
                .filter(|line| line.starts_with("(allow"))
                .filter(|line| !line.contains("syscall-number") && !line.contains("option-set"))
                .map(str::to_owned)
                .collect();
            all
        };
        let always = [
            "(allow system-socket (socket-domain AF_INET) (socket-domain AF_INET6))",
            "(allow system-fcntl (fcntl-command F_GETFD F_SETFD F_GETFL F_SETFL F_DUPFD_CLOEXEC))",
            "(allow socket-option-get (socket-option-level SOL_SOCKET))",
            "(allow socket-option-get (require-all (socket-option-level 41) (socket-option-name 27)))",
            "(allow network-bind network-inbound (local udp))",
            "(allow network-outbound (remote udp))",
        ];
        assert_eq!(allowed(None), always);
        let relay = "(allow network-outbound (remote tcp \"*:443\"))";
        assert_eq!(allowed(Some(443)), [&always[..], &[relay]].concat());
        // The last rule that matches counts, and this one comes after it.
        let profile = profile(Some(443));
        let here = "(deny network-outbound (remote tcp \"localhost:*\"))";
        assert!(profile.find(relay).unwrap() < profile.find(here).unwrap());
    }
}
