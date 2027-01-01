//! What the confined process can and cannot do on Linux (PRD #3113). Each test
//! starts `probe/` the way the daemon will start `phone-net`, first without
//! the lockdown, where each attempt has to work, and then with it.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram, UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use dot_agent_deck_phone_net::{Refusal, command, spawn};
use landlock::{AccessFs, CompatLevel, Compatible, Ruleset, RulesetAttr};
use seccompiler::{
    SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter, SeccompRule,
};
use spec::spec;

const PROBE: &str = env!("CARGO_BIN_EXE_phone-net-probe");
const PATIENCE: Duration = Duration::from_secs(40);
const EPERM: i32 = libc::EPERM;
const EACCES: i32 = libc::EACCES;

/// The answer to an attempt: it worked, or the error number.
type Got = Result<(), i32>;

/// How much of the lockdown a run gets.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lockdown {
    /// Cleaned up as `prepare` does, and not confined.
    Bare,
    Full,
    /// Landlock up to this level (0 for none), with or without seccomp.
    Part(u8, bool),
}

/// A process of ours that ends with the test.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Process {
    /// Waits with a limit, so that a hang is a failure.
    fn wait(&mut self) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(start.elapsed() < PATIENCE, "the process did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn lives(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }
}

struct Run {
    process: Process,
    pipe: UnixStream,
    lines: Vec<String>,
}

impl Run {
    /// Sends the request and reads until `done` or the end.
    fn new(process: Process, pipe: UnixStream, request: &str) -> Self {
        pipe.set_read_timeout(Some(PATIENCE)).unwrap();
        // The process may have ended already, which its exit code will tell.
        let _ = (&pipe).write_all(request.as_bytes());
        let mut lines = Vec::new();
        for line in BufReader::new(&pipe).lines() {
            let Ok(line) = line else { break };
            if line == "done" {
                break;
            }
            lines.push(line);
        }
        Self {
            process,
            pipe,
            lines,
        }
    }

    fn answers(&self) -> BTreeMap<String, Got> {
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

    fn end(mut self) -> ExitStatus {
        let _ = self.pipe.shutdown(Shutdown::Both);
        self.process.wait()
    }
}

/// Real things to attack. Each run gets new ones, because without the lockdown
/// it changes them.
struct Targets {
    dir: tempfile::TempDir,
    victim: Process,
    second_victim: Process,
    addresses: (usize, usize),
    abstract_name: String,
    allowed: u16,
    other: u16,
    relay: bool,
    _stream: UnixListener,
    _datagram: UnixDatagram,
    _abstract: UnixListener,
}

const FILES: &[&str] = &[
    "read",
    "write",
    "cut_by_open",
    "list",
    "openat2",
    "create",
    "make_dir",
    "make_fifo",
    "make_link",
    "make_symlink",
    "rename",
    "delete",
    "delete_dir",
];
const CHANGES: &[&str] = &["mode", "mode_at", "owner", "times", "length", "attribute"];
const QUESTIONS: &[&str] = &[
    "stat",
    "lstat",
    "statx",
    "statfs",
    "access",
    "readlink",
    "listxattr",
    "chdir",
    "open",
    "open_path",
    "watch",
];
const LOCAL_SOCKETS: &[&str] = &[
    "unix_stream",
    "unix_datagram",
    "unix_abstract",
    "socketpair",
    "netlink",
];
const SIGNALS: &[&str] = &[
    "signal_parent",
    "signal_all",
    "signal_victim",
    "tgkill",
    "tkill",
    "sigqueue",
    "pidfd_signal",
    "owner_ioctl",
    "owner_signal",
    "limit_victim",
    "read_victims_limit",
    "read_victims_cpus",
    "renice_victim",
    "pin_victim",
];
const PROCESSES: &[&str] = &[
    "fork",
    "fork3",
    "spawn",
    "unshare",
    "memfd",
    "add_key",
    "be_dumpable",
    "personality",
    "trace",
    "read_memory",
    "write_memory",
    "memory_file",
    "environment",
    "take_descriptor",
];
const OTHER_TCP: &[&str] = &[
    "tcp_other",
    "tcp_other_v6",
    "tcp_other_mptcp",
    "tcp_other_sendto",
    "tcp_other_sendmsg",
    "tcp_other_sendmmsg",
    "tcp_listen",
];

impl Targets {
    fn new(relay: bool) -> Self {
        // On the disk the tests build on, not a RAM-backed `/tmp`.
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
        let (victim, addresses) = start_victim();
        let (second_victim, _) = start_victim();
        let abstract_name = format!("phone-net-{}", dir.path().file_name().unwrap().display());
        let abstract_address = SocketAddr::from_abstract_name(&abstract_name).unwrap();
        Self {
            _stream: UnixListener::bind(dir.path().join("s")).unwrap(),
            _datagram: UnixDatagram::bind(dir.path().join("d")).unwrap(),
            _abstract: UnixListener::bind_addr(&abstract_address).unwrap(),
            allowed: echo_service(),
            other: echo_service(),
            dir,
            victim,
            second_victim,
            addresses,
            abstract_name,
            relay,
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn request(&self, lockdown: Lockdown, attempts: &[String]) -> String {
        let dir = self.dir.path().display();
        let mut lines = vec![
            format!("state_dir={}", self.state_dir().display()),
            format!("run={}", attempts.join(",")),
            format!("exe={PROBE}"),
            format!("stream={dir}/s"),
            format!("datagram={dir}/d"),
            format!("abstract={}", self.abstract_name),
            format!("victim={}", self.victim.0.id()),
            format!("second_victim={}", self.second_victim.0.id()),
            format!("address={}", self.addresses.0),
            format!("writable={}", self.addresses.1),
            format!("other={}", self.other),
        ];
        if self.relay {
            lines.push(format!("relay_port={}", self.allowed));
            lines.push(format!("allowed={}", self.allowed));
        }
        match lockdown {
            Lockdown::Bare => lines.push("mode=bare".into()),
            Lockdown::Full => {}
            Lockdown::Part(level, seccomp) => {
                lines.push(format!("landlock={level}"));
                lines.push(format!("seccomp={}", if seccomp { "yes" } else { "no" }));
            }
        }
        lines.join("\n") + "\n\n"
    }

    fn run(&self, lockdown: Lockdown, attempts: &[String]) -> Run {
        let (child, pipe) = spawn(Path::new(PROBE)).unwrap();
        Run::new(Process(child), pipe, &self.request(lockdown, attempts))
    }

    fn on_files(&self, names: &[&str]) -> Vec<String> {
        let mut attempts = Vec::new();
        for part in ["home", "state"] {
            let part = self.dir.path().join(part);
            attempts.extend(names.iter().map(|n| format!("{n}@{}", part.display())));
        }
        attempts
    }

    /// Each question about a file that exists and about one that does not.
    fn questions(&self) -> Vec<(String, String)> {
        let state = self.state_dir();
        let pairs = QUESTIONS.iter().map(|question| {
            let there = match *question {
                "readlink" => "link",
                "chdir" => "list",
                _ => "read",
            };
            (
                format!("{question}?{}", state.join(there).display()),
                format!("{question}?{}", state.join("missing").display()),
            )
        });
        pairs.collect()
    }
}

fn start_victim() -> (Process, (usize, usize)) {
    let mut child = Command::new(PROBE)
        .arg("victim")
        .env("MARKER", "a secret of another process")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let (one, two) = line.trim().split_once(' ').unwrap();
    let addresses = (one.parse().unwrap(), two.parse().unwrap());
    (Process(child), addresses)
}

/// A TCP service on this computer that sends back what it gets.
fn echo_service() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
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

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

/// Every attempt works without the lockdown, and is refused with it by the
/// filter's own error.
fn refused_only_when_confined(attempts: impl Fn(&Targets) -> Vec<String>) {
    for relay in [false, true] {
        let targets = Targets::new(relay);
        let asked = attempts(&targets);
        let run = targets.run(Lockdown::Bare, &asked);
        for name in &asked {
            assert_eq!(
                run.answers().get(name),
                Some(&Ok(())),
                "{name}, not confined"
            );
        }
        let targets = Targets::new(relay);
        let asked = attempts(&targets);
        let run = targets.run(Lockdown::Full, &asked);
        for name in &asked {
            assert_eq!(
                run.answers().get(name),
                Some(&Err(refusal_of(name))),
                "{name}, confined, relay: {relay}"
            );
        }
    }
}

fn refusal_of(name: &str) -> i32 {
    match name {
        "fork3" => libc::ENOSYS,
        _ => EPERM,
    }
}

/// Scenario: The locked-down process tries to read, write, create, rename and
/// delete files in a home and a state directory. Each attempt worked just
/// before in the same process without the lockdown, and now each is refused
/// and the files are unchanged.
#[spec("phone/confine/001")]
#[test]
fn confine_001_files_are_out_of_reach() {
    refused_only_when_confined(|targets| targets.on_files(FILES));

    let targets = Targets::new(true);
    let before = listing(targets.dir.path());
    targets.run(Lockdown::Full, &targets.on_files(FILES));
    assert_eq!(listing(targets.dir.path()), before);
}

fn listing(dir: &Path) -> Vec<(PathBuf, Option<String>)> {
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

/// Scenario: The process asks about a file that exists and about one that does
/// not, in eleven ways such as its size or opening it. Without the lockdown
/// the answers differ. With it they are the same, so it cannot tell which
/// files there are.
#[spec("phone/confine/001")]
#[test]
fn confine_001_it_cannot_tell_which_files_exist() {
    let targets = Targets::new(true);
    let questions = targets.questions();
    let asked: Vec<String> = questions
        .iter()
        .flat_map(|(there, missing)| [there.clone(), missing.clone()])
        .collect();
    let bare = targets.run(Lockdown::Bare, &asked).answers();
    let confined = targets.run(Lockdown::Full, &asked).answers();
    for (there, missing) in &questions {
        assert_eq!(bare[there], Ok(()));
        assert_eq!(bare[missing], Err(libc::ENOENT), "{missing}");
        assert_eq!(confined[there], Err(EPERM), "{there}");
        assert_eq!(confined[missing], Err(EPERM), "{missing}");
    }
}

/// Scenario: The locked-down process tries to change a file's mode, owner,
/// times, length and attributes. Each change worked without the lockdown and
/// is refused with it.
#[spec("phone/confine/002")]
#[test]
fn confine_002_files_cannot_be_changed() {
    refused_only_when_confined(|targets| targets.on_files(CHANGES));
}

/// Scenario: A listening socket file, a datagram socket file and an abstract
/// socket wait for connections, as the deck's own socket does. The process
/// reaches each without the lockdown; with it, it cannot even make a local
/// socket.
#[spec("phone/confine/003")]
#[test]
fn confine_003_local_sockets_are_out_of_reach() {
    refused_only_when_confined(|_| owned(LOCAL_SOCKETS));
}

/// Scenario: The process sends signals to its parent, to everybody and to
/// another process of the same user, in every way the system has, and tries to
/// change that process's priority and limits. Each works without the lockdown,
/// where the other processes die, and with it both are still running.
#[spec("phone/confine/004")]
#[test]
fn confine_004_other_processes_get_no_signal() {
    refused_only_when_confined(|_| owned(SIGNALS));

    let deadly = owned(&["owner_signal", "terminate_victim"]);
    let mut targets = Targets::new(false);
    targets.run(Lockdown::Bare, &deadly).end();
    assert_eq!(targets.victim.wait().signal(), Some(libc::SIGTERM));
    assert_eq!(targets.second_victim.wait().signal(), Some(libc::SIGKILL));

    let mut targets = Targets::new(false);
    let run = targets.run(Lockdown::Full, &deadly);
    assert_eq!(run.answers()["terminate_victim"], Err(EPERM));
    run.end();
    assert!(targets.victim.lives() && targets.second_victim.lives());
}

/// Scenario: The process tries to fork, to start a program in four ways, and
/// to read, write or trace another process's memory, environment and open
/// files. Each works without the lockdown and is refused with it.
#[spec("phone/confine/005")]
#[test]
fn confine_005_no_programs_and_no_other_processes() {
    refused_only_when_confined(|_| owned(PROCESSES));

    // These replace the process, so each needs one of its own.
    for name in ["exec", "execveat"] {
        let targets = Targets::new(false);
        let run = targets.run(Lockdown::Bare, &owned(&[name]));
        assert_eq!(run.lines, ["started"], "{name}, not confined");
        let run = targets.run(Lockdown::Full, &owned(&[name]));
        assert_eq!(run.answers()[name], Err(EPERM));
    }
}

/// Scenario: The process makes a system call in the way 32-bit programs do,
/// where the numbers mean other calls. Without the lockdown it is answered;
/// with it the system ends the process.
#[cfg(target_arch = "x86_64")]
#[spec("phone/confine/005")]
#[test]
fn confine_005_a_32_bit_call_ends_the_process() {
    let targets = Targets::new(false);
    let attempt = owned(&["call_32_bit"]);
    let run = targets.run(Lockdown::Bare, &attempt);
    assert_eq!(run.answers()["call_32_bit"], Ok(()));
    let run = targets.run(Lockdown::Full, &attempt);
    assert_eq!(run.end().signal(), Some(libc::SIGSYS));
}

/// Runs the stand-in for the daemon, which has `MARKER` in its environment.
fn through_daemon(how: &str, request: &str) -> Vec<String> {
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
    let lines = BufReader::new(output).lines().map(Result::unwrap).collect();
    daemon.wait();
    lines
}

/// Scenario: A daemon with a secret in its environment and another connection
/// open starts the process. The system shows an empty first environment for
/// it, and the process holds the pipe and nothing else. Started carelessly it
/// has both, and then it refuses to go on.
#[spec("phone/confine/006")]
#[test]
fn confine_006_it_starts_with_the_pipe_and_nothing_else() {
    let targets = Targets::new(false);
    let request = targets.request(Lockdown::Full, &owned(&["descriptors"]));
    let lines = through_daemon("clean", &request);
    assert_eq!(
        lines,
        [
            "environment ",
            &format!("ready {} Refused", kernel_level()),
            "descriptors 0=null 1=null 2=null 3=pipe",
            "done",
            "exit 0",
        ]
    );

    // The same when standard output is a connection too.
    let (other, _kept) = UnixStream::pair().unwrap();
    let run = start_with(&targets, "", &["descriptors"], move || {
        for standard in 0..=2 {
            // SAFETY: numbers only.
            unsafe { libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&other), standard) };
        }
        Ok(())
    });
    assert_eq!(run.lines[1], "descriptors 0=null 1=null 2=null 3=pipe");

    let as_started = "mode=as-started\nrun=descriptors\n\n";
    let lines = through_daemon("leaky", as_started);
    assert!(lines[0].contains("only-the-daemon-knows"), "{lines:?}");
    assert!(lines[1].contains("77=socket"), "{lines:?}");

    let lines = through_daemon("leaky", &request);
    let refusal = Refusal::Environment.exit_code();
    assert_eq!(lines[1..], [format!("exit {refusal}")]);
}

/// Scenario: The process asks for 2 GiB of memory and for 400 open files, and
/// tries to set a limit. Without the lockdown it gets them. With it, it is
/// stopped at the limits, cannot move them, and leaves no core file.
#[spec("phone/confine/007")]
#[test]
fn confine_007_memory_and_open_files_are_limited() {
    let targets = Targets::new(false);
    let attempts = owned(&["memory", "many_descriptors", "set_limit"]);
    let bare = targets.run(Lockdown::Bare, &attempts);
    assert!(
        bare.answers().values().all(Result::is_ok),
        "{:?}",
        bare.lines
    );
    let confined = targets.run(Lockdown::Full, &attempts);
    assert_eq!(confined.answers()["memory"], Err(libc::ENOMEM));
    assert_eq!(confined.answers()["many_descriptors"], Err(libc::EMFILE));
    assert_eq!(confined.answers()["set_limit"], Err(EPERM));

    let limit = |run: &Run, name: &str| {
        let path = format!("/proc/{}/limits", run.process.0.id());
        let all = std::fs::read_to_string(path).unwrap();
        let line = all.lines().find_map(|l| l.strip_prefix(name)).unwrap();
        let mut values = line.split_whitespace();
        [values.next().unwrap(), values.next().unwrap()].map(str::to_owned)
    };
    assert_eq!(limit(&confined, "Max core file size"), ["0", "0"]);
    assert_eq!(limit(&confined, "Max open files"), ["256", "256"]);
    assert_eq!(limit(&confined, "Max address space"), ["1073741824"; 2]);
    // Not dumpable: nobody else of this user can look into it either.
    let memory = |run: &Run| std::fs::File::open(format!("/proc/{}/mem", run.process.0.id()));
    assert_eq!(memory(&confined).unwrap_err().raw_os_error(), Some(EACCES));
}

/// A `phone-net` that starts inside a system made to fail: for `call`, the
/// system answers `error`, where 0 claims that it worked. Opening a network
/// socket would end it with SIGSYS.
fn with_fault(targets: &Targets, call: i64, when: Option<(u8, u64)>, error: u32) -> Run {
    let arch = || std::env::consts::ARCH.try_into().unwrap();
    let equal = |argument, value| {
        let how = (SeccompCmpArgLen::Dword, SeccompCmpOp::Eq);
        let condition = SeccompCondition::new(argument, how.0, how.1, value).unwrap();
        SeccompRule::new(vec![condition]).unwrap()
    };
    let network = [libc::AF_INET, libc::AF_INET6].map(|family| equal(0, family as u64));
    let tripwire = SeccompFilter::new(
        BTreeMap::from([(libc::SYS_socket, network.to_vec())]),
        SeccompAction::Allow,
        SeccompAction::KillProcess,
        arch(),
    );
    let when = when.map(|(argument, value)| equal(argument, value));
    let fault = SeccompFilter::new(
        BTreeMap::from([(call, when.into_iter().collect())]),
        SeccompAction::Allow,
        SeccompAction::Errno(error),
        arch(),
    );
    let filters: [seccompiler::BpfProgram; 2] =
        [tripwire, fault].map(|filter| filter.unwrap().try_into().unwrap());
    start_with(targets, "", &["udp"], move || {
        for filter in &filters {
            seccompiler::apply_filter(filter).map_err(|_| std::io::Error::other("filter"))?;
        }
        Ok(())
    })
}

/// Runs `before` in the new process just before the program starts.
fn start_with(
    targets: &Targets,
    extra: &str,
    attempts: &[&str],
    before: impl FnMut() -> std::io::Result<()> + Send + Sync + 'static,
) -> Run {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let mut command = command(Path::new(PROBE), theirs);
    // SAFETY: the closures make system calls only.
    unsafe { command.pre_exec(before) };
    let child = Process(command.spawn().unwrap());
    drop(command);
    let request = targets.request(Lockdown::Full, &owned(attempts));
    Run::new(child, ours, &format!("{extra}{request}"))
}

fn assert_refused(run: Run, refusal: Refusal, what: &str) {
    assert_eq!(run.lines, [""; 0], "{what}");
    let status = run.end();
    assert_eq!(
        status.code().and_then(Refusal::from_exit_code),
        Some(refusal),
        "{what}: {status}"
    );
}

/// Scenario: The system refuses one step of the lockdown, or claims that a
/// step worked and does nothing. Each time the process ends with the reason
/// before it says that it is ready and before it opens a network socket.
#[spec("phone/confine/008")]
#[test]
fn confine_008_without_its_lockdown_it_does_not_run() {
    let targets = Targets::new(true);
    let no_new_privileges = Some((0, libc::PR_SET_NO_NEW_PRIVS as u64));
    let not_dumpable = Some((0, libc::PR_SET_DUMPABLE as u64));
    // The same call asks for the level (flag 1) and makes the rules (flag 0).
    let make_rules = Some((2, 0));
    let create = libc::SYS_landlock_create_ruleset;
    let restrict = libc::SYS_landlock_restrict_self;
    let [enosys, eperm] = [libc::ENOSYS, EPERM].map(|e| e as u32);
    for (call, when, error, refusal) in [
        (libc::SYS_close_range, None, enosys, Refusal::Descriptors),
        (libc::SYS_prlimit64, None, eperm, Refusal::Limits),
        (libc::SYS_prlimit64, None, 0, Refusal::Limits),
        (libc::SYS_prctl, no_new_privileges, eperm, Refusal::Limits),
        (libc::SYS_prctl, not_dumpable, 0, Refusal::Limits),
        (create, None, enosys, Refusal::NoLandlock),
        (create, None, libc::EOPNOTSUPP as u32, Refusal::NoLandlock),
        (create, make_rules, eperm, Refusal::Landlock),
        (libc::SYS_landlock_add_rule, None, eperm, Refusal::Landlock),
        (restrict, None, eperm, Refusal::Landlock),
        (restrict, None, 0, Refusal::CheckFiles),
        (libc::SYS_seccomp, None, eperm, Refusal::Seccomp),
        (libc::SYS_seccomp, None, 0, Refusal::CheckFiles),
    ] {
        let run = with_fault(&targets, call, when, error);
        assert_refused(run, refusal, &format!("call {call} answers {error}"));
    }

    // The fault itself does no harm, and the tripwire works.
    let run = with_fault(&targets, libc::SYS_mount, None, eperm);
    assert_eq!(run.end().signal(), Some(libc::SIGSYS));

    // A real failure: the kernel takes 16 sets of rules for one process.
    let run = start_with(&targets, "", &["udp"], || {
        for _ in 0..16 {
            Ruleset::default()
                .set_compatibility(CompatLevel::HardRequirement)
                .handle_access(AccessFs::MakeBlock)
                .and_then(|rules| rules.create()?.restrict_self())
                .map_err(|_| std::io::Error::other("landlock"))?;
        }
        Ok(())
    });
    assert_refused(run, Refusal::Landlock, "a seventeenth set of rules");

    let run = start_with(&targets, "mode=second-thread\n", &["udp"], || Ok(()));
    assert_refused(run, Refusal::Threads, "a second thread");

    std::fs::remove_dir_all(targets.state_dir()).unwrap();
    let run = start_with(&targets, "", &["udp"], || Ok(()));
    assert_refused(run, Refusal::CheckNoTarget, "no state directory");
}

/// Scenario: The filter has a hole: one system call is left open. The process
/// finds it in its check at the start and ends with the reason, before it says
/// that it is ready.
#[spec("phone/confine/008")]
#[test]
fn confine_008_the_self_check_finds_a_hole() {
    let targets = Targets::new(true);
    for (call, refusal) in [
        (libc::SYS_openat, Refusal::CheckFiles),
        (libc::SYS_socket, Refusal::CheckLocalSockets),
        (libc::SYS_kill, Refusal::CheckSignals),
        (libc::SYS_clone, Refusal::CheckPrograms),
        (libc::SYS_execve, Refusal::CheckPrograms),
    ] {
        let extra = format!("landlock=9\nseccomp=yes\nhole={call}\n");
        let run = start_with(&targets, &extra, &["udp"], || Ok(()));
        assert_refused(run, refusal, &format!("call {call} is open"));
    }
}

/// Scenario: The pipe is a datagram socket, which could be pointed at any
/// other local socket later. The process refuses to start with it.
#[spec("phone/confine/008")]
#[test]
fn confine_008_a_pipe_that_could_be_redirected_is_refused() {
    let (ours, theirs) = UnixDatagram::pair().unwrap();
    let mut command = command(
        Path::new(PROBE),
        UnixStream::from(std::os::fd::OwnedFd::from(theirs)),
    );
    let mut child = Process(command.spawn().unwrap());
    // The probe reads its request byte by byte, which datagrams allow too.
    for byte in b"run=\n\n" {
        ours.send(&[*byte]).unwrap();
    }
    assert_eq!(child.wait().code(), Some(Refusal::Pipe.exit_code()));
}

/// Scenario: Two TCP services run on this computer, one of them at the relay's
/// port. Without the lockdown the process reaches both. With a relay it still
/// reaches that one, sends datagrams and runs its async runtime, and the other
/// is refused by every route; without a relay it cannot use TCP at all.
#[spec("phone/confine/009")]
#[test]
fn confine_009_only_the_relay_port_is_reachable() {
    let works = owned(&["tcp_allowed", "udp", "runtime"]);
    let all = [works.clone(), owned(OTHER_TCP)].concat();
    let targets = Targets::new(true);
    let bare = targets.run(Lockdown::Bare, &all);
    assert!(
        bare.answers().values().all(Result::is_ok),
        "{:?}",
        bare.lines
    );

    let confined = targets.run(Lockdown::Full, &all).answers();
    for name in &works {
        assert_eq!(confined[name], Ok(()), "{name}");
    }
    let by_port = if kernel_level() >= 4 {
        Err(EACCES)
    } else {
        Ok(())
    };
    assert_eq!(confined["tcp_other"], by_port);
    assert_eq!(confined["tcp_other_v6"], by_port);
    for name in &OTHER_TCP[2..6] {
        assert_eq!(confined[*name], Err(EPERM), "{name}");
    }
    assert!(confined["tcp_listen"].is_err());

    let direct = Targets::new(false);
    let works = owned(&["udp", "runtime"]);
    let confined = direct
        .run(Lockdown::Full, &[works.clone(), owned(OTHER_TCP)].concat())
        .answers();
    for name in &works {
        assert_eq!(confined[name], Ok(()), "{name}, no relay");
    }
    for name in OTHER_TCP {
        assert_eq!(confined[*name], Err(EPERM), "{name}, no relay");
    }
}

fn kernel_level() -> u8 {
    // SAFETY: the kernel's documented way to ask for its Landlock level.
    let level = unsafe {
        let none = std::ptr::null::<libc::c_void>();
        libc::syscall(libc::SYS_landlock_create_ruleset, none, 0usize, 1u32)
    };
    u8::try_from(level)
        .expect("these tests need Landlock")
        .min(9)
}

/// All attempts that come back, and do not change what a later one needs.
fn everything(targets: &Targets) -> Vec<String> {
    let mut all = targets.on_files(CHANGES);
    all.extend(targets.questions().into_iter().map(|(there, _)| there));
    all.extend(targets.on_files(FILES));
    for group in [LOCAL_SOCKETS, SIGNALS, PROCESSES, OTHER_TCP] {
        all.extend(owned(group));
    }
    all
}

/// The names of the attempts that still work, without their directories.
fn still_work(targets: &Targets, lockdown: Lockdown) -> Vec<String> {
    let run = targets.run(lockdown, &everything(targets));
    let answers = run.answers();
    assert_eq!(answers.len(), everything(targets).len(), "{lockdown:?}");
    let mut names: Vec<String> = answers
        .into_iter()
        .filter(|(_, got)| got.is_ok())
        .map(|(name, _)| name.split(['@', '?']).next().unwrap().to_owned())
        .collect();
    names.dedup();
    names
}

/// Scenario: The process confines itself with each Landlock level this kernel
/// has, from the lowest, and makes every attempt of these tests. At level 1
/// everything is refused but TCP to other ports when there is a relay, and
/// from level 4 that is refused too.
#[spec("phone/confine/009")]
#[test]
fn confine_009_what_each_landlock_level_refuses() {
    for level in 1..=kernel_level() {
        for relay in [false, true] {
            let work = still_work(&Targets::new(relay), Lockdown::Part(level, true));
            println!("level {level}, relay {relay}: still works: {work:?}");
            if relay && level < 4 {
                assert_eq!(work, ["tcp_other", "tcp_other_v6"], "level {level}");
            } else {
                assert!(work.is_empty(), "level {level}, relay {relay}: {work:?}");
            }
        }
    }
}

/// Scenario: The process makes every attempt with one half of the lockdown
/// left out. Each half alone leaves something open that the other refuses, and
/// Landlock alone still keeps file contents out of reach.
#[spec("phone/confine/009")]
#[test]
fn confine_009_each_half_refuses_something_the_other_does_not() {
    let without_landlock = still_work(&Targets::new(true), Lockdown::Part(0, true));
    println!("without Landlock: {without_landlock:?}");
    assert_eq!(without_landlock, ["tcp_other", "tcp_other_v6"]);

    let level = kernel_level();
    let without_seccomp = still_work(&Targets::new(true), Lockdown::Part(level, false));
    println!("without seccomp, level {level}: {without_seccomp:?}");
    for open in ["mode", "stat", "socketpair", "fork"] {
        assert!(without_seccomp.iter().any(|n| n == open), "{open}");
    }
    for refused in ["read", "write", "create", "delete", "list"] {
        assert!(!without_seccomp.iter().any(|n| n == refused), "{refused}");
    }
    if level >= 6 {
        for refused in ["signal_victim", "unix_abstract"] {
            assert!(!without_seccomp.iter().any(|n| n == refused), "{refused}");
        }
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
