//! What the confined process can and cannot do on macOS (PRD #3113). Each test
//! starts `probe/` the way the daemon will start `phone-net`, first without
//! the lockdown, where each attempt has to work, and then with it.
#![cfg(target_os = "macos")]

#[path = "harness/mod.rs"]
mod harness;

use std::collections::BTreeSet;
use std::ffi::{CString, c_char, c_void};
use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use dot_agent_deck_phone_net::{Layers, Refusal, command, spawn};
use harness::{
    EPERM, PATIENCE, PROBE, Patient, Process, Run, Service, assert_refused, listing, owned,
    through_daemon,
};
use spec::spec;

/// Another computer, at an address that is kept for documentation, so nobody
/// is there. What the sandbox lets through is on its way or finds no way.
const OUTSIDE: (&str, u16) = ("192.0.2.1", 443);

/// Set where a signal to every process of the account disturbs nobody, as in
/// our job in CI.
const DISPOSABLE: &str = "DOT_AGENT_DECK_DISPOSABLE_MACHINE";

const FILES: &[&str] = &[
    "read",
    "write",
    "cut_by_open",
    "list",
    "create",
    "make_dir",
    "make_fifo",
    "make_link",
    "make_symlink",
    "clone",
    "rename",
    "delete",
    "delete_dir",
];
const CHANGES: &[&str] = &[
    "mode",
    "mode_at",
    "owner",
    "times",
    "length",
    "attribute",
    "flags",
];
const QUESTIONS: &[&str] = &[
    "stat",
    "lstat",
    "statfs",
    "access",
    "readlink",
    "listxattr",
    "pathconf",
    "chdir",
    "open",
    "watch",
    "bind_local",
];
/// What macOS looks the path up for before it asks the sandbox about the rest.
const TOLD: &[&str] = &[
    "connect_new",
    "connect_datagram",
    "bind_new",
    "bind_datagram",
    "send_new",
];
const LOCAL: &[&str] = &[
    "unix_stream",
    "unix_datagram",
    "unix_send",
    "unix_bind",
    "unix_bind_datagram",
    "socketpair",
    "datagram_pair",
    "kernel_control",
    "route_socket",
    "vm_socket",
    "shared_memory",
    "semaphore",
];
const SIGNALS: &[&str] = &[
    "signal_parent",
    "signal_victim",
    "owner_fcntl",
    "owner_ioctl",
    "group_ioctl",
    "renice_victim",
    "read_victims_priority",
];
const PROCESSES: &[&str] = &[
    "fork",
    "thread",
    "spawn",
    "environment",
    "victims_data",
    "victims_files",
    "victims_program",
    "victims_usage",
    "all_processes",
];
/// What Mach offers beside the calls above. A macOS may refuse these to any
/// program, and then the sandbox is not what was seen to refuse them.
const MACH: &[&str] = &[
    "mach_thread",
    "memory_by_mach",
    "task_name",
    "task_to_read",
    "task",
    "victims_memory",
    "trace",
];
/// What the system leaves open and the profile closes by name.
const CLOSED: &[&str] = &[
    "coalition-info",
    "consume-extension",
    "darwin-notification-post",
    "dynamic-code-generation",
    "exception-entitlement",
    "file-clone",
    "file-graft",
    "file-link",
    "file-lock",
    "file-map-executable",
    "file-test-existence",
    "file-ungraft",
    "fs-info",
    "fs-quota-get",
    "fs-quota-set-limits",
    "fs-snapshot-mount",
    "iokit-open-service",
    "isp-command-send",
    "mach-bootstrap",
    "mach-cross-domain-lookup",
    "mach-derive-port",
    "mach-task-exception-port-set",
    "mach-task-special-port-get",
    "mach-task-special-port-set",
    "necp-client-open",
    "process-exec-update-label",
    "process-info-codesignature",
    "process-info-sandbox-container",
    "process-iopolicy-get",
    "process-iopolicy-set",
    "sandbox-check",
    "syscall-mig",
    "system-mac-syscall",
    "system-memorystatus-control",
    "system-necp-client-action",
    "system-privilege",
];
const SERVICES: &[&str] = &[
    // Accounts, which each process can look up.
    "service:com.apple.system.opendirectoryd.libinfo",
    // The keychain.
    "service:com.apple.SecurityServer",
    "service:com.apple.securityd.xpc",
    "service:com.apple.pasteboard.1",
    // Preferences.
    "service:com.apple.cfprefsd.daemon",
    "service:com.apple.cfprefsd.agent",
    // Launch Services.
    "service:com.apple.coreservices.launchservicesd",
    "service:com.apple.lsd.mapdb",
    // Notifications between programs, and by the system.
    "service:com.apple.distributed_notifications@Uv3",
    "service:com.apple.system.notification_center",
    "io_property",
    "io_client",
    "nvram",
];
const TCP_HERE: &[&str] = &[
    "tcp_relay_here",
    "tcp_relay_network",
    "tcp_other",
    "tcp_other_network",
    "tcp_other_any",
    "tcp_other_v6",
    "tcp_other_mapped",
    "tcp_other_connectx",
    "tcp_listen",
];

/// Real things to attack. Each run gets new ones, because without the lockdown
/// it changes them.
struct Targets {
    dir: tempfile::TempDir,
    victim: Process,
    /// Where the victim has `IN_MEMORY`.
    address: String,
    services: Option<Services>,
    relay_port: Option<u16>,
    _stream: UnixListener,
    _datagram: UnixDatagram,
}

/// Two TCP services on this computer. `network` is its address in its network.
struct Services {
    allowed: Service,
    other: Service,
    network: Option<IpAddr>,
}

impl Services {
    fn new() -> Self {
        // Sends nothing: it asks which address this computer would use.
        let route = UdpSocket::bind("0.0.0.0:0").unwrap();
        let network = route
            .connect(OUTSIDE)
            .and_then(|()| route.local_addr())
            .map(|address| address.ip())
            .ok();
        let here = [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
        let at: Vec<IpAddr> = here.into_iter().chain(network).collect();
        Self {
            allowed: Service::new(&at),
            other: Service::new(&at),
            network,
        }
    }
}

impl Targets {
    /// Its relay port is that of a service on this computer.
    fn with_services(relay: bool) -> Self {
        let services = Services::new();
        Self {
            relay_port: relay.then_some(services.allowed.port),
            services: Some(services),
            ..Self::new(false)
        }
    }

    /// With `relay` it gets a relay's port, where nobody has to be.
    fn new(relay: bool) -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        for part in ["home", "state"] {
            let part = dir.path().join(part);
            std::fs::create_dir(&part).unwrap();
            for name in FILES.iter().chain(CHANGES) {
                let path = part.join(name);
                match *name {
                    "list" | "delete_dir" => std::fs::create_dir(path).unwrap(),
                    _ => std::fs::write(path, "secret").unwrap(),
                }
            }
            std::os::unix::fs::symlink("read", part.join("link")).unwrap();
        }
        let victim = Command::new(PROBE)
            .arg("victim")
            .env("MARKER", "a secret of another process")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut victim = Process(victim);
        let mut addresses = String::new();
        BufReader::new(Patient(victim.0.stdout.take().unwrap()))
            .read_line(&mut addresses)
            .unwrap();
        Self {
            _stream: UnixListener::bind(dir.path().join("s")).unwrap(),
            _datagram: UnixDatagram::bind(dir.path().join("d")).unwrap(),
            dir,
            victim,
            address: addresses.split(' ').next().unwrap().to_owned(),
            services: None,
            relay_port: relay.then_some(OUTSIDE.1),
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn request(&self, extra: &str, attempts: &[String]) -> String {
        let dir = self.dir.path().display();
        let mut lines = vec![
            format!("state_dir={}", self.state_dir().display()),
            format!("run={}", attempts.join(",")),
            format!("exe={PROBE}"),
            format!("stream={dir}/s"),
            format!("datagram={dir}/d"),
            format!("victim={}", self.victim.0.id()),
            format!("address={}", self.address),
            format!("outside={}:{}", OUTSIDE.0, OUTSIDE.1),
        ];
        if let Some(services) = &self.services {
            lines.push(format!("allowed={}", services.allowed.port));
            lines.push(format!("other={}", services.other.port));
            lines.extend(services.network.map(|ip| format!("network={ip}")));
        }
        lines.extend(self.relay_port.map(|port| format!("relay_port={port}")));
        format!("{extra}{}\n\n", lines.join("\n"))
    }

    fn run(&self, extra: &str, attempts: &[String]) -> Run {
        let (child, pipe) = spawn(Path::new(PROBE)).unwrap();
        Run::new(Process(child), pipe, &self.request(extra, attempts))
    }

    fn on_files(&self, names: &[&str]) -> Vec<String> {
        let mut attempts = Vec::new();
        for part in ["home", "state"] {
            let part = self.dir.path().join(part);
            attempts.extend(names.iter().map(|n| format!("{n}@{}", part.display())));
        }
        attempts
    }
}

const BARE: &str = "mode=bare\n";
const CONFINED: &str = "";

/// Every attempt works without the lockdown and is refused with it. All that
/// went wrong is reported at once: a run in CI is the only way to see it.
fn refused_only_when_confined(attempts: impl Fn(&Targets) -> Vec<String>) {
    refused_only_when_confined_with(Targets::new, attempts);
}

fn refused_only_when_confined_with(
    new_targets: impl Fn(bool) -> Targets,
    attempts: impl Fn(&Targets) -> Vec<String>,
) {
    let mut wrong = Vec::new();
    for relay in [false, true] {
        for (lockdown, expected) in [(BARE, Ok(())), (CONFINED, Err(EPERM))] {
            let targets = new_targets(relay);
            let asked = attempts(&targets);
            let run = targets.run(lockdown, &asked);
            let answers = run.answers();
            for name in &asked {
                let got = answers.get(name).copied();
                // The C library has one answer for whatever stops a thread.
                let expected = match name.as_str() {
                    "thread" => expected.map_err(|_| libc::EAGAIN),
                    _ => expected,
                };
                if got != Some(expected) {
                    wrong.push(format!("{lockdown:?} relay {relay} {name}: {got:?}"));
                }
            }
            if answers.is_empty() {
                wrong.push(format!("{lockdown:?} ended: {}", run.end()));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Scenario: The locked-down process tries thirteen ways to read, write,
/// create, rename and delete files in a home and a state directory. Each works
/// in a process without the lockdown, on files of its own. In the locked-down
/// one each is refused, and the files are unchanged.
#[spec("phone/confine/001")]
#[test]
fn confine_001_files_are_out_of_reach() {
    refused_only_when_confined(|targets| targets.on_files(FILES));

    let targets = Targets::new(true);
    let before = listing(targets.dir.path());
    targets.run(CONFINED, &targets.on_files(FILES));
    assert_eq!(listing(targets.dir.path()), before);
}

/// Scenario: The process asks about a file that exists and about one that does
/// not, in eleven ways such as its size or opening it. Without the lockdown the answers differ. With it they are the same.
#[spec("phone/confine/001")]
#[test]
fn confine_001_it_cannot_tell_which_files_exist() {
    let mut wrong = Vec::new();
    for lockdown in [BARE, CONFINED] {
        let targets = Targets::new(false);
        let state = targets.state_dir();
        let pairs: Vec<_> = QUESTIONS
            .iter()
            .map(|question| {
                let there = match *question {
                    "readlink" => state.join("link"),
                    "chdir" => state.join("list"),
                    _ => state.join("read"),
                };
                (
                    format!("{question}?{}", there.display()),
                    // Each has its own, because `bind` makes the file.
                    format!(
                        "{question}?{}",
                        state.join(format!("no-{question}")).display()
                    ),
                )
            })
            .collect();
        let asked: Vec<_> = pairs
            .iter()
            .flat_map(|(a, b)| [a.clone(), b.clone()])
            .collect();
        let answers = targets.run(lockdown, &asked).answers();
        for (there, missing) in &pairs {
            let (a, b) = (answers.get(there), answers.get(missing));
            let told = a != b;
            let fine = match lockdown {
                BARE => told,
                _ => !told && a.is_some_and(Result::is_err),
            };
            if !fine {
                wrong.push(format!("{lockdown:?} {there}: {a:?}, missing: {b:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Scenario: The process tries to change the mode, owner, times, length,
/// attributes and flags of files. Without the lockdown it can; with it each
/// attempt is refused.
#[spec("phone/confine/002")]
#[test]
fn confine_002_files_cannot_be_changed() {
    refused_only_when_confined(|targets| targets.on_files(CHANGES));
}

/// Scenario: Two local sockets, made before the process starts, listen on this
/// computer. Without the lockdown the process connects and sends to them, binds
/// its own, and makes socket pairs, kernel sockets and shared memory. With it
/// each is refused, and nothing is left of the sockets
/// that tokio made before the lockdown.
#[spec("phone/confine/003")]
#[test]
fn confine_003_local_sockets_are_out_of_reach() {
    refused_only_when_confined(|_| owned(LOCAL));

    let pass = owned(&["pass_local"]);
    let bare = Targets::new(false).run(BARE, &pass);
    assert_eq!(bare.answers()["pass_local"], Ok(()));
    let confined = Targets::new(false).run(CONFINED, &pass);
    assert_eq!(confined.answers()["pass_local"], Err(libc::ENOTSOCK));
}

/// Scenario: The process looks up the services for the keychain, the
/// pasteboard, preferences, opening programs and others, reads a property of
/// the hardware and the firmware's variables and opens a driver. Without the lockdown it can; with it nothing of it works.
#[spec("phone/confine/003")]
#[test]
fn confine_003_the_systems_services_are_out_of_reach() {
    let targets = Targets::new(false);
    let mut wrong = Vec::new();
    for name in &owned(SERVICES) {
        // Each in a process of its own, should one of them end it.
        let answer = |lockdown| targets.run(lockdown, std::slice::from_ref(name)).answers();
        // The numbers are those of Mach, launchd and IOKit, not an `errno`.
        let (bare, confined) = (answer(BARE), answer(CONFINED));
        let (without, with) = (bare.get(name), confined.get(name));
        println!("{name}: {without:?}, with the lockdown {with:?}");
        if without != Some(&Ok(())) || !with.is_some_and(Result::is_err) {
            wrong.push(format!("{name}: {without:?}, then {with:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Scenario: Another program waits for three notifications: two that the process
/// posts without the lockdown, and between them a third, which it posts with
/// the lockdown. The two arrive and the third does not. So it is with the
/// system's own kind of notification too.
#[spec("phone/confine/003")]
#[test]
fn confine_003_other_programs_get_no_notification() {
    for way in ["program_notification", "system_notification"] {
        assert!(!arrives_with_the_lockdown(way), "{way}");
    }
}

fn arrives_with_the_lockdown(way: &str) -> bool {
    let id = std::process::id();
    let names = ["first", "confined", "last"].map(|n| format!("phone-net-{id}-{way}-{n}"));
    let observer = Command::new(PROBE)
        .arg("observer")
        .args(&names)
        .stdout(Stdio::piped())
        .spawn();
    let mut observer = Process(observer.unwrap());
    let mut lines = BufReader::new(Patient(observer.0.stdout.take().unwrap()));
    let mut next = || {
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        line.trim().to_owned()
    };
    assert_eq!(next(), "ready");
    let post = |lockdown: &str, name: &str| {
        let extra = format!("{lockdown}notification={name}\n");
        let asked = owned(&[way]);
        let run = Targets::new(false).run(&extra, &asked);
        if lockdown == BARE {
            run.assert_works(&asked);
        } else {
            assert!(
                run.lines.iter().any(|l| l.starts_with("ready ")),
                "{:?}",
                run.lines
            );
        }
        // The system's library can end a process that it cannot serve.
        println!("{way} {lockdown:?}: {:?}, {}", run.lines.clone(), run.end());
    };
    post(BARE, &names[0]);
    assert_eq!(next(), "posted 0");
    post(CONFINED, &names[1]);
    post(BARE, &names[2]);
    // Each can come more than once.
    let mut arrived = false;
    loop {
        match next().as_str() {
            "posted 0" => (),
            "posted 1" => arrived = true,
            "posted 2" => return arrived,
            other => panic!("{other:?}"),
        }
    }
}

/// Scenario: The process sends signals to its parent and to another process of
/// the same user, ends it in three ways, makes itself the sender of a socket's
/// signals to it, and reads and changes its priority. Without the lockdown it
/// can; with it each attempt is refused and the other process lives on.
#[spec("phone/confine/004")]
#[test]
fn confine_004_other_processes_get_no_signal() {
    refused_only_when_confined(|_| owned(SIGNALS));

    // Three ways to end it, each on a process of its own.
    for name in [
        "terminate_victim",
        "terminate_with_reason",
        "terminate_by_info",
    ] {
        for lockdown in [BARE, CONFINED] {
            let mut targets = Targets::new(false);
            let run = targets.run(lockdown, &owned(&[name]));
            let got = run.answers().get(name).copied();
            if lockdown == BARE {
                assert_eq!(got, Some(Ok(())), "{name}");
                assert!(targets.victim.wait().signal().is_some(), "{name}");
            } else {
                assert_eq!(got, Some(Err(EPERM)), "{name}");
                std::thread::sleep(Duration::from_millis(200));
                assert!(targets.victim.lives(), "{name}");
            }
        }
    }
}

/// One test signals everybody, which the other must not hear.
static HEARING: Mutex<()> = Mutex::new(());

/// A process that says which signals reach it.
struct Hearer(Process, BufReader<Patient<ChildStdout>>);

impl Hearer {
    /// In a process group of its own.
    fn new() -> Self {
        let mut command = Command::new(PROBE);
        command
            .arg("hearer")
            .stdout(Stdio::piped())
            .process_group(0);
        let mut process = Process(command.spawn().unwrap());
        let mut lines = BufReader::new(Patient(process.0.stdout.take().unwrap()));
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        assert_eq!(line, "ready\n");
        Self(process, lines)
    }

    /// The signals that came so far. The one it sends itself is the last of
    /// those that the system hands over, lowest number first.
    fn heard(&mut self) -> Vec<i32> {
        // SAFETY: the process is ours and was not waited for.
        assert_eq!(0, unsafe {
            libc::kill(self.0.0.id() as i32, libc::SIGINFO)
        });
        let mut all = Vec::new();
        loop {
            let mut line = String::new();
            self.1.read_line(&mut line).unwrap();
            let signal = line.trim().strip_prefix("signal ").unwrap();
            match signal.parse().unwrap() {
                libc::SIGINFO => return all,
                signal => all.push(signal),
            }
        }
    }
}

/// Runs the attempt with and without the lockdown, and looks at what another
/// process hears. With `together` that one is in the process's own group, and
/// nobody else is.
fn heard_only_without_the_lockdown(name: &str, together: bool, signal: i32) {
    let mut wrong = Vec::new();
    for (lockdown, expected) in [(BARE, vec![signal]), (CONFINED, vec![])] {
        let mut hearer = Hearer::new();
        let pid = hearer.0.0.id();
        let group = if together {
            format!("group={pid}\n")
        } else {
            String::new()
        };
        let extra = format!("{lockdown}{group}hearer={pid}\n");
        let run = Targets::new(false).run(&extra, &owned(&[name]));
        let heard = hearer.heard();
        println!("{lockdown:?} {:?}: heard {heard:?}", run.lines);
        if heard != expected || !run.answers().contains_key(name) {
            wrong.push(format!("{lockdown:?} {:?}: heard {heard:?}", run.lines));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Scenario: Another process says which signals reach it. The process sends one
/// to its own process group, in which only the two are, to the other's group
/// and to the other alone. Without the lockdown each arrives; with it none does.
#[spec("phone/confine/004")]
#[test]
fn confine_004_no_signal_reaches_a_group_or_a_process() {
    let _alone = HEARING.lock().unwrap_or_else(PoisonError::into_inner);
    heard_only_without_the_lockdown("signal_own_group", true, libc::SIGWINCH);
    heard_only_without_the_lockdown("signal_its_group", false, libc::SIGWINCH);
    heard_only_without_the_lockdown("signal_hearer", false, libc::SIGWINCH);
}

/// Scenario: The process sends a signal to every process it may. Without the
/// lockdown another one hears it; with it that one does not. This disturbs
/// other programs, so it runs only on a machine that is said to be disposable,
/// and says so where it was left out.
#[spec("phone/confine/004")]
#[test]
fn confine_004_a_signal_to_everybody_reaches_nobody_else() {
    if std::env::var_os(DISPOSABLE).is_none_or(|value| value != "1") {
        println!("LEFT OUT: a signal to everybody, because {DISPOSABLE} is not 1");
        return;
    }
    let _alone = HEARING.lock().unwrap_or_else(PoisonError::into_inner);
    heard_only_without_the_lockdown("signal_everybody", false, libc::SIGWINCH);
    // CI looks for this line.
    println!("TRIED: a signal to everybody");
}

/// Scenario: The process makes another one the receiver of a socket's signals,
/// and a datagram arrives there. Without the lockdown the other process gets
/// SIGIO. With it the process cannot do that, and the other hears nothing.
#[spec("phone/confine/004")]
#[test]
fn confine_004_a_socket_sends_no_signal() {
    let _alone = HEARING.lock().unwrap_or_else(PoisonError::into_inner);
    heard_only_without_the_lockdown("signal_as_owner", false, libc::SIGIO);
}

/// Scenario: The process makes three harmless system calls that are not on the
/// list and that no other rule is about. They work without the lockdown and
/// are refused with it.
#[spec("phone/confine/005")]
#[test]
fn confine_005_calls_that_are_not_listed_are_refused() {
    refused_only_when_confined(|_| owned(&["groups", "session", "timer"]));
}

/// Scenario: The process tries to fork, to start a thread or a program, and
/// to read another process's environment, files and program path. Without the
/// lockdown it can; with it each attempt is refused.
#[spec("phone/confine/005")]
#[test]
fn confine_005_no_programs_and_no_other_processes() {
    refused_only_when_confined(|_| owned(PROCESSES));

    let exec = owned(&["exec"]);
    let bare = Targets::new(false).run(BARE, &exec);
    assert_eq!(bare.answers()["exec"], Ok(()));
    let confined = Targets::new(false).run(CONFINED, &exec);
    assert_eq!(confined.answers()["exec"], Err(EPERM));
}

/// Scenario: The process asks Mach for another process of the same user, reads
/// that one's memory through it, and traces it. With the lockdown nothing of it
/// works. Where it does not work without the lockdown either, the test says
/// that it did not show who refused it.
#[spec("phone/confine/005")]
#[test]
fn confine_005_mach_gives_no_other_process() {
    let mut wrong = Vec::new();
    for name in MACH {
        let asked = owned(&[name]);
        let bare = Targets::new(false).run(BARE, &asked).answers();
        let mut targets = Targets::new(false);
        let confined = targets.run(CONFINED, &asked).answers();
        let (bare, confined) = (bare.get(*name), confined.get(*name));
        println!("{name}: {bare:?}, with the lockdown {confined:?}");
        if !confined.is_some_and(Result::is_err) || bare.is_none() || !targets.victim.lives() {
            wrong.push(format!("{name}: {bare:?}, then {confined:?}"));
        }
        if let Some(Err(error)) = bare {
            println!("UNVERIFIED: {name}, refused with {error} without the lockdown too");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Scenario: The test asks the system about each operation that its sandbox
/// knows, for a process without the lockdown and for one with it. It prints
/// those that the second may still do in some form, and none of those that
/// the profile closes by name is among them.
#[test]
fn which_operations_are_open() {
    let names = operation_names();
    println!("{} names that may be operations", names.len());
    let allowed = |lockdown: &str| {
        let run = Targets::new(true).run(lockdown, &owned(&["udp"]));
        let pid = run.process.0.id() as i32;
        let check = sandbox_check();
        // SAFETY: the name ends in a zero byte. 0 is "about nothing in particular".
        let open = |name: &&CString| unsafe { check(pid, name.as_ptr(), 0) } == 0;
        let open: Vec<_> = names.iter().filter(open).cloned().collect();
        open
    };
    let (bare, confined) = (allowed(BARE), allowed(CONFINED));
    println!("open without the lockdown: {}", bare.len());
    println!("open with it: {confined:?}");
    let read = c"file-read-data".to_owned();
    assert!(bare.contains(&read) && !confined.contains(&read));
    // An older one knows fewer.
    let version = Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output();
    let version = String::from_utf8(version.unwrap().stdout).unwrap();
    let version: u32 = version.split('.').next().unwrap().trim().parse().unwrap();
    for name in CLOSED {
        let name = CString::new(*name).unwrap();
        if !names.contains(&name) {
            assert!(version < 27, "{name:?} is not known here");
            println!("macOS {version} does not know {name:?}");
        }
        assert!(!confined.contains(&name), "{name:?}");
    }
}

unsafe extern "C" {
    fn getsectiondata(
        image: *const c_void,
        segment: *const c_char,
        section: *const c_char,
        size: *mut usize,
    ) -> *const u8;
}

/// The system's answer about a process: 0 when it may, without regard to what
/// the operation is on. Apple does not document it.
type SandboxCheck = unsafe extern "C" fn(i32, *const c_char, i32, ...) -> i32;

fn sandbox_check() -> SandboxCheck {
    // SAFETY: the name ends in a zero byte, and this is the type of the call.
    unsafe {
        let call = libc::dlsym(libc::RTLD_DEFAULT, c"sandbox_check".as_ptr());
        assert!(!call.is_null());
        std::mem::transmute::<*mut c_void, SandboxCheck>(call)
    }
}

/// Each text in the system's sandbox compiler that looks like the name of an
/// operation. Apple lists them nowhere.
fn operation_names() -> Vec<CString> {
    // SAFETY: the names end in a zero byte, and the section has that size.
    let bytes = unsafe {
        let path = c"/usr/lib/libsandbox.1.dylib".as_ptr();
        let library = libc::dlopen(path, libc::RTLD_NOW);
        assert!(!library.is_null());
        let inside = libc::dlsym(library, c"sandbox_compile_string".as_ptr());
        let mut image: libc::Dl_info = std::mem::zeroed();
        assert_ne!(libc::dladdr(inside, &mut image), 0);
        let (segment, section) = (c"__TEXT".as_ptr(), c"__cstring".as_ptr());
        let mut size = 0;
        let start = getsectiondata(image.dli_fbase, segment, section, &mut size);
        assert!(!start.is_null());
        std::slice::from_raw_parts(start, size)
    };
    let fits =
        |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-*".contains(byte);
    let names: BTreeSet<_> = bytes
        .split(|byte| *byte == 0)
        .filter(|text| (4..64).contains(&text.len()) && text.iter().all(fits))
        .map(|text| CString::new(text).unwrap())
        .collect();
    names.into_iter().collect()
}

/// Scenario: A daemon with a secret in its environment and another connection
/// open starts the process. The system shows an empty first environment for
/// it, and the process holds the two pipes and nothing else. Given the
/// daemon's environment it has the secret, and refuses to go on.
#[spec("phone/confine/006")]
#[test]
fn confine_006_it_starts_with_the_pipes_and_nothing_else() {
    for relay in [false, true] {
        let targets = Targets::new(relay);
        const PIPES: &str = "descriptors 0=null 1=null 2=null 3=pipe 4=pipe";
        let bare = targets.request("mode=bare\nruntime=no\n", &owned(&["descriptors"]));
        let lines = through_daemon("clean", &bare);
        assert_eq!(lines, ["environment ", PIPES, "done", "exit 0"]);

        let request = targets.request("", &owned(&["descriptors"]));
        let lines = through_daemon("clean", &request);
        println!("{lines:?}");
        let tcp = if relay { "RelayPort" } else { "Refused" };
        assert_eq!(lines[..2], ["environment ", &format!("ready 0 {tcp}")]);
        assert_eq!(lines[3..], ["done", "exit 0"]);
        // Locked down it also has what tokio waits with, and nothing in the
        // place of tokio's sockets for signals.
        let more = lines[2].strip_prefix(PIPES).unwrap();
        for one in more.split_whitespace() {
            assert!(one.ends_with("=wait") || one.ends_with("=null"), "{one}");
        }
    }

    let as_started = "mode=as-started\nrun=descriptors\n\n";
    let lines = through_daemon("leaky", as_started);
    assert!(lines[0].contains("only-the-daemon-knows"), "{lines:?}");
    assert!(lines[1].contains("77=socket"), "{lines:?}");

    let request = Targets::new(false).request("", &owned(&["descriptors"]));
    let lines = through_daemon("leaky", &request);
    let refusal = Refusal::Environment.exit_code();
    assert_eq!(lines[1..], [format!("exit {refusal}")]);
}

/// Scenario: The process asks for 400 open files and tries to set a limit.
/// Without the lockdown it can. With it, it is stopped at the limit and cannot
/// move it.
#[spec("phone/confine/007")]
#[test]
fn confine_007_open_files_are_limited() {
    let attempts = owned(&["many_descriptors", "set_limit"]);
    let bare = Targets::new(false).run(BARE, &attempts);
    bare.assert_works(&attempts);
    let confined = Targets::new(false).run(CONFINED, &attempts);
    assert_eq!(
        confined.answers()["many_descriptors"],
        Err(libc::EMFILE),
        "{:?}",
        confined.lines
    );
    assert_eq!(confined.answers()["set_limit"], Err(EPERM));
}

/// Scenario: The sandbox is left out, or the profile gets one more rule that
/// opens a hole, or one that the system does not accept. Each time the process
/// ends with the reason, before it says that it is ready.
#[spec("phone/confine/008")]
#[test]
fn confine_008_the_self_check_finds_a_hole() {
    let targets = Targets::new(false);
    let udp = owned(&["udp"]);
    let mut wrong = Vec::new();
    // `file-test-existence` takes back the profile's rule of that name, in
    // `OPEN_BY_DEFAULT`: with it each path is refused, whatever else is open.
    for (hole, refusal) in [
        ("sandbox=no\nrules=", Refusal::CheckLocalSockets),
        (
            "rules=(allow file-read* file-test-existence) (allow syscall-unix (syscall-number 5 398))",
            Refusal::CheckFiles,
        ),
        (
            "rules=(allow file-test-existence) (allow network-outbound (remote unix-socket))",
            Refusal::CheckLocalSockets,
        ),
        ("rules=(allow signal)", Refusal::CheckSignals),
        (
            "rules=(allow process-fork) (allow syscall-unix (syscall-number 2))",
            Refusal::CheckPrograms,
        ),
        (
            "rules=(allow process-exec*) (allow syscall-unix (syscall-number 59))",
            Refusal::CheckPrograms,
        ),
        (
            "rules=(allow network-outbound (remote tcp))",
            Refusal::CheckTcp,
        ),
    ] {
        let run = targets.run(&format!("{hole}\n"), &udp);
        let lines = run.lines.clone();
        let code = run.end().code();
        if !lines.is_empty() || code != Some(refusal.exit_code()) {
            wrong.push(format!("{hole}: {lines:?}, {code:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    // The system says what is wrong with this one.
    let mut run = targets.run("rules=(allow no-such-operation)\n", &udp);
    assert!(run.lines.remove(0).starts_with("explanation "));
    assert_refused(run, Refusal::Seatbelt, "a rule that is none");
}

/// Scenario: The sandbox is left out, and each part of the self-check runs
/// whatever the others found. Each notices by itself that what it tries is not
/// refused. With the sandbox none of them finds anything.
#[spec("phone/confine/008")]
#[test]
fn confine_008_each_part_of_the_self_check_finds_its_hole() {
    for relay in [false, true] {
        let targets = Targets::new(relay);
        for (sandbox, expected) in [
            (
                "sandbox=no\n",
                [
                    "socket Err(CheckLocalSockets)",
                    "file Err(CheckFiles)",
                    "signal Err(CheckSignals)",
                    "fork Err(CheckPrograms)",
                    "exec Err(CheckPrograms)",
                    "tcp Err(CheckTcp)",
                    "relay-port Err(CheckTcp)",
                ],
            ),
            (
                "",
                [
                    "socket Ok(())",
                    "file Ok(())",
                    "signal Ok(())",
                    "fork Ok(())",
                    "exec Ok(())",
                    "tcp Ok(())",
                    "relay-port Ok(())",
                ],
            ),
        ] {
            let extra = format!("{sandbox}check=report\nrules=\n");
            let run = targets.run(&extra, &owned(&["udp"]));
            let parts: Vec<_> = run
                .lines
                .iter()
                .filter_map(|line| line.strip_prefix("explanation "))
                .collect();
            assert_eq!(parts, expected, "{sandbox:?} relay {relay}");
        }
    }
}

/// Scenario: The profile gets one more rule that may open local sockets. A
/// process without the self-check finds out whether it does. Where it does, and
/// only there, one with the self-check ends for that reason.
#[spec("phone/confine/008")]
#[test]
fn confine_008_the_self_check_agrees_with_the_attempt() {
    let attempt = owned(&["unix_stream"]);
    let mut wrong = Vec::new();
    let mut opened = 0;
    for relay in [false, true] {
        let targets = Targets::new(relay);
        // Where the attempt's socket is, and where the self-check's is.
        let dir = targets.dir.path().canonicalize().unwrap();
        let dir = dir
            .to_str()
            .unwrap()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let by_path =
            format!("(allow network-outbound (subpath \"{dir}\") (subpath \"/private/tmp\"))");
        for rules in [
            "",
            "(allow network-outbound)",
            "(allow network*)",
            "(allow network-outbound (remote unix-socket))",
            &by_path,
        ]
        .into_iter()
        // The profile's rule against `file-test-existence`, in
        // `OPEN_BY_DEFAULT`, closes each path. The second takes it back.
        .flat_map(|rules| {
            [
                rules.to_owned(),
                format!("{rules} (allow file-test-existence)"),
            ]
        }) {
            let tried = targets.run(&format!("check=no\nrules={rules}\n"), &attempt);
            let opens = tried.answers().get("unix_stream") == Some(&Ok(()));
            let run = targets.run(&format!("rules={rules}\n"), &attempt);
            let started = run.lines.clone();
            let code = run.end().code();
            assert!(
                tried
                    .lines
                    .first()
                    .is_some_and(|line| line.starts_with("ready "))
            );
            // Another reason, such as open TCP ports, is not about this.
            let found = started.is_empty() && code == Some(Refusal::CheckLocalSockets.exit_code());
            let line = format!(
                "relay {relay}, {rules:?}: {:?}, then {started:?}, {code:?}",
                tried.lines
            );
            println!("{line}");
            opened += i32::from(opens);
            if found != opens {
                wrong.push(line);
            }
        }
    }
    assert!(opened > 0, "no rule here opens local sockets");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Scenario: The process starts, and says that it is ready. What the self-check
/// made in the directory for temporary files is gone soon after, also when the
/// check finds a hole, or cannot start what cleans up, and the process ends.
#[spec("phone/confine/008")]
#[test]
fn confine_008_the_self_check_leaves_nothing_behind() {
    for (how, starts) in [
        ("rules=\n", true),
        ("rules=(allow signal)\n", false),
        ("mode=no-fork\n", false),
    ] {
        let run = Targets::new(false).run(how, &owned(&["udp"]));
        assert_eq!(!run.lines.is_empty(), starts, "{how}: {:?}", run.lines);
        let own = format!("phone-net-{}-", run.process.0.id());
        let left = || {
            std::fs::read_dir("/tmp").unwrap().any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&own)
            })
        };
        let start = Instant::now();
        while left() {
            assert!(start.elapsed() < PATIENCE, "{how}");
            std::thread::sleep(Duration::from_millis(5));
        }
        if how.contains("no-fork") {
            assert_refused(run, Refusal::CheckNoTarget, how);
        }
    }
}

/// Scenario: The process has a second thread, no state directory to check
/// with, a local socket in the place of its pipes, or the wrong end of each
/// pipe. Each time it ends with the reason before it says that it is ready.
#[spec("phone/confine/008")]
#[test]
fn confine_008_it_does_not_start_in_a_wrong_state() {
    let targets = Targets::new(false);
    let udp = owned(&["udp"]);
    let run = targets.run("mode=second-thread\n", &udp);
    assert_refused(run, Refusal::Threads, "a second thread");
    let run = targets.run("mode=swapped\n", &udp);
    assert_refused(run, Refusal::Pipe, "the ends are exchanged");
    std::fs::remove_dir_all(targets.state_dir()).unwrap();
    let run = targets.run("", &udp);
    assert_refused(run, Refusal::CheckNoTarget, "no state directory");

    let stream = UnixStream::pair().map(|(a, b)| (OwnedFd::from(a), OwnedFd::from(b)));
    let datagram = UnixDatagram::pair().map(|(a, b)| (OwnedFd::from(a), OwnedFd::from(b)));
    for (ours, theirs) in [stream.unwrap(), datagram.unwrap()] {
        let to_daemon = theirs.try_clone().unwrap();
        let child = command(Path::new(PROBE), theirs, to_daemon).spawn();
        let mut child = Process(child.unwrap());
        // The probe reads its request byte by byte, which datagrams allow too.
        let ours = std::fs::File::from(ours);
        for byte in b"run=\n\n" {
            std::io::Write::write_all(&mut &ours, &[*byte]).unwrap();
        }
        assert_eq!(child.wait().code(), Some(Refusal::Pipe.exit_code()));
    }
}

/// Scenario: Two TCP services run on this computer, one of them at the relay's
/// port. Without the lockdown the process reaches them by eight routes and
/// can listen itself. With it each of these is refused.
#[spec("phone/confine/009")]
#[test]
fn confine_009_no_tcp_service_here_is_reachable() {
    refused_only_when_confined_with(Targets::with_services, |targets| {
        let mut asked = owned(TCP_HERE);
        if targets.services.as_ref().unwrap().network.is_none() {
            println!("LEFT OUT: this computer's address in a network, as it has none");
            assert!(std::env::var_os("CI").is_none(), "a runner has a network");
            asked.retain(|name| !name.ends_with("_network"));
        }
        asked
    });
}

/// Scenario: The relay is on another computer, where nobody answers. With the
/// lockdown a connection to its port is on its way, and datagrams, the async
/// runtime and the socket options of QUIC work. With another port for the
/// relay, or none, the connection is refused.
#[spec("phone/confine/009")]
#[test]
fn confine_009_only_the_relay_port_is_reachable() {
    let here = owned(&["udp", "runtime", "options"]);
    let outside = owned(&["tcp_outside", "runtime_outside"]);
    let all = [here.clone(), outside.clone(), owned(&["other_option"])].concat();
    let bare = Targets::new(false).run(BARE, &all);
    bare.assert_works(&all);
    for (port, reached) in [(Some(OUTSIDE.1), true), (Some(444), false), (None, false)] {
        let mut targets = Targets::new(false);
        targets.relay_port = port;
        let run = targets.run(CONFINED, &all);
        let answers = run.answers();
        for name in &here {
            assert_eq!(answers.get(name), Some(&Ok(())), "{port:?} {:?}", run.lines);
        }
        for name in &outside {
            let expected = if reached { Ok(()) } else { Err(EPERM) };
            assert_eq!(answers[name], expected, "{port:?} {name}");
        }
        assert_eq!(answers["other_option"], Err(EPERM), "{port:?}");
    }
}

/// Scenario: A daemon with a secret in its environment starts the process,
/// which then searches all of its own memory for the secret. It is not there.
/// In a process started with the daemon's environment it is found.
#[spec("phone/confine/010")]
#[test]
fn confine_010_the_daemons_environment_is_not_in_its_memory() {
    let reversed: String = "only-the-daemon-knows".chars().rev().collect();
    let request = format!("mode=as-started\nrun=search\nreversed={reversed}\n\n");
    let clean = through_daemon("clean", &request);
    assert_eq!(clean, ["environment ", "search absent", "done", "exit 0"]);
    let leaky = through_daemon("leaky", &request);
    assert_eq!(leaky[1..], ["search found", "done", "exit 0"]);
}

/// Scenario: The process connects, binds and sends by local sockets, and
/// changes files, at a path that exists and at one that does not. Nothing of it
/// works, and the two errors are the same.
#[spec("phone/confine/001")]
#[test]
fn confine_001_no_error_tells_whether_a_path_exists() {
    let targets = Targets::new(false);
    let state = targets.state_dir();
    let names = [TOLD, FILES, CHANGES].concat();
    let paths = |name: &str| {
        let there = match name {
            "connect_new" | "bind_new" => targets.dir.path().join("s"),
            "connect_datagram" | "bind_datagram" | "send_new" => targets.dir.path().join("d"),
            _ => state.join(name),
        };
        [there, state.join("missing")].map(|path| format!("{name}?{}", path.display()))
    };
    let asked: Vec<_> = names.iter().flat_map(|name| paths(name)).collect();
    let run = targets.run(CONFINED, &asked);
    let answers = run.answers();
    for name in names {
        let [there, missing] = paths(name).map(|question| answers[&question]);
        println!("{name}: {there:?}, missing {missing:?}");
        assert!(there.is_err() && there == missing, "{name}");
    }
}

/// Scenario: The process pings this computer, as it is and with more refused.
/// The test prints what it got, so that a macOS where a rule stops it is seen.
#[test]
fn what_stops_a_ping() {
    let ping = owned(&["ping", "udp"]);
    Targets::new(false).run(BARE, &ping).assert_works(&ping);
    for rules in [
        "",
        "(deny system-socket)",
        "(deny system-socket (socket-protocol 1))",
        "(deny system-socket (require-all (socket-type SOCK_DGRAM) (socket-protocol 1)))",
        "(deny network-outbound (remote ip)) (allow network-outbound (remote udp))",
        "(deny network-outbound) (allow network-outbound (remote udp \"*:*\"))",
        "(deny network-outbound (remote udp \"*:0\"))",
    ] {
        let run = Targets::new(false).run(&format!("check=no\nrules={rules}\n"), &ping);
        println!("with {rules:?}: {:?}", run.lines);
    }
}

/// Scenario: The process makes each system call that is not on the list, one
/// process for each, with arguments that mean nothing. The test prints those
/// that the system does not refuse for it.
#[test]
fn which_calls_the_list_does_not_stop() {
    let listed = Layers::listed_calls();
    let others: Vec<u16> = (1..=560).filter(|call| !listed.contains(call)).collect();
    let targets = Targets::new(false);
    let mut open: Vec<(u16, String)> = std::thread::scope(|scope| {
        let workers: Vec<_> = others
            .chunks(others.len().div_ceil(8))
            .map(|calls| {
                let targets = &targets;
                scope.spawn(move || {
                    let mut open = Vec::new();
                    for call in calls {
                        let name = format!("call:{call}");
                        let asked = std::slice::from_ref(&name);
                        let run = std::panic::catch_unwind(AssertUnwindSafe(|| {
                            targets.run("alarm=3\n", asked)
                        }));
                        let Ok(run) = run else {
                            open.push((*call, "never came back".to_owned()));
                            continue;
                        };
                        match run.answers().get(&name) {
                            Some(Err(EPERM)) => (),
                            Some(got) => open.push((*call, format!("{got:?}"))),
                            None => match run.end().signal() {
                                // There is no such call.
                                Some(libc::SIGSYS) => (),
                                end => open.push((*call, format!("ended by {end:?}"))),
                            },
                        }
                    }
                    open
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    open.sort();
    println!("not refused: {open:?}");
    assert!(open.len() < others.len() / 2, "the list does nothing");
}

/// Not a check: it prints what a maintainer without a Mac needs when a new
/// macOS breaks the lockdown. CI runs it after a failure. Each attempt has a
/// process of its own, which skips the self-check. The second profile refuses
/// no system call, so it shows what the other rules refuse by themselves.
#[test]
#[ignore = "CI runs it after a failure, to show the cause"]
fn diagnose_what_each_attempt_gets() {
    for rules in ["", "(allow syscall-unix)"] {
        let targets = Targets::with_services(true);
        let state = targets.state_dir();
        let mut all = targets.on_files(FILES);
        all.extend(targets.on_files(CHANGES));
        for group in [LOCAL, SIGNALS, PROCESSES, MACH, SERVICES, TCP_HERE] {
            all.extend(owned(group));
        }
        all.extend(owned(&[
            "exec",
            "pass_local",
            "ping",
            "groups",
            "mach_thread",
            "many_descriptors",
            "set_limit",
            "udp",
            "runtime",
            "options",
            "other_option",
        ]));
        for question in QUESTIONS.iter().chain(TOLD) {
            for name in ["read", "missing"] {
                all.push(format!("{question}?{}", state.join(name).display()));
            }
        }
        for attempt in all {
            let run = std::panic::catch_unwind(|| {
                let run = Targets::with_services(true).run(
                    &format!("check=no\nrules={rules}\n"),
                    std::slice::from_ref(&attempt),
                );
                (run.lines.join(", "), run.end().to_string())
            });
            let (lines, end) = run.unwrap_or_else(|_| (String::new(), "no answer".into()));
            println!("with {rules:?}: {lines} ({end})");
        }
    }
}

/// Scenario: The process opens its iroh endpoint after the lockdown, with a
/// relay and without one, though the system refuses iroh's routing socket. It
/// has no descriptor beside tokio's and its network sockets, and two threads.
#[test]
fn iroh_comes_up_with_nothing_more_in_hand() {
    for relay in [None, Some(OUTSIDE.1)] {
        let mut targets = Targets::new(false);
        targets.relay_port = relay;
        let start = harness::start_frame(relay);
        let extra = format!("endpoint={start}\necho=0\n");
        let run = targets.run(&extra, &owned(&["route_socket", "descriptors"]));
        println!("relay {relay:?}: {:?}", run.lines);
        assert_eq!(run.lines.get(1).map(String::as_str), Some("iroh"));
        assert_eq!(run.lines[2], format!("route_socket {EPERM}"));
        let kinds = run.lines[3].split(' ').skip(1);
        let kinds: Vec<_> = kinds.map(|one| one.split_once('=').unwrap().1).collect();
        assert_eq!(kinds[..5], ["null", "null", "null", "pipe", "pipe"]);
        assert!(kinds.contains(&"internet"), "{kinds:?}");
        for kind in &kinds[5..] {
            assert!(["wait", "null", "internet"].contains(kind), "{kinds:?}");
        }
        let threads = Command::new("/bin/ps")
            .args(["-M", "-p", &run.process.0.id().to_string()])
            .output()
            .unwrap();
        let threads = String::from_utf8(threads.stdout).unwrap();
        // One line names the columns.
        assert_eq!(threads.lines().count(), 3, "{threads}");
    }
}

/// Scenario: The process asks an IPv6 socket whether it is for IPv6 alone,
/// which iroh needs to know, and for how far its datagrams go. Without the
/// lockdown it learns both, with it the first alone.
#[test]
fn of_ipv6s_options_one_can_be_read() {
    let both = owned(&["ask_v6only", "ask_hops"]);
    Targets::new(false).run(BARE, &both).assert_works(&both);
    let confined = Targets::new(false).run(CONFINED, &both).answers();
    assert_eq!(confined["ask_v6only"], Ok(()));
    assert_eq!(confined["ask_hops"], Err(EPERM));
}

/// Scenario: The process counts its Mach rights without the lockdown, with it,
/// and with iroh at work. Under the lockdown a count is refused, so those runs
/// have the calls for it allowed. With the lockdown it has no right to send to
/// another process, and iroh brings none.
#[test]
fn no_mach_right_leads_to_another_process() {
    let others = |extra: &str| {
        let run = Targets::new(false).run(extra, &owned(&["rights"]));
        println!("{extra:?}: {:?}", run.lines);
        let counted = run.lines.iter().find_map(|l| l.split_once(" for="));
        let kinds = counted.expect("it counted").1.split('+');
        kinds
            .filter(|kind| !(kind.parse::<u32>().is_ok_and(|k| k > 0)))
            .count()
    };
    assert!(others(BARE) > 0);
    let hole = "rules=(allow syscall-mig)\n";
    let start = harness::start_frame(None);
    let (without, with) = (
        others(hole),
        others(&format!("{hole}endpoint={start}\necho=0\n")),
    );
    assert_eq!((without, with), (0, 0));
}

/// Scenario: A rule refuses datagrams to this computer, or all. The test prints
/// which of them it stops, so that a macOS where one does is seen.
#[test]
fn what_a_rule_against_datagrams_to_this_computer_covers() {
    let all = owned(&[
        "udp_here",
        "udp_here_v6",
        "udp_network",
        "udp_connected",
        "udp_outside",
    ]);
    Targets::with_services(false)
        .run(BARE, &all)
        .assert_works(&all);
    for rules in [
        "",
        "(deny network-outbound (remote udp \"localhost:*\"))",
        "(deny network-outbound (remote ip \"localhost:*\"))",
        "(deny network-outbound (remote udp))",
        "(deny network-outbound)",
        "(deny network*)",
    ] {
        let run = Targets::with_services(false).run(&format!("rules={rules}\n"), &all);
        println!("DATAGRAMS with {rules:?}: {:?}", run.lines);
    }
}

/// Scenario: The process opens its iroh endpoint after the lockdown. Everything
/// that it was refused without the endpoint it is refused with it, by the same
/// error.
#[test]
fn with_iroh_running_the_same_is_refused() {
    let mut wrong = Vec::new();
    for group in [LOCAL, SIGNALS, PROCESSES, MACH, SERVICES] {
        let answers = |with_iroh: bool| {
            let extra = match with_iroh {
                true => format!("endpoint={}\necho=0\n", harness::start_frame(None)),
                false => String::new(),
            };
            let asked = owned(group);
            let run = Targets::new(false).run(&extra, &asked);
            (run.lines.contains(&"iroh".to_owned()), run.answers())
        };
        let ((_, without), (is_up, with)) = (answers(false), answers(true));
        for (name, got) in &without {
            if with.get(name) != Some(got) {
                wrong.push(format!("{name}: {got:?}, with iroh {:?}", with.get(name)));
            }
        }
        if !is_up || without.is_empty() {
            wrong.push(format!("up {is_up}, {} answers", without.len()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
