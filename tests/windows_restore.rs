//! Bringing agents back after a Windows daemon stopped or was killed (PRD
//! #2828), as a user has it: the real daemon with agents in its panes, ended
//! and started again on the same files. Catalog area `journal/windows-restore`.
//!
//! The agent is this test binary run again, behind a `claude.cmd` as npm writes
//! one, in the folder the deck itself is installed in. It writes down each of
//! its starts with the arguments it got, so a test can say that an agent came
//! back once, in its folder and in its conversation, and it runs the deck's
//! real hooks.
//!
//! On Windows an agent's processes end with the daemon. A test that needs one
//! left over holds the daemon's job object open past the daemon's end
//! ([`Job::of`]).
//!
//! Fast tier, because `build-windows` runs no other: no agent and no
//! credential.
#![cfg(windows)]

#[path = "support/folder_links.rs"]
mod folder_links;
#[path = "support/pane_stand_in.rs"]
mod pane_stand_in;
#[path = "support/windows_deck.rs"]
mod windows_deck;

use std::io::Write as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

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
use dot_agent_deck::worktree_owner::{MarkedLaunch, git_dir_of, marked_launch_in};
use folder_links::windows_folders::{icacls, identity, junction, open_to_everyone, own_sid};
use folder_links::{link_file, unlink_folder};
use pane_stand_in::{COLS, ROWS};
use serde_json::{Value, json};
use spec::spec;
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
/// Set for an agent that leaves a process behind which has no console.
const LEAVES: &str = "DAD_TEST_CLAUDE_LEAVES";
/// Set for that process.
const LEFT: &str = "DAD_TEST_CLAUDE_LEFT";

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
    let resumed = after("--resume");
    let source = if resumed.is_some() {
        "resume"
    } else {
        "startup"
    };
    let session = resumed
        .or_else(|| after("--session-id"))
        .or_else(|| std::env::var(FIRST_SESSION).ok())
        .unwrap_or_else(a_new_conversation);
    let dir = PathBuf::from(agents).join(&session);
    std::fs::create_dir_all(&dir).expect("create the agent's folder");
    let start = json!({
        "pid": std::process::id(),
        "args": words,
        "session": session,
        "cwd": std::env::current_dir().expect("a working folder"),
        "agent": std::env::var("DOT_AGENT_DECK_AGENT_ID").unwrap_or_default(),
    });
    let mut starts = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("starts"))
        .expect("open the starts");
    writeln!(starts, "{start}").expect("write the start down");
    if std::env::var_os(LEAVES).is_some() {
        let left = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "stand_in_left_behind", "--nocapture"])
            .env(LEFT, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS)
            .spawn()
            .expect("start the process that stays");
        publish(&dir, "left", &left.id().to_string());
    }
    // SAFETY: Windows' environment is safe to change from any thread.
    unsafe {
        std::env::set_var(pane_stand_in::DIR, &dir);
        std::env::set_var(pane_stand_in::SESSION, &session);
        std::env::set_var(pane_stand_in::SOURCE, source);
    }
    pane_stand_in::be_an_agent();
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

/// A deck whose `claude` and `devin` are this file's stand-in.
fn deck(more: &[(&str, &str)]) -> Daemon {
    let git = git_program();
    let git = git.parent().expect("git is in a folder").to_path_buf();
    Daemon::start_installed_with(Start::Detached, more, &[git], |bin| {
        let agents = bin.with_file_name("agents");
        std::fs::create_dir(&agents).expect("create the agents' folder");
        for name in ["claude.cmd", "devin.cmd"] {
            let text = format!(
                "@echo off\r\nset \"{ARGS}=%*\"\r\nset \"{AGENTS}={}\"\r\nset \"{}=claude-code\"\r\nset \"{}={}\"\r\n{}\r\n",
                agents.display(),
                pane_stand_in::AGENT,
                pane_stand_in::DECK,
                bin.join("dot-agent-deck.exe").display(),
                stand_in("stand_in_agent"),
            );
            std::fs::write(bin.join(name), text).expect("write the agent's program");
        }
    })
}

/// A stand-in agent, told by its conversation.
#[derive(Debug, Clone)]
struct Agent {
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
        std::fs::create_dir_all(cwd).expect("create the agent's project");
        let mut env: Vec<(String, String)> = env
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        env.push((FIRST_SESSION.into(), conversation(n)));
        env.push(("DOT_AGENT_DECK_PANE_ID".into(), format!("{name}-pane")));
        daemon.start_agent_with(StartAgentOptions {
            command: Some("claude".into()),
            cwd: Some(cwd.to_str().expect("UTF-8").into()),
            display_name: Some(name.into()),
            rows: ROWS,
            cols: COLS,
            env,
            agent_type: Some(AgentType::ClaudeCode),
            ..StartAgentOptions::default()
        });
        let agent = Self::in_conversation(daemon, &conversation(n), name, cwd);
        agent.await_start(daemon, 1);
        agent
    }

    fn in_conversation(daemon: &Daemon, session: &str, name: &str, cwd: &Path) -> Self {
        Self {
            session: session.into(),
            dir: daemon.dir.path().join("agents").join(session),
            cwd: cwd.into(),
            name: name.into(),
        }
    }

    /// The stand-in that runs as the daemon's agent `id`.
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
                    let pid = start["pid"].as_u64()? as u32;
                    if start["agent"] != id || !alive(pid) {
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
        self.file("starts")
            .lines()
            .map(|line| serde_json::from_str(line).expect("a start"))
            .collect()
    }

    fn pid(&self, start: usize) -> u32 {
        self.starts()[start - 1]["pid"].as_u64().expect("a pid") as u32
    }

    /// Have it run the deck with `args`, as an agent does, and answer how that
    /// went.
    fn run(&self, args: &[&str]) -> String {
        let before = self.file("ran").len();
        publish(&self.dir, "run", &serde_json::to_string(args).unwrap());
        assert!(
            wait_until(WAIT, || self.file("ran").len() > before),
            "{} never ran {args:?}",
            self.name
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
                .any(|pair| pair == ["--resume", self.session.as_str()]),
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
            wait_until(WAIT, || !alive(agent.pid(1))),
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
        use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle};
        use windows_sys::Win32::System::JobObjects::IsProcessInJob;
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: `OpenProcess` takes no pointer; null is checked below.
        let (owner, process) = unsafe {
            (
                OpenProcess(PROCESS_DUP_HANDLE, 0, daemon),
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, member),
            )
        };
        assert!(
            !owner.is_null() && !process.is_null(),
            "open the daemon and its agent's process"
        );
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
        job.expect("the daemon holds a job its agent's process is in")
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is this process's own and is closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// Scenario: An agent started a process without a console, and something else on the computer holds the agent's job open when the daemon is killed, so that process runs on although the agent is gone. The next start does not bring the agent back and says that a process of it still runs, by itself and when a person asks. Once the process has ended, the person brings the agent back.
#[spec("journal/windows-restore/003")]
#[test]
fn windows_restore_003_no_second_agent_while_a_process_of_the_first_runs() {
    let mut daemon = deck(&[]);
    let project = daemon.dir.path().join("project");
    let agent = Agent::start_with(&daemon, 1, "busy", &project, &[(LEAVES, "1")]);
    let left: u32 = written(&agent.dir, "left").parse().expect("a pid");
    let _reaper = Reaper(vec![left]);
    let job = Job::of(daemon.pid, left);

    daemon.crash();
    assert!(
        wait_until(WAIT, || !alive(agent.pid(1))),
        "the premise: the agent ended with its console"
    );
    assert!(alive(left), "the premise: the process it left runs on");

    daemon.start_again();
    let status = after_the_restart(&daemon);
    assert_left(&status, "still-running");
    assert!(records(&daemon).is_empty(), "{:?}", records(&daemon));
    let notice = auto_restore_notice(&status).expect("the user is told");
    assert!(notice.contains("busy"), "{notice}");
    agent.assert_kept_back(&daemon, RestoreRefusal::StillRunning);

    drop(job);
    assert!(
        wait_until(WAIT, || !alive(left)),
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
    daemon.stop();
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
    let taken = builder.file("taken");
    let (_, asked) = taken.split_once(TASK).expect("the task");
    let id: String = taken
        .split_once("--task-id ")
        .unwrap_or_else(|| panic!("the task names no id to report with: {asked}"))
        .1
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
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
    let output = Command::new(git_program())
        .args(["-c", "user.name=T", "-c", "user.email=t@t.t"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "NUL")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run git");
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Scenario: A dispatched unit runs an agent that cannot resume a conversation when the deck stops. The next start runs its command again in its worktree and sends it nothing, but says that its task is kept. The user sends the saved task: the agent has it once, and sending it again is refused.
#[spec("journal/windows-restore/008")]
#[test]
fn windows_restore_008_a_saved_task_is_sent_after_the_restart() {
    let mut daemon = deck(&[]);
    let unit = Unit::dispatch(&daemon);
    let saved = unit.saved_task();
    daemon.stop();
    let worktree = identity(unit.worktree());
    let changed = edit_state(&daemon, "launch-records", |record| {
        let here = record["cwd"]
            .as_str()
            .is_some_and(|cwd| identity(Path::new(cwd)) == worktree);
        if here {
            record["agent_type"] = json!("devin");
            record["command"] = json!("devin");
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
    daemon.stop();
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
        daemon.stop();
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

/// Scenario: A dispatched unit is left by a restart with the automatic restore off. Interrupted work lists it by its name with its branch and worktree, and the worktree's own mark names that item. Reclaiming it removes the worktree, keeps the branch, and takes it off the list; asking first what that would do changes nothing.
#[spec("journal/windows-restore/013")]
#[test]
fn windows_restore_013_an_interrupted_unit_is_named_and_reclaimed() {
    let mut daemon = deck(&[(AUTO_RESTORE, "off")]);
    let unit = Unit::dispatch(&daemon);
    let worktree = unit.worktree().to_path_buf();
    daemon.stop();
    daemon.start_again();

    let item = unit.agent.item(&daemon).expect("it is in Interrupted work");
    assert_eq!(item.kind, ItemKind::Unit, "{item:?}");
    assert_eq!(item.name.as_deref(), Some("unit"), "{item:?}");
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
