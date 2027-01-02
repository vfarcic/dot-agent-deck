use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

#[cfg(target_os = "macos")]
use dot_agent_deck_phone_net::Check;
use dot_agent_deck_phone_net::endpoint::Endpoint;
use dot_agent_deck_phone_net::pipe::{Lockdown, Start};
use dot_agent_deck_phone_net::{Confined, FROM_DAEMON, Layers, TO_DAEMON, command, prepare, spawn};

use crate::{attempts, system};

pub type Asked = HashMap<String, String>;

pub fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("phone-net") => phone_net(),
        Some("victim") => victim(),
        #[cfg(target_os = "macos")]
        Some("hearer") => system::hearer(),
        #[cfg(target_os = "macos")]
        Some("observer") => system::observer(),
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
        attempts::run(&asked, None);
        return finish();
    }
    if text("mode") == "second-thread" {
        std::thread::spawn(|| std::thread::sleep(std::time::Duration::from_secs(60)));
    }
    // A call that waits for ever must not hold up a test that tries them all.
    if let Some(seconds) = asked.get("alarm") {
        // SAFETY: a number only.
        unsafe { libc::alarm(seconds.parse().unwrap()) };
    }
    if text("mode") == "swapped" {
        // SAFETY: all three are numbers, and the two pipes are open.
        unsafe {
            libc::dup2(FROM_DAEMON, 60);
            libc::dup2(TO_DAEMON, FROM_DAEMON);
            libc::dup2(60, TO_DAEMON);
        }
    }
    // A process group of the test, so that a signal to it stays there.
    if let Some(group) = asked.get("group") {
        // SAFETY: numbers only.
        assert_eq!(0, unsafe { libc::setpgid(0, group.parse().unwrap()) });
    }
    // SAFETY: the process was started for this. What ran before owns nothing.
    let prepared = unsafe { prepare() }.unwrap_or_else(|refusal| refusal.exit());
    if text("mode") == "bare" {
        // As the real process has, so that its sockets are there to attack.
        let runtime = (text("runtime") != "no").then(|| {
            let runtime = prepared.runtime_without_lockdown();
            runtime.unwrap_or_else(|refusal| refusal.exit())
        });
        attempts::run(&asked, runtime.as_ref());
        return finish();
    }
    if text("mode") == "no-fork" {
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: the value is a local.
        assert_eq!(0, unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &none) });
    }
    #[cfg(target_os = "macos")]
    if let Some(which) = asked.get("give_back") {
        system::give_back(which == "all");
    }
    let state_dir = PathBuf::from(text("state_dir"));
    let wanted = Lockdown {
        state_dir,
        relay_port: asked.get("relay_port").map(|p| p.parse().unwrap()),
    };
    let confined = match layers(&asked) {
        Some(layers) => prepared.confine_in_part(&wanted, layers),
        None => prepared.confine(&wanted),
    };
    let confined = confined.unwrap_or_else(|refusal| refusal.exit());
    let applied = confined.applied();
    say(&format!("ready {} {:?}", applied.landlock, applied.tcp));
    // Kept: the attempts are made by a process that has it.
    let _endpoint = asked.get("endpoint").map(|start| {
        let start = serde_json::from_str(start).unwrap();
        open_and_echo(&confined, &start, asked["echo"].parse().unwrap())
    });
    attempts::run(&asked, Some(confined.runtime()));
    finish();
}

/// Opens the iroh endpoint and sends back what comes, on so many connections.
/// The real process does not carry streams yet.
fn open_and_echo(confined: &Confined, start: &Start, connections: usize) -> Endpoint {
    let endpoint = confined.runtime().block_on(Endpoint::open(confined, start));
    let endpoint = endpoint.unwrap_or_else(|refusal| refusal.exit());
    say("iroh");
    for _ in 0..connections {
        confined.runtime().block_on(echo(&endpoint));
    }
    endpoint
}

/// One connection with one stream, until the other side ends it.
async fn echo(endpoint: &Endpoint) {
    let incoming = endpoint.for_tests().accept().await.unwrap();
    let connection = incoming.await.unwrap();
    let (mut to, mut from) = connection.accept_bi().await.unwrap();
    tokio::io::copy(&mut from, &mut to).await.unwrap();
    to.finish().unwrap();
    connection.closed().await;
    say("echoed");
}

#[cfg(target_os = "linux")]
fn layers(asked: &Asked) -> Option<Layers> {
    Some(Layers {
        landlock_at_most: asked.get("landlock")?.parse().unwrap(),
        seccomp: asked["seccomp"] == "yes",
        hole: asked.get("hole").map(|call| call.parse().unwrap()),
    })
}

#[cfg(target_os = "macos")]
fn layers(asked: &Asked) -> Option<Layers<'_>> {
    Some(Layers {
        rules: asked.get("rules")?,
        explain: |error| say(&format!("explanation {}", error.escape_debug())),
        check: match asked.get("check").map(String::as_str) {
            None => Check::AsAlways,
            Some("no") => Check::LeftOut,
            Some("report") => Check::Reported,
            other => panic!("unknown check {other:?}"),
        },
        sandbox: asked.get("sandbox").is_none_or(|sandbox| sandbox != "no"),
    })
}

/// Says that the attempts are over and stays until the test lets go, so that
/// it can look at the process.
fn finish() {
    say("done");
    let mut byte = 0u8;
    // SAFETY: one byte into a local.
    unsafe { libc::read(FROM_DAEMON, (&raw mut byte).cast(), 1) };
}

pub fn say(line: &str) {
    let line = format!("{line}\n");
    // SAFETY: the buffer is a local of that length.
    let wrote = unsafe { libc::write(TO_DAEMON, line.as_ptr().cast(), line.len()) };
    assert_eq!(wrote, line.len() as isize);
}

/// `key=value` lines up to an empty one, read before `prepare` owns the pipes.
fn read_request() -> Asked {
    let mut text = Vec::new();
    while !text.ends_with(b"\n\n") {
        let mut byte = 0u8;
        // SAFETY: one byte into a local.
        let got = unsafe { libc::read(FROM_DAEMON, (&raw mut byte).cast(), 1) };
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
    #[cfg(target_os = "linux")]
    // SAFETY: numbers only.
    unsafe {
        libc::prctl(libc::PR_SET_PTRACER, libc::PR_SET_PTRACER_ANY, 0, 0, 0)
    };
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
/// `leaky` it also passes its environment on.
fn daemon() {
    let exe = std::env::current_exe().unwrap();
    let mut request = String::new();
    std::io::stdin().read_to_string(&mut request).unwrap();

    // Without close-on-exec, as a library in the daemon might leave one.
    let (other, _kept) = UnixStream::pair().unwrap();
    // SAFETY: `other` is open.
    assert!(unsafe { libc::dup2(other.as_raw_fd(), 77) } == 77);

    let (mut child, mut to_child, from_child) =
        if std::env::args().nth(2).as_deref() == Some("leaky") {
            let (from_daemon, to_child) = std::io::pipe().unwrap();
            let (from_child, to_daemon) = std::io::pipe().unwrap();
            let child = command(&exe, from_daemon.into(), to_daemon.into())
                .envs(std::env::vars_os())
                .spawn();
            (child.unwrap(), to_child, from_child)
        } else {
            let (child, pipe) = spawn(&exe).unwrap();
            (child, pipe.to_child, pipe.from_child)
        };
    // The child waits for the request, so this is what it was started with.
    let environment = system::first_environment(child.id() as i32).unwrap();
    println!("environment {}", environment.escape_ascii());
    to_child.write_all(request.as_bytes()).unwrap();
    for line in BufReader::new(from_child).lines().map_while(Result::ok) {
        println!("{line}");
        if line == "done" {
            break;
        }
    }
    drop(to_child);
    println!("exit {}", child.wait().unwrap().code().unwrap_or(-1));
}
