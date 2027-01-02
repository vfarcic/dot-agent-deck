//! What the confinement tests of each system have in common: starting the
//! probe, asking it, and waiting for it with a limit.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, PipeReader, PipeWriter, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dot_agent_deck_phone_net::{Pipe, Refusal};

pub const PROBE: &str = env!("CARGO_BIN_EXE_phone-net-probe");
pub const PATIENCE: Duration = Duration::from_secs(40);
pub const EPERM: i32 = libc::EPERM;

/// The answer to an attempt: it worked, or the error number.
pub type Got = Result<(), i32>;

/// Reads with a limit, so that a process that says nothing is a failure.
pub struct Patient<T>(pub T);

impl<T: Read + AsRawFd> Read for Patient<T> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let mut waits = libc::pollfd {
                fd: self.0.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one entry, which is a local.
            match unsafe { libc::poll(&mut waits, 1, left.as_millis() as i32) } {
                0 => panic!("the process said nothing for {PATIENCE:?}"),
                1 => return self.0.read(bytes),
                _ => {
                    // A signal: wait for what is left.
                    let error = std::io::Error::last_os_error();
                    assert_eq!(error.kind(), ErrorKind::Interrupted, "{error}");
                }
            }
        }
    }
}

/// A process of ours that ends with the test.
pub struct Process(pub Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Process {
    /// Waits with a limit, so that a hang is a failure.
    pub fn wait(&mut self) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(start.elapsed() < PATIENCE, "the process did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn lives(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }
}

pub struct Run {
    pub process: Process,
    to_child: PipeWriter,
    pub lines: Vec<String>,
}

impl Run {
    /// Sends the request and reads until `done` or the end.
    pub fn new(process: Process, pipe: Pipe, request: &str) -> Self {
        let Pipe {
            mut to_child,
            from_child,
        } = pipe;
        // The process may have ended already, which its exit code will tell.
        let _ = to_child.write_all(request.as_bytes());
        let mut lines = Vec::new();
        for line in BufReader::new(Patient(from_child)).lines() {
            let Ok(line) = line else { break };
            if line == "done" {
                break;
            }
            lines.push(line);
        }
        Self {
            process,
            to_child,
            lines,
        }
    }

    pub fn answers(&self) -> BTreeMap<String, Got> {
        let mut answers = BTreeMap::new();
        for line in &self.lines {
            if line.starts_with("ready ") {
                continue;
            }
            if line == "started" {
                answers.insert("exec".to_owned(), Ok(()));
                continue;
            }
            // What the probe says beside the answers.
            let Some((name, answer)) = line.rsplit_once(' ') else {
                continue;
            };
            let got = if answer == "ok" {
                Ok(())
            } else {
                Err(answer.parse().unwrap())
            };
            answers.insert(name.to_owned(), got);
        }
        answers
    }

    /// Each of these was tried and worked. An answer that is missing counts
    /// as one that did not.
    pub fn assert_works(&self, names: &[String]) {
        let answers = self.answers();
        for name in names {
            assert_eq!(answers.get(name), Some(&Ok(())), "{name}: {:?}", self.lines);
        }
    }

    pub fn end(mut self) -> ExitStatus {
        drop(self.to_child);
        self.process.wait()
    }
}

/// A TCP service on this computer that sends back what it gets, at one port of
/// each of the addresses. It ends with the value.
pub struct Service {
    pub port: u16,
    stop: Option<PipeWriter>,
    thread: Option<JoinHandle<()>>,
}

impl Service {
    pub fn new(addresses: &[IpAddr]) -> Self {
        // The port that the first gets can be taken at another.
        let bound = (0..50).find_map(|_| {
            let first = TcpListener::bind((addresses[0], 0)).unwrap();
            let port = first.local_addr().unwrap().port();
            let others = addresses[1..].iter().map(|a| TcpListener::bind((*a, port)));
            let others: std::io::Result<Vec<_>> = others.collect();
            Some((
                port,
                std::iter::once(first)
                    .chain(others.ok()?)
                    .collect::<Vec<_>>(),
            ))
        });
        let (port, listeners) = bound.expect("a port that is free at each address");
        for listener in &listeners {
            // A caller that is gone again must not make `accept` wait.
            listener.set_nonblocking(true).unwrap();
        }
        let (stopped, stop) = std::io::pipe().unwrap();
        let thread = std::thread::spawn(move || echo(&listeners, &stopped));
        Self {
            port,
            stop: Some(stop),
            thread: Some(thread),
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        drop(self.stop.take());
        let _ = self.thread.take().unwrap().join();
    }
}

/// How long a caller may take to read its answer, before it is dropped. So
/// long can the end of a `Service` take for each one that reads nothing.
const PATIENCE_OF_ECHO: Duration = Duration::from_millis(500);

/// Until the other end of `stopped` is closed.
fn echo(listeners: &[TcpListener], stopped: &PipeReader) {
    const MOST: usize = 16;
    let mut streams: Vec<TcpStream> = Vec::new();
    loop {
        let all = [stopped.as_raw_fd()]
            .into_iter()
            .chain(listeners.iter().map(AsRawFd::as_raw_fd))
            .chain(streams.iter().map(AsRawFd::as_raw_fd));
        let mut waits: Vec<_> = all
            .map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        // SAFETY: the list and its length.
        unsafe { libc::poll(waits.as_mut_ptr(), waits.len() as _, -1) };
        let ready: Vec<_> = waits.iter().map(|wait| wait.revents != 0).collect();
        if ready[0] {
            return;
        }
        let mut of_streams = ready[1 + listeners.len()..].iter();
        streams.retain_mut(|stream| {
            let mut bytes = [0; 64];
            !of_streams.next().unwrap()
                || matches!(stream.read(&mut bytes), Ok(count @ 1..)
                    if stream.write_all(&bytes[..count]).is_ok())
        });
        for (listener, _) in listeners
            .iter()
            .zip(&ready[1..])
            .filter(|(_, ready)| **ready)
        {
            if let Ok((stream, _)) = listener.accept()
                && streams.len() < MOST
                // macOS hands the listener's setting on.
                && stream.set_nonblocking(false).is_ok()
                && stream.set_write_timeout(Some(PATIENCE_OF_ECHO)).is_ok()
            {
                streams.push(stream);
            }
        }
    }
}

/// What the daemon sends for an iroh endpoint at 127.0.0.1, or for one with a
/// relay at this port there.
#[allow(dead_code, reason = "one of the tests that share this has its own")]
pub fn start_frame(relay: Option<u16>) -> String {
    use dot_agent_deck_phone_net::pipe::{Admit, Key, Network, Relay, Start};
    let network = match relay {
        Some(port) => Network::Relay {
            relays: vec![Relay {
                url: format!("http://127.0.0.1:{port}"),
                addresses: vec![],
            }],
            local: vec![],
        },
        None => {
            let free = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            Network::Direct {
                listen: vec![free.local_addr().unwrap()],
            }
        }
    };
    let start = Start {
        key: Key::new([7; 32]),
        network,
        admit: Admit::default(),
    };
    serde_json::to_string(&start).unwrap()
}

pub fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

pub fn listing(dir: &Path) -> Vec<(PathBuf, Option<String>)> {
    let mut all = Vec::new();
    for part in ["home", "state"] {
        for entry in std::fs::read_dir(dir.join(part)).unwrap() {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).ok();
            all.push((path, text));
        }
    }
    all.sort();
    all
}

/// Runs the stand-in for the daemon, which has `MARKER` in its environment.
pub fn through_daemon(how: &str, request: &str) -> Vec<String> {
    let child = Command::new(PROBE)
        .args(["daemon", how])
        .env("MARKER", "only-the-daemon-knows")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut daemon = Process(child);
    let mut input = daemon.0.stdin.take().unwrap();
    input.write_all(request.as_bytes()).unwrap();
    drop(input);
    let output = daemon.0.stdout.take().unwrap();
    let lines = BufReader::new(Patient(output))
        .lines()
        .map(Result::unwrap)
        .collect();
    daemon.wait();
    lines
}

pub fn assert_refused(run: Run, refusal: Refusal, what: &str) {
    assert_eq!(run.lines, [""; 0], "{what}");
    let status = run.end();
    assert_eq!(
        status.code().and_then(Refusal::from_exit_code),
        Some(refusal),
        "{what}: {status}"
    );
}

/// Scenario: A caller sends to the echo service and reads none of the answers,
/// until the service cannot write any more. The service still ends when its
/// test does.
#[test]
fn a_caller_that_reads_nothing_does_not_hold_up_the_end() {
    let here = IpAddr::from([127, 0, 0, 1]);
    let service = Service::new(&[here]);
    let mut caller = TcpStream::connect((here, service.port)).unwrap();
    caller
        .set_write_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    // Both directions are full when the caller cannot write either.
    let start = Instant::now();
    while caller.write_all(&[0; 4096]).is_ok() {
        assert!(start.elapsed() < PATIENCE, "the service took everything");
    }
    let (ended, end) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(service);
        let _ = ended.send(());
    });
    assert_eq!(end.recv_timeout(Duration::from_secs(10)), Ok(()));
}
