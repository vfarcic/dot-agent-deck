//! What a page's requests would reach, and what it looked up.

use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A TCP and a UDP server on one port that note who comes.
pub struct Listener {
    pub port: u16,
    /// This machine's addresses a page is given: loopback, which an engine may
    /// except from its proxy, and the network's where there is one.
    pub hosts: Vec<String>,
    seen: Arc<Mutex<Vec<String>>>,
    reached: Arc<Mutex<BTreeSet<IpAddr>>>,
}

impl Listener {
    pub fn start() -> Self {
        let (port, tcp, udp) = on_one_port(
            |port| {
                let tcp = TcpListener::bind(("0.0.0.0", port))?;
                Ok((tcp.local_addr()?.port(), tcp))
            },
            |port| {
                let udp = UdpSocket::bind(("0.0.0.0", port))?;
                Ok((udp.local_addr()?.port(), udp))
            },
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let connections = seen.clone();
        let reached: Arc<Mutex<BTreeSet<IpAddr>>> = Arc::default();
        let addresses = reached.clone();
        std::thread::spawn(move || {
            for stream in tcp.incoming().flatten() {
                let seen = connections.clone();
                if let Ok(address) = stream.local_addr() {
                    addresses.lock().unwrap().insert(address.ip());
                }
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
        Self {
            port,
            hosts,
            seen,
            reached,
        }
    }

    /// Which of the addresses something connected to.
    pub fn reached(&self) -> Vec<IpAddr> {
        self.reached.lock().unwrap().iter().copied().collect()
    }

    /// What came, sorted, each once.
    pub fn seen(&self) -> Vec<String> {
        let mut seen = self.seen.lock().unwrap().clone();
        seen.sort();
        seen.dedup();
        seen
    }
}

/// How many numbers are looked at for one that both protocols give.
const TRIES: usize = 400;

/// Binds both protocols to one port. Each binds the number it is given, or one
/// of the system's choice for 0, and says which.
///
/// A number one protocol gives can be refused by the other: another program has
/// it there, or Windows keeps it, in ranges that can be hundreds wide. A range
/// can be kept from one protocol alone, so they take turns at choosing. What was
/// refused stays bound until the end, so that the system goes on to other
/// numbers. TCP is first, as most of what pages try is TCP: the system chooses a
/// free port, while macOS and Windows can give a named one that another program
/// has on loopback alone.
fn on_one_port<T, U>(
    tcp: impl Fn(u16) -> io::Result<(u16, T)>,
    udp: impl Fn(u16) -> io::Result<(u16, U)>,
) -> (u16, T, U) {
    let (mut refused_tcp, mut refused_udp) = (Vec::new(), Vec::new());
    let mut last = None;
    for attempt in 0..TRIES {
        let error = if attempt % 2 == 0 {
            let (port, chosen) = tcp(0).expect("a TCP port");
            match udp(port) {
                Ok((_, same)) => return (port, chosen, same),
                Err(error) => {
                    refused_tcp.push(chosen);
                    error
                }
            }
        } else {
            let (port, chosen) = udp(0).expect("a UDP port");
            match tcp(port) {
                Ok((_, same)) => return (port, same, chosen),
                Err(error) => {
                    refused_udp.push(chosen);
                    error
                }
            }
        };
        last = Some(error);
    }
    panic!("no port for both TCP and UDP in {TRIES} tries, the last: {last:?}");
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

/// A name server for one domain, which macOS asks once a file in `/etc/resolver`
/// says so (docs/develop/agent-page.md). Without the file nothing is heard, and
/// the scenarios whose control is a lookup fail as opened. Under `.com`, as macOS
/// 26 asks no name server for a top-level domain it does not know.
#[cfg(target_os = "macos")]
pub struct Lookups(Arc<Mutex<Vec<String>>>);

#[cfg(target_os = "macos")]
const DOMAIN: &str = "page-engine.example.com";

#[cfg(target_os = "macos")]
impl Lookups {
    pub fn watch() -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        // The port that file names. Another test in this process has it already.
        static SOCKET: std::sync::OnceLock<UdpSocket> = std::sync::OnceLock::new();
        let socket = SOCKET.get_or_init(|| {
            UdpSocket::bind("127.0.0.1:53535").expect("the test's own name server's port")
        });
        let heard = seen.clone();
        std::thread::spawn(move || {
            let mut packet = [0; 2048];
            while let Ok((read, from)) = socket.recv_from(&mut packet) {
                let packet = &mut packet[..read];
                if let Some(name) = question(packet) {
                    heard.lock().unwrap().push(name);
                }
                // The question sent back as an answer: there is no such name.
                if let [_, _, flags, more, ..] = packet {
                    (*flags, *more) = (0x84 | (*flags & 1), 3);
                    let _ = socket.send_to(packet, from);
                }
            }
        });
        let lookups = Self(seen);
        let asked = (lookups.name("check"), 80);
        let _ = std::net::ToSocketAddrs::to_socket_addrs(&asked);
        if lookups.seen().is_empty() {
            println!("this Mac does not send its lookups of {DOMAIN} here");
        }
        lookups.0.lock().unwrap().clear();
        lookups
    }

    /// A name for a page to leak, of this process alone.
    pub fn name(&self, what: &str) -> String {
        format!("{what}-leak-{}.{DOMAIN}", std::process::id())
    }

    pub fn seen(&self) -> Vec<String> {
        let ours = format!("-{}.{DOMAIN}", std::process::id());
        let mut names: Vec<String> = self.0.lock().unwrap().clone();
        names.retain(|name| name.ends_with(&ours));
        let mut names: Vec<_> = names.iter().map(|name| what_was_looked_up(name)).collect();
        names.sort();
        names.dedup();
        names
    }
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
