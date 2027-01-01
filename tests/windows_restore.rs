//! Bringing agents back after a Windows daemon stopped or was killed (PRD
//! #2828), as a user has it: the real daemon with agents in its panes, ended
//! and started again on the same files. Catalog area `journal/windows-restore`.
//!
//! The agent is this test binary run again, behind a `claude.cmd` as npm writes
//! one, in the folder the deck itself is installed in; a `codex`, an `opencode`
//! and a `pi` stand beside it. It writes down each of its starts with the
//! arguments it got, so a test can say that an agent came back once, in its
//! folder and in its conversation, and it runs the deck's real hooks.
//!
//! On Windows an agent's processes end with the daemon. A test that needs one
//! left over holds the daemon's job object open past the daemon's end
//! ([`Job::of`]), and the launch shim's ([`Job::held_by`]).
//!
//! Fast tier, because `build-windows` runs no other: no agent and no
//! credential.
#![cfg(windows)]

#[path = "support/folder_links.rs"]
mod folder_links;
#[path = "support/pane_stand_in.rs"]
mod pane_stand_in;
#[path = "../src/test_git.rs"]
mod test_git;
#[path = "support/windows_deck.rs"]
mod windows_deck;

use std::io::Write as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use dot_agent_deck::daemon_client::{GatedQuery, PinnedQuery, StartAgentOptions};
use dot_agent_deck::daemon_protocol::CAP_AUTO_RESTORE;
use dot_agent_deck::event::AgentType;
use dot_agent_deck::inbox::MessageSummary;
use dot_agent_deck::interrupted_work::{
    AutoRestoreOutcome, AutoRestoreOutcomeKind, AutoRestorePhase, AutoRestoreStatus,
    InterruptedItem, InterruptedList, ItemKind, RESTART_NOTE_ONLY, ReclaimVerdict, RestoreMode,
    RestoreOutcome, RestoreReason, RestoreRefusal, RestoreVerdict, StartOverOutcome,
    auto_restore_notice, restore_refusal_sentence,
};
use dot_agent_deck::platform::proc::parent_pid_of;
use dot_agent_deck::worktree_owner::{MarkedLaunch, git_dir_of, marked_launch_in};
use folder_links::windows_folders::{icacls, identity, junction, open_to_everyone, own_sid};
use folder_links::{link_file, unlink_folder};
use pane_stand_in::{COLS, Plays, ROWS};
use serde_json::{Value, json};
use spec::spec;
use windows_deck::process_identity::Reaper;
use windows_deck::*;
use windows_sys::Win32::System::Threading::DETACHED_PROCESS;

/// Switches the automatic restore off.
const AUTO_RESTORE: &str = "DOT_AGENT_DECK_AUTO_RESTORE";

/// Set by `claude.cmd`: the arguments it got, which is no variable at all when
/// it got none, and the folder its agents write to, each in one named after its
/// conversation.
const ARGS: &str = "DAD_TEST_CLAUDE_ARGS";
const AGENTS: &str = "DAD_TEST_CLAUDE_AGENTS";
/// The conversation of an agent whose arguments name none. A test sets it for
/// the first start; the deck does not hand it to a later one.
const FIRST_SESSION: &str = "DAD_TEST_CLAUDE_FIRST_SESSION";
/// Set by the `.cmd` of an agent: its [`Program::command`].
const PROGRAM: &str = "DAD_TEST_AGENT_PROGRAM";
/// Set for an agent that leaves a process behind which has no console.
const LEAVES: &str = "DAD_TEST_CLAUDE_LEAVES";
/// Set for that process.
const LEFT: &str = "DAD_TEST_CLAUDE_LEFT";
/// A file in an agent's folder: each start of it from then on asks whether to
/// trust the project before its session starts.
const ASKS_TRUST: &str = "asks-trust";

/// An agent the deck resumes by its conversation's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Program {
    Claude,
    Codex,
    OpenCode,
    Pi,
}

impl Program {
    const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::OpenCode, Self::Pi];

    /// What a person types to start it.
    fn command(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
        }
    }

    fn agent_type(self) -> AgentType {
        match self {
            Self::Claude => AgentType::ClaudeCode,
            Self::Codex => AgentType::Codex,
            Self::OpenCode => AgentType::OpenCode,
            Self::Pi => AgentType::Pi,
        }
    }

    /// What stands before the id of the conversation it is to reopen.
    fn resume(self) -> &'static str {
        match self {
            Self::Claude => "--resume",
            Self::Codex => "resume",
            Self::OpenCode | Self::Pi => "--session",
        }
    }

    /// The `n`th conversation of a test, as it names one.
    fn conversation(self, n: u32) -> String {
        match self {
            Self::OpenCode => format!("ses_{n:026}"),
            _ => conversation(n),
        }
    }
}

/// Not a test of its own: the `codex app-server` the deck asks for its hooks.
#[test]
fn stand_in_codex_app_server() {
    answer_as_codexs_app_server();
}

/// Not a test of its own: the agent in this file's panes.
#[test]
fn stand_in_agent() {
    let Some(agents) = std::env::var_os(AGENTS) else {
        return;
    };
    // `set "X="` in a batch file removes the variable.
    let args = std::env::var(ARGS).unwrap_or_default();
    let words: Vec<&str> = args
        .split_whitespace()
        .map(|w| w.trim_matches('"'))
        .collect();
    let after = |flag: &str| {
        let at = words.iter().position(|word| *word == flag)?;
        words.get(at + 1).map(|word| word.to_string())
    };
    let program = std::env::var(PROGRAM).expect("the agent's name");
    let program = Program::ALL
        .into_iter()
        .find(|known| known.command() == program)
        .expect("a known agent");
    let resumed = after(program.resume());
    let source = if resumed.is_some() {
        "resume"
    } else {
        "startup"
    };
    let session = resumed
        .clone()
        .or_else(|| after("--session-id"))
        .or_else(|| std::env::var(FIRST_SESSION).ok())
        .unwrap_or_else(a_new_conversation);
    let dir = PathBuf::from(agents).join(&session);
    std::fs::create_dir_all(&dir).expect("create the agent's folder");
    let start = json!({
        "process": Process::current().to_string(),
        "args": words,
        "session": session,
        "cwd": std::env::current_dir().expect("a working folder"),
        "agent": std::env::var("DOT_AGENT_DECK_AGENT_ID").unwrap_or_default(),
    });
    append(&dir, "starts", &format!("{start}\n"));
    if std::env::var_os(LEAVES).is_some() {
        #[allow(clippy::zombie_processes, reason = "it has to outlive this one")]
        let left = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "stand_in_left_behind", "--nocapture"])
            .env(LEFT, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS)
            .spawn()
            .expect("start the process that stays");
        let left = Process::of(left.id()).expect("the process that stays");
        publish(&dir, "left", &left.to_string());
    }
    match program {
        Program::Claude => {}
        Program::Codex => open_as_codex(&dir, &session, resumed.is_some()),
        Program::OpenCode | Program::Pi => {
            report_as(program, &dir, &session);
            append(&dir, "ready", "ready\n");
            let until = Instant::now() + Duration::from_secs(240);
            while Instant::now() < until {
                pane_stand_in::run_an_order(&dir);
                std::thread::sleep(Duration::from_millis(50));
            }
            return;
        }
    }
    // SAFETY: Windows' environment is safe to change from any thread.
    unsafe {
        std::env::set_var(pane_stand_in::DIR, &dir);
        std::env::set_var(pane_stand_in::SESSION, &session);
        std::env::set_var(pane_stand_in::SOURCE, source);
        if dir.join(ASKS_TRUST).exists() {
            std::env::set_var(pane_stand_in::ASKS_TRUST, "1");
        }
    }
    pane_stand_in::be_an_agent();
}

/// Add `text` to `name` in `dir` in one write. `writeln!` of a JSON value to a
/// file writes a long one in pieces, and a test can read in between.
fn append(dir: &Path, name: &str, text: &str) {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(name))
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .unwrap_or_else(|e| panic!("{name}: {e}"));
}

/// Run the deck with `args` and `payload`, as an agent's hook or extension
/// does, and leave how it went in `hooks`.
fn report(dir: &Path, args: &[&str], payload: &str) {
    let deck = std::env::var_os(pane_stand_in::DECK).expect("the deck's program");
    let mut child = Command::new(deck)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the deck");
    let mut stdin = child.stdin.take().expect("piped");
    let _ = stdin.write_all(payload.as_bytes());
    drop(stdin);
    let output = child.wait_with_output().expect("wait for the deck");
    append(dir, "hooks", &format!("{args:?} {payload}: {output:?}\n"));
}

/// Open `session` as Codex 0.178.0 does. It keeps a conversation in its home,
/// knows only those it keeps, and takes the lock of the one it opens. Resumed,
/// it writes nothing else and runs no hook before its first prompt. A new one is
/// reported here at once, as its first prompt would.
fn open_as_codex(dir: &Path, session: &str, resumed: bool) {
    let home = PathBuf::from(std::env::var_os("CODEX_HOME").expect("a Codex home"));
    let day = home.join("sessions").join("2026").join("12").join("20");
    let kept = day.join(format!("rollout-2026-12-20T10-00-00-{session}.jsonl"));
    if resumed && !kept.is_file() {
        eprintln!("ERROR: No saved session found with ID {session}");
        std::process::exit(1);
    }
    if !resumed {
        std::fs::create_dir_all(&day).expect("create the day's folder");
        let meta = json!({"type": "session_meta", "payload": {"id": session}});
        std::fs::write(&kept, format!("{meta}\n")).expect("keep the conversation");
    }
    let locks = home.join("thread-writer-locks");
    std::fs::create_dir_all(&locks).expect("create the locks' folder");
    let pid = std::process::id().to_string();
    std::fs::write(locks.join(format!("{session}.lock")), pid).expect("take the lock");
    if !resumed {
        let start = json!({
            "hook_event_name": "SessionStart", "session_id": session, "source": "startup",
            "cwd": std::env::current_dir().expect("a working folder"),
        });
        report(dir, &["hook", "--agent", "codex"], &start.to_string());
    }
}

/// Report `session` as the deck's plugin in OpenCode 2 and its extension in Pi
/// do: beside the id the deck files the report under, which is another one.
fn report_as(program: Program, dir: &Path, session: &str) {
    let cwd = std::env::current_dir().expect("a working folder");
    let cwd = cwd.to_str().expect("UTF-8");
    if program == Program::Pi {
        let own = format!("--agent-session={session}");
        let cwd = format!("--cwd={cwd}");
        report(dir, &["agent-event", "--type", "finished", &cwd, &own], "");
        return;
    }
    for (event, status) in [("session.created", None), ("session.status", Some("idle"))] {
        let mut payload = json!({
            "session_id": "ses_0000000000firstAAAAAAAAAA", "agent_session": session,
            "event": event, "cwd": cwd,
        });
        if let Some(status) = status {
            payload["status"] = json!(status);
        }
        report(dir, &["hook", "--agent", "opencode"], &payload.to_string());
    }
}

/// Not a test of its own: what an agent told by [`LEAVES`] leaves behind. It
/// ends by itself after four minutes, as the test's daemons do.
#[test]
fn stand_in_left_behind() {
    if std::env::var_os(LEFT).is_some() {
        std::thread::sleep(Duration::from_secs(240));
    }
}

/// An id Claude Code could have given a conversation.
fn a_new_conversation() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_nanos();
    format!(
        "{:08x}-{:04x}-4{:03x}-8000-{:012x}",
        std::process::id(),
        now & 0xffff,
        (now >> 16) & 0xfff,
        (now >> 28) & 0xffff_ffff_ffff,
    )
}

/// The `n`th conversation of a test.
fn conversation(n: u32) -> String {
    format!("0a1b2c3d-0000-4000-8000-{n:012}")
}

/// A deck whose agents are this file's stand-in.
fn deck(more: &[(&str, &str)]) -> Daemon {
    let git = git_program();
    let git = git.parent().expect("git is in a folder").to_path_buf();
    Daemon::start_installed_with(Start::Detached, more, &[git], |bin| {
        let agents = bin.with_file_name("agents");
        std::fs::create_dir(&agents).expect("create the agents' folder");
        // The deck also runs Codex for its hooks and OpenCode for its version.
        std::fs::rename(bin.join("codex.cmd"), bin.join("codexs-app-server.cmd"))
            .expect("keep Codex's app server");
        for (name, program, first) in [
            ("claude", Program::Claude, ""),
            (
                "codex",
                Program::Codex,
                "if \"%~1\"==\"app-server\" \"%~dp0codexs-app-server.cmd\"\r\n",
            ),
            (
                "opencode",
                Program::OpenCode,
                "if \"%~1\"==\"--version\" (echo 2.4.2& exit /b 0)\r\n",
            ),
            (
                "pi",
                Program::Pi,
                "if \"%~1\"==\"--version\" (echo 1.3.0& exit /b 0)\r\n",
            ),
        ] {
            let plays = if program == Program::Codex {
                Plays::Codex
            } else {
                Plays::Claude
            };
            let text = format!(
                "@echo off\r\n{first}set \"{ARGS}=%*\"\r\nset \"{AGENTS}={}\"\r\nset \"{PROGRAM}={}\"\r\nset \"{}={}\"\r\nset \"{}={}\"\r\n{}\r\n",
                agents.display(),
                program.command(),
                pane_stand_in::AGENT,
                plays.name(),
                pane_stand_in::DECK,
                bin.join("dot-agent-deck.exe").display(),
                if program == Program::Codex {
                    let folder = bin.with_file_name("codex-program");
                    stand_in_called("codex.exe", &folder, "stand_in_agent")
                } else {
                    stand_in("stand_in_agent")
                },
            );
            std::fs::write(bin.join(format!("{name}.cmd")), text)
                .expect("write the agent's program");
        }
    })
}

/// A stand-in agent, told by its conversation.
#[derive(Debug, Clone)]
struct Agent {
    program: Program,
    session: String,
    /// Where it writes to.
    dir: PathBuf,
    /// The folder it works in.
    cwd: PathBuf,
    name: String,
}

impl Agent {
    /// Start one called `name` in the folder `cwd`, and wait until the deck has
    /// kept which conversation it is in.
    fn start(daemon: &Daemon, n: u32, name: &str, cwd: &Path) -> Self {
        Self::start_with(daemon, n, name, cwd, &[])
    }

    fn start_with(daemon: &Daemon, n: u32, name: &str, cwd: &Path, env: &[(&str, &str)]) -> Self {
        Self::start_program(daemon, Program::Claude, n, name, cwd, env)
    }

    fn start_program(
        daemon: &Daemon,
        program: Program,
        n: u32,
        name: &str,
        cwd: &Path,
        env: &[(&str, &str)],
    ) -> Self {
        std::fs::create_dir_all(cwd).expect("create the agent's project");
        let mut env: Vec<(String, String)> = env
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let session = program.conversation(n);
        env.push((FIRST_SESSION.into(), session.clone()));
        env.push(("DOT_AGENT_DECK_PANE_ID".into(), format!("{name}-pane")));
        daemon.start_agent_with(StartAgentOptions {
            command: Some(program.command().into()),
            cwd: Some(cwd.to_str().expect("UTF-8").into()),
            display_name: Some(name.into()),
            rows: ROWS,
            cols: COLS,
            env,
            agent_type: Some(program.agent_type()),
            ..StartAgentOptions::default()
        });
        let agent = Self {
            program,
            ..Self::in_conversation(daemon, &session, name, cwd)
        };
        agent.await_start(daemon, 1);
        agent
    }

    fn in_conversation(daemon: &Daemon, session: &str, name: &str, cwd: &Path) -> Self {
        Self {
            program: Program::Claude,
            session: session.into(),
            dir: daemon.dir.path().join("agents").join(session),
            cwd: cwd.into(),
            name: name.into(),
        }
    }

    /// The stand-in that runs as the daemon's agent `id`. A daemon counts its
    /// agents from 1 again, so an ended agent can have had the same id.
    fn running_as(daemon: &Daemon, id: &str) -> Self {
        let agents = daemon.dir.path().join("agents");
        let mut found = None;
        let running = wait_until(WAIT, || {
            found = std::fs::read_dir(&agents)
                .expect("the agents' folder")
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .map(|session| Self::in_conversation(daemon, &session, "", Path::new("")))
                .find_map(|mut agent| {
                    let start = agent.starts().pop()?;
                    if start["agent"] != id || !process_of(&start).runs() {
                        return None;
                    }
                    agent.cwd = start["cwd"].as_str()?.into();
                    Some(agent)
                });
            found.is_some()
        });
        assert!(running, "no stand-in runs as agent {id}");
        found.unwrap()
    }

    /// Wait until its `n`th start is ready, reported and kept.
    fn await_start(&self, daemon: &Daemon, n: usize) {
        let ready = || self.file("ready").lines().count() >= n;
        assert!(
            wait_until(WAIT, ready),
            "{} never got ready for the {n}. time; its starts: {:?}; its hooks: {}",
            self.name,
            self.starts(),
            self.file("hooks")
        );
        // A resumed Codex names its conversation only with its first prompt.
        if self.program == Program::Codex && n > 1 {
            return;
        }
        let kept = wait_until(WAIT, || {
            let mut attempts: Vec<String> = journal(daemon)
                .iter()
                .filter(|line| line["kind"] == "attempt_session")
                .filter(|line| line["session"] == self.session.as_str())
                .map(|line| line["attempt"].to_string())
                .collect();
            attempts.sort();
            attempts.dedup();
            attempts.len() >= n
        });
        assert!(
            kept,
            "the deck never kept {}'s conversation; its hooks: {}",
            self.name,
            self.file("hooks")
        );
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    /// Each time it was started, oldest first.
    fn starts(&self) -> Vec<Value> {
        finished_starts(&self.file("starts"))
    }

    /// The process its `start`th start was.
    fn process(&self, start: usize) -> Process {
        process_of(&self.starts()[start - 1])
    }

    /// Have it run the deck with `args`, as an agent does, and answer how that
    /// went.
    fn run(&self, args: &[&str]) -> String {
        let before = self.file("ran").len();
        publish(&self.dir, "run", &serde_json::to_string(args).unwrap());
        assert!(
            wait_until(WAIT, || self.file("ran")[before..].ends_with('\n')),
            "{} never ran {args:?}; the order was taken: {}; asked in {}, its starts: {:?}",
            self.name,
            !self.dir.join("run").exists(),
            self.dir.display(),
            self.starts()
        );
        let ran = self.file("ran")[before..].to_string();
        assert!(ran.contains("ExitStatus(ExitStatus(0))"), "{ran}");
        ran
    }

    /// Wait until a message with `text` reached it, and say how often it did.
    fn told(&self, text: &str) -> usize {
        wait_until(WAIT, || self.file("taken").contains(text));
        self.file("taken").matches(text).count()
    }

    /// Its item in Interrupted work.
    fn item(&self, daemon: &Daemon) -> Option<InterruptedItem> {
        let folder = identity(&self.cwd);
        listed(daemon).items.into_iter().find(|item| {
            item.agents.iter().any(|agent| {
                let path = agent.folder.as_ref().map(Path::new);
                path.is_some_and(|path| path.exists() && identity(path) == folder)
            })
        })
    }

    /// Ask, as a person, to bring it back, nothing sent but the restart note.
    fn bring_back(&self, daemon: &Daemon) -> RestoreOutcome {
        let item = self.item(daemon).unwrap_or_else(|| {
            panic!(
                "{} is not in Interrupted work: {:?}",
                self.name,
                listed(daemon)
            )
        });
        let attempts = vec![item.agents[0].attempt.to_string()];
        answered(daemon.runtime.block_on(daemon.client().restore_interrupted(
            item.id.as_str(),
            attempts,
            RestoreMode::Only,
            false,
            None,
            None,
        )))
    }

    /// [`Self::bring_back`] is refused for `reason`, and nothing was started.
    fn assert_kept_back(&self, daemon: &Daemon, reason: RestoreRefusal) {
        let outcome = self.bring_back(daemon);
        assert!(outcome.restored.is_empty(), "{outcome:?}");
        let why: Vec<_> = outcome.refused.iter().map(|no| no.reason).collect();
        assert_eq!(why, [reason], "{outcome:?}");
        assert_eq!(outcome.refused[0].message, restore_refusal_sentence(reason));
        assert_eq!(self.starts().len(), 1, "{:?}", self.starts());
    }

    /// Its `n`th start is it come back: once, in its folder, in its
    /// conversation, and the only one the daemon runs. Answers its record.
    fn assert_back(&self, daemon: &Daemon, n: usize) -> AgentRecord {
        self.await_start(daemon, n);
        let starts = self.starts();
        assert_eq!(starts.len(), n, "{} started: {starts:?}", self.name);
        let start = &starts[n - 1];
        let args: Vec<&str> = start["args"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            args.windows(2)
                .any(|pair| pair == [self.program.resume(), self.session.as_str()]),
            "{} came back without its conversation: {args:?}",
            self.name
        );
        assert_eq!(
            identity(Path::new(start["cwd"].as_str().unwrap())),
            identity(&self.cwd),
            "{} came back in another folder: {start}",
            self.name
        );
        let running: Vec<AgentRecord> = records(daemon)
            .into_iter()
            .filter(|record| start["agent"] == record.id.as_str())
            .collect();
        assert_eq!(running.len(), 1, "{} runs as {running:?}", self.name);
        running.into_iter().next().unwrap()
    }

    /// The deck told it after its `n`th start that it was restarted, once each
    /// time. The pane gets the size the stand-in draws for first, as an
    /// attached client gives it one.
    fn assert_told_of_the_restart(&self, daemon: &Daemon, n: usize, record: &AgentRecord) {
        size_pane(daemon, &record.id);
        let times = || self.file("taken").matches(RESTART_NOTE_ONLY).count();
        assert!(
            wait_until(WAIT, || times() >= n - 1),
            "{} was not told that the deck restarted; its messages: {:?}; its hooks: {}",
            self.name,
            messages(daemon, record),
            self.file("hooks")
        );
        assert_eq!(times(), n - 1, "{}: {}", self.name, self.file("taken"));
    }
}

/// The starts in `text`, without a last line that is still being written.
fn finished_starts(text: &str) -> Vec<Value> {
    text.split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .map(|line| serde_json::from_str(line).expect("a start"))
        .collect()
}

/// A start whose line is not finished yet is left for the next read.
#[test]
fn a_half_written_start_is_not_read() {
    let first = json!({"agent": "1", "cwd": "C:\\one"});
    let second = json!({"agent": "2", "cwd": "C:\\two"});
    let line = format!("{second}\n");
    for written in 0..line.len() {
        let text = format!("{first}\n{}", &line[..written]);
        assert_eq!(finished_starts(&text), [first.clone()], "{text:?}");
    }
    assert_eq!(
        finished_starts(&format!("{first}\n{line}")),
        [first, second]
    );
}

/// The process a line of `starts` is about.
fn process_of(start: &Value) -> Process {
    let written = start["process"].as_str().expect("its process");
    written.parse().expect("a process")
}

fn size_pane(daemon: &Daemon, id: &str) {
    daemon
        .runtime
        .block_on(daemon.client().resize_agent(id, ROWS, COLS))
        .expect("size the pane");
}

fn answered<T: std::fmt::Debug, E: std::fmt::Debug>(answer: Result<GatedQuery<T>, E>) -> T {
    match answer {
        Ok(GatedQuery::Answered(value)) => value,
        other => panic!("the deck does not do that on Windows: {other:?}"),
    }
}

fn records(daemon: &Daemon) -> Vec<AgentRecord> {
    daemon
        .runtime
        .block_on(daemon.client().list_agents())
        .expect("list the agents")
}

fn messages(daemon: &Daemon, record: &AgentRecord) -> Vec<MessageSummary> {
    let pane = record.pane_id_env.as_deref().expect("a pane id");
    answered(
        daemon
            .runtime
            .block_on(daemon.client().list_inbox(Some(pane))),
    )
}

fn listed(daemon: &Daemon) -> InterruptedList {
    answered(
        daemon
            .runtime
            .block_on(daemon.client().list_interrupted_work(true, None)),
    )
}

/// What the daemon did about the agents of the one before it, once it is done.
fn after_the_restart(daemon: &Daemon) -> AutoRestoreStatus {
    let offered = daemon
        .runtime
        .block_on(daemon.client().daemon_advertises(CAP_AUTO_RESTORE))
        .expect("what the daemon can do");
    assert!(
        offered,
        "the deck brings no agent back after a restart on Windows: it does not offer {CAP_AUTO_RESTORE}"
    );
    let mut last = None;
    let done = wait_until(WAIT * 2, || {
        last = listed(daemon).auto_restore;
        last.as_ref().is_some_and(|status| {
            matches!(
                status.phase,
                AutoRestorePhase::Settled | AutoRestorePhase::Held | AutoRestorePhase::Off
            )
        })
    });
    assert!(
        done,
        "the deck never finished bringing agents back: {last:?}"
    );
    last.unwrap()
}

/// What came of the only agent the restart handled.
fn only_outcome(status: &AutoRestoreStatus) -> &AutoRestoreOutcome {
    assert_eq!(status.outcomes.len(), 1, "{status:?}");
    &status.outcomes[0]
}

/// The deck left the only agent in Interrupted work, for `reason`.
fn assert_left(status: &AutoRestoreStatus, reason: &str) {
    let outcome = only_outcome(status);
    assert_eq!(outcome.outcome, AutoRestoreOutcomeKind::NotRestored);
    assert_eq!(outcome.reason.as_deref(), Some(reason), "{outcome:?}");
}

/// Every line of the daemon's work journal.
fn journal(daemon: &Daemon) -> Vec<Value> {
    let files = std::fs::read_dir(daemon.state().join("work-journal"));
    files
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
        .flat_map(|entry| {
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            text.lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect::<Vec<Value>>()
        })
        .collect()
}

/// Change every JSON file of `folder` in the daemon's state that `edit` says it
/// changed. Answers how many that were. For a daemon that is stopped.
fn edit_state(daemon: &Daemon, folder: &str, mut edit: impl FnMut(&mut Value) -> bool) -> usize {
    let mut changed = 0;
    for entry in std::fs::read_dir(daemon.state().join(folder))
        .unwrap_or_else(|e| panic!("the deck kept no {folder}: {e}"))
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !name.ends_with(".json") {
            continue;
        }
        let text = std::fs::read(entry.path()).expect("read the state");
        let mut value = serde_json::from_slice(&text).expect("JSON");
        if edit(&mut value) {
            std::fs::write(entry.path(), value.to_string()).expect("write the state");
            changed += 1;
        }
    }
    changed
}

/// Three agents, of which the user closed one, through an end of the daemon.
fn agents_come_back_after(end: fn(&mut Daemon)) {
    let mut daemon = deck(&[]);
    let projects = daemon.dir.path().join("projects");
    let first = Agent::start(&daemon, 1, "first", &projects.join("first"));
    let second = Agent::start(
        &daemon,
        2,
        "second",
        &projects.join("Zweites Projekt & 日本"),
    );
    let closed = Agent::start(&daemon, 3, "closed", &projects.join("closed"));
    let closing = records(&daemon)
        .into_iter()
        .find(|record| record.display_name.as_deref() == Some("closed"))
        .expect("the agent to close");
    daemon
        .runtime
        .block_on(daemon.client().stop_agent(&closing.id))
        .expect("close a pane");

    end(&mut daemon);
    for agent in [&first, &second, &closed] {
        assert!(
            wait_until(WAIT, || !agent.process(1).runs()),
            "{} outlived the daemon",
            agent.name
        );
    }

    daemon.start_again();
    let status = after_the_restart(&daemon);
    assert_eq!(status.phase, AutoRestorePhase::Settled, "{status:?}");
    assert_eq!(status.outcomes.len(), 2, "{status:?}");
    for agent in [&first, &second] {
        let record = agent.assert_back(&daemon, 2);
        assert_eq!(record.display_name.as_deref(), Some(agent.name.as_str()));
        assert!(
            status.outcomes.iter().any(|outcome| outcome.outcome
                == AutoRestoreOutcomeKind::Restored
                && outcome.successor_agent.as_deref() == Some(record.id.as_str())),
            "{status:?}"
        );
        agent.assert_told_of_the_restart(&daemon, 2, &record);
    }
    assert_eq!(records(&daemon).len(), 2, "{:?}", records(&daemon));
    assert_eq!(closed.starts().len(), 1, "a closed pane came back");
    assert!(listed(&daemon).items.is_empty(), "{:?}", listed(&daemon));
}

/// Scenario: Two agents run, one in a folder with a blank, an `&` and letters of two scripts in its name, and a third one's pane is closed. `daemon stop` ends the deck and every agent with it; the next start brings the two back by itself, each once, in its folder and its conversation, and tells each that the deck restarted. The closed one stays away.
#[spec("journal/windows-restore/001")]
#[test]
fn windows_restore_001_agents_come_back_after_a_stop() {
    agents_come_back_after(Daemon::stop);
}

/// Scenario: As after a `daemon stop`, but the daemon's process is killed, so it could write nothing down and stop no agent. Its agents end with it all the same, and the next start brings the same two back.
#[spec("journal/windows-restore/002")]
#[test]
fn windows_restore_002_agents_come_back_after_the_daemon_was_killed() {
    agents_come_back_after(Daemon::crash);
}

/// A job object of another process, held open by this one, so the job outlives
/// that process and ends nothing until this is dropped.
struct Job(windows_sys::Win32::Foundation::HANDLE);

impl Job {
    /// The job `daemon` holds that process `member` is in.
    fn of(daemon: u32, member: u32) -> Self {
        Self::held_by(daemon, member).expect("the daemon holds a job its agent's process is in")
    }

    /// A job process `owner` holds that process `member` is in, if there is
    /// one and `owner` can be opened.
    fn held_by(owner: u32, member: u32) -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle};
        use windows_sys::Win32::System::JobObjects::IsProcessInJob;
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: `OpenProcess` takes no pointer; null is checked below.
        let (owner, process) = unsafe {
            (
                OpenProcess(PROCESS_DUP_HANDLE, 0, owner),
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, member),
            )
        };
        if owner.is_null() || process.is_null() {
            // SAFETY: what was opened is closed once.
            unsafe {
                for opened in [owner, process] {
                    if !opened.is_null() {
                        CloseHandle(opened);
                    }
                }
            }
            return None;
        }
        let mut job = None;
        // A handle is a multiple of four; a small daemon's are low ones.
        for value in (4..0x1_0000usize).step_by(4) {
            let mut copy = std::ptr::null_mut();
            // SAFETY: both processes are open, and the copy is an
            // out-parameter. A number that names no handle fails the call.
            let copied = unsafe {
                DuplicateHandle(
                    owner,
                    value as _,
                    GetCurrentProcess(),
                    &mut copy,
                    0,
                    0,
                    DUPLICATE_SAME_ACCESS,
                )
            };
            if copied == 0 {
                continue;
            }
            let mut inside = 0;
            // SAFETY: both handles are open; one that is no job's fails the
            // call.
            let asked = unsafe { IsProcessInJob(process, copy, &mut inside) };
            if asked != 0 && inside != 0 {
                job = Some(Self(copy));
                break;
            }
            // SAFETY: the copy was made above and is closed once.
            unsafe { CloseHandle(copy) };
        }
        // SAFETY: both were opened above and are closed once.
        unsafe {
            CloseHandle(owner);
            CloseHandle(process);
        }
        job
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is this process's own and is closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// Scenario: An agent started a process without a console, and something else on the computer holds the agent's jobs open, the pane's and the launch shim's, when the daemon is killed, so that process runs on although the agent is gone. The next start does not bring the agent back and says that a process of it still runs, by itself and when a person asks. Once the process has ended, the person brings the agent back.
#[spec("journal/windows-restore/003")]
#[test]
fn windows_restore_003_no_second_agent_while_a_process_of_the_first_runs() {
    let mut daemon = deck(&[]);
    let project = daemon.dir.path().join("project");
    let agent = Agent::start_with(&daemon, 1, "busy", &project, &[(LEAVES, "1")]);
    let left: Process = written(&agent.dir, "left").parse().expect("a process");
    let _reaper = Reaper(vec![left]);
    // The launch shim between the daemon and the agent holds a job of its own
    // that `left` is in too, and ends it when the shim goes before it could
    // let go; so that one is held as well.
    let mut jobs = vec![Job::of(daemon.process.pid, left.pid)];
    let mut below = agent.process(1).pid;
    for _ in 0..8 {
        match parent_pid_of(below) {
            Some(parent) if parent != 0 && parent != daemon.process.pid => {
                jobs.extend(Job::held_by(parent, left.pid));
                below = parent;
            }
            _ => break,
        }
    }
    assert!(
        jobs.len() > 1,
        "the premise: the launch shim's job is held too"
    );

    daemon.crash();
    assert!(
        wait_until(WAIT, || !agent.process(1).runs()),
        "the premise: the agent ended with its console"
    );
    assert!(left.runs(), "the premise: the process it left runs on");

    daemon.start_again();
    let status = after_the_restart(&daemon);
    assert_left(&status, "still-running");
    assert!(records(&daemon).is_empty(), "{:?}", records(&daemon));
    let notice = auto_restore_notice(&status).expect("the user is told");
    assert!(notice.contains("busy"), "{notice}");
    agent.assert_kept_back(&daemon, RestoreRefusal::StillRunning);

    drop(jobs);
    assert!(
        wait_until(WAIT, || !left.runs()),
        "the premise: nothing holds the job any more"
    );
    let outcome = agent.bring_back(&daemon);
    assert_eq!(outcome.restored.len(), 1, "{outcome:?}");
    agent.assert_back(&daemon, 2);
}

/// What a launch record holds that a deck from before this one wrote: nothing
/// about how the agent's processes were held.
const OLDER_RECORD: &[&str] = &[
    "v",
    "work",
    "attempt",
    "command",
    "shell",
    "agent_type",
    "cwd",
    "cwd_moved_from",
    "cwd_identity",
    "name",
    "role",
    "orchestration",
    "orchestration_id",
    "ts_ms",
    "pid",
    "pid_start",
    "launch_nonce",
    "outside_launcher",
    "seat",
    "pane_kind",
    "authoring_kind",
];

/// Scenario: Two agents run, and while the deck is stopped the record of one loses what an older deck did not write: that its processes end with the daemon. The next start brings the other back; this one it leaves in Interrupted work, because it cannot tell whether the old agent is gone, and offers only to start it over.
#[spec("journal/windows-restore/004")]
#[test]
fn windows_restore_004_an_agent_of_an_older_deck_does_not_come_back_by_itself() {
    let mut daemon = deck(&[]);
    let projects = daemon.dir.path().join("projects");
    let older = Agent::start(&daemon, 1, "older", &projects.join("older"));
    let newer = Agent::start(&daemon, 2, "newer", &projects.join("newer"));
    daemon.stop();
    let mut note = Vec::new();
    edit_state(&daemon, "launch-records", |record| {
        let fields = record.as_object_mut().expect("a record");
        if fields["name"] != "older" {
            return false;
        }
        note = fields
            .keys()
            .filter(|field| !OLDER_RECORD.contains(&field.as_str()))
            .cloned()
            .collect();
        fields.retain(|field, _| OLDER_RECORD.contains(&field.as_str()));
        true
    });

    daemon.start_again();
    let _ = after_the_restart(&daemon);
    assert!(
        !note.is_empty(),
        "the premise: the deck notes in the record how it held the agent's processes"
    );
    newer.assert_back(&daemon, 2);
    assert_eq!(older.starts().len(), 1, "{:?}", older.starts());
    assert_eq!(records(&daemon).len(), 1, "{:?}", records(&daemon));
    let item = older.item(&daemon).expect("it is in Interrupted work");
    assert_eq!(
        item.agents[0].restore,
        RestoreVerdict::StartOver {
            reason: RestoreReason::OldProcessUnknown
        }
    );
}

/// Scenario: After a restart with the automatic restore off, the user starts another agent in the folder of the interrupted one, through a junction. Bringing the interrupted one back is refused, because an agent works in its folder. Once the other one is closed, it comes back.
#[spec("journal/windows-restore/005")]
#[test]
fn windows_restore_005_a_folder_in_use_through_a_junction_is_in_use() {
    let mut daemon = deck(&[(AUTO_RESTORE, "off")]);
    let project = daemon.dir.path().join("project");
    let agent = Agent::start(&daemon, 1, "first", &project);
    daemon.stop_by_force();
    daemon.start_again();
    after_the_restart(&daemon);

    let link = daemon.dir.path().join("link");
    junction(&project, &link);
    Agent::start(&daemon, 2, "other", &link);
    agent.assert_kept_back(&daemon, RestoreRefusal::DirectoryInUse);

    let other = records(&daemon).remove(0);
    daemon
        .runtime
        .block_on(daemon.client().stop_agent(&other.id))
        .expect("close the other one");
    let outcome = agent.bring_back(&daemon);
    assert_eq!(outcome.restored.len(), 1, "{outcome:?}");
    agent.assert_back(&daemon, 2);
    unlink_folder(&link);
}

/// Scenario: While the deck is stopped, the agent's folder is moved away and another one is made under its name. The next start does not start the agent in it, and neither does a person who asks; with the first folder back in its place, the agent comes back.
#[spec("journal/windows-restore/006")]
#[test]
fn windows_restore_006_an_agent_is_not_started_in_another_folder_of_that_name() {
    let mut daemon = deck(&[]);
    let project = daemon.dir.path().join("project");
    let away = daemon.dir.path().join("away");
    let agent = Agent::start(&daemon, 1, "first", &project);
    daemon.stop();
    std::fs::rename(&project, &away).expect("move the folder away");
    std::fs::create_dir(&project).expect("make another one");

    daemon.start_again();
    let status = after_the_restart(&daemon);
    assert_left(&status, "folder-moved");
    assert!(records(&daemon).is_empty(), "{:?}", records(&daemon));
    agent.assert_kept_back(&daemon, RestoreRefusal::FolderMoved);

    std::fs::remove_dir(&project).expect("remove the other one");
    std::fs::rename(&away, &project).expect("move the folder back");
    let outcome = agent.bring_back(&daemon);
    assert_eq!(outcome.restored.len(), 1, "{outcome:?}");
    agent.assert_back(&daemon, 2);
}

/// Scenario: A prepared team of an orchestrator and a worker runs when the deck is stopped with `daemon stop`, which does not refuse. After the next start both are back in their seats and conversations. The orchestrator then delegates a task, which reaches the worker, and the worker's report reaches the orchestrator.
#[spec("journal/windows-restore/007")]
#[test]
fn windows_restore_007_a_team_comes_back_in_its_seats_and_works_on() {
    const TEAM: &str = "loop";
    const TASK: &str = "WINDOWS-AFTER-RESTART-TASK-2f6d";
    const REPORT: &str = "WINDOWS-AFTER-RESTART-REPORT-c803";
    let mut daemon = deck(&[]);
    let project = daemon.dir.path().join("Team Übung");
    std::fs::create_dir(&project).expect("create the project");
    std::fs::write(
        project.join(".dot-agent-deck.toml"),
        format!(
            r#"
[[orchestrations]]
name = "{TEAM}"

[[orchestrations.roles]]
name = "planner"
command = "claude"
start = true
prompt_template = "Delegate the work."

[[orchestrations.roles]]
name = "builder"
command = "claude"
description = "Does the work."
clear = false
"#
        ),
    )
    .expect("write the config");
    daemon.approve(&project, TEAM);
    let prepared = daemon
        .prepare(&project, TEAM, "Have the builder do it.")
        .unwrap_or_else(|why| panic!("the team was not prepared: {why}"));
    let start = |index: usize, name: &'static str, pane: &'static str| {
        let role = Role {
            team: TEAM,
            index,
            name,
            pane,
        };
        let session = conversation(index as u32 + 1);
        let options = StartAgentOptions {
            rows: ROWS,
            cols: COLS,
            env: vec![(FIRST_SESSION.into(), session.clone())],
            ..StartAgentOptions::default()
        };
        daemon
            .start_role(&prepared, role, options)
            .unwrap_or_else(|why| panic!("{role:?} was not started: {why}"));
        let agent = Agent::in_conversation(&daemon, &session, name, &project);
        agent.await_start(&daemon, 1);
        agent
    };
    let planner = start(0, "planner", "planner-pane");
    let builder = start(1, "builder", "builder-pane");
    let seats = |daemon: &Daemon| {
        let mut seats: Vec<_> = records(daemon)
            .into_iter()
            .filter_map(|record| match record.tab_membership {
                Some(TabMembership::Orchestration {
                    name,
                    role_index,
                    role_name,
                    is_start_role,
                    orchestration_id,
                    ..
                }) => Some((role_index, role_name, is_start_role, name, orchestration_id)),
                _ => None,
            })
            .collect();
        seats.sort();
        seats
    };
    let before = seats(&daemon);
    assert_eq!(before.len(), 2, "the premise: {before:?}");

    daemon.stop();
    daemon.start_again();
    let status = after_the_restart(&daemon);
    for agent in [&planner, &builder] {
        let record = agent.assert_back(&daemon, 2);
        size_pane(&daemon, &record.id);
    }
    assert_eq!(seats(&daemon), before, "{status:?}");

    planner.run(&["delegate", "--to", "builder", "--task", TASK]);
    assert_eq!(
        builder.told(TASK),
        1,
        "the task never reached the worker: {}",
        builder.file("taken")
    );
    // Only an id with something after it is written whole.
    let id = || {
        let taken = builder.file("taken");
        let (_, rest) = taken.split_once("--task-id ")?;
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '-')?;
        Some(rest[..end].to_string())
    };
    wait_until(WAIT, || id().is_some());
    let id = id().unwrap_or_else(|| {
        let taken = builder.file("taken");
        panic!("the task names no id to report with: {taken}")
    });
    builder.run(&["work-done", "--task-id", &id, "--task", REPORT]);
    assert_eq!(
        planner.told(REPORT),
        1,
        "the report never reached the orchestrator: {}",
        planner.file("taken")
    );
}

const TASK: &str = "WINDOWS-SAVED-TASK-7a15";

/// A unit an agent dispatched, in its worktree.
struct Unit {
    agent: Agent,
}

impl Unit {
    /// Have an agent in a new repository dispatch one, as `unit`.
    fn dispatch(daemon: &Daemon) -> Self {
        let repo = daemon.dir.path().join("repo");
        std::fs::create_dir(&repo).expect("create the repository");
        std::fs::write(repo.join("README"), "x\n").expect("write a file");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", "-A"],
            &["commit", "-q", "-m", "init"],
        ] {
            git(&repo, args);
        }
        let dispatcher = Agent::start(daemon, 1, "dispatcher", &repo);
        dispatcher.run(&[
            "dispatch",
            "unit",
            "--single",
            "--command",
            "claude",
            "--agent",
            "claude",
            "--task",
            TASK,
        ]);
        let mut id = None;
        assert!(
            wait_until(WAIT, || {
                id = records(daemon)
                    .into_iter()
                    .find(|record| record.display_name.as_deref() != Some("dispatcher"))
                    .map(|record| record.id);
                id.is_some()
            }),
            "the unit never started: {:?}",
            records(daemon)
        );
        let mut agent = Agent::running_as(daemon, &id.unwrap());
        agent.name = "unit".into();
        agent.await_start(daemon, 1);
        Self { agent }
    }

    fn worktree(&self) -> &Path {
        &self.agent.cwd
    }

    /// The file its task is saved in.
    fn saved_task(&self) -> PathBuf {
        let dir = self.worktree().join(".dot-agent-deck");
        let saved: Vec<PathBuf> = std::fs::read_dir(&dir)
            .expect("the unit's deck folder")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                name.starts_with("dispatch-task-") && name.ends_with(".md")
            })
            .collect();
        assert_eq!(saved.len(), 1, "the saved task: {saved:?}");
        assert_eq!(std::fs::read_to_string(&saved[0]).unwrap(), TASK);
        saved[0].clone()
    }

    /// Ask, as a person, to start it over with its task.
    fn start_over(&self, daemon: &Daemon) -> StartOverOutcome {
        let item = self.agent.item(daemon).expect("it is in Interrupted work");
        let attempt = item.agents[0].attempt.to_string();
        answered(
            daemon
                .runtime
                .block_on(daemon.client().start_over_interrupted(
                    item.id.as_str(),
                    &attempt,
                    false,
                    None,
                    None,
                )),
        )
    }
}

fn git_program() -> PathBuf {
    let path = std::env::var_os("PATH").expect("a search path");
    std::env::split_paths(&path)
        .map(|folder| folder.join("git.exe"))
        .find(|program| program.is_file())
        .expect("git on PATH")
}

/// Git with `args` in `dir`, with nobody's settings; what it printed.
fn git(dir: &Path, args: &[&str]) -> String {
    let mut git = Command::new(git_program());
    test_git::isolate(&mut git, dir);
    let output = git
        .args(["-c", "user.name=T", "-c", "user.email=t@t.t"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Scenario: A dispatched unit runs an agent that cannot resume a conversation when the deck stops. The next start runs its command again in its worktree and sends it nothing, but says that its task is kept. The user sends the saved task: the agent has it once, and sending it again is refused.
#[spec("journal/windows-restore/008")]
#[test]
fn windows_restore_008_a_saved_task_is_sent_after_the_restart() {
    let mut daemon = deck(&[(
        dot_agent_deck::agent_registry::without_resume_for_test::ENV,
        "pi",
    )]);
    let unit = Unit::dispatch(&daemon);
    let saved = unit.saved_task();
    daemon.stop();
    let worktree = identity(unit.worktree());
    let changed = edit_state(&daemon, "launch-records", |record| {
        let here = record["cwd"]
            .as_str()
            .is_some_and(|cwd| identity(Path::new(cwd)) == worktree);
        if here {
            record["agent_type"] = json!("pi");
            record["command"] = json!("pi");
        }
        here
    });
    assert_eq!(changed, 1, "the unit's launch record");

    daemon.start_again();
    let status = after_the_restart(&daemon);
    let held: Vec<&AutoRestoreOutcome> = status
        .outcomes
        .iter()
        .filter(|outcome| outcome.saved_task_held)
        .collect();
    assert_eq!(held.len(), 1, "{status:?}");
    assert_eq!(held[0].outcome, AutoRestoreOutcomeKind::StartedOver);
    let id = held[0].successor_agent.clone().expect("it runs");
    let again = Agent::running_as(&daemon, &id);
    assert_eq!(identity(&again.cwd), worktree);
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), TASK);
    let record = records(&daemon)
        .into_iter()
        .find(|record| record.id == id)
        .expect("its record");
    let sent = messages(&daemon, &record);
    assert!(sent.is_empty(), "nobody asked to send anything: {sent:?}");

    let send = || {
        daemon
            .runtime
            .block_on(daemon.client().send_saved_task(&id, None, &status.process))
            .expect("ask to send it")
    };
    let first = send();
    assert!(
        matches!(first, PinnedQuery::Answered { value: Ok(()), .. }),
        "{first:?}"
    );
    assert_eq!(messages(&daemon, &record).len(), 1);
    let fetched = again.run(&["inbox", "fetch"]);
    assert!(fetched.contains(TASK), "{fetched}");
    let second = send();
    assert!(
        matches!(second, PinnedQuery::Answered { value: Err(_), .. }),
        "{second:?}"
    );
    assert_eq!(messages(&daemon, &record).len(), 1);
}

/// Scenario: A dispatched unit is left by a restart with the automatic restore off. Its saved task is replaced by a symbolic link to a file with the same text, then given to another account, then opened for everybody to write. Each time starting the unit over is refused and starts nothing; with the file as the deck left it, the unit starts and has its task.
#[spec("journal/windows-restore/009")]
#[test]
fn windows_restore_009_a_saved_task_somebody_else_could_have_written_is_refused() {
    let mut daemon = deck(&[(AUTO_RESTORE, "off")]);
    let unit = Unit::dispatch(&daemon);
    let saved = unit.saved_task();
    daemon.stop_by_force();
    daemon.start_again();
    after_the_restart(&daemon);
    let refused = |how: &str| {
        let outcome = unit.start_over(&daemon);
        assert_eq!(
            outcome.refused.as_ref().map(|no| no.reason),
            Some(RestoreRefusal::TaskUnsafe),
            "{how}: {outcome:?}"
        );
        assert!(outcome.started.is_none(), "{how}: {outcome:?}");
        assert!(records(&daemon).is_empty(), "{how}: an agent was started");
    };

    let elsewhere = daemon.dir.path().join("elsewhere.md");
    std::fs::rename(&saved, &elsewhere).expect("move the task away");
    link_file(&elsewhere, &saved);
    refused("a link");
    std::fs::remove_file(&saved).expect("remove the link");
    std::fs::rename(&elsewhere, &saved).expect("move the task back");

    // LocalService: an account that exists on every Windows.
    icacls(&saved, &["/setowner", "*S-1-5-19"]);
    refused("another account's");
    icacls(&saved, &["/setowner", &format!("*{}", own_sid())]);

    open_to_everyone(&saved);
    refused("everybody may write it");
    icacls(&saved, &["/remove:g", "*S-1-1-0"]);

    let outcome = unit.start_over(&daemon);
    let started = outcome.started.as_ref();
    let started = started.unwrap_or_else(|| panic!("{outcome:?}"));
    let record = records(&daemon).remove(0);
    assert_eq!(record.id, started.agent_id);
    let fetched = Agent::running_as(&daemon, &record.id).run(&["inbox", "fetch"]);
    assert!(fetched.contains(TASK), "{fetched}");
}

/// Scenario: The deck brought an agent back and tells the user so by name. The user closes the notice: a client that asks afterwards reads it as closed, and the agent runs on. After another stop and start the deck tells them again.
#[spec("journal/windows-restore/010")]
#[test]
fn windows_restore_010_the_restart_notice_is_shown_until_it_is_closed() {
    let mut daemon = deck(&[]);
    let agent = Agent::start(&daemon, 1, "noticed", &daemon.dir.path().join("project"));
    daemon.stop();
    daemon.start_again();
    let first = after_the_restart(&daemon);
    agent.assert_back(&daemon, 2);
    let notice = auto_restore_notice(&first).expect("a notice");
    assert!(notice.contains("noticed"), "{notice}");
    assert!(!first.dismissed, "{first:?}");

    let closed = daemon
        .runtime
        .block_on(daemon.client().dismiss_restart_notice(&first.process))
        .expect("close the notice");
    assert!(matches!(closed, PinnedQuery::Answered { .. }), "{closed:?}");
    let after = listed(&daemon).auto_restore.expect("a status");
    assert!(after.dismissed, "{after:?}");
    assert_eq!(records(&daemon).len(), 1);

    daemon.stop();
    daemon.start_again();
    let second = after_the_restart(&daemon);
    agent.assert_back(&daemon, 3);
    assert_ne!(second.process, first.process);
    assert!(!second.dismissed, "{second:?}");
    assert!(auto_restore_notice(&second).is_some(), "{second:?}");
}

/// Scenario: With the automatic restore switched off, once by its variable and once in the config file, an agent is left by a restart. The next start starts nothing and says it is switched off; the agent is in Interrupted work, and a person can bring it back from there.
#[spec("journal/windows-restore/011")]
#[test]
fn windows_restore_011_nothing_comes_back_by_itself_when_that_is_off() {
    let config = test_temp::tempdir().expect("tempdir");
    let config = config.path().join("config.toml");
    std::fs::write(&config, "[daemon]\nrestore_after_restart = false\n").expect("write the config");
    let file = ("DOT_AGENT_DECK_CONFIG", config.to_str().expect("UTF-8"));
    for how in [(AUTO_RESTORE, "off"), file] {
        let mut daemon = deck(&[how]);
        let agent = Agent::start(&daemon, 1, "left", &daemon.dir.path().join("project"));
        daemon.stop_by_force();
        daemon.start_again();
        let status = after_the_restart(&daemon);
        assert_eq!(status.phase, AutoRestorePhase::Off, "{how:?}: {status:?}");
        assert_eq!(status.reason, Some(RestoreReason::AutoOff), "{how:?}");
        assert!(records(&daemon).is_empty(), "{how:?}");
        assert_eq!(agent.starts().len(), 1, "{how:?}");
        let item = agent.item(&daemon).expect("it is in Interrupted work");
        assert_eq!(item.agents[0].restore, RestoreVerdict::Resume, "{how:?}");

        let outcome = agent.bring_back(&daemon);
        assert_eq!(outcome.restored.len(), 1, "{how:?}: {outcome:?}");
        let record = agent.assert_back(&daemon, 2);
        agent.assert_told_of_the_restart(&daemon, 2, &record);
    }
}

/// Scenario: The deck stops with an agent running, and what it kept says that it ran in another boot of the computer. The next start leaves the agent in Interrupted work and says that the computer restarted; a person can bring it back. The boot it kept is the same for two daemons of one boot.
#[spec("journal/windows-restore/012")]
#[test]
fn windows_restore_012_a_restarted_computer_is_told_from_a_restarted_deck() {
    let mut daemon = deck(&[]);
    let agent = Agent::start(&daemon, 1, "first", &daemon.dir.path().join("project"));
    daemon.stop();
    let mut boots = Vec::new();
    if daemon.state().join("auto-restore").is_dir() {
        edit_state(&daemon, "auto-restore", |run| {
            boots.push(run["boot"].as_str().unwrap_or_default().to_string());
            run["boot"] = json!("another boot");
            true
        });
    }

    daemon.start_again();
    let status = after_the_restart(&daemon);
    assert_eq!(boots.len(), 1, "the run of the first daemon: {boots:?}");
    assert!(
        !boots[0].is_empty(),
        "the deck did not keep in which boot it ran"
    );
    assert_left(&status, "computer-restarted");
    assert!(records(&daemon).is_empty(), "{:?}", records(&daemon));
    edit_state(&daemon, "auto-restore", |run| {
        boots.extend(run["boot"].as_str().map(str::to_string));
        false
    });
    assert_eq!(
        boots.iter().filter(|boot| **boot == boots[0]).count(),
        2,
        "two daemons of one boot: {boots:?}"
    );
    let outcome = agent.bring_back(&daemon);
    assert_eq!(outcome.restored.len(), 1, "{outcome:?}");
    agent.assert_back(&daemon, 2);
}

/// Scenario: A dispatched unit is left by a restart with the automatic restore off. Interrupted work lists it by its pane's name with its branch and worktree, and the worktree's own mark names that item. Reclaiming it removes the worktree, keeps the branch, and takes it off the list; asking first what that would do changes nothing.
#[spec("journal/windows-restore/013")]
#[test]
fn windows_restore_013_an_interrupted_unit_is_named_and_reclaimed() {
    let mut daemon = deck(&[(AUTO_RESTORE, "off")]);
    let unit = Unit::dispatch(&daemon);
    let worktree = unit.worktree().to_path_buf();
    daemon.stop_by_force();
    daemon.start_again();

    let item = unit.agent.item(&daemon).expect("it is in Interrupted work");
    assert_eq!(item.kind, ItemKind::Unit, "{item:?}");
    assert_eq!(item.name.as_deref(), Some("dispatch-unit"), "{item:?}");
    assert_eq!(item.branch.as_deref(), Some("agent/dispatch-unit"));
    assert_eq!(
        identity(Path::new(item.worktree.as_deref().expect("a worktree"))),
        identity(&worktree)
    );
    let found = item.git.as_ref().expect("what git says");
    assert_eq!(found.worktree_exists, Some(true), "{found:?}");
    assert_eq!(found.dirty, Some(false), "{found:?}");
    let mark = marked_launch_in(&git_dir_of(&worktree).expect("a worktree"));
    assert!(
        matches!(&mark, MarkedLaunch::Names(work) if *work == item.id),
        "the worktree's mark does not name its unit {}: {mark:?}",
        item.id.as_str()
    );

    let reclaim = |dry_run| {
        answered(daemon.runtime.block_on(daemon.client().reclaim_interrupted(
            item.id.as_str(),
            dry_run,
            None,
            None,
        )))
    };
    let would = reclaim(true);
    assert_eq!(would.verdict, ReclaimVerdict::WouldRemove, "{would:?}");
    assert!(worktree.is_dir(), "asking removed the worktree");
    let did = reclaim(false);
    assert_eq!(did.verdict, ReclaimVerdict::Removed, "{did:?}");
    assert!(did.recorded, "{did:?}");
    assert!(!worktree.exists(), "the worktree is still there");
    let repo = daemon.dir.path().join("repo");
    assert!(
        git(&repo, &["branch", "--list", "agent/dispatch-unit"]).contains("agent/dispatch-unit"),
        "the branch is gone"
    );
    assert!(
        !listed(&daemon).items.iter().any(|left| left.id == item.id),
        "{:?}",
        listed(&daemon)
    );
}

/// A Codex, which the deck starts through its wrapper, through an end of the
/// daemon.
fn codex_comes_back_after(end: fn(&mut Daemon)) {
    let mut daemon = deck(&[]);
    let project = daemon.dir.path().join("project");
    let codex = Agent::start_program(&daemon, Program::Codex, 1, "codex", &project, &[]);
    end(&mut daemon);
    assert!(
        wait_until(WAIT, || !codex.process(1).runs()),
        "Codex outlived the daemon"
    );

    daemon.start_again();
    let status = after_the_restart(&daemon);
    let outcome = only_outcome(&status);
    assert_eq!(
        outcome.outcome,
        AutoRestoreOutcomeKind::Restored,
        "{outcome:?}; its starts: {:?}",
        codex.starts()
    );
    let record = codex.assert_back(&daemon, 2);
    assert_eq!(outcome.successor_agent.as_deref(), Some(record.id.as_str()));
    codex.assert_told_of_the_restart(&daemon, 2, &record);
    assert!(listed(&daemon).items.is_empty(), "{:?}", listed(&daemon));
}

/// Scenario: A Codex runs in a pane when `daemon stop` ends the deck. The next start brings it back by itself, once, in its folder, with `resume` and its conversation's id on its command line, and tells it that the deck restarted.
#[spec("journal/windows-restore/014")]
#[test]
fn windows_restore_014_codex_comes_back_after_a_stop() {
    codex_comes_back_after(Daemon::stop);
}

/// Scenario: As after a `daemon stop`, but the daemon's process is killed. Codex ends with it, through the deck's wrapper and launcher, and the next start brings it back.
#[spec("journal/windows-restore/015")]
#[test]
fn windows_restore_015_codex_comes_back_after_the_daemon_was_killed() {
    codex_comes_back_after(Daemon::crash);
}

/// Scenario: An OpenCode and a Pi run in two folders when `daemon stop` ends the deck; each had reported its own conversation's id beside another one. The next start brings both back by themselves, each once, in its folder and with `--session` and its own id on its command line.
#[spec("journal/windows-restore/016")]
#[test]
fn windows_restore_016_opencode_and_pi_come_back_after_a_stop() {
    let mut daemon = deck(&[]);
    let projects = daemon.dir.path().join("projects");
    let agents = [Program::OpenCode, Program::Pi].map(|program| {
        let name = program.command();
        Agent::start_program(&daemon, program, 1, name, &projects.join(name), &[])
    });
    daemon.stop();
    for agent in &agents {
        assert!(
            wait_until(WAIT, || !agent.process(1).runs()),
            "{} outlived the daemon",
            agent.name
        );
    }

    daemon.start_again();
    let status = after_the_restart(&daemon);
    assert_eq!(status.outcomes.len(), 2, "{status:?}");
    for outcome in &status.outcomes {
        assert_eq!(
            outcome.outcome,
            AutoRestoreOutcomeKind::Restored,
            "{status:?}"
        );
    }
    for agent in &agents {
        agent.assert_back(&daemon, 2);
    }
    assert!(listed(&daemon).items.is_empty(), "{:?}", listed(&daemon));
}

/// Scenario: After a restart Claude Code asks whether to trust its folder, and nobody answers for longer than a restore's time. The deck says that the agent waits for an answer and keeps it running; once the question is answered, the same agent is back in its conversation, is told once that the deck restarted, and leaves Interrupted work.
#[spec("journal/windows-restore/017")]
#[test]
fn windows_restore_017_an_agent_at_its_trust_question_is_waited_for() {
    let mut daemon = deck(&[]);
    let agent = Agent::start(&daemon, 1, "asks", &daemon.dir.path().join("project"));
    publish(&agent.dir, ASKS_TRUST, "");
    daemon.stop();
    daemon.start_again();

    let status = after_the_restart(&daemon);
    let outcome = only_outcome(&status);
    assert_eq!(
        outcome.outcome,
        AutoRestoreOutcomeKind::Waiting,
        "{outcome:?}"
    );
    assert_eq!(agent.starts().len(), 2, "{:?}", agent.starts());
    let item = agent.item(&daemon).expect("it is in Interrupted work");
    let running = records(&daemon);
    assert_eq!(running.len(), 1, "{running:?}");
    let waiting = item.agents[0].waiting.as_ref().expect("it says it waits");
    assert_eq!(waiting.agent_id, running[0].id);
    // Past the 30 seconds a restore gives an agent that asks nothing.
    std::thread::sleep(Duration::from_secs(35));
    assert!(agent.process(2).runs(), "the agent at its question ended");
    assert!(
        messages(&daemon, &running[0]).is_empty(),
        "it was sent something before it was answered"
    );

    publish(&agent.dir, "trusted", "");
    assert!(
        wait_until(WAIT, || listed(&daemon).items.is_empty()),
        "{:?}",
        listed(&daemon)
    );
    assert!(
        wait_until(WAIT, || {
            let status = listed(&daemon).auto_restore;
            status.is_some_and(|status| {
                only_outcome(&status).outcome == AutoRestoreOutcomeKind::Restored
            })
        }),
        "{:?}",
        listed(&daemon).auto_restore
    );
    let starts = agent.starts();
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert_eq!(starts[1]["session"], agent.session.as_str());
    assert_eq!(starts[1]["agent"], running[0].id.as_str());
    agent.assert_told_of_the_restart(&daemon, 2, &running[0]);
}
