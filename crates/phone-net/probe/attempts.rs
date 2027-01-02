//! Each attempt makes the system call itself, or the C library's thinnest
//! wrapper, and answers `ok` or the error number. Here is what both systems
//! have in common.

use std::mem::zeroed;
use std::net::{Ipv4Addr, SocketAddr};
use std::ptr::null_mut;

use dot_agent_deck_phone_net::{FROM_DAEMON, TO_DAEMON};
use tokio::runtime::Runtime;

use crate::probe::{Asked, say};
use crate::system;

pub type Got = Result<(), i32>;

pub fn run(asked: &Asked, tokio: Option<&Runtime>) {
    for name in asked["run"].split(',') {
        match name {
            "descriptors" => say(&format!("descriptors {}", descriptors())),
            #[cfg(target_os = "macos")]
            "rights" => say(&format!("rights {}", system::rights())),
            "search" => say(&format!("search {}", system::search(&asked["reversed"]))),
            _ => match system::attempt(name, asked, tokio) {
                Ok(()) => say(&format!("{name} ok")),
                Err(error) => say(&format!("{name} {error}")),
            },
        }
    }
}

pub fn got(returned: impl Into<i64>) -> Got {
    if returned.into() < 0 {
        Err(std::io::Error::last_os_error().raw_os_error().unwrap())
    } else {
        Ok(())
    }
}

pub fn from_io<T>(result: std::io::Result<T>) -> Got {
    result.map(drop).map_err(|e| e.raw_os_error().unwrap_or(-1))
}

pub fn set_option(fd: i32, level: i32, name: i32, value: i32) -> Got {
    // SAFETY: the value is a local of the size given.
    got(unsafe { libc::setsockopt(fd, level, name, (&raw const value).cast(), 4) })
}

pub fn unix_connect(kind: libc::c_int, name: &[u8]) -> Got {
    let (address, length) = unix_address(name);
    // SAFETY: the address is a local of at least that length.
    unsafe {
        let socket = libc::socket(libc::AF_UNIX, kind, 0);
        got(socket)?;
        got(libc::connect(socket, (&raw const address).cast(), length))
    }
}

pub fn forked(pid: i64) -> Got {
    if pid == 0 {
        // SAFETY: the new process only ends.
        unsafe { libc::_exit(0) };
    }
    got(pid)?;
    // It exists, whether or not waiting for it is allowed.
    // SAFETY: `pid` is our child.
    unsafe { libc::waitpid(pid as i32, null_mut(), 0) };
    Ok(())
}

pub fn address_here(port: u16) -> libc::sockaddr_in {
    // SAFETY: an all-zero address is valid.
    let mut address: libc::sockaddr_in = unsafe { zeroed() };
    address.sin_family = libc::AF_INET as libc::sa_family_t;
    address.sin_port = port.to_be();
    address.sin_addr.s_addr = u32::from(Ipv4Addr::LOCALHOST).to_be();
    address
}

/// What iroh is made of: tasks, a timer and sockets.
pub fn use_runtime(runtime: &Runtime, relay: Option<SocketAddr>) -> Got {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    from_io(runtime.block_on(async {
        let receiver = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let to = receiver.local_addr()?;
        let sender = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            let socket = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            socket.send_to(b"hello", to).await
        });
        receiver.recv_from(&mut [0; 8]).await?;
        sender.await??;
        if let Some(relay) = relay {
            // The test's service sends back what it gets.
            let mut stream = tokio::net::TcpStream::connect(relay).await?;
            stream.set_nodelay(true)?;
            stream.write_all(b"ping").await?;
            stream.read_exact(&mut [0; 4]).await?;
        }
        Ok(())
    }))
}

pub fn unix_address(name: &[u8]) -> (libc::sockaddr_un, libc::socklen_t) {
    // SAFETY: an all-zero address is valid.
    let mut address: libc::sockaddr_un = unsafe { zeroed() };
    assert!(name.len() < address.sun_path.len());
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    #[cfg(target_os = "macos")]
    {
        address.sun_len = size_of_val(&address) as u8;
    }
    for (to, from) in address.sun_path.iter_mut().zip(name) {
        *to = *from as libc::c_char;
    }
    let length = std::mem::offset_of!(libc::sockaddr_un, sun_path) + name.len();
    (address, length as libc::socklen_t)
}

/// Sends a local socket in a message from one to its peer, which gives it a
/// new number there.
pub fn pass_local() -> Got {
    let all = system::local_sockets();
    let mut byte = 0u8;
    let mut part = libc::iovec {
        iov_base: (&raw mut byte).cast(),
        iov_len: 1,
    };
    let mut control = [0u64; 4];
    // SAFETY: the message points to locals that outlive the calls, and there
    // is room for the one descriptor in `control`.
    unsafe {
        let mut message: libc::msghdr = zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_SPACE(4) as _;
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(4) as _;
        libc::CMSG_DATA(header)
            .cast::<i32>()
            .write_unaligned(all[0]);
        got(libc::sendmsg(all[0], &message, 0) as i64)?;
        control.fill(0);
        let mut last = Err(-1);
        for fd in all {
            message.msg_controllen = libc::CMSG_SPACE(4) as _;
            last = got(libc::recvmsg(fd, &mut message, libc::MSG_DONTWAIT) as i64);
            if last.is_ok() {
                assert!(!libc::CMSG_FIRSTHDR(&message).is_null());
                break;
            }
        }
        last
    }
}

#[cfg(target_os = "linux")]
const NULL: libc::dev_t = libc::makedev(1, 3);
#[cfg(target_os = "macos")]
const NULL: libc::dev_t = libc::makedev(3, 2);

/// Every open descriptor and what it is.
pub fn descriptors() -> String {
    let mut all = Vec::new();
    for fd in 0..1024 {
        // SAFETY: an all-zero `stat` is valid and the call fills it.
        let info = unsafe {
            let mut info: libc::stat = zeroed();
            if libc::fstat(fd, &mut info) != 0 {
                continue;
            }
            info
        };
        let what = match info.st_mode & libc::S_IFMT {
            libc::S_IFCHR if info.st_rdev == NULL => "null",
            libc::S_IFIFO if fd == FROM_DAEMON || fd == TO_DAEMON => "pipe",
            libc::S_IFSOCK if is_internet(fd) => "internet",
            libc::S_IFSOCK => "socket",
            // On Linux what tokio waits with has no kind. On macOS it says
            // that it is a pipe.
            0 if cfg!(target_os = "linux") => "wait",
            libc::S_IFIFO if cfg!(target_os = "macos") => "wait",
            _ => "other",
        };
        all.push(format!("{fd}={what}"));
    }
    all.join(" ")
}

fn is_internet(fd: i32) -> bool {
    // SAFETY: an all-zero address is valid, and the call gets its size.
    let family = unsafe {
        let mut address: libc::sockaddr_storage = zeroed();
        let mut length = size_of_val(&address) as libc::socklen_t;
        libc::getsockname(fd, (&raw mut address).cast(), &mut length);
        i32::from(address.ss_family)
    };
    family == libc::AF_INET || family == libc::AF_INET6
}
