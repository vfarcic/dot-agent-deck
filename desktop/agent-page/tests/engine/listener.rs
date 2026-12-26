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
        let line = line.trim_end_matches(" HTTP/1.1").to_string();
        seen.lock().unwrap().push(line);
    }
    let _ = stream.write_all(
        b"HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
}

/// The names looked up by this process and the engine's. Linux only, where a
/// preloaded library can watch: the other systems do not let one into a web
/// engine, and there a lookup is covered by nothing.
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

    /// The names under `.invalid`, which only a page of ours names.
    pub fn seen(&self) -> Vec<String> {
        let log = std::fs::read_to_string(&self.0).unwrap_or_default();
        let mut names: Vec<String> = log
            .lines()
            .filter(|name| name.ends_with(".invalid"))
            .map(|name| format!("a lookup of {name}"))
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

#[cfg(not(target_os = "linux"))]
pub struct Lookups;

#[cfg(not(target_os = "linux"))]
impl Lookups {
    pub fn watch() -> Self {
        Self
    }

    pub fn seen(&self) -> Vec<String> {
        Vec::new()
    }
}
