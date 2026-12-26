//! How a deck message reaches an agent, the same on every platform: the built
//! `dot-agent-deck` runs as each of the commands that take messages for an
//! agent (`inbox fetch`, the prompt and turn-end hooks, `inbox wait` and
//! `inbox wait --stream`) against a real `daemon serve`, over a Unix socket or
//! a Windows named pipe. Catalog area `inbox/receivers`.
//!
//! The agent is a shell or batch script in a pane the daemon started, and every
//! one of those commands is started by that agent. It runs `inbox fetch`
//! itself; for a hook or a waiter it starts [`pane_relay`], which stands in for
//! the agent's own program: it starts the command, feeds its stdin and keeps
//! what it prints. The deck looks at which process a waiter runs under, so one
//! the test started itself would be refused.
//! Nothing is typed into a pane: the doorbell is not a subject of this file.
//!
//! Fast tier, because `build-windows` runs no other. Every wait is bounded and
//! ends as soon as its condition holds.

// Issue #322: fast-tier and does not link `tests/common/lib.rs`, so the
// crate's temp-root resolver is `#[path]`-included instead.
#[path = "../src/test_temp.rs"]
mod test_temp;

use std::cell::Cell;
use std::io::{Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery, StartAgentOptions};
use dot_agent_deck::inbox_hub::{ADAPTER_INTEGRATION, PostOrigin};
use serde_json::{Value, json};
use spec::spec;

/// How long a daemon, a pane or a command may take. Generous: a debug build on
/// a loaded CI runner is the slow case.
const WAIT: Duration = Duration::from_secs(60);

const PANE: &str = "receiver-pane";
/// The variable the deck gives a pane's agent its secret token in.
const TOKEN: &str = "DOT_AGENT_DECK_PANE_CAPABILITY";
const DECK: &str = env!("CARGO_BIN_EXE_dot-agent-deck");

/// The agent: it writes its environment to `env.txt`, then runs each
/// `request-<n>` script the test puts beside it, until a `stop` file appears
/// or about two minutes have passed with nothing to run.
#[cfg(unix)]
const AGENT: (&str, &str, &str) = (
    "agent.sh",
    "/bin/sh ./agent.sh",
    "env > env.tmp && mv env.tmp env.txt\n\
     n=0\n\
     idle=0\n\
     while [ ! -f stop ] && [ $idle -lt 1200 ]; do\n\
     if [ -f request-$n.sh ]; then\n\
     /bin/sh ./request-$n.sh\n\
     n=$((n+1))\n\
     else\n\
     sleep 0.1\n\
     idle=$((idle+1))\n\
     fi\n\
     done\n",
);
#[cfg(windows)]
const AGENT: (&str, &str, &str) = (
    "agent.cmd",
    r"cmd.exe /d /c .\agent.cmd",
    "@echo off\r\n\
     set > env.tmp\r\n\
     move /y env.tmp env.txt >nul\r\n\
     set /a n=0\r\n\
     set /a idle=0\r\n\
     :next\r\n\
     if exist stop exit /b 0\r\n\
     if exist request-%n%.cmd goto run\r\n\
     if %idle% geq 120 exit /b 0\r\n\
     ping.exe -n 2 127.0.0.1 >nul\r\n\
     set /a idle=idle+1\r\n\
     goto next\r\n\
     :run\r\n\
     call .\\request-%n%.cmd\r\n\
     set /a n=n+1\r\n\
     goto next\r\n",
);

fn wait_until(limit: Duration, mut holds: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if holds() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The hook and attach endpoints under (or, for a pipe, named after) `dir`.
fn endpoints(dir: &Path) -> (PathBuf, PathBuf) {
    if cfg!(windows) {
        let name = dir.file_name().expect("named").to_string_lossy();
        let pipe = |role: &str| PathBuf::from(format!(r"\\.\pipe\dot-agent-deck-{name}-{role}"));
        (pipe("hook"), pipe("attach"))
    } else {
        (dir.join("hook.sock"), dir.join("attach.sock"))
    }
}

/// `daemon serve` in `dir`, away from the developer's own deck, agents and
/// settings, the way `tests/daemon_supervise.rs` keeps it: Windows reads the
/// profile folder from the system rather than the environment, so there the
/// agents are kept out of reach instead.
fn daemon_command(dir: &Path, home: &Path) -> Command {
    let mut command = Command::new(DECK);
    if cfg!(windows) {
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("DOT_AGENT_DECK_") {
                command.env_remove(name);
            }
        }
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        command
            .env("PATH", PathBuf::from(system).join("System32"))
            .env("CLAUDE_CONFIG_DIR", home.join("claude-config"))
            .env("CODEX_HOME", home.join("codex-config"));
    } else {
        command
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin");
    }
    let (hook, attach) = endpoints(dir);
    command
        .args(["daemon", "serve"])
        .current_dir(home)
        .env("DOT_AGENT_DECK_SOCKET", hook)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", attach)
        .env("DOT_AGENT_DECK_STATE_DIR", dir.join("state"))
        .env("DOT_AGENT_DECK_SCHEDULES", dir.join("schedules.toml"))
        .env("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0")
        // A daemon this test lost track of ends by itself.
        .env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "240")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// A daemon and one pane whose agent is [`AGENT`].
struct Deck {
    daemon: Child,
    client: DaemonClient,
    runtime: tokio::runtime::Runtime,
    home: PathBuf,
    agent: String,
    /// What the pane's agent was started with.
    env: Vec<(String, String)>,
    requests: Cell<u32>,
    dir: tempfile::TempDir,
}

/// What a command printed and how it ended.
#[derive(Debug)]
struct Outcome {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Deck {
    fn start() -> Self {
        let dir = test_temp::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("create the home directory");
        let daemon = daemon_command(dir.path(), &home)
            .spawn()
            .expect("start `daemon serve`");
        let mut deck = Self {
            daemon,
            client: DaemonClient::new(endpoints(dir.path()).1),
            runtime: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("client runtime"),
            home,
            agent: String::new(),
            env: Vec::new(),
            requests: Cell::new(0),
            dir,
        };
        assert!(
            wait_until(WAIT, || {
                deck.runtime
                    .block_on(async {
                        tokio::time::timeout(Duration::from_secs(5), deck.client.probe_running())
                            .await
                    })
                    .is_ok_and(|hello| hello.is_ok_and(|hello| hello.is_some()))
            }),
            "no daemon answered"
        );
        (deck.agent, deck.env) = deck.start_pane(PANE, &deck.home);
        deck
    }

    /// Start a pane `name` whose agent is [`AGENT`], run in `home`, and answer
    /// the agent's id and the environment it got.
    fn start_pane(&self, name: &str, home: &Path) -> (String, Vec<(String, String)>) {
        let (script, command, text) = AGENT;
        std::fs::write(home.join(script), text).expect("write the agent");
        let agent = self
            .runtime
            .block_on(self.client.start_agent(StartAgentOptions {
                command: Some(command.into()),
                cwd: Some(home.to_str().expect("UTF-8").into()),
                display_name: Some(name.into()),
                env: vec![("DOT_AGENT_DECK_PANE_ID".into(), name.into())],
                ..StartAgentOptions::default()
            }))
            .expect("start the agent");
        let written = home.join("env.txt");
        assert!(
            wait_until(WAIT, || written.is_file()),
            "the pane's agent never started"
        );
        let env: Vec<_> = String::from_utf8_lossy(&std::fs::read(written).expect("read env.txt"))
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        assert!(
            env.iter().any(|(name, _)| name == TOKEN),
            "the agent was given no capability"
        );
        (agent, env)
    }

    /// Post `body` to the pane's agent and answer the message's id.
    fn post(&self, body: &str) -> String {
        let posted = self
            .runtime
            .block_on(self.client.post_message(
                PANE,
                Some(&self.agent),
                "a task",
                body,
                None,
                PostOrigin::Seed,
            ))
            .expect("post a message");
        match posted {
            GatedQuery::Answered(id) => id,
            other => panic!("the daemon has no inbox: {other:?}"),
        }
    }

    /// Have the pane's agent run a script: `unix` there, `windows` there.
    /// Both get the number the request's files are named after.
    fn request(
        &self,
        unix: impl FnOnce(u32) -> String,
        windows: impl FnOnce(u32) -> String,
    ) -> Receiver {
        let n = self.requests.get();
        self.requests.set(n + 1);
        let receiver = Receiver {
            home: self.home.clone(),
            n,
        };
        let (extension, text) = if cfg!(windows) {
            ("cmd", windows(n))
        } else {
            ("sh", unix(n))
        };
        let request = self.home.join(format!("request-{n}.{extension}"));
        let partial = request.with_extension("tmp");
        std::fs::write(&partial, text).expect("write a request");
        std::fs::rename(partial, request).expect("hand the request over");
        receiver
    }

    /// Run `dot-agent-deck <args>` in the pane, by its agent.
    fn run_in_pane(&self, args: &str) -> Outcome {
        // The code ends in a dot, so a file read half written is not taken.
        self.request(
            |n| {
                format!(
                    "'{DECK}' {args} >out-{n}.txt 2>err-{n}.txt </dev/null\n\
                     echo \"$?.\" >code-{n}.txt\n"
                )
            },
            |n| {
                format!(
                    "@\"{DECK}\" {args} >out-{n}.txt 2>err-{n}.txt <nul\r\n\
                     @>code-{n}.txt echo %errorlevel%.\r\n"
                )
            },
        )
        .ended(args)
    }

    /// [`Self::receiver`], its output read through pipes to their end.
    fn piped_receiver(&self, args: &[&str]) -> Receiver {
        let piped = format!("piped-{}.txt", self.requests.get());
        std::fs::write(self.home.join(piped), "").expect("ask for pipes");
        self.receiver(args)
    }

    /// Have the pane's agent start `dot-agent-deck <args>` through
    /// [`pane_relay`] and go on.
    fn receiver(&self, args: &[&str]) -> Receiver {
        let relay = std::env::current_exe().expect("this test's executable");
        let relay = relay.to_str().expect("UTF-8");
        prepare(&self.home, self.requests.get(), args);
        // `nohup`, because the pane's terminal goes away with the daemon.
        self.request(
            |n| {
                format!(
                    "{RELAY}={n} nohup '{relay}' --exact pane_relay --nocapture \
                     >relay-{n}.txt 2>&1 </dev/null &\n"
                )
            },
            |n| {
                format!(
                    "@set {RELAY}={n}\r\n\
                     @start \"\" /b \"{relay}\" --exact pane_relay --nocapture \
                     >relay-{n}.txt 2>&1 <nul\r\n"
                )
            },
        )
    }

    /// `dot-agent-deck <args>` with the environment of the pane's agent.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(DECK);
        command
            .args(args)
            .env_clear()
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .current_dir(&self.home);
        command
    }

    /// Run `agent`'s hook with `payload` on its stdin.
    fn hook(&self, agent: &str, payload: &Value) -> Outcome {
        let hook = self.receiver(&["hook", "--agent", agent]);
        hook.write(&payload.to_string());
        hook.close_stdin();
        hook.ended("hook")
    }

    /// This agent's messages as its own `inbox list` shows them.
    fn listing(&self) -> Value {
        let output = self
            .command(&["inbox", "list", "--json"])
            .stdin(Stdio::null())
            .output()
            .expect("run `inbox list`");
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|e| panic!("`inbox list` ({e}): {output:?}"))
    }

    fn message(&self, id: &str) -> Value {
        self.listing()["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|message| message["id"] == id)
            .cloned()
            .unwrap_or_default()
    }

    fn is(&self, id: &str, state: &str) -> bool {
        self.message(id)["state"]
            .to_string()
            .to_ascii_lowercase()
            .contains(state)
    }

    /// Wait until message `id` is settled, and assert it was handed over
    /// `deliveries` times.
    fn assert_settled(&self, id: &str, deliveries: u64) {
        assert!(
            wait_until(WAIT, || self.is(id, "acknowledged")),
            "the message was handed over and never settled: {}",
            self.listing()
        );
        let message = self.message(id);
        assert_eq!(message["deliveries"], deliveries, "{message}");
    }
}

impl Drop for Deck {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = std::fs::read(self.dir.path().join("state").join("daemon.log"));
            let log = String::from_utf8_lossy(&log.unwrap_or_default()).into_owned();
            let tail = log.lines().rev().take(40).collect::<Vec<_>>();
            eprintln!("the end of daemon.log:");
            tail.iter().rev().for_each(|line| eprintln!("{line}"));
        }
        let _ = std::fs::write(self.home.join("stop"), "");
        if !self.agent.is_empty() && matches!(self.daemon.try_wait(), Ok(None)) {
            let _ = self.runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), self.client.stop_agent(&self.agent))
                    .await
            });
        }
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

/// A command the pane's agent started, known by the files it and the test
/// share: `in` (what to write to its stdin), `close` (then close it), `kill`,
/// `pid`, `out`, `err` and, once it has ended, `code`. With `piped` there, its
/// output goes through pipes, and `eof` appears once both have ended.
struct Receiver {
    home: PathBuf,
    n: u32,
}

impl Receiver {
    fn file(&self, name: &str) -> PathBuf {
        self.home.join(format!("{name}-{}.txt", self.n))
    }

    fn read(&self, name: &str) -> String {
        String::from_utf8_lossy(&std::fs::read(self.file(name)).unwrap_or_default()).into_owned()
    }

    /// Write `text` to its stdin.
    fn write(&self, text: &str) {
        std::fs::OpenOptions::new()
            .append(true)
            .open(self.file("in"))
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .expect("write the command's input");
    }

    /// Close its stdin, as an agent does with a hook's.
    fn close_stdin(&self) {
        std::fs::write(self.file("close"), "").expect("close the command's input");
    }

    fn exited(&self) -> bool {
        self.read("code").contains('.')
    }

    /// The process the command runs as, held so that its end can be waited
    /// for whatever ends it.
    #[cfg(windows)]
    fn process(&self) -> std::os::windows::io::OwnedHandle {
        use std::os::windows::io::FromRawHandle as _;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
        assert!(
            wait_until(WAIT, || self.read("pid").contains('.')),
            "the relay never named the command's process"
        );
        let pid = self.read("pid");
        let pid: u32 = pid.trim_end_matches('.').parse().expect("a process id");
        // SAFETY: no pointer is passed; a null answer is checked below.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(
            !handle.is_null(),
            "open process {pid}: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: the handle was just opened, is owned by nobody else and
        // closes once.
        unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) }
    }

    /// Wait for it to end.
    fn ended(&self, what: &str) -> Outcome {
        let ended = wait_until(WAIT, || self.exited());
        let outcome = Outcome {
            code: self
                .read("code")
                .split('.')
                .next()
                .and_then(|code| code.parse().ok()),
            stdout: self.read("out"),
            stderr: self.read("err"),
        };
        assert!(
            ended,
            "`{what}` was still running: {outcome:?}; its relay: {:?}",
            self.read("relay")
        );
        outcome
    }

    /// Kill it, with nothing more written or read, and have the process that
    /// started it start `dot-agent-deck <args>` in its place.
    fn replace(self, args: &[&str]) -> Self {
        // Out of the way of the numbers the agent's own requests get.
        let next = Self {
            home: self.home.clone(),
            n: self.n + 1000,
        };
        prepare(&next.home, next.n, args);
        std::fs::write(self.file("then"), format!("{}.", next.n)).expect("name the next command");
        std::fs::write(self.file("kill"), "").expect("kill the command");
        assert!(
            wait_until(WAIT, || self.exited()),
            "a killed command is still there; its relay: {:?}",
            self.read("relay")
        );
        next
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let _ = std::fs::write(self.file("kill"), "");
    }
}

/// Write what [`pane_relay`] needs to run `dot-agent-deck <args>` as receiver
/// `n`.
fn prepare(home: &Path, n: u32, args: &[&str]) {
    std::fs::write(home.join(format!("in-{n}.txt")), "").expect("create the command's input");
    std::fs::write(home.join(format!("args-{n}.txt")), json!(args).to_string())
        .expect("write the command's arguments");
}

/// Names the [`Receiver`] a [`pane_relay`] is for.
const RELAY: &str = "DAD_TEST_RECEIVER";

/// Not a test of its own: the program the pane's agent starts to run a hook or
/// a waiter ([`Deck::receiver`]). In an ordinary run it does nothing.
#[test]
fn pane_relay() {
    let Some(n) = std::env::var(RELAY).ok().and_then(|n| n.parse().ok()) else {
        return;
    };
    let home = std::env::current_dir().expect("the pane's folder");
    // Off the pane's console, which ends what is attached to it when the
    // daemon goes away.
    #[cfg(windows)]
    // SAFETY: the call takes nothing; with no console to leave it only fails.
    unsafe {
        windows_sys::Win32::System::Console::FreeConsole();
    }
    let mut next = Some(n);
    while let Some(n) = next {
        next = relay(&home, n);
    }
}

/// Run the command of receiver `n` until it ends, and answer the one to start
/// in its place, if the test named one.
fn relay(home: &Path, n: u32) -> Option<u32> {
    // `Receiver`'s drop would kill a command that is not there any more.
    let shared = std::mem::ManuallyDrop::new(Receiver {
        home: home.to_path_buf(),
        n,
    });
    let args: Vec<String> =
        serde_json::from_str(&shared.read("args")).expect("a list of arguments");
    let create = |name: &str| std::fs::File::create(shared.file(name)).expect("create an output");
    let mut command = Command::new(DECK);
    let (out, err) = (create("out"), create("err"));
    let piped = shared.file("piped").exists();
    command
        .args(args)
        .env_remove(RELAY)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut sinks = Some((out, err));
    if !piped {
        let (out, err) = sinks.take().expect("just created");
        command.stdout(out).stderr(err);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().expect("start the command");
    let _ = std::fs::write(shared.file("pid"), format!("{}.", child.id()));
    let readers = sinks.map(|(mut out, mut err)| {
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        [
            std::thread::spawn(move || std::io::copy(&mut stdout, &mut out).is_ok()),
            std::thread::spawn(move || std::io::copy(&mut stderr, &mut err).is_ok()),
        ]
    });
    let mut stdin = child.stdin.take();
    let mut taken = 0;
    let deadline = Instant::now() + 3 * WAIT;
    let status = loop {
        // Read before the input is, so nothing written ahead of it is missed.
        let close = shared.file("close").exists();
        let mut text = Vec::new();
        let input = std::fs::File::open(shared.file("in")).and_then(|mut file| {
            file.seek(std::io::SeekFrom::Start(taken))?;
            file.read_to_end(&mut text)
        });
        if let Some(stdin) = &mut stdin {
            // A command that has ended takes nothing: what it did is the
            // finding, not this write.
            let _ = stdin.write_all(&text).and_then(|()| stdin.flush());
        }
        taken += text.len() as u64;
        if close {
            stdin = None;
        }
        // The input is gone once the test and its folder are.
        if input.is_err() || shared.file("kill").exists() || Instant::now() >= deadline {
            let _ = child.kill();
        }
        if let Some(status) = child.try_wait().expect("poll the command") {
            break status;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let code = status.code().map_or("killed".into(), |c| c.to_string());
    let _ = std::fs::write(shared.file("code"), format!("{code}."));
    if let Some(readers) = readers {
        for reader in readers {
            let _ = reader.join();
        }
        let _ = std::fs::write(shared.file("eof"), "");
    }
    shared.read("then").strip_suffix('.')?.parse().ok()
}

/// `inbox wait --stream`, spoken to as `src/inbox_receiver.js` speaks to it.
struct Stream {
    watcher: Receiver,
    read: usize,
    sequence: u64,
    question: u64,
}

impl Stream {
    /// Start the watcher and wait until the deck registered it.
    fn open(deck: &Deck) -> Self {
        Self::over(deck.receiver(&Self::args()))
    }

    /// Kill the watcher and have the process it ran under, which lives on as
    /// OpenCode does, start another.
    fn replace(self) -> Self {
        Self::over(self.watcher.replace(&Self::args()))
    }

    fn args() -> [&'static str; 7] {
        const INTEGRATION: &str = "3";
        assert_eq!(INTEGRATION, ADAPTER_INTEGRATION.to_string());
        [
            "inbox",
            "wait",
            "--agent",
            "opencode",
            "--stream",
            "--adapter-integration",
            INTEGRATION,
        ]
    }

    fn over(watcher: Receiver) -> Self {
        let mut stream = Self {
            watcher,
            read: 0,
            sequence: 0,
            question: 0,
        };
        let registration = stream.next("the deck's registration of the stream", |line| {
            line.get("registered").is_some()
        });
        // The component holds nothing an earlier watcher was given.
        let unknown: Vec<Value> = registration["resume"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|attempt| {
                let mut answer = attempt.clone();
                answer["answer"] = json!("unknown");
                answer
            })
            .collect();
        stream.send(json!({"resume_answers": unknown}), &[], 0);
        stream
    }

    /// The next line `wanted` accepts. Fails when the watcher ends first.
    fn next(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let mut found = None;
        wait_until(WAIT, || {
            let ended = self.watcher.exited();
            let text = std::fs::read(self.watcher.file("out")).unwrap_or_default();
            while let Some(end) = text[self.read..].iter().position(|b| *b == b'\n') {
                let line = serde_json::from_slice::<Value>(&text[self.read..self.read + end]);
                self.read += end + 1;
                if let Ok(line) = line
                    && wanted(&line)
                {
                    found = Some(line);
                    return true;
                }
            }
            ended
        });
        found.unwrap_or_else(|| {
            panic!(
                "`inbox wait --stream` never passed on {what}; exit code: {:?}; \
                 stdout: {:?}; stderr: {:?}; its relay: {:?}",
                self.watcher.read("code"),
                self.watcher.read("out"),
                self.watcher.read("err"),
                self.watcher.read("relay"),
            )
        })
    }

    /// The next message, and the attempt it is.
    fn message(&mut self, body: &str) -> (Value, Value) {
        let line = self.next("the waiting message", |line| {
            line["messages"].as_array().is_some_and(|m| !m.is_empty())
        });
        let message = line["messages"][0].clone();
        assert!(
            message["text"].as_str().is_some_and(|t| t.contains(body)),
            "{line}"
        );
        let attempt = json!({"id": message["id"], "a": message["a"], "e": message["e"]});
        (message, attempt)
    }

    /// Send `control`, with what the component holds now.
    fn send(&mut self, mut control: Value, held: &[&Value], seen: u64) {
        self.sequence += 1;
        control["possess"] = json!({"seq": self.sequence, "seen": seen, "held": held});
        self.watcher.write(&format!("{control}\n"));
    }

    /// Report that `attempt` reached `stage`.
    fn report(&mut self, stage: &str, attempt: &Value) {
        self.watcher
            .write(&format!("{}\n", json!({stage: [attempt]})));
    }

    /// Hand `message` to the agent: ask the deck for the final approval, then
    /// report it handed over and the agent started on it.
    fn acknowledge(&mut self, message: &Value, attempt: &Value) {
        let seen = message["d"].as_u64().expect("a delivery number");
        self.question += 1;
        let question = self.question;
        let mut may = attempt.clone();
        may["q"] = json!(question);
        self.send(json!({"may": may}), &[attempt], seen);
        let answer = self.next("the deck's approval", |line| {
            line["grant"]["q"] == json!(question)
        });
        assert_eq!(answer["grant"]["ok"], true, "{answer}");
        // As the plugin does: a stage report goes on a line of its own, and
        // the snapshot that no longer holds the message on the next. The
        // command adds what it is still writing the receipt of to that one.
        self.report("handed", attempt);
        self.report("committed", attempt);
        self.send(json!({}), &[], seen);
    }
}

/// The line the doorbell submits as the agent's prompt for message `id`.
fn doorbell(id: &str) -> String {
    format!(" dot-agent-deck: message {id} waiting, run: dot-agent-deck inbox fetch")
}

/// Assert that `text` is the deck's hand-over of message `id`, its block named
/// as the first delivery and `body` in it once.
fn assert_hands_over(text: &str, id: &str, body: &str, printed: &Outcome) {
    assert!(
        text.contains(&format!("[dot-agent-deck message {id} delivery 1.1 from "))
            && text.contains(&format!("[end of dot-agent-deck message {id}"))
            && text.matches(body).count() == 1,
        "the message was not handed over; the command printed {printed:?}"
    );
}

/// The JSON a hook printed, or null when it printed none.
fn printed_json(outcome: &Outcome) -> Value {
    serde_json::from_str(&outcome.stdout).unwrap_or_default()
}

/// Scenario: Post a message to a pane and have the pane's agent run the real `dot-agent-deck inbox fetch`. It prints the message and exits 0, and the message is settled after that one delivery; the same command run again prints none of it.
#[spec("inbox/receivers/001")]
#[test]
fn receivers_001_fetch_prints_a_waiting_message_once_and_settles_it() {
    let deck = Deck::start();
    let body = "FETCHED-TASK-4c1e\nsecond line";
    let id = deck.post(body);

    let first = deck.run_in_pane("inbox fetch");
    assert_hands_over(
        &first.stdout.replace("\r\n", "\n"),
        &id,
        "FETCHED-TASK-4c1e",
        &first,
    );
    assert!(first.stdout.contains("second line"), "{first:?}");
    assert_eq!(first.code, Some(0), "{first:?}");
    deck.assert_settled(&id, 1);

    let again = deck.run_in_pane("inbox fetch");
    assert_eq!(again.code, Some(0), "{again:?}");
    assert!(!again.stdout.contains("FETCHED-TASK-4c1e"), "{again:?}");
    deck.assert_settled(&id, 1);
}

/// Scenario: Post a message to a pane and have the pane's agent run the real `dot-agent-deck inbox fetch --json`. It prints one JSON object whose `messages` holds that message with its id and text, and the message is settled; run again, `messages` is empty.
#[spec("inbox/receivers/002")]
#[test]
fn receivers_002_fetch_json_hands_the_message_over_as_json() {
    let deck = Deck::start();
    let body = "FETCHED-AS-JSON-91d7";
    let id = deck.post(body);

    let first = deck.run_in_pane("inbox fetch --json");
    let answer = printed_json(&first);
    let text = answer["messages"][0]["text"].as_str().unwrap_or_default();
    assert_hands_over(text, &id, body, &first);
    assert_eq!(answer["messages"][0]["id"], json!(id), "{first:?}");
    assert_eq!(
        answer["messages"].as_array().map(Vec::len),
        Some(1),
        "{first:?}"
    );
    assert_eq!(first.code, Some(0), "{first:?}");
    deck.assert_settled(&id, 1);

    let again = deck.run_in_pane("inbox fetch --json");
    assert_eq!(printed_json(&again), json!({"messages": []}), "{again:?}");
}

/// Scenario: With no message posted, have the pane's agent run the real `dot-agent-deck inbox fetch`, plain and with `--json`. Both exit 0; the plain one says that no messages are waiting and the other prints an empty `messages` list.
#[spec("inbox/receivers/003")]
#[test]
fn receivers_003_fetch_with_nothing_waiting_says_so_and_succeeds() {
    let deck = Deck::start();

    let plain = deck.run_in_pane("inbox fetch");
    assert!(
        plain
            .stdout
            .contains("No dot-agent-deck messages are waiting."),
        "{plain:?}"
    );
    assert_eq!(plain.code, Some(0), "{plain:?}");

    let as_json = deck.run_in_pane("inbox fetch --json");
    assert_eq!(
        printed_json(&as_json),
        json!({"messages": []}),
        "{as_json:?}"
    );
    assert_eq!(as_json.code, Some(0), "{as_json:?}");
}

/// A Claude Code session transcript that shows nothing of a message yet.
fn new_transcript(deck: &Deck) -> PathBuf {
    let transcript = deck.home.join("session.jsonl");
    std::fs::write(
        &transcript,
        "{\"type\":\"summary\",\"summary\":\"earlier\"}\n",
    )
    .expect("write the transcript");
    transcript
}

/// Claude Code's prompt hook payload for the doorbell line of message `id`.
fn doorbell_prompt(deck: &Deck, id: &str, transcript: &Path) -> Value {
    json!({"session_id": "claude-session", "hook_event_name": "UserPromptSubmit",
        "prompt": doorbell(id), "cwd": deck.home, "transcript_path": transcript})
}

/// Have the transcript show that Claude Code took `context` from the hook.
fn show_taken(transcript: &Path, context: &str) {
    let taken = json!({"type": "attachment", "attachment": {
        "type": "hook_additional_context", "content": [context],
        "hookName": "UserPromptSubmit", "hookEvent": "UserPromptSubmit"}});
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(transcript)
        .expect("open the transcript");
    writeln!(file, "{taken}").expect("append to the transcript");
}

/// Scenario: Post a message, then give the real Claude Code prompt hook the doorbell line as the submitted prompt, with a payload naming the session transcript. The hook prints the message as the prompt's additional context, and the message is settled once the transcript shows that Claude Code took it.
#[spec("inbox/receivers/004")]
#[test]
fn receivers_004_claude_codes_prompt_hook_answers_a_doorbell_with_the_message() {
    let deck = Deck::start();
    let body = "CLAUDE-PROMPT-TASK-70ab";
    let transcript = new_transcript(&deck);
    let id = deck.post(body);

    let hook = deck.hook("claude-code", &doorbell_prompt(&deck, &id, &transcript));
    let answer = printed_json(&hook);
    let output = &answer["hookSpecificOutput"];
    let context = output["additionalContext"].as_str().unwrap_or_default();
    assert_hands_over(context, &id, body, &hook);
    assert_eq!(output["hookEventName"], "UserPromptSubmit", "{hook:?}");
    assert_eq!(hook.code, Some(0), "{hook:?}");

    show_taken(&transcript, context);
    deck.assert_settled(&id, 1);
}

/// Scenario: Arm the real Claude Code waiter as its SessionStart hook does, then post a message. The waiter ends with exit code 2, which wakes Claude Code, and the message on stderr; the notification Claude Code makes of it, submitted through the real prompt hook, settles the message.
#[spec("inbox/receivers/005")]
#[test]
fn receivers_005_claude_codes_waiter_wakes_it_with_the_message() {
    let deck = Deck::start();
    let body = "CLAUDE-WAITER-TASK-e25f";
    let waiter = deck.receiver(&["inbox", "wait", "--agent", "claude-code"]);
    waiter.write(
        &json!({"session_id": "claude-session", "hook_event_name": "SessionStart",
            "source": "startup", "cwd": deck.home})
        .to_string(),
    );
    waiter.close_stdin();
    // A waiter that gave up is told from one that delivers below.
    wait_until(WAIT, || waiter.exited() || deck.listing()["armed"] == 1);

    let id = deck.post(body);
    let woken = waiter.ended("inbox wait");
    assert_hands_over(&woken.stderr, &id, body, &woken);
    assert_eq!(woken.code, Some(2), "{woken:?}");
    assert_eq!(woken.stdout, "", "{woken:?}");

    let notification = format!(
        "<task-notification><system-reminder>Stop hook blocking error from command inbox wait: {}</system-reminder></task-notification>",
        woken.stderr
    );
    let hook = deck.hook(
        "claude-code",
        &json!({"session_id": "claude-session", "hook_event_name": "UserPromptSubmit",
            "prompt": notification, "cwd": deck.home}),
    );
    assert_eq!(hook.code, Some(0), "{hook:?}");
    deck.assert_settled(&id, 1);
}

/// Scenario: Post a message, then give the real Codex prompt hook the doorbell line as the submitted prompt. The hook prints the message as the prompt's additional context and the message is settled.
#[spec("inbox/receivers/006")]
#[test]
fn receivers_006_codexs_prompt_hook_answers_a_doorbell_with_the_message() {
    let deck = Deck::start();
    let body = "CODEX-PROMPT-TASK-1b83";
    let id = deck.post(body);

    let hook = deck.hook(
        "codex",
        &json!({"session_id": "codex-session", "hook_event_name": "UserPromptSubmit",
            "prompt": doorbell(&id), "cwd": deck.home}),
    );
    let answer = printed_json(&hook);
    let context = answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_default();
    assert_hands_over(context, &id, body, &hook);
    assert_eq!(hook.code, Some(0), "{hook:?}");
    deck.assert_settled(&id, 1);
}

/// Scenario: Post a message, then run the real Codex Stop hook as Codex ends a turn. The hook prints a `block` decision whose reason is the message, so Codex goes on with it, and the message is settled; the next Stop prints no decision.
#[spec("inbox/receivers/007")]
#[test]
fn receivers_007_codexs_turn_end_hook_goes_on_with_the_message() {
    let deck = Deck::start();
    let body = "CODEX-STOP-TASK-d04c";
    let stop = json!({"session_id": "codex-session", "hook_event_name": "Stop",
        "cwd": deck.home});
    let id = deck.post(body);

    let hook = deck.hook("codex", &stop);
    let answer = printed_json(&hook);
    assert_hands_over(
        answer["reason"].as_str().unwrap_or_default(),
        &id,
        body,
        &hook,
    );
    assert_eq!(answer["decision"], "block", "{hook:?}");
    assert_eq!(hook.code, Some(0), "{hook:?}");
    deck.assert_settled(&id, 1);

    let again = deck.hook("codex", &stop);
    assert!(printed_json(&again).get("decision").is_none(), "{again:?}");
}

/// `tests/fixtures/antigravity/<name>`, captured from a real `agy`, with
/// `changes` made to it.
fn antigravity(name: &str, changes: Value) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/antigravity")
        .join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let mut payload: Value = serde_json::from_str(&text).expect("a JSON payload");
    for (key, value) in changes.as_object().expect("an object") {
        payload[key] = value.clone();
    }
    payload
}

/// Scenario: Post a message, then give the real Antigravity prompt hook (`PreInvocation`) a captured payload whose prompt is the doorbell line. The hook prints the message as the injected system message `agy` reads and the message is settled.
#[spec("inbox/receivers/008")]
#[test]
fn receivers_008_antigravitys_prompt_hook_answers_a_doorbell_with_the_message() {
    let deck = Deck::start();
    let body = "ANTIGRAVITY-PROMPT-TASK-5ee2";
    let id = deck.post(body);

    let hook = deck.hook(
        "antigravity",
        &antigravity(
            "pre-invocation.json",
            json!({"lastUserInput": doorbell(&id)}),
        ),
    );
    let answer = printed_json(&hook);
    let message = answer["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap_or_default();
    assert_hands_over(message, &id, body, &hook);
    assert_eq!(hook.code, Some(0), "{hook:?}");
    deck.assert_settled(&id, 1);
}

/// Scenario: Post a message, then run the real Antigravity Stop hook on the payload captured at the end of an ordinary turn. The hook prints a `continue` decision whose reason is the message, so `agy` goes on with it, and the message is settled.
#[spec("inbox/receivers/009")]
#[test]
fn receivers_009_antigravitys_turn_end_hook_goes_on_with_the_message() {
    let deck = Deck::start();
    let body = "ANTIGRAVITY-STOP-TASK-c6f9";
    let id = deck.post(body);

    let hook = deck.hook("antigravity", &antigravity("stop.json", json!({})));
    let answer = printed_json(&hook);
    assert_hands_over(
        answer["reason"].as_str().unwrap_or_default(),
        &id,
        body,
        &hook,
    );
    assert_eq!(answer["decision"], "continue", "{hook:?}");
    assert_eq!(hook.code, Some(0), "{hook:?}");
    deck.assert_settled(&id, 1);
}

/// Scenario: Open the message stream OpenCode and Pi use, with the real `inbox wait --stream`, and post two messages one after the other. The stream hands over each one and the deck settles it once the stream reports that the agent started on it; when the daemon is then killed, the command ends by itself with exit code 0. On Windows the daemon's end ends every process of the pane, so there the command is gone soon after it.
#[spec("inbox/receivers/010")]
#[test]
fn receivers_010_the_stream_delivers_two_messages_and_ends_with_the_daemon() {
    let mut deck = Deck::start();
    let mut stream = Stream::open(&deck);
    for body in ["STREAMED-TASK-ONE-a17b", "STREAMED-TASK-TWO-f3d8"] {
        let id = deck.post(body);
        let (message, attempt) = stream.message(body);
        assert_eq!(message["id"], json!(id), "{message}");
        stream.acknowledge(&message, &attempt);
        deck.assert_settled(&id, 1);
    }

    #[cfg(windows)]
    let process = stream.watcher.process();
    deck.daemon.kill().expect("kill the daemon");
    deck.daemon.wait().expect("wait for the daemon");
    #[cfg(not(windows))]
    {
        let ended = stream.watcher.ended("inbox wait --stream");
        assert_eq!(ended.code, Some(0), "{ended:?}");
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        let limit = u32::try_from(WAIT.as_millis()).expect("a short wait");
        // SAFETY: `process` holds the handle open for the whole call.
        let waited = unsafe { WaitForSingleObject(process.as_raw_handle(), limit) };
        assert_eq!(
            waited, WAIT_OBJECT_0,
            "`inbox wait --stream` is still running without its daemon"
        );
    }
}

/// Scenario: The real `inbox wait --stream` is handed a message and is killed before it reports anything about it. The message is not lost: the stream the same process starts in its place is handed the message again, marked as a possible repeat, and acknowledging that one settles it.
#[spec("inbox/receivers/011")]
#[test]
fn receivers_011_a_message_a_killed_receiver_took_is_offered_again() {
    let deck = Deck::start();
    let body = "TAKEN-AND-DROPPED-TASK-28c5";
    let mut taken = Stream::open(&deck);
    let id = deck.post(body);
    taken.message(body);
    let mut replacement = taken.replace();
    let (message, attempt) = replacement.message(body);
    assert_eq!(message["id"], json!(id), "{message}");
    assert!(
        message["text"]
            .as_str()
            .is_some_and(|text| text.contains(&format!("may repeat dot-agent-deck message {id}"))),
        "the second hand-over is not marked: {message}"
    );
    replacement.acknowledge(&message, &attempt);
    deck.assert_settled(&id, 2);
}

/// Scenario: Run the real `inbox fetch` with a message waiting and nobody reading its output, so nothing it prints can reach the agent. It exits with a failure and the message is not settled; the next `inbox fetch`, run by the pane's agent, prints the message and settles it.
#[spec("inbox/receivers/012")]
#[test]
fn receivers_012_a_fetch_nobody_could_read_leaves_the_message_for_the_next_one() {
    let deck = Deck::start();
    let body = "PRINTED-TO-NOBODY-TASK-63b0";
    let id = deck.post(body);

    let (reader, writer) = std::io::pipe().expect("a pipe");
    drop(reader);
    let status = deck
        .command(&["inbox", "fetch"])
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(Stdio::null())
        .status()
        .expect("run `inbox fetch`");
    assert!(!status.success(), "{status}");
    assert!(!deck.is(&id, "acknowledged"), "{}", deck.listing());

    let fetched = deck.run_in_pane("inbox fetch");
    assert!(
        fetched.stdout.contains(body),
        "the message was not offered again: {fetched:?}; {}",
        deck.listing()
    );
    assert!(
        wait_until(WAIT, || deck.is(&id, "acknowledged")),
        "{}",
        deck.listing()
    );
}

/// Scenario: With a message waiting, run the real `inbox fetch` outside the pane: with the pane's environment but no token, and with the token the deck gave another pane. Neither prints any of the message, which stays waiting; run with the pane's own environment, it prints the message.
#[spec("inbox/receivers/013")]
#[test]
fn receivers_013_a_fetch_is_served_by_the_token_it_presents() {
    let deck = Deck::start();
    let other = deck.dir.path().join("other");
    std::fs::create_dir_all(&other).expect("create the other pane's directory");
    let (other_agent, other_env) = deck.start_pane("other-pane", &other);
    let (_, other_token) = other_env
        .into_iter()
        .find(|(name, _)| name == TOKEN)
        .expect("checked at the start");
    let body = "FOR-ITS-OWN-AGENT-TASK-a94d";
    let id = deck.post(body);
    let fetch = || {
        let mut command = deck.command(&["inbox", "fetch"]);
        command.stdin(Stdio::null());
        command
    };

    let mut no_token = fetch();
    no_token.env_remove(TOKEN);
    let mut others_token = fetch();
    others_token.env(TOKEN, other_token);
    for (what, mut command) in [
        ("no token", no_token),
        ("another pane's token", others_token),
    ] {
        let output = command.output().expect("run `inbox fetch`");
        let printed =
            String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
        assert!(!printed.contains(body), "{what}: {output:?}");
        let message = deck.message(&id);
        assert!(deck.is(&id, "queued"), "{what}: {message}");
        assert_eq!(message["deliveries"], 0, "{what}: {message}");
    }

    let output = fetch().output().expect("run `inbox fetch`");
    let own = Outcome {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    };
    assert_hands_over(&own.stdout, &id, body, &own);
    assert_eq!(own.code, Some(0), "{own:?}");
    deck.assert_settled(&id, 1);

    let _ = std::fs::write(other.join("stop"), "");
    let _ = deck.runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(10),
            deck.client.stop_agent(&other_agent),
        )
        .await
    });
}

/// Scenario: Give the real Claude Code prompt hook a doorbell prompt, reading its output through pipes to their end as Claude Code does, while the transcript does not show the message yet. Both outputs end soon after the hook exits, with the message still unsettled, so the agent does not wait for the process that watches the transcript; once the transcript shows the message, it is settled.
#[spec("inbox/receivers/014")]
#[test]
fn receivers_014_the_prompt_hooks_output_ends_before_the_message_is_settled() {
    let deck = Deck::start();
    let body = "CLAUDE-NOT-KEPT-WAITING-TASK-3f6e";
    let transcript = new_transcript(&deck);
    let id = deck.post(body);

    let hook = deck.piped_receiver(&["hook", "--agent", "claude-code"]);
    hook.write(&doorbell_prompt(&deck, &id, &transcript).to_string());
    hook.close_stdin();
    hook.ended("hook");
    // Well under the 20 seconds and more the transcript is watched for.
    let ended = wait_until(Duration::from_secs(10), || hook.file("eof").exists());
    let hook = hook.ended("hook");
    let answer = printed_json(&hook);
    let context = answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_default();
    assert_hands_over(context, &id, body, &hook);
    assert!(ended, "the hook exited and its output never ended");
    assert!(!deck.is(&id, "acknowledged"), "{}", deck.message(&id));

    show_taken(&transcript, context);
    deck.assert_settled(&id, 1);
}
