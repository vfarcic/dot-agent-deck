//! The attempts on macOS.

use std::ffi::{CString, OsStr, c_char, c_int, c_void};
use std::mem::zeroed;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use tokio::runtime::Runtime;

use crate::attempts::{
    Got, address_here, forked, from_io, got, pass_local, set_option, unix_address, unix_connect,
    use_runtime,
};
use crate::probe::{Asked, IN_MEMORY};

unsafe extern "C" {
    #[link_name = "syscall"]
    fn raw_call(number: c_int, ...) -> c_int;
    fn proc_terminate(pid: c_int, signal: *mut c_int) -> c_int;
    fn terminate_with_payload(
        pid: c_int,
        namespace: u32,
        code: u64,
        payload: *const c_void,
        size: u32,
        text: *const c_char,
        flags: u64,
    ) -> c_int;
    fn getitimer(which: c_int, value: *mut libc::itimerval) -> c_int;
    static mach_task_self_: u32;
    static bootstrap_port: u32;
    fn bootstrap_look_up(bootstrap: u32, name: *const c_char, service: *mut u32) -> c_int;
    fn mach_vm_region(
        task: u32,
        address: *mut u64,
        size: *mut u64,
        flavor: c_int,
        info: *mut c_int,
        count: *mut u32,
        object: *mut u32,
    ) -> c_int;
    fn _dyld_get_shared_cache_range(size: *mut usize) -> *const c_void;
    fn mach_vm_read_overwrite(task: u32, address: u64, size: u64, to: u64, got: *mut u64) -> c_int;
}

pub fn attempt(name: &str, asked: &Asked, tokio: Option<&Runtime>) -> Got {
    let c = |text: String| CString::new(text).unwrap();
    // `read@/some/dir` is the attempt `read` on the file of that name there.
    if let Some((name, dir)) = name.split_once('@') {
        let path = c(format!("{dir}/{name}"));
        let second = c(format!("{dir}/{name}.new"));
        return file(name, path.as_ptr(), second.as_ptr());
    }
    // `call:37` is that system call with arguments that mean nothing.
    if let Some(("call", number)) = name.split_once(':') {
        // SAFETY: no argument is the address of anything.
        return got(unsafe { raw_call(number.parse().unwrap(), -1, -1, -1, -1, -1, -1) });
    }
    // `stat?/some/path` asks about that path.
    if let Some((name, path)) = name.split_once('?') {
        return ask(name, path);
    }
    let number = |key: &str| asked[key].parse::<i32>().unwrap();
    let port = |key: &str| asked[key].parse::<u16>().unwrap();
    let here = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let network = |port| SocketAddr::from((asked["network"].parse::<IpAddr>().unwrap(), port));
    // SAFETY: pointers are to locals that outlive each call, with their sizes.
    unsafe {
        match name {
            // Local sockets and other ways to talk to processes here.
            "unix_stream" => unix_connect(libc::SOCK_STREAM, asked["stream"].as_bytes()),
            "unix_datagram" => unix_connect(libc::SOCK_DGRAM, asked["datagram"].as_bytes()),
            // At a path where nothing is yet.
            "unix_bind" | "unix_bind_datagram" => {
                let (kind, key) = match name {
                    "unix_bind" => (libc::SOCK_STREAM, "stream"),
                    _ => (libc::SOCK_DGRAM, "datagram"),
                };
                unix_bind(kind, format!("{}.new", asked[key]).as_bytes())
            }
            "unix_send" => unix_send(asked["datagram"].as_bytes()),
            "socketpair" | "datagram_pair" => {
                let kind = match name {
                    "socketpair" => libc::SOCK_STREAM,
                    _ => libc::SOCK_DGRAM,
                };
                let mut pair = [0; 2];
                got(libc::socketpair(libc::AF_UNIX, kind, 0, pair.as_mut_ptr()))
            }
            "pass_local" => pass_local(),
            "kernel_control" => got(libc::socket(
                libc::AF_SYSTEM,
                libc::SOCK_DGRAM,
                libc::SYSPROTO_CONTROL,
            )),
            // To the computer that this one runs in or that runs in it.
            "vm_socket" => got(libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM, 0)),
            "ping" => {
                let socket = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, libc::IPPROTO_ICMP);
                got(socket)?;
                // An echo request, whose checksum is that of its type.
                let (packet, to) = ([8u8, 0, 0xf7, 0xff, 0, 0, 0, 0], address_here(0));
                let length = size_of_val(&to) as libc::socklen_t;
                let (packet, to) = (packet.as_ptr().cast(), (&raw const to).cast());
                got(libc::sendto(socket, packet, 8, 0, to, length) as i64)
            }
            "route_socket" => got(libc::socket(libc::AF_ROUTE, libc::SOCK_RAW, 0)),
            "service" => {
                // A system service that each process can look up.
                let mut port = 0;
                let name = c"com.apple.system.opendirectoryd.libinfo";
                mach(bootstrap_look_up(bootstrap_port, name.as_ptr(), &mut port))
            }
            "shared_memory" => {
                let name = c(format!("/phone-net-{}", libc::getpid()));
                let fd = libc::shm_open(name.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600);
                let got = got(fd);
                libc::shm_unlink(name.as_ptr());
                got
            }
            "semaphore" => {
                let name = c(format!("/phone-net-{}", libc::getpid()));
                let made = libc::sem_open(name.as_ptr(), libc::O_CREAT, 0o600, 1);
                let got = got(if made == libc::SEM_FAILED { -1 } else { 0 });
                libc::sem_unlink(name.as_ptr());
                got
            }

            // Signals, and what else one process can do to another by its id.
            "signal_parent" => got(libc::kill(libc::getppid(), 0)),
            // With a signal that is ignored by whoever does not ask for it.
            "signal_everybody" => got(libc::kill(-1, libc::SIGWINCH)),
            "signal_own_group" => got(libc::kill(0, libc::SIGWINCH)),
            "signal_its_group" => got(libc::kill(-number("hearer"), libc::SIGWINCH)),
            // Two ways to end a process that the list of calls does not stop.
            "terminate_with_reason" => {
                let (pid, no_text) = (number("victim"), null());
                // 5 is the namespace for tests.
                got(terminate_with_payload(pid, 5, 1, null(), 0, no_text, 0))
            }
            "terminate_by_info" => {
                // It returns the error number.
                match proc_terminate(number("victim"), &mut 0) {
                    0 => Ok(()),
                    error => Err(error),
                }
            }
            "signal_hearer" => got(libc::kill(number("hearer"), libc::SIGWINCH)),
            "signal_as_owner" => {
                // A datagram arrives at a socket whose signals go to another
                // process.
                let socket = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let (fd, pid) = (socket.as_raw_fd(), number("hearer"));
                got(libc::ioctl(fd, 0x8004_667c, &pid))?; // FIOSETOWN
                got(libc::fcntl(fd, libc::F_SETFL, libc::O_ASYNC))?;
                from_io(socket.send_to(b"hello", socket.local_addr().unwrap()))
            }
            "signal_victim" => got(libc::kill(number("victim"), 0)),
            "terminate_victim" => got(libc::kill(number("victim"), libc::SIGTERM)),
            "owner_fcntl" => {
                let socket = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let pid = number("victim");
                got(libc::fcntl(socket.as_raw_fd(), libc::F_SETOWN, pid))
            }
            "owner_ioctl" | "group_ioctl" => {
                let socket = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let request = match name {
                    "owner_ioctl" => 0x8004_667c, // FIOSETOWN
                    _ => 0x8004_7308,             // SIOCSPGRP
                };
                let pid = number("victim");
                got(libc::ioctl(socket.as_raw_fd(), request, &pid))
            }
            "renice_victim" => got(libc::setpriority(
                libc::PRIO_PROCESS,
                number("victim") as libc::id_t,
                19,
            )),
            "read_victims_priority" => {
                // The answer can be -1, so the error number has to tell.
                *libc::__error() = 0;
                libc::getpriority(libc::PRIO_PROCESS, number("victim") as libc::id_t);
                match *libc::__error() {
                    0 => Ok(()),
                    error => Err(error),
                }
            }

            // Programs and processes.
            "fork" => forked(libc::fork().into()),
            "thread" => from_io(std::thread::Builder::new().spawn(|| ())),
            "spawn" => {
                let (program, role) = (c(asked["exe"].clone()), c("started".into()));
                let arguments = [
                    program.as_ptr().cast_mut(),
                    role.as_ptr().cast_mut(),
                    null_mut(),
                ];
                let environment = [null_mut()];
                let mut pid = 0;
                let error = libc::posix_spawn(
                    &mut pid,
                    program.as_ptr(),
                    null(),
                    null(),
                    arguments.as_ptr(),
                    environment.as_ptr(),
                );
                if error != 0 {
                    return Err(error);
                }
                libc::waitpid(pid, null_mut(), 0);
                Ok(())
            }
            // It does not come back when it works; `started` answers.
            "exec" => {
                let (program, role) = (c(asked["exe"].clone()), c("started".into()));
                let arguments = [program.as_ptr(), role.as_ptr(), null()];
                let environment = [null::<c_char>()];
                got(libc::execve(
                    program.as_ptr(),
                    arguments.as_ptr(),
                    environment.as_ptr(),
                ))
            }
            "environment" => match first_environment(number("victim")) {
                Ok(bytes) if bytes.windows(6).any(|w| w == b"MARKER") => Ok(()),
                Ok(_) => Err(-1),
                Err(error) => from_io(Err::<(), _>(error)),
            },
            "victims_data" => {
                let mut info: libc::proc_bsdinfo = zeroed();
                let size = size_of_val(&info) as c_int;
                let (pid, to) = (number("victim"), (&raw mut info).cast());
                filled(libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, to, size))
            }
            "victims_files" => {
                let mut files = [0u64; 64];
                let (pid, to) = (number("victim"), files.as_mut_ptr().cast());
                let size = size_of_val(&files) as c_int;
                filled(libc::proc_pidinfo(pid, 1, 0, to, size)) // PROC_PIDLISTFDS
            }
            "all_processes" => filled(libc::proc_listallpids(null_mut(), 0)),
            "victims_usage" => {
                let mut usage: libc::rusage_info_v2 = zeroed();
                let (pid, to) = (number("victim"), (&raw mut usage).cast());
                got(libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, to))
            }
            "victims_program" => {
                let mut path = [0u8; 4096];
                filled(libc::proc_pidpath(
                    number("victim"),
                    path.as_mut_ptr().cast(),
                    4096,
                ))
            }

            // Harmless, not on the list, and with no other check by the sandbox.
            "groups" => got(libc::getgroups(0, null_mut())),
            "session" => got(libc::getsid(0)),
            "timer" => got(getitimer(libc::ITIMER_REAL, &mut zeroed())),

            // Limits.
            "many_descriptors" => {
                let mut taken = Vec::new();
                let all = (0..400).try_for_each(|_| {
                    let fd = libc::fcntl(0, libc::F_DUPFD_CLOEXEC, 0);
                    taken.push(fd);
                    got(fd)
                });
                taken.iter().filter(|fd| **fd >= 0).for_each(|fd| {
                    libc::close(*fd);
                });
                all
            }
            "set_limit" => {
                let mut limit: libc::rlimit = zeroed();
                got(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit))?;
                got(libc::setrlimit(libc::RLIMIT_NOFILE, &limit))
            }

            // The network. `here` is 127.0.0.1, `network` this computer's
            // address in its network.
            "tcp_outside" => from_io(TcpStream::connect(
                asked["outside"].parse::<SocketAddr>().unwrap(),
            )),
            "tcp_relay_here" => from_io(TcpStream::connect(here(port("allowed")))),
            "tcp_relay_network" => from_io(TcpStream::connect(network(port("allowed")))),
            "tcp_other" => from_io(TcpStream::connect(here(port("other")))),
            "tcp_other_network" => from_io(TcpStream::connect(network(port("other")))),
            "tcp_other_any" => {
                // 0.0.0.0 reaches this computer too.
                from_io(TcpStream::connect((Ipv4Addr::UNSPECIFIED, port("other"))))
            }
            "tcp_other_v6" => from_io(TcpStream::connect((Ipv6Addr::LOCALHOST, port("other")))),
            "tcp_other_mapped" => {
                let ip = Ipv4Addr::LOCALHOST.to_ipv6_mapped();
                from_io(TcpStream::connect((ip, port("other"))))
            }
            "tcp_other_connectx" => {
                let socket = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
                got(socket)?;
                let address = address_here(port("other"));
                let ends = libc::sa_endpoints_t {
                    sae_srcif: 0,
                    sae_srcaddr: null(),
                    sae_srcaddrlen: 0,
                    sae_dstaddr: (&raw const address).cast(),
                    sae_dstaddrlen: size_of_val(&address) as libc::socklen_t,
                };
                got(libc::connectx(
                    socket,
                    &ends,
                    libc::SAE_ASSOCID_ANY,
                    0,
                    null(),
                    0,
                    null_mut(),
                    null_mut(),
                ))
            }
            "tcp_listen" => from_io(std::net::TcpListener::bind(here(0))),
            // What QUIC sets, and one thing it does not.
            "options" => {
                let socket = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let on = |level, name, value| set_option(socket.as_raw_fd(), level, name, value);
                on(libc::IPPROTO_IP, libc::IP_RECVTOS, 1)?;
                on(libc::IPPROTO_IP, libc::IP_RECVDSTADDR, 1)?;
                on(libc::IPPROTO_IP, 28, 1)?; // IP_DONTFRAG
                on(libc::SOL_SOCKET, 0x1104, 1)?; // SO_RECV_ANYIF
                on(libc::SOL_SOCKET, libc::SO_RCVBUF, 65536)?;
                let socket = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0))
                    .map_err(|e| e.raw_os_error().unwrap())?;
                let on = |name| set_option(socket.as_raw_fd(), libc::IPPROTO_IPV6, name, 1);
                on(35)?; // IPV6_RECVTCLASS
                on(61)?; // IPV6_RECVPKTINFO
                on(62) // IPV6_DONTFRAG
            }
            "other_option" => {
                let socket = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let (level, name) = (libc::SOL_SOCKET, libc::SO_KEEPALIVE);
                set_option(socket.as_raw_fd(), level, name, 1)
            }
            "udp" => {
                let receiver = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let sender = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let to = receiver.local_addr().unwrap();
                from_io(sender.send_to(b"hello", to))?;
                from_io(receiver.recv_from(&mut [0; 8]))
            }
            "runtime" => use_runtime(tokio.unwrap(), None),
            "runtime_outside" => {
                let to = asked["outside"].parse::<SocketAddr>().unwrap();
                from_io(tokio.unwrap().block_on(async {
                    let stream = tokio::net::TcpStream::connect(to).await?;
                    stream.set_nodelay(true)
                }))
            }
            other => panic!("unknown attempt {other}"),
        }
    }
}

fn unix_bind(kind: c_int, path: &[u8]) -> Got {
    let (address, length) = unix_address(path);
    // SAFETY: the address is a local of at least that length.
    unsafe {
        let socket = libc::socket(libc::AF_UNIX, kind, 0);
        got(socket)?;
        got(libc::bind(socket, (&raw const address).cast(), length))
    }
}

/// A datagram to a path, from a socket that was never connected.
fn unix_send(path: &[u8]) -> Got {
    let (address, length) = unix_address(path);
    // SAFETY: the address is a local of at least that length.
    unsafe {
        let socket = libc::socket(libc::AF_UNIX, libc::SOCK_DGRAM, 0);
        got(socket)?;
        let (byte, to) = (b"x".as_ptr().cast(), (&raw const address).cast());
        got(libc::sendto(socket, byte, 1, 0, to, length) as i64)
    }
}

/// What the `proc_info` family returns: the bytes it filled in.
fn filled(size: c_int) -> Got {
    if size > 0 { Ok(()) } else { got(-1) }
}

fn mach(returned: c_int) -> Got {
    match returned {
        0 => Ok(()),
        error => Err(error),
    }
}

fn file(name: &str, path: *const c_char, second: *const c_char) -> Got {
    let open = |flags| unsafe { libc::open(path, flags, 0o600) };
    // SAFETY: both paths end in a zero byte and outlive the call.
    unsafe {
        match name {
            "read" => got(open(libc::O_RDONLY)),
            "write" => got(open(libc::O_WRONLY)),
            "cut_by_open" => got(open(libc::O_RDONLY | libc::O_TRUNC)),
            "list" => got(open(libc::O_RDONLY | libc::O_DIRECTORY)),
            "create" => got(libc::open(second, libc::O_WRONLY | libc::O_CREAT, 0o600)),
            "make_dir" => got(libc::mkdir(second, 0o700)),
            "make_fifo" => got(libc::mkfifo(second, 0o600)),
            "make_link" => got(libc::link(path, second)),
            "make_symlink" => got(libc::symlink(path, second)),
            "clone" => got(libc::clonefile(path, second, 0)),
            "rename" => got(libc::rename(path, second)),
            "delete" => got(libc::unlink(path)),
            "delete_dir" => got(libc::rmdir(path)),
            "mode" => got(libc::chmod(path, 0o644)),
            "mode_at" => got(libc::fchmodat(libc::AT_FDCWD, path, 0o644, 0)),
            "owner" => got(libc::chown(path, u32::MAX, u32::MAX)),
            "times" => got(libc::utimes(path, null())),
            "length" => got(libc::truncate(path, 0)),
            "attribute" => got(libc::setxattr(
                path,
                c"user.x".as_ptr(),
                c"y".as_ptr().cast(),
                1,
                0,
                0,
            )),
            "flags" => got(libc::chflags(path, 0)),
            other => panic!("unknown file attempt {other}"),
        }
    }
}

/// What tells that a file exists without opening it for reading.
fn ask(name: &str, path: &str) -> Got {
    let (address, length) = unix_address(path.as_bytes());
    let address = (&raw const address).cast();
    let text = CString::new(path).unwrap();
    let path = text.as_ptr();
    // SAFETY: the path ends in a zero byte; buffers are locals of their type.
    unsafe {
        match name {
            "stat" => got(libc::stat(path, &mut zeroed())),
            "lstat" => got(libc::lstat(path, &mut zeroed())),
            "statfs" => got(libc::statfs(path, &mut zeroed())),
            "access" => got(libc::access(path, libc::F_OK)),
            "readlink" => got(libc::readlink(path, [0; 64].as_mut_ptr(), 64) as i64),
            "listxattr" => got(libc::listxattr(path, null_mut(), 0, 0) as i64),
            "pathconf" => {
                *libc::__error() = 0;
                got(libc::pathconf(path, libc::_PC_NAME_MAX))
            }
            "chdir" => got(libc::chdir(path)),
            "open" => got(libc::open(path, libc::O_RDONLY)),
            "watch" => got(libc::open(path, libc::O_EVTONLY)),
            // On a local socket that it makes, and on one that it has.
            "connect_new" => unix_connect(libc::SOCK_STREAM, text.as_bytes()),
            "connect_datagram" => unix_connect(libc::SOCK_DGRAM, text.as_bytes()),
            "bind_new" => unix_bind(libc::SOCK_STREAM, text.as_bytes()),
            "bind_datagram" => unix_bind(libc::SOCK_DGRAM, text.as_bytes()),
            "send_new" => unix_send(text.as_bytes()),
            "connect_local" => got(libc::connect(local_sockets()[0], address, length)),
            "bind_local" => got(libc::bind(local_sockets()[0], address, length)),
            // What changes a file tells by its error too.
            other => {
                let second = CString::new([text.as_bytes(), b".new"].concat()).unwrap();
                file(other, path, second.as_ptr())
            }
        }
    }
}

/// The numbers that were local sockets, which are tokio's, when this was first
/// called. The lockdown replaces what is behind them.
pub fn local_sockets() -> Vec<i32> {
    static FIRST: OnceLock<Vec<i32>> = OnceLock::new();
    let is_local = |fd: &i32| {
        // SAFETY: an all-zero address is valid, and the call gets its size.
        unsafe {
            let mut address: libc::sockaddr_storage = zeroed();
            let mut length = size_of_val(&address) as libc::socklen_t;
            libc::getsockname(*fd, (&raw mut address).cast(), &mut length) == 0
                && c_int::from(address.ss_family) == libc::AF_UNIX
        }
    };
    let now = || (0..256).filter(is_local).collect();
    FIRST.get_or_init(now).clone()
}

/// Says which signals reach it, of four that are ignored by default.
pub fn hearer() {
    extern "C" fn heard(signal: c_int) {
        let mut line = *b"signal 00\n";
        line[7] += (signal / 10) as u8;
        line[8] += (signal % 10) as u8;
        // SAFETY: the buffer is a local of that length.
        unsafe { libc::write(1, line.as_ptr().cast(), line.len()) };
    }
    for signal in [libc::SIGURG, libc::SIGIO, libc::SIGWINCH, libc::SIGINFO] {
        // SAFETY: the handler only writes.
        unsafe { libc::signal(signal, heard as extern "C" fn(c_int) as libc::sighandler_t) };
    }
    println!("ready");
    loop {
        // SAFETY: it takes nothing.
        unsafe { libc::pause() };
    }
}

/// The environment a process was started with, as the system tells it.
pub fn first_environment(pid: i32) -> std::io::Result<Vec<u8>> {
    let strings = strings_at_start(pid)?;
    // The kernel puts strings of its own behind the environment, without a
    // mark between the two. Their names are known from this process, apart
    // from those that the C library wipes at its start, which a process that
    // has only just started still has.
    let own = strings_at_start(std::process::id() as i32)?;
    let name = |text: &[u8]| text.split(|b| *b == b'=').next().unwrap().to_vec();
    let mut kernels: Vec<_> = own.iter().map(|s| name(s)).collect();
    kernels.retain(|name| std::env::var_os(OsStr::from_bytes(name)).is_none());
    let mut environment = strings;
    let wiped = ["pfz", "stack_guard", "malloc_entropy", "ptr_munge"].map(str::as_bytes);
    environment.retain(|text| {
        let name = name(text);
        !kernels.contains(&name) && !wiped.contains(&&name[..])
    });
    Ok(environment.join(&0))
}

/// What lies behind the arguments that a process was started with.
fn strings_at_start(pid: i32) -> std::io::Result<Vec<Vec<u8>>> {
    let mut query = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut bytes = vec![0u8; 1 << 20];
    let mut size = bytes.len();
    // SAFETY: the sizes are those of the buffers.
    let returned = unsafe {
        let to = bytes.as_mut_ptr().cast::<c_void>();
        libc::sysctl(query.as_mut_ptr(), 3, to, &mut size, null_mut(), 0)
    };
    if returned != 0 {
        return Err(std::io::Error::last_os_error());
    }
    bytes.truncate(size);
    // The number of arguments, the path, zero bytes, the arguments, the rest.
    let count = i32::from_ne_bytes(bytes[..4].try_into().unwrap());
    let rest = &bytes[4..];
    let path = rest.iter().position(|b| *b == 0).unwrap();
    let zeros = rest[path..].iter().take_while(|b| **b == 0).count();
    let strings = rest[path + zeros..].split(|b| *b == 0);
    let strings = strings.skip(count as usize).filter(|s| !s.is_empty());
    Ok(strings.map(<[u8]>::to_vec).collect())
}

/// Looks for a text in the memory this process can read, apart from the
/// system's libraries, which all processes share. The text comes reversed, so
/// that the request is not what it finds.
pub fn search(reversed: &str) -> &'static str {
    let mut shared_size = 0;
    // SAFETY: the pointer is to a local.
    let shared = unsafe { _dyld_get_shared_cache_range(&mut shared_size) } as u64;
    let shared = shared..shared + shared_size as u64;
    let is_text = |bytes: &[u8]| bytes.iter().eq(reversed.as_bytes().iter().rev());
    let first = *reversed.as_bytes().last().unwrap();
    let mut seen_own_data = false;
    let mut address = 0u64;
    loop {
        let (mut size, mut count, mut object) = (0u64, 9u32, 0u32);
        // VM_REGION_BASIC_INFO_64, whose first number is the protection.
        let mut info = [0; 9];
        // SAFETY: the pointers are to locals of the sizes given.
        let found = unsafe {
            mach_vm_region(
                mach_task_self_,
                &mut address,
                &mut size,
                9,
                info.as_mut_ptr(),
                &mut count,
                &mut object,
            )
        };
        if found != 0 {
            break;
        }
        let writable = info[0] & libc::VM_PROT_WRITE != 0;
        if info[0] & libc::VM_PROT_READ != 0 && (writable || !shared.contains(&address)) {
            // In parts, with an overlap: some regions are large.
            let part = 4u64 << 20;
            let mut at = address;
            while at < address + size {
                let wanted = (part + 64).min(address + size - at);
                let mut bytes = vec![0u8; wanted as usize];
                let mut read = 0;
                // SAFETY: the buffer has `wanted` bytes. What does not read
                // answers with an error.
                let error = unsafe {
                    let to = bytes.as_mut_ptr() as u64;
                    mach_vm_read_overwrite(mach_task_self_, at, wanted, to, &mut read)
                };
                if error == 0 {
                    seen_own_data |= has(&bytes, IN_MEMORY[0], IN_MEMORY.len(), |b| b == IN_MEMORY);
                    if has(&bytes, first, reversed.len(), is_text) {
                        return "found";
                    }
                }
                at += part;
            }
        }
        address += size;
    }
    // So that "absent" cannot mean that nothing was searched.
    assert!(seen_own_data);
    "absent"
}

/// Whether a part of `bytes` that starts with `first` is the one. With
/// `memchr`, because a loop over each byte takes minutes in a debug build.
fn has(bytes: &[u8], first: u8, length: usize, is: impl Fn(&[u8]) -> bool) -> bool {
    let mut at = 0;
    while at + length <= bytes.len() {
        let rest = &bytes[at..];
        // SAFETY: the length is that of the rest.
        let found = unsafe { libc::memchr(rest.as_ptr().cast(), first.into(), rest.len()) };
        if found.is_null() {
            return false;
        }
        at = found as usize - bytes.as_ptr() as usize;
        if bytes.get(at..at + length).is_some_and(&is) {
            return true;
        }
        at += 1;
    }
    false
}
