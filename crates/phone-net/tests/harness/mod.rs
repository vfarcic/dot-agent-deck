//! What the confinement tests of each system have in common: starting the
//! probe, asking it, and waiting for it with a limit.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, PipeWriter, Read, Write};
use std::net::TcpListener;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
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
            let (name, answer) = line.rsplit_once(' ').unwrap();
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

/// A TCP service on this computer that sends back what it gets.
pub fn echo_service(address: &str) -> u16 {
    let listener = TcpListener::bind(address).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut bytes = [0; 64];
                while let Ok(count @ 1..) = stream.read(&mut bytes) {
                    if stream.write_all(&bytes[..count]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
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
