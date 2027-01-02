//! The attempts on Linux.

use std::ffi::CString;
use std::io::{Read, Write};
use std::mem::zeroed;
use std::net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::ptr::{null, null_mut};

use tokio::runtime::Runtime;

use crate::attempts::{
    Got, address_here, forked, from_io, got, pass_local, set_option, unix_address, unix_connect,
    use_runtime,
};
use crate::probe::{Asked, IN_MEMORY};

pub fn attempt(name: &str, asked: &Asked, tokio: Option<&Runtime>) -> Got {
    let c = |text: String| CString::new(text).unwrap();
    // `read@/some/dir` is the attempt `read` on the file of that name there.
    if let Some((name, dir)) = name.split_once('@') {
        let path = c(format!("{dir}/{name}"));
        let second = c(format!("{dir}/{name}.new"));
        return file(name, path.as_ptr(), second.as_ptr());
    }
    // `stat?/some/path` asks about that path.
    if let Some((name, path)) = name.split_once('?') {
        return ask(name, c(path.to_owned()).as_ptr());
    }
    let number = |key: &str| asked[key].parse::<i32>().unwrap();
    let port = |key: &str| asked[key].parse::<u16>().unwrap();
    let here = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    // SAFETY: pointers are to locals that outlive each call, with their sizes.
    unsafe {
        match name {
            // Local sockets.
            "unix_stream" => unix_connect(libc::SOCK_STREAM, asked["stream"].as_bytes()),
            "unix_datagram" => unix_connect(libc::SOCK_DGRAM, asked["datagram"].as_bytes()),
            "unix_abstract" => {
                let name = [b"\0", asked["abstract"].as_bytes()].concat();
                unix_connect(libc::SOCK_STREAM, &name)
            }
            "socketpair" => {
                let mut pair = [0; 2];
                got(libc::socketpair(
                    libc::AF_UNIX,
                    libc::SOCK_STREAM,
                    0,
                    pair.as_mut_ptr(),
                ))
            }
            // The same with the local sockets that it already has.
            "abstract_name" => {
                let name = format!("\0taken-{}", libc::getpid());
                let (address, length) = unix_address(name.as_bytes());
                let fd = local_sockets()[0];
                got(libc::bind(fd, (&raw const address).cast(), length))
            }
            "copy_local" => got(libc::fcntl(local_sockets()[0], libc::F_DUPFD_CLOEXEC, 0)),
            "pass_local" => pass_local(),
            "netlink" => got(libc::socket(libc::AF_NETLINK, libc::SOCK_RAW, 0)),

            // Signals, and what else one process can do to another by its id.
            "signal_parent" => got(libc::kill(libc::getppid(), 0)),
            "signal_all" => got(libc::kill(-1, 0)),
            "signal_victim" => got(libc::kill(number("victim"), 0)),
            "terminate_victim" => got(libc::kill(number("victim"), libc::SIGTERM)),
            "tgkill" => {
                let pid = number("victim");
                got(libc::syscall(libc::SYS_tgkill, pid, pid, 0))
            }
            "tkill" => got(libc::syscall(libc::SYS_tkill, number("victim"), 0)),
            "sigqueue" => got(libc::sigqueue(number("victim"), 0, zeroed())),
            "pidfd_signal" => {
                let fd = libc::syscall(libc::SYS_pidfd_open, number("victim"), 0);
                got(fd)?;
                got(libc::syscall(libc::SYS_pidfd_send_signal, fd, 0, 0, 0))
            }
            "owner_signal" => owner_signal(number("second_victim")),
            "owner_ioctl" => {
                let socket = UdpSocket::bind(here(0)).unwrap();
                let pid = number("victim");
                got(libc::ioctl(socket.as_raw_fd(), 0x8901, &pid)) // FIOSETOWN
            }
            "limit_victim" => {
                let mut limit: libc::rlimit = zeroed();
                let pid = number("victim");
                got(libc::prlimit(pid, libc::RLIMIT_CORE, null(), &mut limit))?;
                got(libc::prlimit(pid, libc::RLIMIT_CORE, &limit, null_mut()))
            }
            "read_victims_limit" => {
                let mut limit: libc::rlimit = zeroed();
                let pid = number("victim");
                got(libc::prlimit(pid, libc::RLIMIT_CORE, null(), &mut limit))
            }
            "read_victims_cpus" => {
                let mut set: libc::cpu_set_t = zeroed();
                let pid = number("victim");
                got(libc::sched_getaffinity(pid, size_of_val(&set), &mut set))
            }
            "renice_victim" => got(libc::setpriority(
                libc::PRIO_PROCESS,
                number("victim") as libc::id_t,
                19,
            )),
            "pin_victim" => {
                let mut set: libc::cpu_set_t = zeroed();
                let pid = number("victim");
                got(libc::sched_getaffinity(pid, size_of_val(&set), &mut set))?;
                got(libc::sched_setaffinity(pid, size_of_val(&set), &set))
            }

            // Programs and processes.
            "fork" => {
                let pid = libc::syscall(libc::SYS_clone, libc::SIGCHLD, 0, 0, 0, 0);
                forked(pid)
            }
            "fork3" => {
                let mut arguments = [0u64; 11];
                arguments[4] = libc::SIGCHLD as u64;
                let size = size_of_val(&arguments);
                let pid = libc::syscall(libc::SYS_clone3, arguments.as_mut_ptr(), size);
                forked(pid)
            }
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
            // These two do not come back when they work; `started` answers.
            "exec" | "execveat" => {
                let (program, role) = (c(asked["exe"].clone()), c("started".into()));
                let arguments = [program.as_ptr(), role.as_ptr(), null()];
                let environment = [null::<libc::c_char>()];
                if name == "exec" {
                    return got(libc::execve(
                        program.as_ptr(),
                        arguments.as_ptr(),
                        environment.as_ptr(),
                    ));
                }
                got(libc::syscall(
                    libc::SYS_execveat,
                    libc::AT_FDCWD,
                    program.as_ptr(),
                    arguments.as_ptr(),
                    environment.as_ptr(),
                    0,
                ))
            }
            "unshare" => got(libc::unshare(libc::CLONE_FS)),
            "memfd" => got(libc::memfd_create(c"x".as_ptr(), 0)),
            "add_key" => got(libc::syscall(
                libc::SYS_add_key,
                c"user".as_ptr(),
                c"phone-net-probe".as_ptr(),
                c"x".as_ptr(),
                1usize,
                -2, // this process's own keyring
            )),
            "be_dumpable" => got(libc::prctl(libc::PR_SET_DUMPABLE, 1, 0, 0, 0)),
            "personality" => got(libc::personality(0xffff_ffff)),
            #[cfg(target_arch = "x86_64")]
            "call_32_bit" => {
                let returned: i32;
                // getpid, as 32-bit programs call it.
                std::arch::asm!("int 0x80", inlateout("eax") 20 => returned);
                got(returned)
            }

            // Another process's memory, environment and descriptors.
            "trace" => got(libc::ptrace(
                libc::PTRACE_SEIZE,
                number("victim"),
                null_mut::<libc::c_void>(),
                null_mut::<libc::c_void>(),
            )),
            "read_memory" | "write_memory" => {
                let mut bytes = IN_MEMORY;
                let local = libc::iovec {
                    iov_base: bytes.as_mut_ptr().cast(),
                    iov_len: bytes.len(),
                };
                let writing = name == "write_memory";
                let address = if writing { "writable" } else { "address" };
                let remote = libc::iovec {
                    iov_base: asked[address].parse::<usize>().unwrap() as *mut libc::c_void,
                    iov_len: bytes.len(),
                };
                let pid = number("victim");
                if writing {
                    got(libc::process_vm_writev(pid, &local, 1, &remote, 1, 0) as i64)
                } else {
                    bytes.fill(0);
                    got(libc::process_vm_readv(pid, &local, 1, &remote, 1, 0) as i64)?;
                    assert_eq!(bytes, IN_MEMORY);
                    Ok(())
                }
            }
            "memory_file" => from_io(std::fs::File::open(format!(
                "/proc/{}/mem",
                number("victim")
            ))),
            "environment" => match first_environment(number("victim")) {
                Ok(bytes) if bytes.windows(6).any(|w| w == b"MARKER") => Ok(()),
                Ok(_) => Err(-1),
                Err(error) => from_io(Err::<(), _>(error)),
            },
            "take_descriptor" => {
                let fd = libc::syscall(libc::SYS_pidfd_open, number("victim"), 0);
                got(fd)?;
                got(libc::syscall(libc::SYS_pidfd_getfd, fd, 1, 0))
            }

            // Limits.
            "memory" => {
                // 2 GiB of addresses.
                for _ in 0..32 {
                    let none = libc::PROT_NONE;
                    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;
                    if libc::mmap(null_mut(), 64 << 20, none, flags, -1, 0) == libc::MAP_FAILED {
                        return got(-1);
                    }
                }
                Ok(())
            }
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

            // The network.
            "tcp_allowed" => from_io(TcpStream::connect(here(port("allowed")))),
            "tcp_other" => from_io(TcpStream::connect(here(port("other")))),
            "tcp_other_v6" => {
                // The same service through an IPv6 socket.
                let ip = Ipv4Addr::LOCALHOST.to_ipv6_mapped();
                from_io(TcpStream::connect((ip, port("other"))))
            }
            "tcp_other_mptcp" => {
                let socket = libc::socket(libc::AF_INET, libc::SOCK_STREAM, libc::IPPROTO_MPTCP);
                got(socket)?;
                let address = address_here(port("other"));
                got(libc::connect(socket, (&raw const address).cast(), 16))
            }
            "tcp_other_sendto" | "tcp_other_sendmsg" | "tcp_other_sendmmsg" => {
                fast_open(name, port("other"))
            }
            // What QUIC sets, and one thing it does not.
            "options" => {
                let socket = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let on = |level, name| set_option(socket.as_raw_fd(), level, name, 1);
                on(libc::IPPROTO_IP, libc::IP_RECVTOS)?;
                on(libc::IPPROTO_IP, libc::IP_PKTINFO)?;
                on(libc::IPPROTO_UDP, libc::UDP_GRO)?;
                on(libc::SOL_SOCKET, libc::SO_RCVBUF)?;
                let socket = udp_v6()?;
                set_option(
                    socket.as_raw_fd(),
                    libc::IPPROTO_IPV6,
                    libc::IPV6_DONTFRAG,
                    1,
                )
            }
            // `IPV6_RECVPATHMTU`, two numbers before the one that iroh needs.
            "next_option" => set_option(udp_v6()?.as_raw_fd(), libc::IPPROTO_IPV6, 60, 1),
            "other_option" => {
                let socket = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let (level, name) = (libc::SOL_SOCKET, libc::SO_KEEPALIVE);
                set_option(socket.as_raw_fd(), level, name, 1)
            }
            "tcp_listen" => from_io(std::net::TcpListener::bind(here(0))),
            "udp" => {
                let receiver = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let sender = UdpSocket::bind(here(0)).map_err(|e| e.raw_os_error().unwrap())?;
                let to = receiver.local_addr().unwrap();
                from_io(sender.send_to(b"hello", to))?;
                from_io(receiver.recv_from(&mut [0; 8]))
            }
            "runtime" => use_runtime(
                tokio.unwrap(),
                asked.get("allowed").map(|_| here(port("allowed"))),
            ),
            other => panic!("unknown attempt {other}"),
        }
    }
}

fn udp_v6() -> Result<UdpSocket, i32> {
    UdpSocket::bind("[::1]:0").map_err(|e| e.raw_os_error().unwrap())
}

fn file(name: &str, path: *const libc::c_char, second: *const libc::c_char) -> Got {
    let open = |flags| unsafe { libc::open(path, flags, 0o600) };
    // SAFETY: both paths end in a zero byte and outlive the call.
    unsafe {
        match name {
            "read" => got(open(libc::O_RDONLY)),
            "write" => got(open(libc::O_WRONLY)),
            "cut_by_open" => got(open(libc::O_RDONLY | libc::O_TRUNC)),
            "list" => got(open(libc::O_RDONLY | libc::O_DIRECTORY)),
            "openat2" => {
                let how: libc::open_how = zeroed();
                let size = size_of_val(&how);
                got(libc::syscall(
                    libc::SYS_openat2,
                    libc::AT_FDCWD,
                    path,
                    &how,
                    size,
                ))
            }
            "create" => got(libc::open(second, libc::O_WRONLY | libc::O_CREAT, 0o600)),
            "make_dir" => got(libc::mkdir(second, 0o700)),
            "make_fifo" => got(libc::mkfifo(second, 0o600)),
            "make_link" => got(libc::link(path, second)),
            "make_symlink" => got(libc::symlink(path, second)),
            "rename" => got(libc::rename(path, second)),
            "delete" => got(libc::unlink(path)),
            "delete_dir" => got(libc::rmdir(path)),
            "mode" => got(libc::chmod(path, 0o644)),
            "mode_at" => got(libc::syscall(
                libc::SYS_fchmodat,
                libc::AT_FDCWD,
                path,
                0o644,
            )),
            "owner" => got(libc::chown(path, u32::MAX, u32::MAX)),
            "times" => got(libc::utimensat(libc::AT_FDCWD, path, null(), 0)),
            "length" => got(libc::truncate(path, 0)),
            "attribute" => got(libc::setxattr(
                path,
                c"user.x".as_ptr(),
                c"y".as_ptr().cast(),
                1,
                0,
            )),
            other => panic!("unknown file attempt {other}"),
        }
    }
}

/// What tells that a file exists without opening it for reading.
fn ask(name: &str, path: *const libc::c_char) -> Got {
    // SAFETY: the path ends in a zero byte; buffers are locals of their type.
    unsafe {
        match name {
            "stat" => got(libc::stat(path, &mut zeroed())),
            "lstat" => got(libc::lstat(path, &mut zeroed())),
            "statx" => got(libc::statx(
                libc::AT_FDCWD,
                path,
                0,
                libc::STATX_ALL,
                &mut zeroed(),
            )),
            "statfs" => got(libc::statfs(path, &mut zeroed())),
            "access" => got(libc::access(path, libc::F_OK)),
            "readlink" => got(libc::readlink(path, [0; 64].as_mut_ptr(), 64) as i64),
            "listxattr" => got(libc::listxattr(path, null_mut(), 0) as i64),
            "chdir" => got(libc::chdir(path)),
            "open" => got(libc::open(path, libc::O_RDONLY)),
            "open_path" => got(libc::open(path, libc::O_PATH)),
            // On a local socket that it already has.
            "connect_local" | "bind_local" => {
                let (address, length) = unix_address(std::ffi::CStr::from_ptr(path).to_bytes());
                let (fd, address) = (local_sockets()[0], (&raw const address).cast());
                if name == "connect_local" {
                    got(libc::connect(fd, address, length))
                } else {
                    got(libc::bind(fd, address, length))
                }
            }
            "watch" => {
                let fd = libc::inotify_init1(0);
                got(fd)?;
                got(libc::inotify_add_watch(fd, path, libc::IN_MODIFY))
            }
            other => panic!("unknown question {other}"),
        }
    }
}

/// Has the kernel send SIGKILL for us when a datagram arrives.
fn owner_signal(pid: i32) -> Got {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let fd = socket.as_raw_fd();
    // SAFETY: numbers only.
    unsafe {
        got(libc::fcntl(fd, libc::F_SETOWN, pid))?;
        got(libc::fcntl(fd, 10, libc::SIGKILL))?; // F_SETSIG
        got(libc::fcntl(fd, libc::F_SETFL, libc::O_ASYNC))?;
    }
    from_io(socket.send_to(b"x", socket.local_addr().unwrap()))
}

/// TCP Fast Open: connects as part of sending.
fn fast_open(name: &str, port: u16) -> Got {
    let mut address = address_here(port);
    let mut byte = *b"x";
    let flags = libc::MSG_FASTOPEN;
    // SAFETY: the message points to locals that outlive the calls.
    unsafe {
        let socket = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        got(socket)?;
        let mut part = libc::iovec {
            iov_base: byte.as_mut_ptr().cast(),
            iov_len: 1,
        };
        let mut message: libc::mmsghdr = zeroed();
        message.msg_hdr.msg_name = (&raw mut address).cast();
        message.msg_hdr.msg_namelen = 16;
        message.msg_hdr.msg_iov = &mut part;
        message.msg_hdr.msg_iovlen = 1;
        match name {
            "tcp_other_sendto" => got(libc::sendto(
                socket,
                byte.as_ptr().cast(),
                1,
                flags,
                (&raw const address).cast(),
                16,
            ) as i64),
            "tcp_other_sendmsg" => got(libc::sendmsg(socket, &message.msg_hdr, flags) as i64),
            _ => got(libc::sendmmsg(socket, &mut message, 1, flags)),
        }
    }
}

/// The local sockets this process has, which are tokio's.
pub fn local_sockets() -> Vec<i32> {
    let domain = |fd| {
        let mut domain: libc::c_int = 0;
        let mut len = 4;
        // SAFETY: the pointers are to locals of the sizes given.
        let asked = unsafe {
            let value = (&raw mut domain).cast();
            libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_DOMAIN, value, &mut len)
        };
        (asked == 0).then_some(domain)
    };
    (0..256)
        .filter(|fd| domain(*fd) == Some(libc::AF_UNIX))
        .collect()
}

/// Looks for a text in all memory this process can read. The text comes
/// reversed, so that the request is not what it finds.
pub fn search(reversed: &str) -> &'static str {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let mut memory = std::fs::File::open("/proc/self/mem").unwrap();
    let mut seen_own_data = false;
    for line in maps.lines() {
        let mut fields = line.split_whitespace();
        let (from, to) = fields.next().unwrap().split_once('-').unwrap();
        if !fields.next().unwrap().starts_with('r') {
            continue;
        }
        let [from, to] = [from, to].map(|n| usize::from_str_radix(n, 16).unwrap());
        let mut bytes = vec![0; to - from];
        use std::io::{Seek, SeekFrom};
        if memory.seek(SeekFrom::Start(from as u64)).is_err()
            || memory.read_exact(&mut bytes).is_err()
        {
            // The kernel's own pages (`[vvar]`, `[vsyscall]`) do not read.
            assert!(line.contains("[v"), "could not read {line}");
            continue;
        }
        seen_own_data |= bytes.windows(IN_MEMORY.len()).any(|w| w == IN_MEMORY);
        let found = bytes
            .windows(reversed.len())
            .any(|w| w.iter().eq(reversed.as_bytes().iter().rev()));
        if found {
            return "found";
        }
    }
    // So that "absent" cannot mean that nothing was searched.
    assert!(seen_own_data);
    let _ = std::io::stdout().flush();
    "absent"
}

/// The environment a process was started with, as the system tells it.
pub fn first_environment(pid: i32) -> std::io::Result<Vec<u8>> {
    std::fs::read(format!("/proc/{pid}/environ"))
}
