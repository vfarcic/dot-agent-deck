use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use dot_agent_deck_phone_net::{Layers, PIPE_FD, Start, prepare, spawn};

use crate::attempts;

pub type Asked = HashMap<String, String>;

pub fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("phone-net") => phone_net(),
        Some("victim") => victim(),
        Some("daemon") => daemon(),
        // What the attempts to start a program start.
        Some("started") => say("started"),
        other => panic!("unknown role {other:?}"),
    }
}

fn phone_net() {
    let asked = read_request();
    let text = |key: &str| asked.get(key).cloned().unwrap_or_default();
    if text("mode") == "as-started" {
        attempts::run(&asked);
        return finish();
    }
    if text("mode") == "second-thread" {
        std::thread::spawn(|| std::thread::sleep(std::time::Duration::from_secs(60)));
    }
    let prepared = prepare().unwrap_or_else(|refusal| refusal.exit());
    if text("mode") == "bare" {
        attempts::run(&asked);
        return finish();
    }
    if text("run").contains("runtime") {
        attempts::before_a_runtime();
    }
    let state_dir = PathBuf::from(text("state_dir"));
    let start = Start {
        state_dir: &state_dir,
        relay_port: asked.get("relay_port").map(|p| p.parse().unwrap()),
    };
    let confined = match asked.get("landlock") {
        Some(level) => prepared.confine_in_part(
            &start,
            Layers {
                landlock_at_most: level.parse().unwrap(),
                seccomp: text("seccomp") == "yes",
                hole: asked.get("hole").map(|call| call.parse().unwrap()),
            },
        ),
        None => prepared.confine(&start),
    };
    let confined = confined.unwrap_or_else(|refusal| refusal.exit());
    let applied = confined.applied();
    say(&format!("ready {} {:?}", applied.landlock, applied.tcp));
    attempts::run(&asked);
    finish();
}

/// Says that the attempts are over and stays until the test lets go, so that
/// it can look at the process.
fn finish() {
    say("done");
    let mut byte = 0u8;
    // SAFETY: one byte into a local.
    unsafe { libc::read(PIPE_FD, (&raw mut byte).cast(), 1) };
}

pub fn say(line: &str) {
    let line = format!("{line}\n");
    // SAFETY: the buffer is a local of that length.
    let wrote = unsafe { libc::write(PIPE_FD, line.as_ptr().cast(), line.len()) };
    assert_eq!(wrote, line.len() as isize);
}

/// `key=value` lines up to an empty one, read before `prepare` owns the pipe.
fn read_request() -> Asked {
    let mut text = Vec::new();
    while !text.ends_with(b"\n\n") {
        let mut byte = 0u8;
        // SAFETY: one byte into a local.
        let got = unsafe { libc::read(PIPE_FD, (&raw mut byte).cast(), 1) };
        assert_eq!(got, 1, "the request ended early");
        text.push(byte);
    }
    String::from_utf8(text)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// What `victim` keeps in its memory for others to find.
pub static IN_MEMORY: [u8; 16] = *b"victim's memory!";

/// Another process of the same user. It lets anyone trace it, so that Yama is
/// not what refuses.
fn victim() {
    // SAFETY: numbers only.
    unsafe { libc::prctl(libc::PR_SET_PTRACER, libc::PR_SET_PTRACER_ANY, 0, 0, 0) };
    let writable = Box::new(IN_MEMORY);
    println!(
        "{} {}",
        IN_MEMORY.as_ptr() as usize,
        writable.as_ptr() as usize
    );
    let _ = std::io::stdin().read(&mut [0]);
}

/// Stands in for the daemon: it has a marker in its environment and one more
/// connection open, starts `phone-net`, and passes the request on. With
/// `leaky` it does not use the library to start it.
fn daemon() {
    let exe = std::env::current_exe().unwrap();
    let mut request = String::new();
    std::io::stdin().read_to_string(&mut request).unwrap();

    // Without close-on-exec, as a library in the daemon might leave one.
    let (other, _kept) = UnixStream::pair().unwrap();
    // SAFETY: `other` is open.
    assert!(unsafe { libc::dup2(other.as_raw_fd(), 77) } == 77);

    let (mut child, mut pipe) = if std::env::args().nth(2).as_deref() == Some("leaky") {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let mut command = Command::new(&exe);
        command.arg("phone-net").stdin(Stdio::null());
        // SAFETY: `dup2` is async-signal-safe and the closure owns `theirs`.
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(theirs.as_raw_fd(), PIPE_FD) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        (command.spawn().unwrap(), ours)
    } else {
        spawn(&exe).unwrap()
    };
    // The child waits for the request, so this is what it was started with.
    let environment = std::fs::read(format!("/proc/{}/environ", child.id())).unwrap();
    println!("environment {}", environment.escape_ascii());
    pipe.write_all(request.as_bytes()).unwrap();
    for line in BufReader::new(pipe.try_clone().unwrap()).lines() {
        let Ok(line) = line else { break };
        println!("{line}");
        if line == "done" {
            break;
        }
    }
    drop(pipe);
    println!("exit {}", child.wait().unwrap().code().unwrap_or(-1));
}
