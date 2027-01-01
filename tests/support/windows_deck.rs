//! The real daemon on native Windows, for tests that drive it as a client
//! does: the built deck started with the creation flags the deck starts its
//! daemon with, on pipes and in a state folder of its own (PRD #2828). Its
//! stand-in agents are the test binary itself, run again with one of its
//! `stand_in_*` tests named, which do nothing in an ordinary run.

#![allow(dead_code)] // Each test file uses a different subset.

#[path = "pane_output.rs"]
pub mod pane_output;
#[path = "process_identity.rs"]
pub mod process_identity;
#[path = "../../src/test_temp.rs"]
pub mod test_temp;

use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use dot_agent_deck::agent_pty::TabMembership;
use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery, StartAgentOptions};
use dot_agent_deck::daemon_protocol::{KIND_STREAM_IN, write_frame};
use dot_agent_deck::event::PreparedOrchestration;
use dot_agent_deck::platform::transport::TransportWriteHalf;
use pane_output::{Next, PaneOutput};
pub use process_identity::Process;
use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};

/// How long a daemon or a pane may take to do what is waited for. Generous for
/// a debug build on a loaded runner; every wait ends as soon as it is done.
pub const WAIT: Duration = Duration::from_secs(60);

/// Names the folder a stand-in writes what it did to; set only for one.
pub const STAND_IN_DIR: &str = "DAD_TEST_STAND_IN_DIR";

pub fn system32() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join("System32")
}

pub fn wait_until(limit: Duration, mut holds: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if holds() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("client runtime")
}

/// The daemon serving `attach`, or `None` when none does.
pub fn serving(runtime: &tokio::runtime::Runtime, attach: &Path) -> Option<Process> {
    runtime.block_on(async {
        let stream = dot_agent_deck::platform::ipc::IpcStream::connect(attach)
            .await
            .ok()?;
        Process::of(dot_agent_deck::platform::peercred::peer_pid(&stream).ok()?)
    })
}

/// The hook and attach pipes of the daemon `name` under `dir`.
pub fn pipes(dir: &Path, name: &str) -> (String, String) {
    let unique = dir.file_name().expect("named").to_string_lossy();
    let pipe = |role: &str| format!(r"\\.\pipe\dot-agent-deck-{unique}-{name}-{role}");
    (pipe("hook"), pipe("attach"))
}

/// The variables that keep a daemon under `dir` away from the developer's own
/// deck, agents and settings, with nothing but the system's programs on `PATH`.
pub fn isolated(dir: &Path, name: &str) -> Vec<(String, String)> {
    let text = |path: PathBuf| path.to_str().expect("UTF-8 path").to_string();
    let home = dir.join(format!("{name}-home"));
    std::fs::create_dir_all(&home).expect("create the home folder");
    let (hook, attach) = pipes(dir, name);
    vec![
        ("PATH".into(), text(system32())),
        ("CLAUDE_CONFIG_DIR".into(), text(home.join(".claude"))),
        ("CODEX_HOME".into(), text(home.join(".codex"))),
        ("DOT_AGENT_DECK_SOCKET".into(), hook),
        ("DOT_AGENT_DECK_ATTACH_SOCKET".into(), attach),
        ("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS".into(), "0".into()),
        (
            "DOT_AGENT_DECK_STATE_DIR".into(),
            text(dir.join(format!("{name}-state"))),
        ),
        (
            "DOT_AGENT_DECK_SCHEDULES".into(),
            text(dir.join(format!("{name}-schedules.toml"))),
        ),
        // A daemon this test lost track of ends by itself.
        ("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS".into(), "240".into()),
    ]
}

/// A role of a test's team; the first is the one that leads it.
#[derive(Debug, Clone, Copy)]
pub struct Role {
    pub team: &'static str,
    pub index: usize,
    pub name: &'static str,
    /// The id of the pane it is started in.
    pub pane: &'static str,
}

/// How a test's daemon is started.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Start {
    /// As the TUI and the CLI start one (`platform::detach`).
    Detached,
    /// By `daemon supervise`, which the logon task runs.
    Supervised,
}

pub struct Daemon {
    /// The deck's program it runs.
    pub program: PathBuf,
    pub started: Child,
    pub process: Process,
    pub attach: PathBuf,
    pub runtime: tokio::runtime::Runtime,
    pub dir: tempfile::TempDir,
    how: Start,
    /// What its environment holds besides [`isolated`].
    more: Vec<(String, String)>,
}

/// The daemon's log, in its folder.
const LOG: &str = "daemon.log";

/// `program` on the files and pipes of the daemon under `dir`, with `more` in
/// its environment.
fn deck_command(dir: &Path, program: &Path, more: &[(String, String)]) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("DOT_AGENT_DECK_") {
            command.env_remove(name);
        }
    }
    command
        .envs(isolated(dir, "deck"))
        .env("DOT_AGENT_DECK_LOG", dir.join(LOG))
        .envs(more.iter().cloned())
        .current_dir(dir);
    command
}

/// Start `program` as the daemon whose files are in `dir`.
fn launch(dir: &Path, program: &Path, how: Start, more: &[(String, String)]) -> Child {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("daemon-output"))
        .expect("a log file");
    let mut command = deck_command(dir, program, more);
    command
        // Why a pane's screen was read or not, for a failed test's output.
        .env("RUST_LOG", "pane_layout=debug")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    match how {
        Start::Detached => command
            .args(["daemon", "serve"])
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP),
        Start::Supervised => command.args(["daemon", "supervise"]),
    };
    command.spawn().expect("start the daemon")
}

impl Daemon {
    pub fn start(how: Start) -> Self {
        Self::start_with(how, &[])
    }

    /// [`Self::start`], the daemon's environment holding `more` too.
    pub fn start_with(how: Start, more: &[(&str, &str)]) -> Self {
        let dir = test_temp::tempdir().expect("tempdir");
        let program = PathBuf::from(env!("CARGO_BIN_EXE_dot-agent-deck"));
        Self::start_in(dir, program, how, more)
    }

    /// [`Self::start_with`], the deck an installed one: a copy of it outside
    /// cargo's build folder, first on `PATH`. The deck writes no path of a
    /// build folder into an agent's configuration, so a Codex whose hooks it
    /// is to install needs one. Beside it is a `codex` that runs this test
    /// binary's [`CODEX_APP_SERVER`], which the deck asks for the hooks to
    /// trust.
    pub fn start_installed(how: Start, more: &[(&str, &str)]) -> Self {
        Self::start_installed_with(how, more, &[], |_| {})
    }

    /// [`Self::start_installed`], the folders `beside` on `PATH` too, and
    /// `prepare` run on the install folder before the daemon starts.
    pub fn start_installed_with(
        how: Start,
        more: &[(&str, &str)],
        beside: &[PathBuf],
        prepare: impl FnOnce(&Path),
    ) -> Self {
        let dir = test_temp::tempdir().expect("tempdir");
        let bin = dir.path().join("installed");
        std::fs::create_dir(&bin).expect("create the install folder");
        let program = bin.join("dot-agent-deck.exe");
        std::fs::copy(env!("CARGO_BIN_EXE_dot-agent-deck"), &program).expect("install the deck");
        std::fs::write(
            bin.join("codex.cmd"),
            format!(
                "@set {CODEX_APP_SERVER_ENV}=1\r\n@{}\r\n",
                stand_in(CODEX_APP_SERVER)
            ),
        )
        .expect("write the codex stand-in");
        prepare(&bin);
        let folders = [bin, system32()].into_iter().chain(beside.iter().cloned());
        let path = std::env::join_paths(folders).expect("a search path");
        let mut more = more.to_vec();
        more.push(("PATH", path.to_str().expect("UTF-8 path")));
        Self::start_in(dir, program, how, &more)
    }

    /// [`Self::start_installed`] with the console the desktop app ships beside
    /// the program, as in an installed copy, or `None` where `DAD_SHIPPED_CONSOLE`
    /// does not name the folder it is in. CI fetches it for these tests
    /// (`.github/actions/windows-console`).
    pub fn start_with_shipped_console(how: Start, more: &[(&str, &str)]) -> Option<Self> {
        let Some(from) = std::env::var_os("DAD_SHIPPED_CONSOLE").map(PathBuf::from) else {
            assert!(
                std::env::var_os("GITHUB_ACTIONS").is_none(),
                "CI has to fetch the shipped console"
            );
            println!("SKIP: DAD_SHIPPED_CONSOLE names no folder with the shipped console");
            return None;
        };
        Some(Self::start_installed_with(how, more, &[], |bin| {
            for file in ["conpty.dll", "OpenConsole.exe"] {
                std::fs::copy(from.join(file), bin.join(file)).expect("install the console");
            }
        }))
    }

    /// Start `program` as the daemon whose files are in `dir`.
    fn start_in(
        dir: tempfile::TempDir,
        program: PathBuf,
        how: Start,
        more: &[(&str, &str)],
    ) -> Self {
        let more = more
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect::<Vec<_>>();
        let started = launch(dir.path(), &program, how, &more);
        let mut daemon = Self {
            program,
            started,
            process: Process::default(),
            attach: PathBuf::from(pipes(dir.path(), "deck").1),
            runtime: runtime(),
            dir,
            how,
            more,
        };
        daemon.await_answer();
        daemon
    }

    /// Wait until the daemon answers, and learn which process it is.
    fn await_answer(&mut self) {
        self.process = Process::default();
        let mut process = None;
        let answered = wait_until(WAIT, || {
            process = serving(&self.runtime, &self.attach);
            process.is_some()
        });
        self.process = process.unwrap_or_default();
        assert!(answered, "{:?}: no daemon answered", self.how);
    }

    /// Where the daemon keeps its state.
    pub fn state(&self) -> PathBuf {
        self.dir.path().join("deck-state")
    }

    /// The deck with `args`, as a person runs it in a terminal of their own.
    pub fn cli(&self, args: &[&str]) -> std::process::Output {
        deck_command(self.dir.path(), &self.program, &self.more)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run the deck")
    }

    /// Stop the daemon with `daemon stop`, as a person does, and wait until it
    /// is gone.
    pub fn stop(&mut self) {
        let stopped = self.cli(&["daemon", "stop"]);
        assert!(
            stopped.status.success(),
            "`daemon stop` did not stop the deck: {stopped:?}"
        );
        self.await_end();
    }

    /// [`Self::stop`] with `--force`, which a person needs while an agent runs
    /// that the next start would not bring back.
    pub fn stop_by_force(&mut self) {
        let stopped = self.cli(&["daemon", "stop", "--force"]);
        assert!(
            stopped.status.success(),
            "`daemon stop --force` did not stop the deck: {stopped:?}"
        );
        self.await_end();
    }

    /// What the deck keeps of each pane's output: the bytes since the pane's
    /// last size change, as the pseudo console wrote them.
    fn panes(&self) -> String {
        let client = self.client();
        self.runtime.block_on(async {
            let read = async {
                let mut panes = String::new();
                for agent in client.list_agents().await.unwrap_or_default() {
                    let kept = match client.attach(&agent.id).await {
                        Ok(mut pane) => {
                            let kept = pane.next_output();
                            let kept = tokio::time::timeout(Duration::from_secs(1), kept).await;
                            format!("{:?}", kept.map(|kept| kept.map(text_of)))
                        }
                        Err(why) => format!("{why:?}"),
                    };
                    panes.push_str(&format!("{} {:?}: {kept}\n", agent.id, agent.display_name));
                }
                panes
            };
            tokio::time::timeout(Duration::from_secs(10), read)
                .await
                .unwrap_or_default()
        })
    }

    /// [`Self::kill`], and wait until it is gone.
    pub fn crash(&mut self) {
        self.kill();
        self.await_end();
    }

    fn await_end(&mut self) {
        let process = self.process;
        assert!(
            wait_until(WAIT, || !process.runs()),
            "the daemon did not end"
        );
        let _ = self.started.wait();
    }

    /// Start the daemon again on the same files and pipes, after
    /// [`Self::stop`] or [`Self::crash`].
    pub fn start_again(&mut self) {
        self.started = launch(self.dir.path(), &self.program, self.how, &self.more);
        self.await_answer();
    }

    /// Give `name` another value in the environment of the next start.
    pub fn set_env(&mut self, name: &str, value: &str) {
        self.more.push((name.to_string(), value.to_string()));
    }

    /// What the daemon has logged.
    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join(LOG)).expect("the daemon's log")
    }

    pub fn client(&self) -> DaemonClient {
        DaemonClient::new(self.attach.clone())
    }

    pub fn start_agent(&self, command: &str, env: &[(String, String)]) -> String {
        self.start_agent_with(StartAgentOptions {
            command: Some(command.to_string()),
            env: env.to_vec(),
            ..StartAgentOptions::default()
        })
    }

    /// Start an agent in the daemon's folder, unless `options` name another.
    pub fn start_agent_with(&self, mut options: StartAgentOptions) -> String {
        let command = options.command.clone();
        options
            .cwd
            .get_or_insert_with(|| self.dir.path().to_str().unwrap().to_string());
        self.runtime
            .block_on(self.client().start_agent(options))
            .unwrap_or_else(|e| panic!("start `{}`: {e:?}", command.unwrap_or_default()))
    }

    pub fn pane(&self, agent: &str) -> Pane<'_> {
        let (output, input) = self.runtime.block_on(async {
            let connection = self.client().attach(agent).await;
            let (rd, wr) = connection.expect("attach to the agent").into_split();
            (PaneOutput::read(rd), wr)
        });
        Pane {
            runtime: &self.runtime,
            output,
            input,
            shown: String::new(),
        }
    }

    /// Approve team `name` of `project`, as a person does once they have read
    /// its commands.
    pub fn approve(&self, project: &Path, name: &str) {
        let path = project.to_str().expect("UTF-8 path");
        let client = self.client();
        self.runtime.block_on(async {
            let shown = client.project_trust_state(path, name).await;
            let Ok(GatedQuery::Answered(shown)) = shown else {
                panic!("the deck does not show team {name} of {path}: {shown:?}");
            };
            let approved = client
                .approve_project_trust(path, name, &shown.digest)
                .await;
            assert!(
                matches!(approved, Ok(GatedQuery::Answered(_))),
                "approve team {name} of {path}: {approved:?}"
            );
        });
    }

    /// Prepare team `name` of `project` for `task`, or why the daemon refuses.
    pub fn prepare(
        &self,
        project: &Path,
        name: &str,
        task: &str,
    ) -> Result<PreparedOrchestration, String> {
        let path = project.to_str().expect("UTF-8 path");
        self.runtime
            .block_on(self.client().prepare_orchestration(path, name, task, None))
            .map_err(|e| e.to_string())
    }

    /// Start `role` of a prepared team with the command its config gives it, in
    /// its pane, or why the daemon refuses.
    pub fn start_role(
        &self,
        prepared: &PreparedOrchestration,
        role: Role,
        mut options: StartAgentOptions,
    ) -> Result<String, String> {
        options.cwd = Some(prepared.path.clone());
        options
            .env
            .push(("DOT_AGENT_DECK_PANE_ID".into(), role.pane.into()));
        options.tab_membership = Some(TabMembership::Orchestration {
            name: role.team.into(),
            role_index: role.index,
            role_name: role.name.into(),
            is_start_role: role.index == 0,
            orchestration_cwd: Some(prepared.path.clone()),
            display_title: None,
            orchestration_id: Some("windows-team-run".into()),
        });
        let started = self
            .runtime
            .block_on(self.client().start_prepared_role(options, &prepared.token));
        match started {
            Ok(GatedQuery::Answered(id)) => Ok(id),
            Ok(GatedQuery::Unsupported) => {
                Err("the daemon does not start a prepared role with its command".into())
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// End the daemon the way Task Manager does, without a word to it.
    pub fn kill(&self) {
        let _held = self.process.hold().expect("the daemon to end");
        let killed = Command::new(system32().join("taskkill.exe"))
            .args(["/F", "/PID", &self.process.pid.to_string()])
            .output()
            .expect("run taskkill");
        assert!(killed.status.success(), "{killed:?}");
    }
}

fn text_of(bytes: Option<Vec<u8>>) -> String {
    String::from_utf8_lossy(&bytes.unwrap_or_default()).into_owned()
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("panes:\n{}", self.panes());
        }
        // The process this test started first: a supervisor would otherwise
        // answer the daemon's end with a new one.
        let _ = self.started.kill();
        let _ = self.started.wait();
        self.process.end();
        if std::thread::panicking() {
            for log in ["daemon-output", LOG] {
                eprintln!(
                    "{log}:\n{}",
                    std::fs::read_to_string(self.dir.path().join(log)).unwrap_or_default()
                );
            }
        }
    }
}

/// An attached client: what the pane showed since the last [`Self::wait_for`].
pub struct Pane<'a> {
    runtime: &'a tokio::runtime::Runtime,
    output: PaneOutput,
    input: TransportWriteHalf,
    pub shown: String,
}

impl Pane<'_> {
    /// Wait for `text` in what the pane shows, and forget what came before it.
    pub fn wait_for(&mut self, text: &str, limit: Duration) -> Result<(), String> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(at) = self.shown.find(text) {
                self.shown.drain(..at + text.len());
                return Ok(());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.runtime.block_on(self.output.next(left)) {
                Next::Output(bytes) => self.shown.push_str(&String::from_utf8_lossy(&bytes)),
                other => {
                    return Err(format!(
                        "the pane never showed {text:?} ({other:?}); it shows {:?}",
                        self.shown
                    ));
                }
            }
        }
    }

    /// The next output of the pane, or `None` when none comes in time. A
    /// stream that is over fails the test: nothing more would come.
    pub fn next(&mut self, limit: Duration) -> Option<Vec<u8>> {
        match self.runtime.block_on(self.output.next(limit)) {
            Next::Output(bytes) => Some(bytes),
            Next::Quiet => None,
            Next::Ended(why) => panic!("the pane's output is over: {why}"),
        }
    }

    pub fn type_bytes(&mut self, bytes: &[u8]) {
        self.runtime
            .block_on(write_frame(&mut self.input, KIND_STREAM_IN, bytes))
            .expect("type into the pane");
    }
}

/// This test binary, as a command line for a pane, running one `stand_in_*`.
pub fn stand_in(name: &str) -> String {
    format!(
        "\"{}\" --exact {name} --nocapture",
        std::env::current_exe().unwrap().display()
    )
}

/// [`stand_in`] in a copy of this test binary called `name`, which this makes
/// in `folder`: the deck tells the Codex in a pane by its program.
pub fn stand_in_called(name: &str, folder: &Path, test: &str) -> String {
    std::fs::create_dir_all(folder).expect("create the program's folder");
    let program = folder.join(name);
    if !program.exists() {
        std::fs::copy(std::env::current_exe().unwrap(), &program).expect("copy the program");
    }
    format!("\"{}\" --exact {test} --nocapture", program.display())
}

/// The `stand_in_*` test of a file that calls [`Daemon::start_installed`], which
/// is [`answer_as_codexs_app_server`].
pub const CODEX_APP_SERVER: &str = "stand_in_codex_app_server";

/// Set for a process that is to be Codex's app server.
const CODEX_APP_SERVER_ENV: &str = "DAD_TEST_CODEX_APP_SERVER";

/// Be `codex app-server` for one `hooks/list`: list every hook in this Codex
/// home's `hooks.json`, trusted by nobody yet, in the fields Codex 0.149.0
/// reports. Does nothing in an ordinary run.
pub fn answer_as_codexs_app_server() {
    use serde_json::{Value, json};
    use std::io::{BufRead as _, Write as _};

    if std::env::var_os(CODEX_APP_SERVER_ENV).is_none() {
        return;
    }
    let file = PathBuf::from(std::env::var_os("CODEX_HOME").expect("a Codex home"));
    let file = file.join("hooks.json");
    let say = |answer: Value| {
        // On a line of its own: the test harness may have begun one.
        let mut out = std::io::stdout();
        write!(out, "\n{answer}\n").expect("answer the deck");
        out.flush().expect("answer the deck");
    };
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.expect("a request")).expect("JSON");
        if request["method"] != "hooks/list" {
            say(json!({"id": request["id"], "result": {"userAgent": "stand-in"}}));
            continue;
        }
        let installed = std::fs::read(&file).expect("the hooks the deck installed");
        let installed: Value = serde_json::from_slice(&installed).expect("JSON");
        let mut hooks = Vec::new();
        for (event, groups) in installed["hooks"].as_object().into_iter().flatten() {
            let mut snake = String::new();
            for (i, letter) in event.chars().enumerate() {
                if i > 0 && letter.is_ascii_uppercase() {
                    snake.push('_');
                }
                snake.push(letter.to_ascii_lowercase());
            }
            for (g, group) in groups.as_array().into_iter().flatten().enumerate() {
                for (h, hook) in group["hooks"].as_array().into_iter().flatten().enumerate() {
                    hooks.push(json!({
                        "key": format!("{}:{snake}:{g}:{h}", file.display()),
                        "eventName": event, "handlerType": "command",
                        "command": hook["command"], "sourcePath": file, "source": "user",
                        "enabled": true, "isManaged": false,
                        "currentHash": format!("sha256:{snake}-{g}-{h}"),
                        "trustStatus": "untrusted",
                    }));
                }
            }
        }
        let listed = json!([{"hooks": hooks, "warnings": [], "errors": []}]);
        say(json!({"id": request["id"], "result": {"data": listed}}));
    }
}

/// What a stand-in wrote to `name` in `dir`, once it has.
pub fn written(dir: &Path, name: &str) -> String {
    let path = dir.join(name);
    assert!(
        wait_until(WAIT, || path.exists()),
        "the stand-in never wrote {}",
        path.display()
    );
    std::fs::read_to_string(path).unwrap()
}

/// Write `text` to `name` in `dir` so that a reader never sees half of it.
pub fn publish(dir: &Path, name: &str, text: &str) {
    let partial = dir.join(format!("{name}.partial"));
    std::fs::write(&partial, text).unwrap();
    std::fs::rename(partial, dir.join(name)).unwrap();
}

/// The folder this process is to write to as a stand-in, or `None` in an
/// ordinary run.
pub fn stand_in_dir() -> Option<PathBuf> {
    std::env::var_os(STAND_IN_DIR).map(PathBuf::from)
}
