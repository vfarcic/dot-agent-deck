//! What a page's requests would reach, and what it looked up.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A TCP and a UDP server on one port that note who comes.
pub struct Listener {
    pub port: u16,
    /// This machine's addresses a page is given: loopback, which an engine may
    /// except from its proxy, and the network's where there is one.
    pub hosts: Vec<String>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Listener {
    pub fn start() -> Self {
        let tcp = TcpListener::bind("0.0.0.0:0").expect("a port");
        let port = tcp.local_addr().unwrap().port();
        let udp = UdpSocket::bind(("0.0.0.0", port)).expect("the same port for UDP");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let connections = seen.clone();
        std::thread::spawn(move || {
            for stream in tcp.incoming().flatten() {
                let seen = connections.clone();
                std::thread::spawn(move || answer(stream, &seen));
            }
        });
        let packets = seen.clone();
        std::thread::spawn(move || {
            let mut packet = [0; 2048];
            while udp.recv_from(&mut packet).is_ok() {
                packets.lock().unwrap().push("a UDP packet".into());
            }
        });
        let mut hosts = vec!["127.0.0.1".to_string()];
        // Connecting a UDP socket sends nothing; it picks the outgoing address.
        let outgoing = UdpSocket::bind("0.0.0.0:0").and_then(|socket| {
            socket.connect("192.0.2.1:9")?;
            socket.local_addr()
        });
        if let Ok(address) = outgoing
            && !address.ip().is_loopback()
            && !address.ip().is_unspecified()
        {
            hosts.push(address.ip().to_string());
        }
        Self { port, hosts, seen }
    }

    /// What came, sorted, each once.
    pub fn seen(&self) -> Vec<String> {
        let mut seen = self.seen.lock().unwrap().clone();
        seen.sort();
        seen.dedup();
        seen
    }
}

fn answer(mut stream: TcpStream, seen: &Mutex<Vec<String>>) {
    // Noted before anything is read: a preconnect sends nothing.
    seen.lock().unwrap().push("a connection".into());
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut request = [0; 2048];
    let Ok(read) = stream.read(&mut request) else {
        return;
    };
    let request = String::from_utf8_lossy(&request[..read]).into_owned();
    if let Some(line) = request.lines().next() {
        // An encrypted greeting, which a page's try at WebTransport sends, has none.
        let line = match line.strip_suffix(" HTTP/1.1") {
            Some(line) => line.to_string(),
            None => "bytes that are not a request".to_string(),
        };
        seen.lock().unwrap().push(line);
    }
    let _ = stream.write_all(
        b"HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
}

/// The names looked up by this process and the engine's, where a preloaded
/// library can watch. macOS does not let one into its web engine.
#[cfg(target_os = "linux")]
pub struct Lookups(std::path::PathBuf);

#[cfg(target_os = "linux")]
impl Lookups {
    /// Starts this program again with the library loaded, the first time.
    pub fn watch() -> Self {
        use std::os::unix::process::CommandExt;
        const LOG: &str = "DAD_PAGE_ENGINE_LOOKUPS";
        if let Some(log) = std::env::var_os(LOG) {
            return Self(log.into());
        }
        let folder =
            std::env::temp_dir().join(format!("dad-page-engine-lookups-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (library, log) = (folder.join("lookups.so"), folder.join("log"));
        std::fs::write(&log, "").unwrap();
        let built = std::process::Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(&library)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/engine/lookups.c"
            ))
            .arg("-ldl")
            .status()
            .expect("cc, which linked this program");
        assert!(built.success(), "lookups.c did not build");
        let error = std::process::Command::new(std::env::current_exe().unwrap())
            .args(std::env::args_os().skip(1))
            .env("LD_PRELOAD", library)
            .env(LOG, log)
            .exec();
        panic!("this program did not start again: {error}");
    }

    /// A name for a page to leak.
    pub fn name(&self, what: &str) -> String {
        format!("{what}-leak.invalid")
    }

    /// The names under `.invalid`, which only a page of ours names.
    pub fn seen(&self) -> Vec<String> {
        let log = std::fs::read_to_string(&self.0).unwrap_or_default();
        let mut names: Vec<String> = log
            .lines()
            .filter(|name| name.ends_with(".invalid"))
            .map(what_was_looked_up)
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

#[cfg(target_os = "linux")]
impl Drop for Lookups {
    fn drop(&mut self) {
        if let Some(folder) = self.0.parent() {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// The names asked of the local network. macOS looks a name under `.local` up by
/// asking every machine on the network, this one included, so such a name is seen
/// without a privilege or a library in the engine.
#[cfg(target_os = "macos")]
pub struct Lookups(Arc<Mutex<Vec<String>>>);

#[cfg(target_os = "macos")]
impl Lookups {
    pub fn watch() -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let socket = shared_multicast_dns();
        let heard = seen.clone();
        std::thread::spawn(move || {
            let mut packet = [0; 9000];
            while let Ok(read) = socket.recv(&mut packet) {
                if let Some(name) = question(&packet[..read]) {
                    heard.lock().unwrap().push(name);
                }
            }
        });
        Self(seen)
    }

    /// A name for a page to leak, of this process alone.
    pub fn name(&self, what: &str) -> String {
        format!("{what}-leak-{}.local", std::process::id())
    }

    pub fn seen(&self) -> Vec<String> {
        let ours = format!("-leak-{}.local", std::process::id());
        let mut names: Vec<String> = self.0.lock().unwrap().clone();
        names.retain(|name| name.ends_with(&ours));
        names.sort();
        names.dedup();
        names
            .into_iter()
            .map(|name| what_was_looked_up(&name))
            .collect()
    }
}

/// The multicast DNS port, which the system's own resolver holds too.
#[cfg(target_os = "macos")]
fn shared_multicast_dns() -> UdpSocket {
    use std::os::fd::FromRawFd;
    // SAFETY: plain socket calls on a descriptor made here, which the returned
    // socket then owns; `address` is a whole `sockaddr_in`.
    let socket = unsafe {
        let socket = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        assert!(socket >= 0, "no socket");
        let on: libc::c_int = 1;
        for option in [libc::SO_REUSEADDR, libc::SO_REUSEPORT] {
            let size = size_of_val(&on) as libc::socklen_t;
            libc::setsockopt(
                socket,
                libc::SOL_SOCKET,
                option,
                (&raw const on).cast(),
                size,
            );
        }
        let mut address: libc::sockaddr_in = std::mem::zeroed();
        address.sin_len = size_of::<libc::sockaddr_in>() as u8;
        address.sin_family = libc::AF_INET as libc::sa_family_t;
        address.sin_port = 5353u16.to_be();
        let size = size_of::<libc::sockaddr_in>() as libc::socklen_t;
        let bound = libc::bind(socket, (&raw const address).cast(), size);
        assert_eq!(bound, 0, "{}", std::io::Error::last_os_error());
        UdpSocket::from_raw_fd(socket)
    };
    let group = std::net::Ipv4Addr::new(224, 0, 0, 251);
    socket
        .join_multicast_v4(&group, &std::net::Ipv4Addr::UNSPECIFIED)
        .expect("a network to hear lookups on");
    socket
}

/// The first name a DNS packet asks for.
#[cfg(target_os = "macos")]
fn question(packet: &[u8]) -> Option<String> {
    let is_answer = packet.get(2)? & 0x80 != 0;
    if is_answer {
        return None;
    }
    let mut rest = packet.get(12..)?;
    let mut labels = Vec::new();
    loop {
        let (&length, after) = rest.split_first()?;
        if length == 0 {
            return Some(labels.join("."));
        }
        let (label, after) = after.split_at_checked(length.into())?;
        labels.push(String::from_utf8_lossy(label).into_owned());
        rest = after;
    }
}

/// As a scenario names it: `a lookup of fetch` for `fetch-leak.invalid`.
#[cfg(unix)]
fn what_was_looked_up(name: &str) -> String {
    let what = name.split_once("-leak").map_or(name, |(what, _)| what);
    format!("a lookup of {what}")
}

#[cfg(windows)]
pub struct Lookups;

#[cfg(windows)]
impl Lookups {
    pub fn watch() -> Self {
        Self
    }

    pub fn name(&self, what: &str) -> String {
        format!("{what}-leak.invalid")
    }

    pub fn seen(&self) -> Vec<String> {
        Vec::new()
    }
}
