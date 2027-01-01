#![cfg(all(feature = "e2e", unix))]

//! Lane-1 restore coverage: every agent here is a fixture executable, never
//! a real agent. Pi stands in for an agent the deck cannot
//! resume ([`WITHOUT_RESUME`]).
//! The CLI is run both outside panes and by the managed stand-in itself;
//! attach JSON and inbox bodies are the same public seams the clients use.
//! Test 015 extends that fixture with a real PTY-attached TUI and vt100 grid.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/work_journal.rs"]
mod journal;
#[path = "support/restarted_daemon.rs"]
mod restarted_daemon;
#[path = "support/inbox_route.rs"]
mod route;

use serde_json::{Value, json};
use spec::spec;
use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

const SESSION: &str = "01100000-89ab-4cde-8fab-0123456789ab";
const WRONG_SESSION: &str = "01200000-89ab-4cde-8fab-0123456789ab";
const TASK: &str = "RESTORE-SAVED-TASK-014-4f791: inspect this worktree before acting.\nKeep this second line verbatim.";
// Literal expected text, intentionally independent of production constants.
const CONTINUE_NOTE: &str = "The deck restarted and resumed this session. If your previous turn was cut off before it finished, first check the current state — `git status`, `git log`, whether anything was already pushed, opened or sent — then continue from where you stopped without repeating what already happened. If your previous turn had finished, do nothing and wait for the next message.";
const ONLY_NOTE: &str = "The deck restarted and resumed this session. Your previous turn may have been cut off before it finished. Do nothing until you are told to continue; when you are, first check the current state — `git status`, `git log`, whether anything was already pushed, opened or sent — and do not repeat what already happened.";

// Each Python process also enforces this cap itself with SIGALRM, including
// the child that escapes its parent's group. 180 < the 900-second rule-11
// maximum, and far below DEAD_PID_MIN_AGE. No dependency on a live daemon
// or on Rust Drop is needed for that backstop to fire.
const STAND_IN: &str = r#"#!/usr/bin/env python3
import json, os, select, signal, subprocess, sys, time, tty
root = __ROOT__
deck = __DECK__
signal.signal(signal.SIGALRM, lambda *_: os._exit(0))
signal.alarm(180)
agent = os.environ['DOT_AGENT_DECK_AGENT_ID']
pane = os.environ['DOT_AGENT_DECK_PANE_ID']
args = sys.argv[1:]
session = __SESSION__
source = 'startup'
if '--resume' in args:
    session = args[args.index('--resume') + 1]
    source = 'resume'
    wrong = os.path.join(root, 'wrong-session')
    if os.path.exists(wrong):
        # The conversation the sentinel names, else the fixture's other one.
        session = open(wrong).read().strip() or __WRONG_SESSION__
    try:
        # One resume only, the first to take the sentinel, comes back in the
        # fixture's other conversation.
        os.unlink(os.path.join(root, 'wrong-session-once'))
        session = __WRONG_SESSION__
    except FileNotFoundError:
        pass
elif '--session-id' in args:
    # A fresh start under the id the deck chose.
    session = args[args.index('--session-id') + 1]
elif '--continue' in args:
    # Reopens the last conversation: the fixture's one.
    source = 'resume'
elif not os.path.exists(os.path.join(root, 'fixed-session')):
    # The first fresh start in this fixture is in SESSION; every later fresh
    # start, a start over among them, is in a conversation of its own.
    try:
        os.close(os.open(os.path.join(root, 'session-taken'),
                         os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600))
    except FileExistsError:
        import uuid
        session = str(uuid.uuid4())
record = {'agent':agent, 'pane':pane, 'pid':os.getpid(), 'cwd':os.getcwd(),
          'argv':args, 'session':session,
          'resume_env':[k for k in ['DOT_AGENT_DECK_RESUME_AGENT',
              'DOT_AGENT_DECK_RESUME_SESSION', 'DOT_AGENT_DECK_RESUME_TOKEN'] if k in os.environ]}
def write_json(path, value):
    tmp = path + '.tmp'
    with open(tmp, 'w') as f:
        json.dump(value, f)
    os.replace(tmp, path)
# Registry agent ids restart in each daemon; pane ids distinguish both launches.
write_json(os.path.join(root, 'restore-argv-' + pane + '.json'), record)
def fork_reporting():
    # Forks a child that reports itself in a file. The parent goes on only once
    # the child has closed the pipe, after writing that file: a parent that
    # reported its session first could be stopped, and the child with it,
    # before the child had written anything.
    done, report = os.pipe()
    if os.fork() == 0:
        os.close(done)
        return report
    os.close(report)
    os.read(done, 1)
    os.close(done)
    return None
if os.path.exists(os.path.join(root, 'survive-stop')):
    report = fork_reporting()
    if report is not None:
        # Keep the old launch's session, but escape the group shutdown kills.
        os.setpgid(0, 0)
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGHUP, signal.SIG_IGN)
        signal.signal(signal.SIGALRM, lambda *_: os._exit(0))
        signal.alarm(180)
        for fd in (0, 1, 2):
            os.close(fd)
        write_json(os.path.join(root, 'survivor.json'),
                   {'pid':os.getpid(), 'sid':os.getsid(0)})
        os.close(report)
        while True:
            time.sleep(0.1)
if os.path.exists(os.path.join(root, 'ignore-term-child')):
    report = fork_reporting()
    if report is not None:
        # Stays in the launch's process group, and ignores SIGTERM.
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGHUP, signal.SIG_IGN)
        signal.signal(signal.SIGALRM, lambda *_: os._exit(0))
        signal.alarm(180)
        for fd in (0, 1, 2):
            os.close(fd)
        write_json(os.path.join(root, 'term-survivor.json'),
                   {'pid':os.getpid(), 'sid':os.getsid(0)})
        os.close(report)
        while True:
            time.sleep(0.1)
# A child is up once its file is there: reporting before that lets a stop reach
# this launch while a slow machine has not run the child yet.
for flag, name in (('survive-stop', 'survivor.json'),
                   ('ignore-term-child', 'term-survivor.json')):
    deadline = time.monotonic() + 60
    while (os.path.exists(os.path.join(root, flag))
           and not os.path.exists(os.path.join(root, name))
           and time.monotonic() < deadline):
        time.sleep(0.02)
while os.path.exists(os.path.join(root, 'hold-start')):
    time.sleep(0.05)
trust = os.path.join(root, 'trust-question')
if os.path.exists(trust) and open(trust).read().strip() in ('', session):
    # Asks whether to trust the folder before its session starts, in the bytes
    # measured on Claude Code 2.1.353 (tests/fixtures/startup-trust), until the
    # sentinel is gone: the person's answer. Names a session in the sentinel to
    # ask only for that one. `trust-declined` is the person's No: it exits.
    os.write(1, b'\x1b]7501;state=blocked:app=claude-code:kind=permission:msg=dHJ1c3QgdGhpcyBmb2xkZXI=\x07')
    open(os.path.join(root, 'trust-asked-' + pane), 'w').close()
    while os.path.exists(trust):
        if os.path.exists(os.path.join(root, 'trust-declined')):
            os._exit(1)
        time.sleep(0.05)
    os.write(1, b'\x1b]7501;state=clear\x07')
slow = os.path.join(root, 'slow-start')
if os.path.exists(slow):
    # Hold the SessionStart report, so a restore waits on its confirmation.
    time.sleep(float(open(slow).read().strip() or '4'))
payload = {'hook_event_name':'SessionStart', 'session_id':session,
           'source':source, 'cwd':os.getcwd()}
if not os.path.exists(os.path.join(root, 'no-hook')):
    hook = subprocess.run([deck, 'hook', '--agent', 'claude-code'],
                          input=json.dumps(payload).encode(), capture_output=True, timeout=8)
    if hook.returncode:
        sys.stderr.buffer.write(hook.stderr)
        sys.exit(97)
open(os.path.join(root, 'ready-' + pane), 'w').close()
tty.setraw(0)
os.write(1, '────────────────────\r\n❯\r\n────────────────────\r\n'.encode())
while True:
    # Optional controls for launch-boundary and same-process /clear scenarios.
    # These hooks come from the agent process, with its inherited launch mark.
    exiting = os.path.exists(os.path.join(root, 'exit-launch'))
    clearing = os.path.exists(os.path.join(root, 'clear-conversation'))
    if exiting or clearing:
        payload = {'hook_event_name':'SessionEnd', 'session_id':session, 'cwd':os.getcwd()}
        if clearing:
            payload['reason'] = 'clear'
        subprocess.run([deck, 'hook', '--agent', 'claude-code'],
                       input=json.dumps(payload).encode(), capture_output=True, check=True, timeout=8)
        if exiting:
            break
        open(os.path.join(root, 'clear-end-reported'), 'w').close()
        while os.path.exists(os.path.join(root, 'hold-clear-start')):
            time.sleep(0.05)
        os.unlink(os.path.join(root, 'clear-conversation'))
        import uuid
        session = str(uuid.uuid4())
        payload.update(hook_event_name='SessionStart', session_id=session, source='clear')
        subprocess.run([deck, 'hook', '--agent', 'claude-code'],
                       input=json.dumps(payload).encode(), capture_output=True, check=True, timeout=8)
        record['session'] = session
        write_json(os.path.join(root, 'cleared-conversation.json'), record)
    request_path = os.path.join(root, 'pane-cli-request-' + pane + '.json')
    if os.path.isfile(request_path):
        with open(request_path) as f:
            request = json.load(f)
        os.unlink(request_path)
        cli_env = os.environ.copy()
        identity_keys = ['DOT_AGENT_DECK_PANE_ID', 'DOT_AGENT_DECK_AGENT_ID',
                         'DOT_AGENT_DECK_PANE_CAPABILITY']
        assert all(cli_env.get(k) for k in identity_keys), 'fixture has no pane identity'
        if request['strip_identity']:
            for k in identity_keys:
                cli_env.pop(k, None)
        # A genuine child of the managed PTY process: sanitising the child's
        # environment must not turn an agent into a person. Keep the daemon's
        # socket addresses so this exercises authority, not socket discovery.
        cli = subprocess.run([deck] + request['args'], env=cli_env,
                             capture_output=True, timeout=60)
        write_json(os.path.join(root, 'pane-cli-reply-' + pane + '.json'),
                   {'code':cli.returncode,
                    'stdout':cli.stdout.decode(errors='replace'),
                    'stderr':cli.stderr.decode(errors='replace'),
                    'has_identity':any(k in cli_env for k in identity_keys)})
    if select.select([0], [], [], 0.05)[0] and not os.read(0, 4096):
        break
"#;

struct Decks {
    live: common::DaemonProc,
    gone: Vec<common::DaemonProc>,
    state: PathBuf,
    repo: PathBuf,
    root: PathBuf,
    bin: PathBuf,
    path: String,
    _scratch: tempfile::TempDir,
}

/// Every daemon here takes Pi, which no test in this file runs as itself, for
/// an agent the deck cannot resume. See [`cannot_resume`].
const WITHOUT_RESUME: (&str, &str) = (
    dot_agent_deck::agent_registry::without_resume_for_test::ENV,
    "pi",
);

fn daemon(state: &Path, path: &str) -> common::DaemonProc {
    daemon_with(state, path, &[])
}

fn daemon_with(state: &Path, path: &str, extra: &[(&str, &str)]) -> common::DaemonProc {
    let mut env = vec![
        ("DOT_AGENT_DECK_STATE_DIR", state.to_str().unwrap()),
        ("PATH", path),
        // These Stage 3 fixtures exercise the person's manual restore path.
        ("DOT_AGENT_DECK_AUTO_RESTORE", "off"),
        WITHOUT_RESUME,
    ];
    env.extend_from_slice(extra);
    inbox::daemon_unbound(&env)
}

impl Decks {
    /// Two genuine role registrations with resumable, credential-free agents.
    fn start_team(&self, clear: bool) -> (Value, Value) {
        let command = self.command();
        self.team_config(clear);
        let start = |role: &str, index, is_start| {
            let pane = format!("restore-team-{role}");
            let reply = inbox::attach(
                &self.live,
                json!({
                    "op":"start-agent", "command":command, "cwd":self.repo,
                    "display_name":role, "agent_type":"claude_code", "rows":40,"cols":140,
                    "env":[["DOT_AGENT_DECK_PANE_ID",pane]],
                    "tab_membership":{"kind":"orchestration", "name":"restore-team",
                        "role_name":role,"role_index":index,"is_start_role":is_start,
                        "orchestration_id":"restore-team-instance","orchestration_cwd":self.repo}
                }),
            );
            assert_eq!(reply["ok"], true, "role start: {reply}");
            let started = self.wait_start(&pane);
            self.wait_journaled(&string(&reply, "id"), &started);
            started
        };
        (start("orchestrator", 0, true), start("coder", 1, false))
    }

    /// Write the `restore-team` orchestration, an orchestrator and a `coder`
    /// worker (`clear` as given), to the project and trust it.
    fn team_config(&self, clear: bool) {
        let command = self.command();
        let config = format!(
            "[[orchestrations]]\nname = 'restore-team'\n[[orchestrations.roles]]\nname = 'orchestrator'\nstart = true\ncommand = {}\n[[orchestrations.roles]]\nname = 'coder'\nclear = {clear}\ncommand = {}\n",
            serde_json::to_string(&command).unwrap(),
            serde_json::to_string(&command).unwrap(),
        );
        std::fs::write(self.repo.join(".dot-agent-deck.toml"), config).unwrap();
        self.live.approve_project_trust(&self.repo);
    }

    /// Dispatch the `restore-team` orchestration as the unit `name` from
    /// `dispatcher`, with the team's configuration committed, so the unit's
    /// worktree reads it as the project does. Answers the team's orchestrator
    /// and the unit's id.
    fn dispatch_team(&self, dispatcher: &Value, name: &str, clear: bool) -> (Value, String) {
        self.team_config(clear);
        for args in [
            &["add", ".dot-agent-deck.toml"][..],
            &["commit", "-qm", "restore team"][..],
        ] {
            let out = common::fixture_git(&self.repo, self.repo.parent().unwrap())
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {}", text(&out));
        }
        exit(
            &self.actor(
                dispatcher,
                &[
                    "dispatch",
                    name,
                    "--orchestration",
                    "restore-team",
                    "--task",
                    "TEAM-UNIT-TASK",
                ],
            ),
            0,
        );
        let opened = journal::wait_for(&self.state, "the team unit id", |lines| {
            journal::find(lines, "opened", |o| o["refs"]["unit_id"].is_string()).cloned()
        });
        let start_role = |r: &dot_agent_deck::agent_pty::AgentRecord| {
            matches!(
                r.tab_membership,
                Some(dot_agent_deck::agent_pty::TabMembership::Orchestration {
                    is_start_role: true,
                    ..
                })
            )
        };
        let pane = RefCell::new(None);
        assert!(
            common::wait_until(common::child_boot_budget(), || {
                *pane.borrow_mut() = common::agent_records_on(&self.live.attach_socket)
                    .into_iter()
                    .find(|r| start_role(r))
                    .and_then(|r| r.pane_id_env);
                pane.borrow().is_some()
            }),
            "the dispatched team's orchestrator must start"
        );
        let terminal = self.wait_start(&pane.into_inner().unwrap());
        self.wait_journaled(&string(&terminal, "agent"), &terminal);
        exit(&self.actor(&terminal, &["inbox", "fetch"]), 0);
        (terminal, string(&opened["refs"], "unit_id"))
    }

    /// Exercise the CLI with the capability exported by this synthetic agent.
    fn actor(&self, started: &Value, args: &[&str]) -> Output {
        let agent = string(started, "agent");
        let cwd = PathBuf::from(string(started, "cwd"));
        let token = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(common::recorded_hook_capability(&cwd, &agent))
            .unwrap();
        Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .env("PATH", &self.path)
            .env("HOME", &self.live.home)
            .env("DOT_AGENT_DECK_SOCKET", &self.live.hook_socket)
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &self.live.attach_socket)
            .env("DOT_AGENT_DECK_PANE_ID", string(started, "pane"))
            .env("DOT_AGENT_DECK_AGENT_ID", agent)
            .env("DOT_AGENT_DECK_PANE_CAPABILITY", token)
            .current_dir(cwd)
            .output()
            .unwrap()
    }

    fn delegate_task(&self, orchestrator: &Value, task: &str) -> (String, Value) {
        exit(
            &self.actor(orchestrator, &["delegate", "--to", "coder", "--task", task]),
            0,
        );
        let worker = RefCell::new(Value::Null);
        let task_id = RefCell::new(None);
        assert!(
            common::wait_until(common::child_boot_budget(), || {
                let records = common::agent_records_on(&self.live.attach_socket);
                let Some(record) = records
                    .iter()
                    .find(|r| r.display_name.as_deref() == Some("coder"))
                else {
                    return false;
                };
                let Some(started) = self.starts().into_iter().find(|s| {
                    s["agent"] == record.id && s["pane"] == record.pane_id_env.as_deref().unwrap()
                }) else {
                    return false;
                };
                let messages = self.inbox(Some(&string(&started, "pane")));
                *task_id.borrow_mut() = messages
                    .iter()
                    .find(|m| m["text"].as_str().is_some_and(|body| body.contains(task)))
                    .map(|m| string(m, "id"));
                *worker.borrow_mut() = started;
                task_id.borrow().is_some()
            }),
            "delegation must reach the current worker before restart"
        );
        let worker = self.wait_start(&string(&worker.into_inner(), "pane"));
        self.wait_journaled(&string(&worker, "agent"), &worker);
        let task_id = task_id.into_inner().unwrap();
        // The worker's conversation can be on disk from a task before this
        // one: a daemon stopped before this task's own lines are can lose
        // them, and the restore then carries the older task.
        journal::wait_for(&self.state, "the delegated task's own lines", |lines| {
            let opened = journal::find(lines, "opened", |line| {
                line["refs"]["task_id"] == task_id.as_str()
            })?;
            journal::find(lines, "attempt_started", |line| {
                line["work"] == opened["work"]
            })
            .cloned()
        });
        exit(&self.actor(&worker, &["inbox", "fetch"]), 0);
        (task_id, worker)
    }

    fn dispatch_from(&self, dispatcher: &Value, name: &str) -> (Value, String) {
        exit(
            &self.actor(
                dispatcher,
                &[
                    "dispatch",
                    name,
                    "--single",
                    "--command",
                    &self.command(),
                    "--agent",
                    "claude",
                    "--task",
                    TASK,
                ],
            ),
            0,
        );
        let unit = RefCell::new(Value::Null);
        assert!(
            common::wait_until(common::child_boot_budget(), || {
                *unit.borrow_mut() = self
                    .starts()
                    .into_iter()
                    .find(|s| s["cwd"] != dispatcher["cwd"])
                    .unwrap_or(Value::Null);
                !unit.borrow().is_null()
            }),
            "dispatch must start its unit before restart"
        );
        let unit = self.wait_start(&string(&unit.into_inner(), "pane"));
        self.wait_journaled(&string(&unit, "agent"), &unit);
        let opened = journal::wait_for(&self.state, "the dispatched unit id", |lines| {
            journal::find(lines, "opened", |o| o["refs"]["unit_id"].is_string()).cloned()
        });
        exit(&self.actor(&unit, &["inbox", "fetch"]), 0);
        (unit, string(&opened["refs"], "unit_id"))
    }

    fn only_restart_note(&self, started: &Value) -> String {
        let messages: Vec<_> = self
            .inbox(Some(&string(started, "pane")))
            .into_iter()
            .filter(|m| m["bind_agent"] == started["agent"])
            .collect();
        assert_eq!(
            messages.len(),
            1,
            "restore must send only its waiting note, without replaying tasks or reports: {messages:?}"
        );
        assert_eq!(
            messages[0]["from"]["reason"], "restart note",
            "{messages:?}"
        );
        let body = string(&messages[0], "text");
        assert!(
            body.contains("Do nothing until you are told to continue"),
            "{body}"
        );
        body
    }

    /// Check facts in the one delivered note, without prescribing its prose.
    fn restart_context_missing(&self, started: &Value, facts: &[&str]) -> Vec<String> {
        let body = self.only_restart_note(started);
        let pane = string(started, "pane");
        let mut missing = Vec::new();
        for fact in std::iter::once(pane.as_str()).chain(facts.iter().copied()) {
            if !body.contains(fact) {
                missing.push(format!("pane {pane}: missing {fact:?}; note: {body}"));
            }
        }
        if !body.contains(ONLY_NOTE) || body.contains(CONTINUE_NOTE) {
            missing.push(format!(
                "pane {pane}: keep the unchanged Restore-only note, without permission to continue; note: {body}"
            ));
        }
        missing
    }

    /// Call after auto_status("settled"): startup has finished spawning.
    fn relationship_successor(&self, original: &Value) -> Value {
        let starts = self.starts();
        let successor = starts
            .iter()
            .find(|s| s["pane"] != original["pane"] && s["session"] == original["session"]);
        assert!(
            successor.is_some(),
            "the team relationship must return its conversation after automatic restore settled; original: {original}; starts: {starts:?}; interrupted: {}",
            self.list()
        );
        self.wait_start(&string(successor.unwrap(), "pane"))
    }
}

/// Scenario: Delegate a task to a synthetic worker, fetch it, then restart the sandbox daemon. Each role's sole waiting note names its new pane identity, role and outstanding task, and the worker's note names its orchestrator; the worker's report reaches that orchestrator, which can delegate again.
#[spec("journal/restore/149")]
#[test]
fn journal_restore_149_a_team_returns_and_finishes_its_pre_restart_task() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(false);
    let (task_id, worker) = decks.delegate_task(&orchestrator, "TEAM-TASK-149-before-restart");
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let roles = decks.person(&["roles", "--json"]);
    exit(&roles, 0);
    let listed = String::from_utf8_lossy(&roles.stdout);
    assert!(
        listed.contains("restore-team")
            && listed.contains("coder")
            && listed.contains("orchestrator"),
        "restored workers must be listed under their orchestration: {listed}; interrupted: {}",
        decks.list()
    );
    let next_orchestrator = decks.relationship_successor(&orchestrator);
    let next_worker = decks.relationship_successor(&worker);
    let mut missing = decks.restart_context_missing(
        &next_worker,
        &[
            "coder",
            "[UNTRUSTED-ROLE-LABEL: orchestrator :END-UNTRUSTED-ROLE-LABEL]",
            "restore-team",
            &task_id,
            "work-done",
        ],
    );
    missing.extend(decks.restart_context_missing(
        &next_orchestrator,
        &["orchestrator", "restore-team", "coder", &task_id],
    ));
    assert!(
        missing.is_empty(),
        "restart context missing:\n{}",
        missing.join("\n")
    );
    exit(
        &decks.actor(
            &next_worker,
            &[
                "work-done",
                "--task-id",
                &task_id,
                "--task",
                "TEAM-REPORT-149",
            ],
        ),
        0,
    );
    let received = decks.actor(&next_orchestrator, &["inbox", "fetch"]);
    exit(&received, 0);
    assert!(
        String::from_utf8_lossy(&received.stdout).contains("TEAM-REPORT-149"),
        "late task report must reach its restored orchestrator: {}",
        text(&received)
    );
    decks.delegate_task(&next_orchestrator, "TEAM-TASK-149-after-restart");
}

/// Scenario: A resumable dispatcher starts a unit and the unit fetches its task before their daemon stops. After automatic restore the unit's sole waiting note names its new pane, unit id and dispatcher without replaying the task, and its late completion reaches the original dispatcher.
#[spec("journal/restore/150")]
#[test]
fn journal_restore_150_a_unit_reports_to_its_restored_dispatcher() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("dispatcher-150");
    let (unit, unit_id) = decks.dispatch_from(&dispatcher, "relationships-150");
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let next_dispatcher = decks.relationship_successor(&dispatcher);
    let next_unit = decks.relationship_successor(&unit);
    decks.only_restart_note(&next_dispatcher);
    let missing = decks.restart_context_missing(
        &next_unit,
        &[
            "unit",
            &unit_id,
            "dispatcher",
            "dispatcher-150",
            "work-done",
        ],
    );
    assert!(
        missing.is_empty(),
        "restart context missing:\n{}",
        missing.join("\n")
    );
    exit(
        &decks.actor(
            &next_unit,
            &["work-done", "--done", "--task", "UNIT-REPORT-150"],
        ),
        0,
    );
    let received = decks.actor(&next_dispatcher, &["inbox", "fetch"]);
    exit(&received, 0);
    assert!(
        String::from_utf8_lossy(&received.stdout).contains("UNIT-REPORT-150"),
        "late unit report must reach its original dispatcher: {}",
        text(&received)
    );
    let listed = decks.person(&["close", "--all"]);
    exit(&listed, 0);
    assert!(
        text(&listed).contains(&unit_id),
        "the same pre-restart unit id must still name the restored unit: {}",
        text(&listed)
    );
}

/// Scenario: Give a standalone agent an ordinary message, restart, and attempt work-done naming that old message id from its restored successor while an unrelated agent is also present. The CLI refuses with an explanation and puts nothing in either agent's inbox, even though numeric ids are reused.
#[spec("journal/restore/151")]
#[test]
fn journal_restore_151_an_ordinary_pre_restart_message_cannot_complete_a_task() {
    let mut decks = Decks::start();
    let original = decks.start_pane("ordinary-message-151");
    let posted = inbox::attach(
        &decks.live,
        json!({"op":"post-message", "pane_id":original["pane"], "expected_agent_id":original["agent"], "subject":"ordinary note", "body":"ORDINARY-MESSAGE-151", "origin":"seed"}),
    );
    assert_eq!(posted["ok"], true, "{posted}");
    let message_id = string(&posted, "id");
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let restored = decks.auto_successor(&original);
    let stranger = decks.start_pane_with(
        "unrelated-agent-151",
        &decks.folder("unrelated-folder-151"),
        &decks.command(),
    );
    let before = decks.inbox(None);
    assert_eq!(
        restored["agent"], original["agent"],
        "precondition: the new daemon reused the numeric id"
    );
    let refused = decks.actor(
        &restored,
        &[
            "work-done",
            "--task-id",
            &message_id,
            "--task",
            "MUST-NOT-ROUTE-151",
        ],
    );
    assert!(
        !refused.status.success(),
        "old ordinary message id must be refused: {}",
        text(&refused)
    );
    eprintln!("ordinary pre-restart id refused: {}", text(&refused));
    let explanation = String::from_utf8_lossy(&refused.stderr);
    assert!(
        explanation.contains("does not know task") && explanation.contains("nothing was reported"),
        "refusal must explain why in a sentence: {}",
        text(&refused)
    );
    let identities = |messages: Vec<Value>| {
        messages
            .into_iter()
            .map(|message| {
                (
                    message["id"].clone(),
                    message["recipient"].clone(),
                    message["text"].clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        identities(decks.inbox(None)),
        identities(before),
        "a refused stale id must not deliver to a reused numeric agent id"
    );
    assert!(decks.inbox(Some(&string(&stranger, "pane"))).is_empty());
    decks.only_restart_note(&restored);
}

fn kept_report_is_not_replayed(team: bool) {
    let mut decks = Decks::start();
    let (reader, reporter, task_id) = if team {
        let (reader, _) = decks.start_team(false);
        let (task, reporter) = decks.delegate_task(&reader, "KEPT-TASK-152");
        (reader, reporter, Some(task))
    } else {
        let reader = decks.start_pane("kept-report-dispatcher-152");
        let (reporter, _) = decks.dispatch_from(&reader, "kept-report-152");
        (reader, reporter, None)
    };
    let args = if let Some(task) = task_id.as_deref() {
        vec!["work-done", "--task-id", task, "--task", "KEPT-REPORT-152"]
    } else {
        vec!["work-done", "--done", "--task", "KEPT-REPORT-152"]
    };
    exit(&decks.actor(&reporter, &args), 0);
    let report = journal::wait_for(&decks.state, "the kept report", |lines| {
        journal::find(lines, "reported", |_| true).cloned()
    });
    let work = if team {
        string(&decks.attempt(&string(&reader, "agent")), "work")
    } else {
        string(&report, "work")
    };
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let reader = decks.relationship_successor(&reader);
    let note = decks.only_restart_note(&reader);
    assert!(
        note.to_lowercase().contains("1 report") || note.to_lowercase().contains("one report"),
        "the waiting note must say one report is kept: {note}"
    );
    assert!(
        !note.contains("KEPT-REPORT-152"),
        "kept reports are not delivered in the restart note"
    );
    if team {
        let reporter = decks.relationship_successor(&reporter);
        let missing =
            decks.restart_context_missing(&reporter, &["coder", "orchestrator", "restore-team"]);
        let worker_note = decks.only_restart_note(&reporter).to_lowercase();
        let says_none = [
            "none",
            "no task",
            "no outstanding",
            "nothing owed",
            "nothing to report",
        ]
        .iter()
        .any(|phrase| worker_note.contains(phrase));
        assert!(
            missing.is_empty() && says_none && !worker_note.contains(task_id.as_deref().unwrap()),
            "finished worker's restart note must name its identity and role and explicitly say it owes no task, without reviving the completed id; missing: {missing:?}; note: {worker_note}"
        );
        let missing = decks.restart_context_missing(&reader, &["orchestrator", "restore-team"]);
        assert!(
            missing.is_empty(),
            "restart context missing:\n{}",
            missing.join("\n")
        );
    }
    let shown = decks.person(&["interrupted", "show", &work]);
    exit(&shown, 0);
    assert!(
        String::from_utf8_lossy(&shown.stdout).contains("KEPT-REPORT-152"),
        "the report stays shown with its work: {}",
        text(&shown)
    );
}

/// Scenario: Keep one unread worker report for an orchestrator and restart its daemon. The orchestrator's waiting note keeps the report count and names its identity and role, while the finished worker's note names its identity, role and orchestrator and says it owes no task; the kept report remains in the work's details.
#[spec("journal/restore/152")]
#[test]
fn journal_restore_152_an_orchestrators_kept_reports_are_counted_not_delivered() {
    kept_report_is_not_replayed(true);
}

/// Scenario: Keep one unread unit report for a dispatcher and restart its daemon. The restored dispatcher receives only its waiting note with the report count; the report itself remains available in the work's details.
#[spec("journal/restore/152")]
#[test]
fn journal_restore_152_a_dispatchers_kept_reports_are_counted_not_delivered() {
    kept_report_is_not_replayed(false);
}

/// Scenario: A clear-on-delegate worker fetches its task before the daemon stops. Automatic restore reopens that conversation and its sole waiting note names its new identity, role, orchestrator and owed task without replaying it; a report naming the original task is accepted.
#[spec("journal/restore/153")]
#[test]
fn journal_restore_153_a_clear_worker_mid_task_keeps_its_conversation() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(true);
    let (task, worker) = decks.delegate_task(&orchestrator, "CLEAR-MID-TASK-153");
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let next_worker = decks.relationship_successor(&worker);
    assert_eq!(
        common::agent_records_on(&decks.live.attach_socket).len(),
        2,
        "return only the current two roles, not an earlier clear-worker generation"
    );
    assert_eq!(
        next_worker["session"], worker["session"],
        "a mid-task clear worker resumes that task's session"
    );
    assert!(
        next_worker["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "--resume"),
        "resume must reach the launched agent: {next_worker}"
    );
    let missing = decks.restart_context_missing(
        &next_worker,
        &[
            "coder",
            "[UNTRUSTED-ROLE-LABEL: orchestrator :END-UNTRUSTED-ROLE-LABEL]",
            "restore-team",
            &task,
            "work-done",
        ],
    );
    assert!(
        missing.is_empty(),
        "restart context missing:\n{}",
        missing.join("\n")
    );
    exit(
        &decks.actor(
            &next_worker,
            &[
                "work-done",
                "--task-id",
                &task,
                "--task",
                "CLEAR-REPORT-153",
            ],
        ),
        0,
    );
}

/// Scenario: A clear-on-delegate worker finishes its task and is idle between tasks when its daemon stops. It returns fresh rather than reopening the completed task's conversation, without receiving that task again.
#[spec("journal/restore/153")]
#[test]
fn journal_restore_153_an_idle_clear_worker_returns_fresh() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(true);
    let (task, worker) = decks.delegate_task(&orchestrator, "CLEAR-FINISHED-TASK-153");
    exit(
        &decks.actor(
            &worker,
            &[
                "work-done",
                "--task-id",
                &task,
                "--task",
                "CLEAR-FINISHED-153",
            ],
        ),
        0,
    );
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let starts = decks.starts();
    let fresh = starts.iter().find(|s| {
        s["pane"] != worker["pane"]
            && s["session"] != worker["session"]
            && s["session"] != orchestrator["session"]
    });
    assert!(
        fresh.is_some(),
        "an idle clear worker must return in a fresh conversation, without replay: {starts:?}; interrupted: {}",
        decks.list()
    );
    let fresh = fresh.unwrap();
    assert_eq!(
        common::agent_records_on(&decks.live.attach_socket).len(),
        2,
        "return only the current two roles, not an earlier clear-worker generation"
    );
    assert!(
        !fresh["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "--resume"),
        "idle clear worker starts fresh: {fresh}"
    );
    assert!(
        !decks
            .inbox(Some(&string(fresh, "pane")))
            .iter()
            .any(|m| m["text"]
                .as_str()
                .is_some_and(|t| t.contains("CLEAR-FINISHED-TASK-153"))),
        "a finished task must never replay"
    );
}

/// Scenario: An attached client asks the sandbox daemon which optional features it supports. The Hello response advertises restored teams so clients can distinguish relationship restoration from single-agent restoration.
#[spec("journal/restore/154")]
#[test]
fn journal_restore_154_hello_advertises_restore_teams() {
    let decks = Decks::start();
    let hello = inbox::attach(
        &decks.live,
        json!({"op":"hello", "client_version":dot_agent_deck::daemon_protocol::PROTOCOL_VERSION}),
    );
    assert!(
        hello["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|cap| cap == "restore-teams"),
        "Hello must advertise restore-teams: {hello}"
    );
}

impl Decks {
    fn restart_auto(&mut self, extra: &[(&str, &str)]) {
        self.stop_live();
        let next = automatic_daemon(&self.state, &self.path, extra);
        self.gone.push(std::mem::replace(&mut self.live, next));
    }

    fn auto_status(&self, phase: &str) -> Value {
        let observed = RefCell::new(Value::Null);
        assert!(
            common::wait_until(common::load_scaled(Duration::from_secs(60)), || {
                *observed.borrow_mut() = self.list();
                observed.borrow()["auto_restore"]["phase"] == phase
            }),
            "automatic restore never reached {phase}; interrupted list: {}",
            observed.borrow()
        );
        observed.into_inner()["auto_restore"].clone()
    }

    fn auto_successor(&self, original: &Value) -> Value {
        let observed = RefCell::new(Vec::new());
        assert!(
            common::wait_until(common::load_scaled(Duration::from_secs(60)), || {
                *observed.borrow_mut() = self.starts();
                observed
                    .borrow()
                    .iter()
                    .any(|s| s["pane"] != original["pane"] && s["session"] == original["session"])
            }),
            "automatic restore did not bring back the conversation without a request: {:?}; list: {}",
            observed.borrow(),
            self.list()
        );
        let started = observed
            .into_inner()
            .into_iter()
            .find(|s| s["pane"] != original["pane"] && s["session"] == original["session"])
            .unwrap();
        self.wait_start(&string(&started, "pane"))
    }

    fn crash_auto(&mut self, extra: &[(&str, &str)]) {
        // SAFETY: this fixture owns the exact daemon pid being signalled.
        assert_eq!(
            unsafe { libc::kill(self.live.pid() as libc::pid_t, libc::SIGKILL) },
            0
        );
        assert!(self.live.wait_for_exit(common::child_boot_budget()));
        let next = automatic_daemon(&self.state, &self.path, extra);
        self.gone.push(std::mem::replace(&mut self.live, next));
    }
}

impl Decks {
    fn restore_member(&self, original: &Value, attempt: &str) -> Value {
        let item = self.item_for(attempt);
        let restored = self.person(&[
            "interrupted",
            "restore",
            &string(&item, "id"),
            "--agent",
            attempt,
            "--only",
            "--yes",
        ]);
        exit(&restored, 0);
        self.relationship_successor(original)
    }

    /// Select only the currently registered generation, including after two restarts.
    fn current_relationship_successor(&self, original: &Value) -> Value {
        let records = common::agent_records_on(&self.live.attach_socket);
        let starts = self.starts();
        let successor = starts
            .iter()
            .find(|s| {
                s["session"] == original["session"]
                    && records.iter().any(|r| {
                        s["agent"] == r.id && s["pane"] == r.pane_id_env.as_deref().unwrap_or("")
                    })
            })
            .unwrap_or_else(|| panic!("no current successor for {original}: {starts:?}"));
        self.wait_start(&string(successor, "pane"))
    }
}

/// Scenario: An orchestrator dispatches a single unit while its coder also runs, then all three return after a restart. The unit reports to its original orchestrator, the coder cannot close it, and the orchestrator can close it under its original id.
#[spec("journal/restore/190")]
#[test]
fn journal_restore_190_a_roles_unit_keeps_its_original_dispatcher() {
    let mut decks = Decks::start();
    let (orchestrator, coder) = decks.start_team(false);
    let (unit, unit_id) = decks.dispatch_from(&orchestrator, "owner-190");
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let orchestrator = decks.relationship_successor(&orchestrator);
    let coder = decks.relationship_successor(&coder);
    let unit = decks.relationship_successor(&unit);
    exit(
        &decks.actor(&unit, &["work-done", "--done", "--task", "UNIT-OWNER-190"]),
        0,
    );
    let received = decks.actor(&orchestrator, &["inbox", "fetch"]);
    let wrong = decks.actor(&coder, &["inbox", "fetch"]);
    let refused = decks.actor(&coder, &["close", "--unit-id", &unit_id, "--dry-run"]);
    let allowed = decks.actor(
        &orchestrator,
        &["close", "--unit-id", &unit_id, "--dry-run"],
    );
    assert!(
        text(&received).contains("UNIT-OWNER-190")
            && !text(&wrong).contains("UNIT-OWNER-190")
            && !refused.status.success()
            && allowed.status.success(),
        "unit report and close authority must belong to its original orchestrator, never its coder; orchestrator: {}; coder: {}; coder close: {}; orchestrator close: {}",
        text(&received),
        text(&wrong),
        text(&refused),
        text(&allowed)
    );
    exit(
        &decks.actor(&orchestrator, &["close", "--unit-id", &unit_id]),
        0,
    );
}

/// Scenario: A standalone dispatcher starts an orchestration unit and both roles and dispatcher return after restart. The terminal role's completion reaches the dispatcher, and closing the original unit id still succeeds.
#[spec("journal/restore/191")]
#[test]
fn journal_restore_191_a_dispatched_team_keeps_its_return_route() {
    let mut decks = Decks::start();
    // Install the same resumable team config used by the direct-role fixture.
    let _ = decks.start_team(false);
    let dispatcher = decks.start_pane("dispatcher-191");
    exit(
        &decks.actor(
            &dispatcher,
            &[
                "dispatch",
                "team-191",
                "--orchestration",
                "restore-team",
                "--task",
                "TEAM-UNIT-191",
            ],
        ),
        0,
    );
    let terminal = RefCell::new(Value::Null);
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            // Both roles start in the unit's worktree, in either order, and
            // only the start role's report completes the unit.
            let start_roles: Vec<_> = common::agent_records_on(&decks.live.attach_socket)
                .into_iter()
                .filter(|r| {
                    matches!(
                        r.tab_membership,
                        Some(dot_agent_deck::agent_pty::TabMembership::Orchestration {
                            is_start_role: true,
                            ..
                        })
                    )
                })
                .filter_map(|r| r.pane_id_env)
                .collect();
            *terminal.borrow_mut() = decks
                .starts()
                .into_iter()
                .find(|s| {
                    s["cwd"] != json!(decks.repo)
                        && s["cwd"] != dispatcher["cwd"]
                        && start_roles.contains(&string(s, "pane"))
                })
                .unwrap_or(Value::Null);
            !terminal.borrow().is_null()
        }),
        "dispatched team terminal must start"
    );
    let terminal = decks.wait_start(&string(&terminal.into_inner(), "pane"));
    decks.wait_journaled(&string(&terminal, "agent"), &terminal);
    let opened = journal::wait_for(&decks.state, "the team unit id", |lines| {
        journal::find(lines, "opened", |o| o["refs"]["unit_id"].is_string()).cloned()
    });
    let unit_id = string(&opened["refs"], "unit_id");
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let dispatcher = decks.relationship_successor(&dispatcher);
    let terminal = decks.relationship_successor(&terminal);
    let reported = decks.actor(
        &terminal,
        &["work-done", "--done", "--task", "TEAM-UNIT-REPORT-191"],
    );
    assert!(
        reported.status.success(),
        "restored dispatched team's terminal report must be accepted: {}",
        text(&reported)
    );
    let received = decks.actor(&dispatcher, &["inbox", "fetch"]);
    assert!(
        text(&received).contains("TEAM-UNIT-REPORT-191"),
        "team unit report must reach its dispatcher: {}",
        text(&received)
    );
    exit(
        &decks.actor(&dispatcher, &["close", "--unit-id", &unit_id]),
        0,
    );
}

/// Scenario: Carry task T1 to a restored worker, supersede it with T2, then restart again. A late report naming T1 is refused while the same worker can finish T2 and reach its restored orchestrator.
#[spec("journal/restore/192")]
#[test]
fn journal_restore_192_a_superseded_carried_task_stays_settled() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(false);
    let (first, _) = decks.delegate_task(&orchestrator, "FIRST-TASK-192");
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let orchestrator = decks.current_relationship_successor(&orchestrator);
    let (second, worker) = decks.delegate_task(&orchestrator, "SECOND-TASK-192");
    assert_ne!(first, second);
    let before_restart = decks.actor(
        &worker,
        &[
            "work-done",
            "--task-id",
            &first,
            "--task",
            "SUPERSEDED-CONTROL-192",
        ],
    );
    assert!(
        !before_restart.status.success(),
        "control: T1 is already superseded before the second restart: {}",
        text(&before_restart)
    );
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let worker = decks.current_relationship_successor(&worker);
    let orchestrator = decks.current_relationship_successor(&orchestrator);
    let late = decks.actor(
        &worker,
        &[
            "work-done",
            "--task-id",
            &first,
            "--task",
            "LATE-SUPERSEDED-192",
        ],
    );
    let current = decks.actor(
        &worker,
        &["work-done", "--task-id", &second, "--task", "CURRENT-192"],
    );
    let received = decks.actor(&orchestrator, &["inbox", "fetch"]);
    assert!(
        !late.status.success()
            && current.status.success()
            && text(&received).contains("CURRENT-192")
            && !text(&received).contains("LATE-SUPERSEDED-192"),
        "superseded T1 must stay refused and T2 must reach its orchestrator; T1: {}; T2: {}; inbox: {}",
        text(&late),
        text(&current),
        text(&received)
    );
}

/// Scenario: A person restores only a worker by CLI, then restores its orchestrator separately. Their sole waiting notes name their new identities, roles and outstanding task, and the worker's note names its orchestrator; its original-task report reaches the returned orchestrator.
#[spec("journal/restore/193")]
#[test]
fn journal_restore_193_worker_first_manual_restore_reconnects_its_report() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(false);
    let (task, worker) = decks.delegate_task(&orchestrator, "WORKER-FIRST-193");
    let orch_attempt = string(&decks.attempt(&string(&orchestrator, "agent")), "attempt");
    let worker_attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    decks.restart();
    let original_item = decks.item_for(&orch_attempt);
    eprintln!("team before worker-only restore: {original_item}");
    let worker = decks.restore_member(&worker, &worker_attempt);
    let restored = decks.person(&[
        "interrupted",
        "restore",
        &string(&original_item, "id"),
        "--agent",
        &orch_attempt,
        "--only",
        "--yes",
    ]);
    assert!(
        restored.status.success(),
        "the orchestrator must remain restorable by CLI after restoring only its worker: {}; interrupted: {}",
        text(&restored),
        decks.list()
    );
    let orchestrator = decks.relationship_successor(&orchestrator);
    let mut missing = decks.restart_context_missing(
        &worker,
        &[
            "coder",
            "[UNTRUSTED-ROLE-LABEL: orchestrator :END-UNTRUSTED-ROLE-LABEL]",
            "restore-team",
            &task,
            "work-done",
        ],
    );
    missing.extend(decks.restart_context_missing(
        &orchestrator,
        &["orchestrator", "restore-team", "coder", &task],
    ));
    assert!(
        missing.is_empty(),
        "restart context missing:\n{}",
        missing.join("\n")
    );
    let reported = decks.actor(
        &worker,
        &[
            "work-done",
            "--task-id",
            &task,
            "--task",
            "WORKER-FIRST-REPORT-193",
        ],
    );
    exit(&reported, 0);
    let received = decks.actor(&orchestrator, &["inbox", "fetch"]);
    assert!(
        text(&received).contains("WORKER-FIRST-REPORT-193"),
        "a worker restored first must report to the orchestrator restored later; report: {}; inbox: {}",
        text(&reported),
        text(&received)
    );
}

/// Scenario: Restore a single dispatched worker while its dispatcher stays interrupted, then finish the unit. Its completion is accepted and remains readable in Interrupted work without a live recipient.
#[spec("journal/restore/196")]
#[test]
fn journal_restore_196_an_orphaned_unit_keeps_its_terminal_report() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("dispatcher-196");
    let (unit, _) = decks.dispatch_from(&dispatcher, "orphan-196");
    let attempt = string(&decks.attempt(&string(&unit, "agent")), "attempt");
    decks.restart();
    let item = decks.item_for(&attempt);
    let unit = decks.restore_member(&unit, &attempt);
    let reported = decks.actor(
        &unit,
        &["work-done", "--done", "--task", "ORPHAN-REPORT-196"],
    );
    assert!(
        reported.status.success(),
        "a unit whose dispatcher did not return must keep its terminal report: {}",
        text(&reported)
    );
    // The list and the report are read from the journal, whose line can be
    // written after the command has its answer.
    journal::wait_for(&decks.state, "the orphan's report", |lines| {
        journal::find(lines, "reported", |line| line["work"] == item["id"]).cloned()
    });
    let listed = decks.list();
    assert!(
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == item["id"]),
        "orphan report must stay listed: {listed}"
    );
    let shown = decks.person(&["interrupted", "show", &string(&item, "id")]);
    assert!(
        text(&shown).contains("ORPHAN-REPORT-196"),
        "orphan report must stay readable: {}",
        text(&shown)
    );
}

/// Scenario: Dispatch a unit named foo and restore it with its dispatcher after restarting. The dispatcher can still close foo by the original dispatch name, even though its card is labelled dispatch-foo.
#[spec("journal/restore/197")]
#[test]
fn journal_restore_197_a_unit_keeps_its_original_close_name() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("dispatcher-197");
    let (_, unit_id) = decks.dispatch_from(&dispatcher, "foo-197");
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let dispatcher = decks.relationship_successor(&dispatcher);
    exit(
        &decks.actor(
            &dispatcher,
            &["close", "--unit-id", &unit_id, "--dry-run", "--force"],
        ),
        0,
    );
    let closed = decks.actor(&dispatcher, &["close", "foo-197", "--dry-run", "--force"]);
    assert!(
        closed.status.success(),
        "original dispatch name must still resolve after restart (unit {unit_id}): {}",
        text(&closed)
    );
}

/// Scenario: Finish a clear-on-delegate worker's task and restart while it is idle. Its after-restart outcome explains that it starts fresh between tasks, matching the forecast instead of saying the resumable agent cannot resume.
#[spec("journal/restore/198")]
#[test]
fn journal_restore_198_an_idle_clear_worker_notice_matches_its_forecast() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(true);
    let (task, worker) = decks.delegate_task(&orchestrator, "CLEAR-NOTICE-198");
    exit(
        &decks.actor(
            &worker,
            &["work-done", "--task-id", &task, "--task", "CLEAR-DONE-198"],
        ),
        0,
    );
    // `work-done` answers once the report is queued for the journal, and the
    // forecast reads the journal's file: before the line is written the worker
    // still owes the task.
    journal::wait_for(&decks.state, "the finished task's report", |lines| {
        journal::find(lines, "reported", |line| line["task_id"] == task.as_str()).cloned()
    });
    let attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    let forecast = decks.person(&["daemon", "forecast", "--json"]);
    exit(&forecast, 0);
    let forecast: Value = serde_json::from_slice(&forecast.stdout).unwrap();
    assert!(
        forecast.to_string().contains("clear-worker"),
        "forecast must explain the idle clear worker: {forecast}"
    );
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    let outcome = status["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["attempt"] == attempt)
        .unwrap();
    let notice = dot_agent_deck::interrupted_work::auto_restore_notice(
        &serde_json::from_value(status.clone()).unwrap(),
    )
    .unwrap();
    assert!(
        outcome["reason"] == "clear-worker"
            && notice.contains("This worker starts fresh for each task and was between tasks"),
        "after-restart reason and wording must match the forecast in both clients: {outcome}; notice: {notice}"
    );
}

/// Scenario: An idle clear-on-delegate worker is an agent the deck cannot resume. Forecast Stop and then restart automatically: the worker must not block Stop and both the forecast and returned-worker notice must explain clear-worker.
#[spec("journal/restore/198")]
#[test]
fn journal_restore_198_idle_clear_worker_loses_nothing_at_forecast_and_outcome() {
    let mut decks = Decks::start();
    let (_, worker) = decks.start_team(true);
    let id = string(&worker, "agent");
    let attempt = string(&decks.attempt(&id), "attempt");
    cannot_resume(&decks, &attempt);
    let forecast = decks.person(&["daemon", "forecast", "--json"]);
    exit(&forecast, 0);
    let forecast: Value = serde_json::from_slice(&forecast.stdout).unwrap();
    let comes_back = forecast["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == id)
        .unwrap()["comes_back"]
        .clone();
    let parsed: dot_agent_deck::interrupted_work::ComesBack =
        serde_json::from_value(comes_back.clone()).unwrap();
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    let outcome = status["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["attempt"] == attempt)
        .unwrap();
    let notice = dot_agent_deck::interrupted_work::auto_restore_notice(
        &serde_json::from_value(status.clone()).unwrap(),
    )
    .unwrap();
    assert!(
        parsed.loses_nothing()
            && comes_back["reason"] == "clear-worker"
            && outcome["reason"] == "clear-worker"
            && notice.contains("This worker starts fresh for each task and was between tasks"),
        "an idle clear worker must not block Stop and must say clear-worker in forecast and outcome; forecast: {comes_back}; outcome: {outcome}; notice: {notice}"
    );
}

/// The automatic restore's outcome for `attempt`, once it settled.
fn auto_outcome(decks: &Decks, attempt: &str) -> Value {
    let status = decks.auto_status("settled");
    status["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["attempt"] == attempt)
        .unwrap_or_else(|| panic!("no outcome for {attempt}: {status}"))
        .clone()
}

/// Scenario: A dispatched team opens its pull request, reports back to its dispatcher, and waits with its clear-on-delegate worker idle between tasks. After the daemon restarts the worker comes back fresh in its seat and is sent nothing, and the dispatcher still reaches the team by its unit name.
#[spec("journal/restore/292")]
#[test]
fn journal_restore_292_an_idle_clear_worker_returns_beside_an_open_pull_request() {
    let mut decks = Decks::start();
    decks.open_pull_request_on_every_branch();
    let dispatcher = decks.start_pane("dispatcher-292");
    let (orchestrator, unit_id) = decks.dispatch_team(&dispatcher, "team-pr-292", true);
    let (task, worker) = decks.delegate_task(&orchestrator, "CLEAR-PR-TASK-292");
    exit(
        &decks.actor(
            &worker,
            &[
                "work-done",
                "--task-id",
                &task,
                "--task",
                "CLEAR-PR-DONE-292",
            ],
        ),
        0,
    );
    exit(
        &decks.actor(
            &orchestrator,
            &["work-done", "--done", "--task", "TEAM-PR-REPORT-292"],
        ),
        0,
    );
    exit(&decks.actor(&dispatcher, &["inbox", "fetch"]), 0);
    let attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    decks.restart_auto(&[]);
    let outcome = auto_outcome(&decks, &attempt);
    assert!(
        outcome["outcome"] == "started_over" && outcome["reason"] == "clear-worker",
        "an idle clear worker must come back fresh beside an open pull request: {outcome}; interrupted: {}",
        decks.list()
    );
    let starts = decks.starts();
    let fresh = starts
        .iter()
        .find(|s| {
            s["pane"] != worker["pane"]
                && s["cwd"] == worker["cwd"]
                && s["session"] != worker["session"]
                && s["session"] != orchestrator["session"]
        })
        .unwrap_or_else(|| panic!("no fresh worker start: {starts:?}"));
    assert!(
        !decks
            .inbox(Some(&string(fresh, "pane")))
            .iter()
            .any(|m| m["text"]
                .as_str()
                .is_some_and(|t| t.contains("CLEAR-PR-TASK-292"))),
        "a finished task must never replay"
    );
    let dispatcher = decks.relationship_successor(&dispatcher);
    decks.relationship_successor(&orchestrator);
    let closed = decks.actor(
        &dispatcher,
        &["close", "team-pr-292", "--dry-run", "--json"],
    );
    assert!(
        closed.status.success() && text(&closed).contains(&unit_id),
        "the dispatcher must reach the team by its unit name (unit {unit_id}): {}",
        text(&closed)
    );
    exit(
        &decks.actor(
            &dispatcher,
            &[
                "inbox",
                "send",
                "--unit",
                "team-pr-292",
                "--text",
                "FOLLOW-UP-292",
            ],
        ),
        0,
    );
}

/// Scenario: A dispatched team's worker that cannot be restored with its conversation is mid-task while the team's branch has an open pull request. After the daemon restarts it is not started over, since a fresh agent would do its task again beside the pull request; the outcome says pr-open and the item stays listed.
#[spec("journal/restore/292")]
#[test]
fn journal_restore_292_a_mid_task_worker_start_over_beside_an_open_pull_request_is_refused() {
    let mut decks = Decks::start();
    decks.open_pull_request_on_every_branch();
    let dispatcher = decks.start_pane("dispatcher-292-mid");
    let (orchestrator, _) = decks.dispatch_team(&dispatcher, "team-mid-292", true);
    let (_, worker) = decks.delegate_task(&orchestrator, "MID-TASK-PR-292");
    let attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    cannot_resume(&decks, &attempt);
    decks.restart_auto(&[]);
    let outcome = auto_outcome(&decks, &attempt);
    assert!(
        outcome["outcome"] == "not_restored" && outcome["reason"] == "pr-open",
        "a mid-task worker must not start over beside an open pull request: {outcome}"
    );
    let item = decks.item_for(&attempt);
    assert!(
        item.is_object(),
        "the worker stays listed: {}",
        decks.list()
    );
}

/// Scenario: A dispatched team's clear-on-delegate worker is idle between tasks beside an open pull request, and the daemon restarts with bringing agents back turned off. A person's Start over of that worker is still refused pr-open, since a command can hide a task the deck only checks for in its own automatic start; nothing is started.
#[spec("journal/restore/292")]
#[test]
fn journal_restore_292_a_persons_start_over_of_an_idle_worker_beside_an_open_pull_request_is_refused()
 {
    let mut decks = Decks::start();
    decks.open_pull_request_on_every_branch();
    let dispatcher = decks.start_pane("dispatcher-292-manual");
    let (orchestrator, _) = decks.dispatch_team(&dispatcher, "team-manual-292", true);
    let (task, worker) = decks.delegate_task(&orchestrator, "MANUAL-PR-TASK-292");
    exit(
        &decks.actor(
            &worker,
            &[
                "work-done",
                "--task-id",
                &task,
                "--task",
                "MANUAL-PR-DONE-292",
            ],
        ),
        0,
    );
    let attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    let before = decks.starts().len();
    decks.restart();
    let id = string(&decks.item_for(&attempt), "id");
    let reply = inbox::attach(&decks.live, start_over_request(&id, &attempt));
    assert_eq!(start_over_refusal(&reply), "pr-open", "{reply}");
    assert_eq!(decks.starts().len(), before, "nothing more started");
}

/// Scenario: A dispatched unit reports back with work-done and is left open for its dispatcher, then the daemon restarts. The unit and its dispatcher come back, and the dispatcher still reaches the unit by its name: a follow-up by name is delivered and close finds it by name.
#[spec("journal/restore/293")]
#[test]
fn journal_restore_293_a_reported_unit_keeps_its_name_after_a_restart() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("dispatcher-293");
    let (unit, unit_id) = decks.dispatch_from(&dispatcher, "reported-293");
    exit(
        &decks.actor(&unit, &["work-done", "--done", "--task", "UNIT-DONE-293"]),
        0,
    );
    exit(&decks.actor(&dispatcher, &["inbox", "fetch"]), 0);
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let dispatcher = decks.relationship_successor(&dispatcher);
    decks.relationship_successor(&unit);
    // A reported unit closes without --force, as before the restart.
    let closed = decks.actor(
        &dispatcher,
        &["close", "reported-293", "--dry-run", "--json"],
    );
    assert!(
        closed.status.success() && text(&closed).contains(&unit_id),
        "a reported unit must keep its name after a restart (unit {unit_id}): {}",
        text(&closed)
    );
    let sent = decks.actor(
        &dispatcher,
        &[
            "inbox",
            "send",
            "--unit",
            "reported-293",
            "--text",
            "FOLLOW-UP-293",
        ],
    );
    exit(&sent, 0);
}

/// Scenario: Keep an unread worker report for its orchestrator across two daemon restarts. On the second return the waiting note still counts that report, and its body stays readable on demand without being replayed.
#[spec("journal/restore/200")]
#[test]
fn journal_restore_200_a_second_restart_still_counts_kept_reports() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(false);
    let (task, worker) = decks.delegate_task(&orchestrator, "KEPT-TWICE-200");
    exit(
        &decks.actor(
            &worker,
            &["work-done", "--task-id", &task, "--task", "KEPT-REPORT-200"],
        ),
        0,
    );
    let work = string(&decks.attempt(&string(&orchestrator, "agent")), "work");
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let orchestrator = decks.current_relationship_successor(&orchestrator);
    assert!(decks.only_restart_note(&orchestrator).contains("1 report"));
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let orchestrator = decks.current_relationship_successor(&orchestrator);
    let note = decks.only_restart_note(&orchestrator);
    assert!(
        note.contains("1 report"),
        "second restart must still count the unread report: {note}"
    );
    assert!(!note.contains("KEPT-REPORT-200"));
    let shown = decks.person(&["interrupted", "show", &work]);
    assert!(
        text(&shown).contains("KEPT-REPORT-200"),
        "report remains readable: {}",
        text(&shown)
    );
}

/// Scenario: Restore a dispatched unit before its dispatcher, then restore the dispatcher and leave another agent running. The unit's sole waiting note names its new identity, original unit id and dispatcher; its report reaches only that dispatcher, which alone can close it by its original name or id.
#[spec("journal/restore/203")]
#[test]
fn journal_restore_203_unit_first_manual_restore_adopts_its_dispatcher() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("dispatcher-203");
    let (unit, unit_id) = decks.dispatch_from(&dispatcher, "adopt-203");
    let caller_attempt = string(&decks.attempt(&string(&dispatcher, "agent")), "attempt");
    let unit_attempt = string(&decks.attempt(&string(&unit, "agent")), "attempt");
    decks.restart();
    let unit = decks.restore_member(&unit, &unit_attempt);
    let dispatcher = decks.restore_member(&dispatcher, &caller_attempt);
    let missing = decks.restart_context_missing(
        &unit,
        &[
            "unit",
            &unit_id,
            "dispatcher",
            "dispatcher-203",
            "work-done",
        ],
    );
    assert!(
        missing.is_empty(),
        "restart context missing:\n{}",
        missing.join("\n")
    );
    let stranger = decks.start_pane("stranger-203");
    assert_returned_dispatch(
        &decks,
        &unit,
        &dispatcher,
        &stranger,
        "adopt-203",
        "ADOPT-REPORT-203",
    );
}

/// Scenario: Restore a unit alone and let it finish into recovery, then restore its original dispatcher. Only that dispatcher can close the unit by its original name or id, while the kept report remains readable without being replayed.
#[spec("journal/restore/203")]
#[test]
fn journal_restore_203_reported_orphan_adopts_close_ownership_without_replay() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("dispatcher-reported-203");
    let (unit, id) = decks.dispatch_from(&dispatcher, "reported-203");
    let caller_attempt = string(&decks.attempt(&string(&dispatcher, "agent")), "attempt");
    let unit_attempt = string(&decks.attempt(&string(&unit, "agent")), "attempt");
    decks.restart();
    let item = decks.item_for(&unit_attempt);
    let unit = decks.restore_member(&unit, &unit_attempt);
    exit(
        &decks.actor(&unit, &["work-done", "--done", "--task", "KEPT-ADOPT-203"]),
        0,
    );
    let dispatcher = decks.restore_member(&dispatcher, &caller_attempt);
    let stranger = decks.start_pane("stranger-reported-203");
    let received = decks.actor(&dispatcher, &["inbox", "fetch"]);
    assert!(
        !text(&received).contains("KEPT-ADOPT-203"),
        "kept report must not replay: {}",
        text(&received)
    );
    let shown = decks.person(&["interrupted", "show", &string(&item, "id")]);
    assert!(
        text(&shown).contains("KEPT-ADOPT-203"),
        "kept report stays readable: {}",
        text(&shown)
    );
    for args in [
        vec!["close", "reported-203", "--dry-run", "--force"],
        vec!["close", "--unit-id", &id, "--dry-run", "--force"],
    ] {
        assert!(
            !decks.actor(&stranger, &args).status.success(),
            "unrelated agent must not close reported orphan"
        );
        let closed = decks.actor(&dispatcher, &args);
        assert!(
            closed.status.success(),
            "returned dispatcher must regain reported orphan close ownership: {}",
            text(&closed)
        );
    }
}

fn assert_returned_dispatch(
    decks: &Decks,
    unit: &Value,
    dispatcher: &Value,
    stranger: &Value,
    name: &str,
    report: &str,
) {
    exit(
        &decks.actor(unit, &["work-done", "--done", "--task", report]),
        0,
    );
    let received = decks.actor(dispatcher, &["inbox", "fetch"]);
    let unrelated = decks.actor(stranger, &["inbox", "fetch"]);
    assert!(
        text(&received).contains(report),
        "report must reach returned dispatcher: {}",
        text(&received)
    );
    assert!(
        !text(&unrelated).contains(report),
        "unrelated agent received the unit report: {}",
        text(&unrelated)
    );
    let refused = decks.actor(stranger, &["close", name, "--dry-run", "--force"]);
    assert!(
        !refused.status.success(),
        "another agent must not close the adopted unit: {}",
        text(&refused)
    );
    let opened = journal::lines(&decks.state)
        .into_iter()
        .find(|line| line["kind"] == "opened" && line["refs"]["unit_name"] == name)
        .unwrap();
    let id = string(&opened["refs"], "unit_id");
    exit(
        &decks.actor(
            dispatcher,
            &["close", "--unit-id", &id, "--dry-run", "--force"],
        ),
        0,
    );
    assert!(
        !decks
            .actor(
                stranger,
                &["close", "--unit-id", &id, "--dry-run", "--force"]
            )
            .status
            .success()
    );
    let closed = decks.actor(dispatcher, &["close", name]);
    assert!(
        closed.status.success(),
        "returned dispatcher must close by original name: {}",
        text(&closed)
    );
}

/// Rewrite only the stopped sandbox's journal, preserving every field except
/// the one a scenario deliberately varies. No daemon is writing these files.
fn rewrite_stopped_journal(decks: &Decks, edit: impl Fn(&mut Value)) {
    for path in journal::files(&decks.state) {
        let lines = std::fs::read_to_string(&path).unwrap();
        let rewritten = lines
            .lines()
            .map(|line| {
                let mut value: Value = serde_json::from_str(line).unwrap();
                edit(&mut value);
                format!("{value}\n")
            })
            .collect::<String>();
        std::fs::write(path, rewritten).unwrap();
    }
}

/// Scenario: Force a dispatched unit's interrupted item to precede its dispatcher's item before automatic startup. Verify that restoration actually occurs in that order, then the unit reports to the returned dispatcher and only that dispatcher can close its original name.
#[spec("journal/restore/204")]
#[test]
fn journal_restore_204_automatic_unit_first_order_reconnects_the_dispatcher() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("dispatcher-204");
    let (unit, _) = decks.dispatch_from(&dispatcher, "auto-first-204");
    let dispatcher_attempt = decks.attempt(&string(&dispatcher, "agent"));
    let unit_attempt = decks.attempt(&string(&unit, "agent"));
    let dispatcher_work = dispatcher_attempt["work"].clone();
    let unit_work = unit_attempt["work"].clone();
    decks.stop_live();
    let newest = journal::lines(&decks.state)
        .iter()
        .filter_map(|line| line["ts_ms"].as_u64())
        .max()
        .unwrap();
    rewrite_stopped_journal(&decks, |line| {
        if line["work"] == unit_work {
            line["ts_ms"] = json!(newest - 1_000);
        } else if line["work"] == dispatcher_work {
            line["ts_ms"] = json!(newest);
        }
    });
    let next = automatic_daemon(&decks.state, &decks.path, &[]);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    decks.auto_status("settled");
    let lines = journal::lines(&decks.state);
    let restored_seq = |attempt: &Value| {
        lines
            .iter()
            .find(|line| line["kind"] == "attempt_restored" && line["from"] == attempt["attempt"])
            .unwrap_or_else(|| panic!("missing restore edge for {attempt}: {lines:?}"))["seq"]
            .as_u64()
            .unwrap()
    };
    assert!(
        restored_seq(&unit_attempt) < restored_seq(&dispatcher_attempt),
        "fixture must restore the unit first"
    );
    let unit = decks.relationship_successor(&unit);
    let dispatcher = decks.relationship_successor(&dispatcher);
    let stranger = decks.start_pane_with(
        "stranger-204",
        &decks.folder("stranger-204"),
        &decks.command(),
    );
    assert_returned_dispatch(
        &decks,
        &unit,
        &dispatcher,
        &stranger,
        "auto-first-204",
        "AUTO-FIRST-REPORT-204",
    );
}

fn legacy_dispatch_readers(two: bool) {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("legacy-dispatcher");
    let other = two.then(|| decks.start_pane("legacy-other-reader"));
    let (unit, _) = decks.dispatch_from(&dispatcher, "legacy-unit");
    let dispatcher_attempt = decks.attempt(&string(&dispatcher, "agent"));
    let unit_attempt = string(&decks.attempt(&string(&unit, "agent")), "attempt");
    let other_attempt = other
        .as_ref()
        .map(|other| string(&decks.attempt(&string(other, "agent")), "attempt"));
    decks.stop_live();
    if let Some(other_attempt) = &other_attempt {
        move_attempt(
            &decks.state,
            other_attempt,
            &string(&dispatcher_attempt, "work"),
        );
    }
    let changed = std::cell::Cell::new(0);
    rewrite_stopped_journal(&decks, |line| {
        if line["kind"] == "opened" && line["refs"]["unit_id"].is_string() {
            assert!(
                line["refs"]
                    .as_object_mut()
                    .unwrap()
                    .remove("caller")
                    .is_some()
            );
            changed.set(changed.get() + 1);
        }
    });
    assert!(
        changed.get() > 0,
        "fixture must contain an older dispatch without refs.caller"
    );
    let next = daemon(&decks.state, &decks.path);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let item = decks.item_for(&string(&dispatcher_attempt, "attempt"));
    let restored = decks.person(&[
        "interrupted",
        "restore",
        &string(&item, "id"),
        "--only",
        "--yes",
    ]);
    exit(&restored, 0);
    let dispatcher = decks.relationship_successor(&dispatcher);
    let other = other
        .as_ref()
        .map(|other| decks.relationship_successor(other));
    let unit = decks.restore_member(&unit, &unit_attempt);
    let report = "LEGACY-DISPATCH-REPORT";
    exit(
        &decks.actor(&unit, &["work-done", "--done", "--task", report]),
        0,
    );
    let received = decks.actor(&dispatcher, &["inbox", "fetch"]);
    if let Some(other) = other {
        let second = decks.actor(&other, &["inbox", "fetch"]);
        assert!(
            !text(&received).contains(report) && !text(&second).contains(report),
            "ambiguous caller work must not choose a dispatcher; first: {}; second: {}",
            text(&received),
            text(&second)
        );
        for reader in [&dispatcher, &other] {
            assert!(
                !decks
                    .actor(reader, &["close", "legacy-unit", "--dry-run", "--force"])
                    .status
                    .success(),
                "neither report reader owns the ambiguous unit"
            );
        }
        let shown = decks.person(&[
            "interrupted",
            "show",
            &string(&decks.item_for(&unit_attempt), "id"),
        ]);
        assert!(
            text(&shown).contains(report),
            "unrouted report must stay readable in recovery: {}",
            text(&shown)
        );
    } else {
        assert!(
            text(&received).contains(report),
            "the sole report reader must receive the legacy unit report: {}",
            text(&received)
        );
        exit(&decks.actor(&dispatcher, &["close", "legacy-unit"]), 0);
    }
}

/// Scenario: A non-start worker dispatches a unit in an older journal without refs.caller. Restore its orchestrator and unit before that worker: the orchestrator receives no report or close authority and the orphan's accepted completion stays in recovery.
#[spec("journal/restore/205")]
#[test]
fn journal_restore_205_legacy_worker_dispatch_stays_orphaned() {
    legacy_orphan(false);
}

fn legacy_orphan(partial: bool) {
    let mut decks = Decks::start();
    let (orchestrator, worker) = decks.start_team(false);
    let other = partial.then(|| decks.start_pane("second-reader-208"));
    let (unit, id) = decks.dispatch_from(&worker, "legacy-worker-unit");
    let caller = decks.attempt(&string(&worker, "agent"));
    let orchestrator_attempt = string(&decks.attempt(&string(&orchestrator, "agent")), "attempt");
    let unit_attempt = string(&decks.attempt(&string(&unit, "agent")), "attempt");
    let other_attempt = other
        .as_ref()
        .map(|other| string(&decks.attempt(&string(other, "agent")), "attempt"));
    decks.stop_live();
    if let Some(other_attempt) = other_attempt {
        move_attempt(&decks.state, &other_attempt, &string(&caller, "work"));
    }
    rewrite_stopped_journal(&decks, |line| {
        if line["kind"] == "opened" && line["refs"]["unit_id"] == id {
            assert!(
                line["refs"]
                    .as_object_mut()
                    .unwrap()
                    .remove("caller")
                    .is_some()
            );
        }
    });
    let next = daemon(&decks.state, &decks.path);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let orchestrator = decks.restore_member(&orchestrator, &orchestrator_attempt);
    let item = decks.item_for(&unit_attempt);
    let unit = decks.restore_member(&unit, &unit_attempt);
    // Collect every observable result before asserting, so a report-routing
    // failure does not hide the accompanying authority grants.
    let by_name = decks.actor(
        &orchestrator,
        &["close", "legacy-worker-unit", "--dry-run", "--force"],
    );
    let by_id = decks.actor(
        &orchestrator,
        &["close", "--unit-id", &id, "--dry-run", "--force"],
    );
    let all = decks.actor(&orchestrator, &["close", "--all", "--dry-run", "--force"]);
    let reported = decks.actor(
        &unit,
        &["work-done", "--done", "--task", "LEGACY-ORPHAN-REPORT"],
    );
    let received = decks.actor(&orchestrator, &["inbox", "fetch"]);
    let shown = decks.person(&["interrupted", "show", &string(&item, "id")]);
    assert!(
        reported.status.success()
            && !text(&received).contains("LEGACY-ORPHAN-REPORT")
            && !by_name.status.success()
            && !by_id.status.success()
            && !text(&all).contains("legacy-worker-unit")
            && !text(&all).contains(&id)
            && text(&shown).contains("LEGACY-ORPHAN-REPORT"),
        "legacy dispatch must stay orphaned (partly restored={partial}); report: {}; received: {}; close name: {}; close id: {}; close all: {}; kept: {}",
        text(&reported),
        text(&received),
        text(&by_name),
        text(&by_id),
        text(&all),
        text(&shown)
    );
}

/// Scenario: An older worker dispatch has two potential report readers in its history but only its orchestrator is restored. The unit stays orphaned rather than acquiring that sole live reader as its dispatcher.
#[spec("journal/restore/208")]
#[test]
fn journal_restore_208_partly_restored_legacy_readers_do_not_establish_ownership() {
    legacy_orphan(true);
}

/// Scenario: Restore two report-reading agents of one work before restoring its unit from an older journal without refs.caller. Neither reader receives the unit's report or can close it, and the report remains readable in Interrupted work.
#[spec("journal/restore/206")]
#[test]
fn journal_restore_206_legacy_dispatch_refuses_ambiguous_report_readers() {
    legacy_dispatch_readers(true);
}

/// A narrow attach proxy: real daemon traffic passes through except the
/// requests selected by a test's explicit refusal or listing fixture.
struct UnavailableTeamList {
    socket: PathBuf,
    stopping: std::sync::Arc<std::sync::atomic::AtomicBool>,
    refused: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl UnavailableTeamList {
    fn new(socket: PathBuf, upstream: PathBuf) -> Self {
        Self::answer(
            socket,
            upstream,
            json!({"ok":false,"error":"fixture: team list unavailable"}),
        )
    }

    fn answer(socket: PathBuf, upstream: PathBuf, answer: Value) -> Self {
        Self::intercept(socket, upstream, move |request| {
            (request["op"] == "list-interrupted-work").then(|| answer.clone())
        })
    }

    fn intercept(
        socket: PathBuf,
        upstream: PathBuf,
        answer: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static,
    ) -> Self {
        Self::intercept_with(socket, upstream, move |request| {
            answer(request).map(ProxyAction::Answer)
        })
    }

    fn intercept_with(
        socket: PathBuf,
        upstream: PathBuf,
        answer: impl Fn(&Value) -> Option<ProxyAction> + Send + Sync + 'static,
    ) -> Self {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let answer = Arc::new(answer);
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
        let stopping = Arc::new(AtomicBool::new(false));
        let refused = Arc::new(AtomicUsize::new(0));
        let stop = stopping.clone();
        let refusals = refused.clone();
        let thread = std::thread::spawn(move || {
            while let Ok((mut client, _)) = listener.accept() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let upstream = upstream.clone();
                let refusals = refusals.clone();
                let answer = answer.clone();
                std::thread::spawn(move || {
                    let _ = (|| -> std::io::Result<()> {
                        let mut daemon = UnixStream::connect(upstream)?;
                        for socket in [&client, &daemon] {
                            socket.set_read_timeout(Some(Duration::from_secs(30)))?;
                            socket.set_write_timeout(Some(Duration::from_secs(30)))?;
                        }
                        // Hello with follow_on and the gated request use one
                        // connection. Relay the actual handshake before deciding.
                        loop {
                            let (header, bytes) = restore_proxy_frame(&mut client)?;
                            let request: Value = serde_json::from_slice(&bytes)?;
                            if let Some(action) = answer(&request) {
                                refusals.fetch_add(1, Ordering::SeqCst);
                                let answer = match action {
                                    ProxyAction::Answer(answer) => answer,
                                    ProxyAction::LoseReply(after) => {
                                        // The daemon acts on the request; its
                                        // reply never reaches the client.
                                        daemon.write_all(&header)?;
                                        daemon.write_all(&bytes)?;
                                        let (_, reply) = restore_proxy_frame(&mut daemon)?;
                                        after(&serde_json::from_slice(&reply)?);
                                        let _ = client.shutdown(std::net::Shutdown::Both);
                                        return Ok(());
                                    }
                                };
                                let body = serde_json::to_vec(&answer)?;
                                client.write_all(&[dot_agent_deck::daemon_protocol::KIND_RESP])?;
                                client.write_all(&(body.len() as u32).to_be_bytes())?;
                                client.write_all(&body)?;
                                return Ok(());
                            }
                            daemon.write_all(&header)?;
                            daemon.write_all(&bytes)?;
                            if request["op"] == "hello" && request["follow_on"] == true {
                                let (header, bytes) = restore_proxy_frame(&mut daemon)?;
                                client.write_all(&header)?;
                                client.write_all(&bytes)?;
                                continue;
                            }
                            let mut reader = client.try_clone()?;
                            let mut writer = daemon.try_clone()?;
                            let inbound = std::thread::spawn(move || {
                                let _ = std::io::copy(&mut reader, &mut writer);
                                let _ = writer.shutdown(std::net::Shutdown::Write);
                            });
                            let _ = std::io::copy(&mut daemon, &mut client);
                            let _ = client.shutdown(std::net::Shutdown::Both);
                            let _ = daemon.shutdown(std::net::Shutdown::Both);
                            let _ = inbound.join();
                            return Ok(());
                        }
                    })();
                });
            }
        });
        Self {
            socket,
            stopping,
            refused,
            thread: Some(thread),
        }
    }
}

/// What [`UnavailableTeamList::intercept_with`] does with a selected request.
enum ProxyAction {
    /// Answer it with this reply; the daemon never sees it.
    Answer(Value),
    /// Relay it to the daemon, hand the daemon's reply to the callback, then
    /// close the client's connection without answering: a reply lost after
    /// the daemon acted.
    LoseReply(Box<dyn FnOnce(&Value) + Send>),
}

fn restore_proxy_frame(socket: &mut UnixStream) -> std::io::Result<([u8; 5], Vec<u8>)> {
    let mut header = [0; 5];
    socket.read_exact(&mut header)?;
    let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    if len > 16 * 1024 * 1024 {
        return Err(std::io::Error::other("oversized fixture frame"));
    }
    let mut body = vec![0; len];
    socket.read_exact(&mut body)?;
    Ok((header, body))
}

impl Drop for UnavailableTeamList {
    fn drop(&mut self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = UnixStream::connect(&self.socket);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

/// Scenario: Open a saved team layout through an attach proxy that refuses only the daemon's interrupted-team listing. The TUI leaves the team and its prompt unstarted and shows a warning naming the team during the running session and again on detach.
#[spec("journal/restore/207")]
#[test]
fn journal_restore_207_unavailable_team_list_warns_without_replaying_saved_work() {
    held_saved_team(None, true);
}

fn saved_team_fixture() -> (Decks, PathBuf, dot_agent_deck::config::SavedSession) {
    let decks = Decks::start();
    let title = "Held team 207";
    let snapshot = decks.root.join("held-team-207.toml");
    let sentinel = decks.root.join("saved-team-command-ran-207");
    let command = format!("echo started >> '{}'; exec sleep 120", sentinel.display());
    // Make replay executable through the normal saved-team path. A missing
    // configuration would fail closed for an unrelated reason.
    std::fs::write(decks.repo.join(".dot-agent-deck.toml"), format!(
        "[[orchestrations]]\nname = 'held-team-207'\n[[orchestrations.roles]]\nname = 'orchestrator'\nstart = true\ncommand = {}\n", serde_json::to_string(&command).unwrap()
    )).unwrap();
    decks.live.approve_project_trust(&decks.repo);
    let saved = json!({"panes":[{
        "dir":decks.repo,"name":"saved-orchestrator-207",
        "command":command,
        "orchestration":{"version":1,"config_name":"held-team-207","project_path":decks.repo,
            "roles":["orchestrator"],"start_role_index":0,"started_role_indices":[0],
            "display_title":title,"orchestrator_prompt":"SAVED-PROMPT-MUST-NOT-REPLAY-207"}
    }]});
    let saved: dot_agent_deck::config::SavedSession = serde_json::from_value(saved).unwrap();
    std::fs::write(&snapshot, toml::to_string(&saved).unwrap()).unwrap();
    (decks, snapshot, saved)
}

fn held_saved_team(
    mut list: Option<Value>,
    live_warning: bool,
) -> (Decks, PathBuf, dot_agent_deck::config::SavedSession) {
    let unavailable = list.is_none();
    let (decks, snapshot, saved) = saved_team_fixture();
    let title = "Held team 207";
    let sentinel = decks.root.join("saved-team-command-ran-207");
    if let Some(list) = &mut list {
        for item in list["items"].as_array_mut().unwrap() {
            if let Some(agents) = item["agents"].as_array_mut() {
                for agent in agents {
                    if agent["folder"] == "__SAVED_TEAM_FOLDER__" {
                        agent["folder"] = json!(decks.repo);
                    }
                }
            }
        }
    }
    let proxy = match list {
        None => UnavailableTeamList::new(
            decks.root.join("held-list.sock"),
            decks.live.attach_socket.clone(),
        ),
        Some(list) => UnavailableTeamList::answer(
            decks.root.join("held-list.sock"),
            decks.live.attach_socket.clone(),
            json!({"ok":true,"interrupted_work":list}),
        ),
    };
    let mut tui = common::TuiDeck::builder()
        .with_pty_size(180, 45)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            proxy.socket.to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            decks.live.hook_socket.to_string_lossy(),
        )
        .with_env("DOT_AGENT_DECK_STATE_DIR", decks.state.to_string_lossy())
        .with_env("DOT_AGENT_DECK_SESSION", snapshot.to_string_lossy())
        .without_agent_credentials()
        .launch_with_fixture("minimal");
    tui.wait_until_grid("saved team startup decision reaches dashboard", |grid| {
        grid.contains("No active agents") || grid.contains(title)
    });
    assert!(
        proxy.refused.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "fixture must refuse the actual team listing"
    );
    assert!(
        common::agent_records_on(&decks.live.attach_socket).is_empty(),
        "saved team must not be replayed"
    );
    assert!(!sentinel.exists(), "saved command must not run");
    assert!(
        decks.inbox(None).is_empty(),
        "saved prompt must not be sent"
    );
    if live_warning {
        tui.wait_until_grid("running session warns about Held team 207", |grid| {
            grid.contains(title) && grid.contains("not started again")
        });
    }
    tui.send_keys(b"\x03");
    tui.wait_for_in_grid("Quit dot-agent-deck?");
    tui.send_keys(b"\r");
    assert_eq!(
        tui.wait_for_exit_within(common::child_boot_budget()),
        Some(true)
    );
    tui.wait_for_stream_string(&format!(
        "Warning: orchestration '{title}' was not started again"
    ));
    if unavailable {
        tui.wait_for_stream_string("could not ask the daemon");
    }
    assert!(
        !sentinel.exists(),
        "saved command must stay unstarted through detach"
    );
    (decks, snapshot, saved)
}

fn saved_team_tui(decks: &Decks, snapshot: &Path) -> common::TuiDeck {
    saved_team_tui_on(decks, snapshot, &decks.live.attach_socket)
}

fn saved_team_tui_on(decks: &Decks, snapshot: &Path, attach: &Path) -> common::TuiDeck {
    common::TuiDeck::builder()
        .with_pty_size(180, 45)
        .with_env("DOT_AGENT_DECK_ATTACH_SOCKET", attach.to_string_lossy())
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            decks.live.hook_socket.to_string_lossy(),
        )
        .with_env("DOT_AGENT_DECK_STATE_DIR", decks.state.to_string_lossy())
        .with_env("DOT_AGENT_DECK_SESSION", snapshot.to_string_lossy())
        .without_agent_credentials()
        .launch_with_fixture("minimal")
}

fn detach_saved_team(tui: &mut common::TuiDeck) {
    if tui.snapshot_grid().contains("[Command Mode Ctrl+D]") {
        tui.send_keys(b"\x04");
        tui.wait_for_absence("[Command Mode Ctrl+D]");
    }
    tui.send_keys(b"\x03");
    tui.wait_for_in_grid("Quit dot-agent-deck?");
    tui.send_keys(b"\r");
    assert_eq!(
        tui.wait_for_exit_within(common::child_boot_budget()),
        Some(true)
    );
}

/// Scenario: An unrelated unit's omitted member holds a saved team back; detach must retain its complete layout and prompt. Reopen with a complete daemon listing to replay it once, then detach and reopen with that team already running to prove neither the tab nor its prompt is duplicated.
#[spec("journal/restore/217")]
#[test]
fn journal_restore_217_held_team_survives_detach_and_replays_once() {
    let (decks, snapshot, saved) = held_saved_team(
        Some(json!({"items":[{"id":"w-abcdefgh-0000000000000001",
            "kind":"unit","name":"unrelated-unit-217",
            "last_entry":{"kind":"attempt_ended","ts_ms":1},
            "agents":[{"attempt":"old-run/1","folder":"/other/unit",
                "restore":{"kind":"resume"}}],"agents_omitted":1}],
            "incomplete":false,"omitted":0})),
        true,
    );
    let persisted = std::fs::read_to_string(&snapshot).unwrap_or_default();
    let persisted: dot_agent_deck::config::SavedSession =
        toml::from_str(&persisted).unwrap_or_default();
    assert_eq!(
        serde_json::to_value(&persisted.panes).unwrap(),
        serde_json::to_value(&saved.panes).unwrap(),
        "detach must retain the held team's saved tab, layout and orchestrator prompt"
    );
    replay_saved_team_once(&decks, &snapshot);
}

/// Scenario: Reopen a complete saved team against an empty daemon and let its saved prompt post once. Detach and reopen against the daemon that now holds it but whose interrupted-work listing is unavailable; the live pane and inbox prompt each remain single, without an extra held copy.
#[spec("journal/restore/217")]
#[test]
fn journal_restore_217_present_team_is_saved_without_duplicate() {
    let (decks, snapshot, _) = saved_team_fixture();
    replay_saved_team_once(&decks, &snapshot);
}

fn read_saved_team_session(snapshot: &Path) -> dot_agent_deck::config::SavedSession {
    match std::fs::read_to_string(snapshot) {
        Ok(contents) => toml::from_str(&contents).unwrap(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(error) => panic!("read saved team session: {error}"),
    }
}

fn held_team_warm_attach(saved_shell: bool) {
    let (decks, snapshot, saved) = held_saved_team(None, true);
    // Control: the first detach kept the held team, including its prompt.
    let mut before = read_saved_team_session(&snapshot);
    assert_eq!(
        serde_json::to_value(&before.panes).unwrap(),
        serde_json::to_value(&saved.panes).unwrap()
    );
    if saved_shell {
        before.panes.push(
            serde_json::from_value(json!({
                "dir":decks.repo,"name":"warm-saved-shell-224","command":""
            }))
            .unwrap(),
        );
        std::fs::write(&snapshot, toml::to_string(&before).unwrap()).unwrap();
    }
    let unrelated = decks.start_pane("warm-unrelated-224");
    let proxy = UnavailableTeamList::new(
        decks.root.join("warm-held-list.sock"),
        decks.live.attach_socket.clone(),
    );
    let mut tui = saved_team_tui_on(&decks, &snapshot, &proxy.socket);
    tui.wait_for_in_grid("warm-unrelated-224");
    if saved_shell {
        tui.wait_for_in_grid("warm-saved-shell-224");
    }
    detach_saved_team(&mut tui);
    assert!(
        common::agent_records_on(&decks.live.attach_socket)
            .iter()
            .any(|agent| agent.id == string(&unrelated, "agent")),
        "control: warm hydration must retain the unrelated live agent"
    );
    assert!(!decks.root.join("saved-team-command-ran-207").exists());
    assert!(decks.inbox(None).is_empty(), "the held prompt stays unsent");
    let after = read_saved_team_session(&snapshot);
    let held: Vec<_> = after
        .panes
        .iter()
        .filter(|pane| pane.orchestration.is_some())
        .collect();
    assert_eq!(
        serde_json::to_value(held).unwrap(),
        serde_json::to_value(&saved.panes).unwrap(),
        "warm attach (saved shell={saved_shell}) must retain the unevaluated held team and its prompt; saved session: {after:?}"
    );
}

/// Scenario: Hold a saved team on an unavailable listing and detach, then start an unrelated dashboard agent. Attach and detach again with only team snapshots saved: the held team's layout and prompt must survive while the unrelated agent remains live.
#[spec("journal/restore/224")]
#[test]
fn journal_restore_224_warm_attach_retains_a_held_team_without_saved_shells() {
    held_team_warm_attach(false);
}

/// Scenario: Hold a saved team and detach, then add a saved shell and start an unrelated dashboard agent. Warm attach must show the live agent and restore the shell, and detaching must still retain the held team's layout and prompt.
#[spec("journal/restore/224")]
#[test]
fn journal_restore_224_warm_attach_retains_a_held_team_beside_saved_shells() {
    held_team_warm_attach(true);
}

fn manually_open_held_team(tui: &common::TuiDeck, title: &str) {
    tui.send_keys(b"\x0e");
    tui.wait_for_in_grid("Select Directory");
    tui.send_keys(b" ");
    tui.wait_for_in_grid("No mode");
    // Issue #2895: the repository opens the form on dispatcher; one Right
    // reaches No mode, the next the held team's orchestration.
    tui.send_keys(b"\x1b[C\x1b[C");
    tui.wait_for_in_grid("held-team-207");
    tui.send_keys(b"\r");
    tui.send_keys(&[0x7f; 128]); // Clear the suggested title with Backspace.
    tui.send_keys(title.as_bytes());
    tui.send_keys(b"\r");
    // The whole frame, down to the status row of the pane the opening focuses:
    // a grid read between the tab's title and that row still shows the row of
    // the frame before, and a key sent on it goes to the wrong place.
    let tab = format!("{title} [×]");
    tui.wait_until_grid("the opened team's tab, with its pane focused", |grid| {
        grid.contains(&tab) && grid.contains("[Command Mode Ctrl+D]")
    });
}

fn editable_held_team_tui(decks: &Decks, snapshot: &Path, attach: &Path) -> common::TuiDeck {
    common::TuiDeck::builder()
        .with_pty_size(180, 45)
        .with_launch_subdir(&decks.repo)
        .trusting_project(&decks.repo)
        .with_env("DOT_AGENT_DECK_ATTACH_SOCKET", attach.to_string_lossy())
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            decks.live.hook_socket.to_string_lossy(),
        )
        .with_env("DOT_AGENT_DECK_STATE_DIR", decks.state.to_string_lossy())
        .with_env("DOT_AGENT_DECK_SESSION", snapshot.to_string_lossy())
        .without_agent_credentials()
        .launch_with_fixture("minimal")
}

/// Scenario: Hold a saved team, manually open it under the same title, and wait for its live tab to be saved instead of the held prompt. Close that tab and detach, then attach with a complete empty listing: the old held entry must stay consumed and must not restart the closed work.
#[spec("journal/restore/225")]
#[test]
fn journal_restore_225_closing_a_manually_saved_team_consumes_its_hold() {
    let (decks, snapshot, _) = saved_team_fixture();
    let proxy = UnavailableTeamList::new(
        decks.root.join("manual-held-list.sock"),
        decks.live.attach_socket.clone(),
    );
    let mut tui = editable_held_team_tui(&decks, &snapshot, &proxy.socket);
    tui.wait_until_grid("saved team held before manual start", |grid| {
        grid.contains("Held team 207") && grid.contains("not started again")
    });
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    manually_open_held_team(&tui, "Held team 207");
    assert!(
        common::wait_until(common::child_boot_budget(), || decks
            .root
            .join("saved-team-command-ran-207")
            .exists()),
        "control: the manual start must execute its command before it is closed"
    );
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            let saved = read_saved_team_session(&snapshot);
            saved.panes.len() == 1
                && saved.panes[0].orchestration.as_ref().is_some_and(|team| {
                    team.display_title.as_deref() == Some("Held team 207")
                        && !team
                            .orchestrator_prompt
                            .contains("SAVED-PROMPT-MUST-NOT-REPLAY-207")
                })
        }),
        "control: the manually opened live tab must replace the held prompt in a save"
    );
    let (col, row) = tui.wait_for_in_grid("Held team 207 [×]");
    tui.click(col + "Held team 207 [".len() as u16, row);
    tui.wait_for_in_grid("Close this tab and all its agents?");
    tui.send_keys(b"\x1b[B\r");
    tui.wait_for_in_grid("No active agents");
    assert!(
        common::agent_records_on(&decks.live.attach_socket).is_empty(),
        "control: the person's close must actually stop the team"
    );
    detach_saved_team(&mut tui);
    let after_close = read_saved_team_session(&snapshot);
    let mut reopened = saved_team_tui(&decks, &snapshot);
    reopened.wait_until_grid("later attach finishes its saved-team decision", |grid| {
        grid.contains("No active agents") || grid.contains("Held team 207 [×]")
    });
    let later_grid = reopened.snapshot_grid();
    let later_agents = common::agent_records_on(&decks.live.attach_socket);
    detach_saved_team(&mut reopened);
    assert!(
        after_close
            .panes
            .iter()
            .all(|pane| pane.orchestration.is_none())
            && later_agents.is_empty()
            && std::fs::read_to_string(decks.root.join("saved-team-command-ran-207")).unwrap()
                == "started\n",
        "closing a live tab after it replaces the hold must consume the old entry, without replay on a later complete listing; saved after close: {after_close:?}; later agents: {later_agents:?}; later grid:\n{later_grid}"
    );
}

/// Scenario: Hold two saved instances of the same configuration in one project, each with its own title and prompt. Manually open only the first and detach: the first is saved once with its live replacement prompt, and the second must remain held with its original prompt.
#[spec("journal/restore/226")]
#[test]
fn journal_restore_226_manually_opening_one_title_preserves_the_other_hold() {
    let (decks, snapshot, mut saved) = saved_team_fixture();
    let mut second = saved.panes[0].clone();
    second.name = "saved-second-orchestrator-226".into();
    let team = second.orchestration.as_mut().unwrap();
    team.display_title = Some("Other held team 226".into());
    team.orchestrator_prompt = "SECOND-INDEPENDENT-PROMPT-226".into();
    saved.panes.push(second.clone());
    std::fs::write(&snapshot, toml::to_string(&saved).unwrap()).unwrap();
    let proxy = UnavailableTeamList::new(
        decks.root.join("two-held-list.sock"),
        decks.live.attach_socket.clone(),
    );
    let mut tui = editable_held_team_tui(&decks, &snapshot, &proxy.socket);
    tui.wait_for_in_grid("not started again");
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    manually_open_held_team(&tui, "Held team 207");
    assert_eq!(
        common::agent_records_on(&decks.live.attach_socket).len(),
        1,
        "control: only the manually requested instance starts"
    );
    detach_saved_team(&mut tui);
    let after = read_saved_team_session(&snapshot);
    let first: Vec<_> = after
        .panes
        .iter()
        .filter(|pane| {
            pane.orchestration
                .as_ref()
                .is_some_and(|team| team.display_title.as_deref() == Some("Held team 207"))
        })
        .collect();
    assert_eq!(
        first.len(),
        1,
        "control: the live title must be saved without a duplicate hold"
    );
    assert!(
        !first[0]
            .orchestration
            .as_ref()
            .unwrap()
            .orchestrator_prompt
            .contains("SAVED-PROMPT-MUST-NOT-REPLAY-207"),
        "the saved first title must contain the live replacement rather than its original held prompt: {first:?}"
    );
    let other: Vec<_> = after
        .panes
        .iter()
        .filter(|pane| {
            pane.orchestration
                .as_ref()
                .is_some_and(|team| team.display_title.as_deref() == Some("Other held team 226"))
        })
        .collect();
    assert_eq!(
        serde_json::to_value(other).unwrap(),
        serde_json::to_value([second]).unwrap(),
        "saving one live title must retain the independently titled held instance and its own prompt; saved session: {after:?}"
    );
    assert!(
        decks.inbox(None).iter().all(|message| {
            let body = message["text"].as_str().unwrap_or_default();
            !body.contains("SAVED-PROMPT-MUST-NOT-REPLAY-207")
                && !body.contains("SECOND-INDEPENDENT-PROMPT-226")
        }),
        "neither held prompt is replayed by a manual start"
    );
}

/// Scenario: Hold a two-role team, manually open it and save its live replacement. Refuse only the worker's first stop so the start role closes, then retry the tab close successfully: a later empty-daemon attach must not resurrect the held command or prompt.
#[spec("journal/restore/227")]
#[test]
fn journal_restore_227_partial_close_retry_consumes_the_replaced_hold() {
    let (decks, snapshot, mut saved) = saved_team_fixture();
    let config = decks.repo.join(".dot-agent-deck.toml");
    let mut contents = std::fs::read_to_string(&config).unwrap();
    contents.push_str("[[orchestrations.roles]]\nname = 'worker'\ncommand = 'exec sleep 120'\n");
    std::fs::write(config, contents).unwrap();
    saved.panes[0]
        .orchestration
        .as_mut()
        .unwrap()
        .roles
        .push("worker".into());
    std::fs::write(&snapshot, toml::to_string(&saved).unwrap()).unwrap();
    let refuse_worker = decks.root.join("refuse-worker-227");
    let refusal = refuse_worker.clone();
    let proxy = UnavailableTeamList::intercept(
        decks.root.join("partial-close-227.sock"),
        decks.live.attach_socket.clone(),
        move |request| {
            if request["op"] == "list-interrupted-work" {
                Some(json!({"ok":false,"error":"fixture: team list unavailable"}))
            } else if request["op"] == "stop-agent"
                && std::fs::read_to_string(&refusal).ok().as_deref() == request["id"].as_str()
            {
                Some(json!({"ok":false,"error":"fixture: worker stop refused 227"}))
            } else {
                None
            }
        },
    );
    let mut tui = editable_held_team_tui(&decks, &snapshot, &proxy.socket);
    tui.wait_for_in_grid("not started again");
    manually_open_held_team(&tui, "Held team 207");
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            let saved = read_saved_team_session(&snapshot);
            common::agent_records_on(&decks.live.attach_socket).len() == 2
                && saved.panes.iter().any(|pane| {
                    pane.orchestration.as_ref().is_some_and(|team| {
                        team.display_title.as_deref() == Some("Held team 207")
                            && !team
                                .orchestrator_prompt
                                .contains("SAVED-PROMPT-MUST-NOT-REPLAY-207")
                    })
                })
        }),
        "control: both manual roles must start and the live snapshot must replace the hold"
    );
    let worker = common::agent_records_on(&decks.live.attach_socket)
        .into_iter()
        .find(|agent| agent.display_name.as_deref() == Some("worker"))
        .unwrap();
    std::fs::write(&refuse_worker, &worker.id).unwrap();
    let close = |tui: &common::TuiDeck| {
        // Not the dialog of the close before, which a grid read mid-frame can
        // still show: the keys would be sent before this one is open.
        tui.wait_for_absence("Close this tab and all its agents?");
        let (col, row) = tui.wait_for_in_grid("Held team 207 [×]");
        tui.click(col + "Held team 207 [".len() as u16, row);
        tui.wait_for_in_grid("Close this tab and all its agents?");
        tui.send_keys(b"\x1b[B\r");
    };
    close(&tui);
    assert!(
        common::wait_until(common::child_boot_budget(), || common::agent_records_on(
            &decks.live.attach_socket
        )
        .len()
            == 1),
        "control: the first close must reach the partial-stop state"
    );
    tui.wait_until_grid(
        "only the worker remains visible after partial close",
        |grid| grid.contains("worker") && !grid.contains("orchestrator"),
    );
    let remaining = common::agent_records_on(&decks.live.attach_socket);
    assert_eq!(
        remaining.len(),
        1,
        "control: the first close must stop only the start role"
    );
    assert_eq!(remaining[0].id, worker.id);
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            read_saved_team_session(&snapshot).panes.iter().any(|pane| {
                pane.orchestration.as_ref().is_some_and(|team| {
                    team.orchestrator_prompt
                        .contains("SAVED-PROMPT-MUST-NOT-REPLAY-207")
                })
            })
        }),
        "control: the partial close must retain the held snapshot"
    );
    std::fs::remove_file(refuse_worker).unwrap();
    close(&tui);
    tui.wait_for_in_grid("No active agents");
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    detach_saved_team(&mut tui);
    let after_close = read_saved_team_session(&snapshot);
    let mut reopened = saved_team_tui(&decks, &snapshot);
    reopened.wait_until_grid("retry-close saved-team decision", |grid| {
        grid.contains("No active agents") || grid.contains("Held team 207 [×]")
    });
    let grid = reopened.snapshot_grid();
    let agents = common::agent_records_on(&decks.live.attach_socket);
    detach_saved_team(&mut reopened);
    let commands = std::fs::read_to_string(decks.root.join("saved-team-command-ran-207")).unwrap();
    let replayed_prompt = decks.inbox(None).iter().any(|message| {
        message["text"]
            .as_str()
            .is_some_and(|body| body.contains("SAVED-PROMPT-MUST-NOT-REPLAY-207"))
    });
    assert!(
        after_close
            .panes
            .iter()
            .all(|pane| pane.orchestration.is_none())
            && agents.is_empty()
            && commands == "started\n"
            && !replayed_prompt,
        "a successful retry after the start role stopped must consume the replaced hold; saved: {after_close:?}; commands: {commands:?}; replayed prompt: {replayed_prompt}; agents: {agents:?}; grid:\n{grid}"
    );
}

/// Scenario: Save configurations A and B in one folder under the same title, with A first. Start with a daemon listing that cannot identify A's folder but proves B absent: B replays visibly, while detaching must retain A's saved command and prompt for a later start.
#[spec("journal/restore/228")]
#[test]
fn journal_restore_228_replayed_same_title_does_not_erase_an_earlier_hold() {
    same_title_saved_teams(false);
}

/// Scenario: Hold configuration A while configuration B replays under their shared Work title, then detach and warm attach to B's daemon tab. Detaching again must preserve A's complete saved entry and original prompt without executing A's command.
#[spec("journal/restore/232")]
#[test]
fn journal_restore_232_warm_same_title_team_does_not_consume_a_different_config() {
    same_title_saved_teams(true);
}

fn same_title_saved_teams(warm_attach: bool) {
    let (decks, snapshot, mut saved) = saved_team_fixture();
    saved.panes[0].orchestration.as_mut().unwrap().display_title = Some("Work".into());
    let first = saved.panes[0].clone();
    let mut second = first.clone();
    second.name = "saved-second-228".into();
    let team = second.orchestration.as_mut().unwrap();
    team.config_name = "second-team-228".into();
    team.orchestrator_prompt = "SECOND-REPLAYED-PROMPT-228".into();
    let sentinel = decks.root.join("second-command-228");
    let command = format!("echo second >> '{}'; exec sleep 120", sentinel.display());
    second.command.clone_from(&command);
    let config = decks.repo.join(".dot-agent-deck.toml");
    let mut contents = std::fs::read_to_string(&config).unwrap();
    contents.push_str(&format!("[[orchestrations]]\nname = 'second-team-228'\n[[orchestrations.roles]]\nname = 'orchestrator'\nstart = true\ncommand = {}\n", serde_json::to_string(&command).unwrap()));
    std::fs::write(config, contents).unwrap();
    decks.live.approve_project_trust(&decks.repo);
    saved.panes.push(second);
    std::fs::write(&snapshot, toml::to_string(&saved).unwrap()).unwrap();
    let proxy = UnavailableTeamList::answer(
        decks.root.join("same-title-228.sock"),
        decks.live.attach_socket.clone(),
        json!({"ok":true,"interrupted_work":{"items":[{
            "id":"w-abcdefgh-0000000000000001","kind":"orchestration","name":"held-team-207",
            "last_entry":{"kind":"attempt_ended","ts_ms":1},
            "agents":[{"attempt":"old-run/1","restore":{"kind":"resume"}}]
        }],"incomplete":false,"omitted":0}}),
    );
    let mut tui = saved_team_tui_on(&decks, &snapshot, &proxy.socket);
    tui.wait_for_in_grid("Work [×]");
    assert!(
        common::wait_until(common::child_boot_budget(), || sentinel.exists()
            && decks.inbox(None).iter().any(|message| message["text"]
                .as_str()
                .is_some_and(|body| body.contains("SECOND-REPLAYED-PROMPT-228")))),
        "control: the second same-title team must replay its command and prompt"
    );
    assert!(
        !decks.root.join("saved-team-command-ran-207").exists(),
        "control: the first team's unknown folder must hold its command back"
    );
    tui.wait_for_in_grid("not started again");
    detach_saved_team(&mut tui);
    let after = read_saved_team_session(&snapshot);
    let held: Vec<_> = after
        .panes
        .iter()
        .filter(|pane| {
            pane.orchestration
                .as_ref()
                .is_some_and(|team| team.config_name == "held-team-207")
        })
        .collect();
    assert_eq!(
        serde_json::to_value(held).unwrap(),
        serde_json::to_value([&first]).unwrap(),
        "replaying B under the same title is not proof the daemon already held A; saved session: {after:?}"
    );
    if warm_attach {
        let mut tui = saved_team_tui_on(&decks, &snapshot, &proxy.socket);
        tui.wait_for_in_grid("Work [×]");
        detach_saved_team(&mut tui);
        let after = read_saved_team_session(&snapshot);
        let held: Vec<_> = after
            .panes
            .iter()
            .filter(|pane| {
                pane.orchestration
                    .as_ref()
                    .is_some_and(|team| team.config_name == "held-team-207")
            })
            .collect();
        assert_eq!(
            serde_json::to_value(held).unwrap(),
            serde_json::to_value([&first]).unwrap(),
            "warm hydration of B under Work must retain held configuration A and its prompt; saved session: {after:?}"
        );
        assert!(!decks.root.join("saved-team-command-ran-207").exists());
        assert_eq!(std::fs::read_to_string(sentinel).unwrap(), "second\n");
    }
}

/// Scenario: Hold and detach a valid team, then temporarily move its project folder away and start against an empty daemon. The TUI warns and retains the saved entry; after the folder returns, another start visibly replays the team and its saved prompt once.
#[spec("journal/restore/229")]
#[test]
fn journal_restore_229_missing_project_carries_the_team_until_it_returns() {
    transient_saved_team_refusal(true);
}

/// Scenario: Hold and detach a valid team, then refuse its start-agent request while the next TUI rebuilds its saved tab. The warning and saved entry survive detach, and a later start without that refusal visibly replays the team and its prompt once.
#[spec("journal/restore/230")]
#[test]
fn journal_restore_230_failed_tab_rebuild_carries_the_team_until_retry() {
    transient_saved_team_refusal(false);
}

fn two_role_saved_team() -> (Decks, PathBuf, dot_agent_deck::config::SavedSession) {
    let (decks, snapshot, mut saved) = saved_team_fixture();
    let config = decks.repo.join(".dot-agent-deck.toml");
    let mut contents = std::fs::read_to_string(&config).unwrap();
    contents.push_str("[[orchestrations.roles]]\nname = 'worker'\ncommand = 'exec sleep 120'\n");
    std::fs::write(config, contents).unwrap();
    saved.panes[0]
        .orchestration
        .as_mut()
        .unwrap()
        .roles
        .push("worker".into());
    std::fs::write(&snapshot, toml::to_string(&saved).unwrap()).unwrap();
    decks.live.approve_project_trust(&decks.repo);
    (decks, snapshot, saved)
}

/// Scenario: Hold a two-role team, manually open it under the same title and wait for its live snapshot to replace the hold. Stop the start role from another client while a new dashboard pane's creation is delayed, then close the remaining worker in the TUI; a later empty-daemon attach must not replay the closed command or saved prompt.
#[spec("journal/restore/231")]
#[test]
fn journal_restore_231_external_start_role_close_consumes_the_replaced_hold() {
    let (decks, snapshot, _) = two_role_saved_team();
    let pause = decks.root.join("pause-next-start-231");
    let waiting = decks.root.join("start-waiting-231");
    let release = decks.root.join("release-start-231");
    let (armed, reached, released) = (pause.clone(), waiting.clone(), release.clone());
    let proxy = UnavailableTeamList::intercept(
        decks.root.join("external-close-231.sock"),
        decks.live.attach_socket.clone(),
        move |request| {
            if request["op"] == "list-interrupted-work" {
                return Some(json!({"ok":false,"error":"fixture: team list unavailable"}));
            }
            if request["op"] == "start-agent" && armed.exists() {
                std::fs::write(&reached, "waiting").unwrap();
                assert!(
                    common::wait_until(common::child_boot_budget(), || released.exists()),
                    "fixture: delayed pane creation must be released"
                );
            }
            None
        },
    );
    let mut tui = editable_held_team_tui(&decks, &snapshot, &proxy.socket);
    tui.wait_for_in_grid("not started again");
    manually_open_held_team(&tui, "Held team 207");
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            read_saved_team_session(&snapshot).panes.iter().any(|pane| {
                pane.orchestration.as_ref().is_some_and(|team| {
                    !team
                        .orchestrator_prompt
                        .contains("SAVED-PROMPT-MUST-NOT-REPLAY-207")
                })
            }) && common::agent_records_on(&decks.live.attach_socket).len() == 2
                && decks.root.join("saved-team-command-ran-207").exists()
        }),
        "control: both manual roles must be live and their snapshot must replace the hold"
    );
    let start = common::agent_records_on(&decks.live.attach_socket)
        .into_iter()
        .find(|agent| agent.display_name.as_deref() == Some("orchestrator"))
        .unwrap();
    if tui.snapshot_grid().contains("[Command Mode Ctrl+D]") {
        tui.send_keys(b"\x04");
        tui.wait_for_absence("[Command Mode Ctrl+D]");
    }
    // Wait for the visible cards to age beyond the previous snapshot's 750ms
    // throttle. The dashboard pane creation dirties it before the next frame.
    // Its delayed RPC holds only the renderer; the event subscriber can
    // process the external close before any local close remembers identity.
    tui.wait_until_grid("manual team settles past the snapshot throttle", |grid| {
        grid.contains("Last:") && !grid.contains("Last: 0s") && !grid.contains("Last: 1s")
    });
    std::fs::write(&pause, "armed").unwrap();
    tui.send_keys(b"\x0e");
    tui.wait_for_in_grid("Select Directory");
    tui.send_keys(b" ");
    tui.wait_for_in_grid("No mode");
    // Issue #2895: the repository opens the form on dispatcher; Right → No mode.
    tui.send_keys(b"\x1b[C");
    tui.send_keys(b"\r\r");
    tui.send_keys(b"exec sleep 120\r");
    assert!(
        common::wait_until(common::child_boot_budget(), || waiting.exists()),
        "control: the renderer must be awaiting the unrelated pane's start"
    );
    let stopped = inbox::attach(
        &decks.live,
        json!({"op":"stop-agent","id":start.id,"keep_worktree":true}),
    );
    assert_eq!(
        stopped["ok"], true,
        "external client closes only the start role: {stopped}"
    );
    // Drain the stopped role's final PTY output before the renderer leaves
    // its delayed creation request; the event subscriber runs independently.
    tui.wait_until_quiescent();
    std::fs::write(release, "released").unwrap();
    tui.wait_for_in_grid("[Command Mode Ctrl+D]");
    assert!(common::wait_until(
        common::child_boot_budget(),
        || common::agent_records_on(&decks.live.attach_socket).len() == 2
    ));
    let (col, row) = tui.wait_for_in_grid("Held team 207 [×]");
    tui.click(col + "Held team 207 [".len() as u16, row);
    tui.wait_for_in_grid("Close this tab and all its agents?");
    tui.send_keys(b"\x1b[B\r");
    tui.wait_for_absence("Held team 207 [×]");
    let remaining = common::agent_records_on(&decks.live.attach_socket);
    assert_eq!(
        remaining.len(),
        1,
        "control: closing the worker leaves only the unrelated dashboard pane"
    );
    let stopped = inbox::attach(
        &decks.live,
        json!({"op":"stop-agent","id":remaining[0].id,"keep_worktree":true}),
    );
    assert_eq!(stopped["ok"], true);
    tui.wait_for_in_grid("No active agents");
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    detach_saved_team(&mut tui);
    let after = read_saved_team_session(&snapshot);
    let mut reopened = saved_team_tui(&decks, &snapshot);
    reopened.wait_until_grid("external-close later startup decision", |grid| {
        grid.contains("No active agents") || grid.contains("Held team 207 [×]")
    });
    let grid = reopened.snapshot_grid();
    let agents = common::agent_records_on(&decks.live.attach_socket);
    detach_saved_team(&mut reopened);
    let commands = std::fs::read_to_string(decks.root.join("saved-team-command-ran-207")).unwrap();
    let prompt_sent = decks.inbox(None).iter().any(|message| {
        message["text"]
            .as_str()
            .is_some_and(|body| body.contains("SAVED-PROMPT-MUST-NOT-REPLAY-207"))
    });
    assert!(
        after.panes.iter().all(|pane| pane.orchestration.is_none())
            && agents.is_empty()
            && commands == "started\n"
            && !prompt_sent,
        "external start-role close followed by clean worker close must consume the hold; saved: {after:?}; commands: {commands:?}; prompt sent: {prompt_sent}; agents: {agents:?}; later grid:\n{grid}"
    );
}

/// Scenario: Restore a held two-role team whose first role executes a sentinel command before the daemon refuses the second role. The TUI must warn that this team already started work and drop its saved entry, so another startup cannot run that command again.
#[spec("journal/restore/233")]
#[test]
fn journal_restore_233_partial_rebuild_drops_work_that_already_started() {
    let (decks, snapshot, _) = two_role_saved_team();
    let sentinel = decks.root.join("saved-team-command-ran-207");
    let started = sentinel.clone();
    let starts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = starts.clone();
    let proxy = UnavailableTeamList::intercept(
        decks.root.join("partial-start-233.sock"),
        decks.live.attach_socket.clone(),
        move |request| {
            if request["op"] == "start-agent"
                && observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1
            {
                assert!(
                    common::wait_until(common::child_boot_budget(), || started.exists()),
                    "control: first role command executes before second role refusal"
                );
                // A refusal before the spawn, as the daemon answers one.
                Some(
                    json!({"ok":false,"error":"fixture: second role start refused 233","spawned":false}),
                )
            } else {
                None
            }
        },
    );
    let mut tui = saved_team_tui_on(&decks, &snapshot, &proxy.socket);
    tui.wait_for_in_grid("No active agents");
    detach_saved_team(&mut tui);
    assert_eq!(
        starts.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "control: one start succeeds before the second is refused"
    );
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "started\n");
    assert!(
        common::agent_records_on(&decks.live.attach_socket).is_empty(),
        "control: rollback stops the first role"
    );
    let warning = tui.stream_text();
    assert!(
        warning.contains("Held team 207") || warning.contains("held-team-207"),
        "warning must name the partially started team: {warning}"
    );
    let after = read_saved_team_session(&snapshot);
    assert!(
        after.panes.iter().all(|pane| pane.orchestration.is_none()),
        "a rebuild that already started a role must drop its held entry to prevent command replay; saved: {after:?}; warning: {warning}"
    );
    assert!(
        warning.contains("already started") || warning.contains("had started"),
        "warning must explain that work already started: {warning}"
    );
    let mut reopened = saved_team_tui(&decks, &snapshot);
    reopened.wait_for_in_grid("No active agents");
    detach_saved_team(&mut reopened);
    assert_eq!(
        std::fs::read_to_string(sentinel).unwrap(),
        "started\n",
        "later startup must not repeat the first role's command"
    );
}

/// Scenario: Restore a held one-role team whose start-agent succeeds and runs its sentinel command, then have the proxy refuse the TUI's attach to it. The TUI warns that the team may have started and drops its saved entry, so a later start against an empty daemon does not run the command again.
#[spec("journal/restore/238")]
#[test]
fn journal_restore_238_refused_attach_after_start_drops_the_team() {
    let (decks, snapshot, _) = saved_team_fixture();
    let sentinel = decks.root.join("saved-team-command-ran-207");
    let started = sentinel.clone();
    let proxy = UnavailableTeamList::intercept(
        decks.root.join("attach-refused-238.sock"),
        decks.live.attach_socket.clone(),
        move |request| {
            (request["op"] == "attach-stream").then(|| {
                assert!(
                    common::wait_until(common::child_boot_budget(), || started.exists()),
                    "control: the role's command runs before its attach is refused"
                );
                json!({"ok":false,"error":"fixture: attach refused 238"})
            })
        },
    );
    may_have_started_rebuild_drops_the_team(&decks, &snapshot, &proxy, &sentinel);
}

/// Scenario: Restore a held one-role team through a proxy that relays its start-agent to the daemon, lets the command run, then closes the connection without the daemon's reply. The TUI warns that the team may have started and drops its saved entry, so a later start against an empty daemon does not run the command again.
#[spec("journal/restore/239")]
#[test]
fn journal_restore_239_lost_start_reply_drops_the_team() {
    let (decks, snapshot, _) = saved_team_fixture();
    let sentinel = decks.root.join("saved-team-command-ran-207");
    let started = sentinel.clone();
    let daemon = decks.live.attach_socket.clone();
    let proxy = UnavailableTeamList::intercept_with(
        decks.root.join("lost-reply-239.sock"),
        decks.live.attach_socket.clone(),
        move |request| {
            if request["op"] != "start-agent" {
                return None;
            }
            let (started, daemon) = (started.clone(), daemon.clone());
            Some(ProxyAction::LoseReply(Box::new(move |reply| {
                assert_eq!(reply["ok"], true, "control: the daemon accepts the start");
                assert!(
                    common::wait_until(common::child_boot_budget(), || started.exists()),
                    "control: the accepted role runs its command"
                );
                // Keep the daemon empty: what is under test is the TUI's
                // decision about a start whose answer it never read.
                let id = reply["id"].as_str().unwrap().to_string();
                let stopped = restore_proxy_request(
                    &daemon,
                    &json!({"op":"stop-agent","id":id,"keep_worktree":true}),
                );
                assert_eq!(stopped["ok"], true, "control: fixture stops it: {stopped}");
            })))
        },
    );
    may_have_started_rebuild_drops_the_team(&decks, &snapshot, &proxy, &sentinel);
}

/// Scenario: Restore a held one-role team whose start role is a Pi role, seeded at its start with a saved prompt too long to hand over whole, while neither the project folder nor the deck's state folder can hold the file the deck saves such a prompt in. The real daemon starts the role, then cannot post its first prompt, closes it and says so. The TUI warns that the team may have started and drops its saved entry, so a later start, with the folders writable again, does not run the role's command again.
#[spec("journal/restore/240")]
#[test]
fn journal_restore_240_seed_refused_after_the_spawn_drops_the_team() {
    let (decks, snapshot, _) = saved_team_fixture();
    let sentinel = decks.root.join("saved-team-command-ran-207");
    // The start role is a Pi role, so the TUI sends the saved prompt with the
    // start as its seed, and the daemon posts it after the spawn.
    let config = decks.repo.join(".dot-agent-deck.toml");
    let contents = std::fs::read_to_string(&config).unwrap();
    assert!(contents.contains("start = true\n"), "control: {contents}");
    std::fs::write(
        &config,
        contents.replace("start = true\n", "start = true\nagent = 'pi'\n"),
    )
    .unwrap();
    decks.live.approve_project_trust(&decks.repo);
    let mut saved = read_saved_team_session(&snapshot);
    saved.panes[0]
        .orchestration
        .as_mut()
        .unwrap()
        .orchestrator_prompt = format!(
        "SAVED-PROMPT-MUST-NOT-REPLAY-207 {}",
        "a saved prompt too long to hand over whole. ".repeat(1500)
    );
    std::fs::write(&snapshot, toml::to_string(&saved).unwrap()).unwrap();
    // The deck saves a long first prompt under `.dot-agent-deck/` in the
    // agent's folder, else in its state folder. A plain file at both paths
    // leaves it nowhere to go: the daemon's check before the spawn passes,
    // and the post after it fails.
    let blockers = [
        decks.repo.join(".dot-agent-deck"),
        decks.state.join(".dot-agent-deck"),
    ];
    for blocker in &blockers {
        assert!(
            !blocker.exists(),
            "control: {} is free before the fixture blocks it",
            blocker.display()
        );
        std::fs::write(blocker, "not a directory\n").unwrap();
    }

    let mut tui = saved_team_tui(&decks, &snapshot);
    tui.wait_for_in_grid("No active agents");
    detach_saved_team(&mut tui);
    let warning = tui.stream_text();
    assert!(
        warning.contains("refused its first prompt"),
        "control: the daemon spawned the role and then refused its first prompt: {warning}"
    );
    assert!(
        common::agent_records_on(&decks.live.attach_socket).is_empty(),
        "control: the daemon closed the role it could not seed"
    );
    let after = read_saved_team_session(&snapshot);
    // Whatever the closed role managed to write before the daemon closed it.
    let ran_before = std::fs::read_to_string(&sentinel).ok();

    for blocker in &blockers {
        std::fs::remove_file(blocker).unwrap();
    }
    let mut reopened = saved_team_tui(&decks, &snapshot);
    reopened.wait_until_grid("later startup decision", |grid| {
        grid.contains("No active agents") || grid.contains("Held team 207 [×]")
    });
    let grid = reopened.snapshot_grid();
    // Give a wrongly carried team the time to run its command again.
    let replayed = grid.contains("Held team 207 [×]")
        && common::wait_until(common::child_boot_budget(), || {
            std::fs::read_to_string(&sentinel).ok() != ran_before
        });
    detach_saved_team(&mut reopened);
    assert!(
        after.panes.iter().all(|pane| pane.orchestration.is_none())
            && !replayed
            && std::fs::read_to_string(&sentinel).ok() == ran_before,
        "a start the daemon spawned before refusing its first prompt must drop the saved team, so a later start does not run it again; saved: {after:?}; replayed: {replayed}; warning: {warning}; later grid:\n{grid}"
    );
    assert!(
        (warning.contains("Held team 207") || warning.contains("held-team-207"))
            && warning.contains("may have started"),
        "the warning must name the team and say it may have started: {warning}"
    );
}

/// One request to the daemon at `socket`, answered.
fn restore_proxy_request(socket: &Path, request: &Value) -> Value {
    let mut daemon = UnixStream::connect(socket).unwrap();
    daemon
        .set_read_timeout(Some(common::child_boot_budget()))
        .unwrap();
    let body = serde_json::to_vec(request).unwrap();
    daemon
        .write_all(&[dot_agent_deck::daemon_protocol::KIND_REQ])
        .unwrap();
    daemon
        .write_all(&(body.len() as u32).to_be_bytes())
        .unwrap();
    daemon.write_all(&body).unwrap();
    let (_, reply) = restore_proxy_frame(&mut daemon).unwrap();
    serde_json::from_slice(&reply).unwrap()
}

fn may_have_started_rebuild_drops_the_team(
    decks: &Decks,
    snapshot: &Path,
    proxy: &UnavailableTeamList,
    sentinel: &Path,
) {
    let mut tui = saved_team_tui_on(decks, snapshot, &proxy.socket);
    tui.wait_for_in_grid("No active agents");
    detach_saved_team(&mut tui);
    assert!(
        proxy.refused.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "control: the fixture must act on the team's start"
    );
    assert_eq!(
        std::fs::read_to_string(sentinel).unwrap(),
        "started\n",
        "control: the role's command ran once"
    );
    assert!(
        common::agent_records_on(&decks.live.attach_socket).is_empty(),
        "control: the daemon is empty again"
    );
    let warning = tui.stream_text();
    let after = read_saved_team_session(snapshot);
    let mut reopened = saved_team_tui(decks, snapshot);
    reopened.wait_until_grid("later startup decision", |grid| {
        grid.contains("No active agents") || grid.contains("Held team 207 [×]")
    });
    let grid = reopened.snapshot_grid();
    // Give a wrongly carried team the time to run its command again.
    let replayed = grid.contains("Held team 207 [×]")
        && common::wait_until(common::child_boot_budget(), || {
            std::fs::read_to_string(sentinel).ok().as_deref() != Some("started\n")
        });
    detach_saved_team(&mut reopened);
    assert!(
        after.panes.iter().all(|pane| pane.orchestration.is_none())
            && !replayed
            && std::fs::read_to_string(sentinel).unwrap() == "started\n",
        "a rebuild that may have started its role must drop the saved team, so a later start does not run it again; saved: {after:?}; replayed: {replayed}; warning: {warning}; later grid:\n{grid}"
    );
    assert!(
        (warning.contains("Held team 207") || warning.contains("held-team-207"))
            && warning.contains("may have started"),
        "the warning must name the team and say it may have started: {warning}"
    );
}

enum SavedTeamTransientRefusal {
    InvalidConfig,
    MissingConfig,
    ApprovalQuery,
}

/// Scenario: Start a saved team while its configuration contains invalid TOML, then detach after the warning. Repair the file and start again: its held layout and prompt must survive, and the team must visibly run its saved command and prompt once.
#[spec("journal/restore/234")]
#[test]
fn journal_restore_234_unparseable_config_carries_until_repaired() {
    saved_team_transient_refusal(SavedTeamTransientRefusal::InvalidConfig);
}

/// Scenario: Start a saved team while its configuration file is temporarily absent, then detach after the warning. Restore the file and start again: its held layout and prompt must survive, and the team must visibly run its saved command and prompt once.
#[spec("journal/restore/235")]
#[test]
fn journal_restore_235_missing_config_carries_until_restored() {
    saved_team_transient_refusal(SavedTeamTransientRefusal::MissingConfig);
}

/// Scenario: Start a saved team through a daemon proxy that errors on the project approval query. Nothing may start and detaching must retain the saved layout and prompt; attaching without the query error must visibly replay the team once.
#[spec("journal/restore/236")]
#[test]
fn journal_restore_236_approval_query_error_carries_without_starting() {
    saved_team_transient_refusal(SavedTeamTransientRefusal::ApprovalQuery);
}

fn saved_team_transient_refusal(refusal: SavedTeamTransientRefusal) {
    let (decks, snapshot, saved) = saved_team_fixture();
    let config = decks.repo.join(".dot-agent-deck.toml");
    let contents = std::fs::read_to_string(&config).unwrap();
    match refusal {
        SavedTeamTransientRefusal::InvalidConfig => {
            std::fs::write(&config, "[[orchestrations]\ninvalid = [\n").unwrap()
        }
        SavedTeamTransientRefusal::MissingConfig => std::fs::remove_file(&config).unwrap(),
        SavedTeamTransientRefusal::ApprovalQuery => (),
    }
    let proxy = matches!(refusal, SavedTeamTransientRefusal::ApprovalQuery).then(|| {
        UnavailableTeamList::intercept(
            decks.root.join("approval-query-236.sock"),
            decks.live.attach_socket.clone(),
            |request| {
                (request["op"] == "project-trust-state")
                    .then(|| json!({"ok":false,"error":"fixture: approval query unavailable 236"}))
            },
        )
    });
    let attach = proxy
        .as_ref()
        .map_or(decks.live.attach_socket.as_path(), |proxy| {
            proxy.socket.as_path()
        });
    let mut tui = saved_team_tui_on(&decks, &snapshot, attach);
    tui.wait_for_in_grid("No active agents");
    detach_saved_team(&mut tui);
    let warning = tui.stream_text();
    assert!(
        warning.contains("Held team 207") || warning.contains("held-team-207"),
        "the refusal warning must name the held team: {warning}"
    );
    if let Some(proxy) = &proxy {
        assert!(
            proxy.refused.load(std::sync::atomic::Ordering::SeqCst) > 0,
            "control: fixture must refuse the actual approval query"
        );
        assert!(
            warning.contains("fixture: approval query unavailable 236"),
            "warning must explain the approval query error: {warning}"
        );
    }
    assert!(
        common::agent_records_on(&decks.live.attach_socket).is_empty(),
        "transient refusal must not start any role"
    );
    assert!(!decks.root.join("saved-team-command-ran-207").exists());
    assert!(
        decks.inbox(None).is_empty(),
        "transient refusal must not send the saved prompt"
    );
    let after = read_saved_team_session(&snapshot);
    std::fs::write(config, contents).unwrap();
    let mut reopened = saved_team_tui(&decks, &snapshot);
    reopened.wait_until_grid(
        "configuration retry finishes its startup decision",
        |grid| grid.contains("No active agents") || grid.contains("Held team 207 [×]"),
    );
    let grid = reopened.snapshot_grid();
    let replayed = grid.contains("Held team 207 [×]")
        && common::wait_until(common::child_boot_budget(), || {
            std::fs::read_to_string(decks.root.join("saved-team-command-ran-207"))
                .ok()
                .as_deref()
                == Some("started\n")
                && decks
                    .inbox(None)
                    .iter()
                    .filter(|message| {
                        message["text"]
                            .as_str()
                            .is_some_and(|body| body.contains("SAVED-PROMPT-MUST-NOT-REPLAY-207"))
                    })
                    .count()
                    == 1
        });
    detach_saved_team(&mut reopened);
    assert!(
        serde_json::to_value(&after.panes).unwrap() == serde_json::to_value(&saved.panes).unwrap()
            && replayed,
        "transient configuration or approval refusal must carry the team and replay after recovery; saved: {after:?}; replayed: {replayed}; warning: {warning}; later grid:\n{grid}"
    );
}

/// Scenario: Start a saved team after a readable configuration is changed to remove its orchestration name. The TUI must name the missing team in its warning and drop that entry, keeping its command and prompt unstarted across a later attach.
#[spec("journal/restore/237")]
#[test]
fn journal_restore_237_removed_orchestration_drops_the_saved_entry() {
    let (decks, snapshot, _) = saved_team_fixture();
    std::fs::write(
        decks.repo.join(".dot-agent-deck.toml"),
        "# Valid configuration; the team was deliberately removed.\n",
    )
    .unwrap();
    let mut tui = saved_team_tui(&decks, &snapshot);
    tui.wait_for_in_grid("No active agents");
    detach_saved_team(&mut tui);
    let warning = tui.stream_text();
    assert!(
        (warning.contains("Held team 207") || warning.contains("held-team-207"))
            && warning.contains("not found"),
        "removed-team warning must name the saved team and explain the refusal: {warning}"
    );
    let after = read_saved_team_session(&snapshot);
    assert!(
        after.panes.iter().all(|pane| pane.orchestration.is_none()),
        "a successfully read configuration without the orchestration name must drop its entry: {after:?}"
    );
    let mut reopened = saved_team_tui(&decks, &snapshot);
    reopened.wait_for_in_grid("No active agents");
    detach_saved_team(&mut reopened);
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    assert!(!decks.root.join("saved-team-command-ran-207").exists());
    assert!(decks.inbox(None).is_empty());
}

fn transient_saved_team_refusal(missing_folder: bool) {
    let (decks, snapshot, saved) = held_saved_team(None, true);
    let away = decks.root.join("temporarily-away-229");
    if missing_folder {
        std::fs::rename(&decks.repo, &away).unwrap();
    }
    let proxy = (!missing_folder).then(|| {
        UnavailableTeamList::intercept(
            decks.root.join("rebuild-refused-230.sock"),
            decks.live.attach_socket.clone(),
            |request| {
                (request["op"] == "start-agent").then(
                    // A refusal before the spawn, as the daemon answers one.
                    || json!({"ok":false,"error":"fixture: team start temporarily refused 230","spawned":false}),
                )
            },
        )
    });
    let attach = proxy
        .as_ref()
        .map_or(decks.live.attach_socket.as_path(), |proxy| {
            proxy.socket.as_path()
        });
    let mut tui = saved_team_tui_on(&decks, &snapshot, attach);
    tui.wait_for_in_grid("No active agents");
    detach_saved_team(&mut tui);
    let warned = tui.stream_text();
    let after = read_saved_team_session(&snapshot);
    if missing_folder {
        std::fs::rename(away, &decks.repo).unwrap();
    }
    assert!(
        warned.contains(if missing_folder {
            "not found"
        } else {
            "failed to rebuild orchestration"
        }),
        "control: the transient refusal must produce its warning: {warned}"
    );
    assert!(
        common::agent_records_on(&decks.live.attach_socket).is_empty(),
        "control: the transient refusal must leave the daemon empty"
    );
    // Collect the later user-visible outcome even if the intermediate save
    // already lost the held entry, so the failure reports the actual loss.
    let mut reopened = saved_team_tui(&decks, &snapshot);
    reopened.wait_until_grid("returned-folder saved-team decision", |grid| {
        grid.contains("No active agents") || grid.contains("Held team 207 [×]")
    });
    let grid = reopened.snapshot_grid();
    let replayed = grid.contains("Held team 207 [×]")
        && common::wait_until(common::child_boot_budget(), || {
            std::fs::read_to_string(decks.root.join("saved-team-command-ran-207"))
                .ok()
                .as_deref()
                == Some("started\n")
                && decks
                    .inbox(None)
                    .iter()
                    .filter(|message| {
                        message["text"]
                            .as_str()
                            .is_some_and(|body| body.contains("SAVED-PROMPT-MUST-NOT-REPLAY-207"))
                    })
                    .count()
                    == 1
        });
    detach_saved_team(&mut reopened);
    assert!(
        serde_json::to_value(&after.panes).unwrap() == serde_json::to_value(&saved.panes).unwrap()
            && replayed
            && grid.contains("Held team 207"),
        "a transient refusal (missing folder={missing_folder}) must retain the held team and replay on retry; saved: {after:?}; replayed: {replayed}; warning stream: {warned}; later grid:\n{grid}"
    );
}

fn replay_saved_team_once(decks: &Decks, snapshot: &Path) {
    let sentinel = decks.root.join("saved-team-command-ran-207");
    let mut tui = saved_team_tui(decks, snapshot);
    tui.wait_for_in_grid("Held team 207");
    assert!(common::wait_until(common::child_boot_budget(), || sentinel.exists()));
    assert!(
        common::wait_until(common::child_boot_budget(), || decks
            .inbox(None)
            .iter()
            .any(|m| m["text"]
                .as_str()
                .is_some_and(|s| s.contains("SAVED-PROMPT-MUST-NOT-REPLAY-207")))),
        "replayed team's saved prompt must reach its inbox before detach"
    );
    detach_saved_team(&mut tui);
    let first = common::agent_records_on(&decks.live.attach_socket);
    assert_eq!(first.len(), 1, "one saved orchestrator is replayed");
    let messages = decks.inbox(None);
    assert_eq!(
        messages
            .iter()
            .filter(|m| m["text"]
                .as_str()
                .is_some_and(|s| s.contains("SAVED-PROMPT-MUST-NOT-REPLAY-207")))
            .count(),
        1,
        "the recovered saved prompt is delivered once: {messages:?}"
    );
    // Control: the daemon now really holds this team. A subsequent attach
    // hydrates it rather than retaining a second saved copy or replaying it.
    let proxy = UnavailableTeamList::new(
        decks.root.join("present-team-list.sock"),
        decks.live.attach_socket.clone(),
    );
    let mut tui = saved_team_tui_on(decks, snapshot, &proxy.socket);
    tui.wait_for_in_grid("Held team 207");
    detach_saved_team(&mut tui);
    assert!(proxy.refused.load(std::sync::atomic::Ordering::SeqCst) > 0);
    let after = common::agent_records_on(&decks.live.attach_socket);
    assert_eq!(
        after.len(),
        1,
        "an already present team must not be duplicated"
    );
    assert_eq!(after[0].id, first[0].id);
    assert_eq!(std::fs::read_to_string(sentinel).unwrap(), "started\n");
    let message_ids = |messages: &[Value]| {
        let mut ids: Vec<_> = messages.iter().map(|m| string(m, "id")).collect();
        ids.sort();
        ids
    };
    assert_eq!(
        message_ids(&decks.inbox(None)),
        message_ids(&messages),
        "hydration must not resend the saved prompt"
    );
    let persisted: dot_agent_deck::config::SavedSession =
        toml::from_str(&std::fs::read_to_string(snapshot).unwrap()).unwrap();
    assert_eq!(
        persisted.panes.len(),
        1,
        "a present team's live pane must be saved without an extra held copy"
    );
}

/// Scenario: The daemon answers with an incomplete list that omits a saved team and no team tab is hydrated. The running TUI holds its saved command and prompt back and warns instead of replaying them.
#[spec("journal/restore/209")]
#[test]
fn journal_restore_209_incomplete_answer_holds_saved_team() {
    held_saved_team(
        Some(json!({"items":[],"incomplete":true,"omitted":0})),
        true,
    );
}

/// Scenario: The daemon answers with a budget-truncated list that omits a saved team. The running TUI holds its saved command and prompt back and warns instead of replaying them.
#[spec("journal/restore/209")]
#[test]
fn journal_restore_209_omitted_answer_holds_saved_team() {
    held_saved_team(
        Some(json!({"items":[],"incomplete":false,"omitted":1})),
        true,
    );
}

/// Scenario: The daemon lists the saved team but cannot supply its member's folder. With no hydrated tab the running TUI must hold its saved command and prompt back and warn instead of treating the missing folder as proof the team is absent.
#[spec("journal/restore/209")]
#[test]
fn journal_restore_209_unreadable_team_folder_holds_saved_team() {
    held_saved_team(
        Some(
            json!({"items":[{"id":"w-abcdefgh-0000000000000001","kind":"orchestration","name":"held-team-207","last_entry":{"kind":"attempt_ended","ts_ms":1},"agents":[{"attempt":"old-run/1","restore":{"kind":"resume"}}]}],"incomplete":false,"omitted":0}),
        ),
        true,
    );
}

/// Scenario: The daemon lists the saved team with one visible member in another folder and omits another member at its reply budget. With no hydrated tab the running TUI holds its saved command and prompt back, since the omitted member may identify this folder.
#[spec("journal/restore/209")]
#[test]
fn journal_restore_209_omitted_team_agents_hold_saved_team() {
    held_saved_team(
        Some(
            json!({"items":[{"id":"w-abcdefgh-0000000000000001","kind":"orchestration","name":"held-team-207","last_entry":{"kind":"attempt_ended","ts_ms":1},"agents":[{"attempt":"old-run/1","folder":"/other/team","restore":{"kind":"resume"}}],"agents_omitted":1}],"incomplete":false,"omitted":0}),
        ),
        true,
    );
}

/// Scenario: The daemon lists a team in the saved folder but its name was cut by the reply budget. The running TUI holds the saved command and prompt back and warns, since the shortened name cannot prove this is another team.
#[spec("journal/restore/209")]
#[test]
fn journal_restore_209_cut_team_identity_holds_saved_team() {
    held_saved_team(
        Some(
            json!({"items":[{"id":"w-abcdefgh-0000000000000001","kind":"orchestration","name":"held-team-20","cut":true,"last_entry":{"kind":"attempt_ended","ts_ms":1},"agents":[{"attempt":"old-run/1","folder":"__SAVED_TEAM_FOLDER__","restore":{"kind":"resume"}}]}],"incomplete":false,"omitted":0}),
        ),
        true,
    );
}

/// Scenario: Pause a restored worker's relink after its old task snapshot, delegate a newer task from its live orchestrator, and resume the relink. Only the new task can be completed, including after another restart; the superseded task is refused both times.
#[spec("journal/restore/210")]
#[test]
fn journal_restore_210_fresh_delegation_supersedes_a_paused_relink() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(false);
    let (first, worker) = decks.delegate_task(&orchestrator, "SNAPSHOT-T1-210");
    let caller_attempt = string(&decks.attempt(&string(&orchestrator, "agent")), "attempt");
    let worker_attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    decks.stop_live();
    let next = daemon_with(
        &decks.state,
        &decks.path,
        &[("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "restore-race")],
    );
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let orchestrator = decks.restore_member(&orchestrator, &caller_attempt);
    let seams = decks.live.home.join("restore-race");
    std::fs::create_dir_all(&seams).unwrap();
    std::fs::write(seams.join("restore-task-snapshot.armed"), b"").unwrap();
    let (second, worker) = std::thread::scope(|scope| {
        let restore = scope.spawn(|| decks.restore_member(&worker, &worker_attempt));
        assert!(
            common::wait_until(common::child_boot_budget(), || seams
                .join("restore-task-snapshot.reached")
                .exists()),
            "restore must pause after snapshot and before carrying T1"
        );
        let (second, _) = decks.delegate_task(&orchestrator, "SNAPSHOT-T2-210");
        std::fs::write(seams.join("restore-task-snapshot.release"), b"").unwrap();
        (second, restore.join().unwrap())
    });
    assert!(!seams.join("restore-task-snapshot.timed-out").exists());
    let stale = decks.actor(
        &worker,
        &["work-done", "--task-id", &first, "--task", "STALE-T1-210"],
    );
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let worker = decks.current_relationship_successor(&worker);
    let orchestrator = decks.current_relationship_successor(&orchestrator);
    let stale_again = decks.actor(
        &worker,
        &[
            "work-done",
            "--task-id",
            &first,
            "--task",
            "STALE-T1-AGAIN-210",
        ],
    );
    let current = decks.actor(
        &worker,
        &[
            "work-done",
            "--task-id",
            &second,
            "--task",
            "CURRENT-T2-210",
        ],
    );
    let received = decks.actor(&orchestrator, &["inbox", "fetch"]);
    assert!(
        !stale.status.success()
            && !stale_again.status.success()
            && current.status.success()
            && text(&received).contains("CURRENT-T2-210"),
        "fresh T2 must be the only owed task across relink and restart; T1 before: {}; T1 after: {}; T2: {}; received: {}",
        text(&stale),
        text(&stale_again),
        text(&current),
        text(&received)
    );
}

/// Scenario: Pause a restored clear worker's old-task relink, delegate T2 so G1 is replaced by G2, then resume relinking. The live task ledger contains only T2, with no debt for the dead generation, and after another restart only T2 can report to the orchestrator.
#[spec("journal/restore/218")]
#[test]
fn journal_restore_218_clear_replacement_cannot_revive_dead_generation_debt() {
    clear_worker_relink_race(false);
}

/// Scenario: Pause a restored clear worker's old-task relink, then hold a fresh delegation just after retiring old tasks while G1 still runs. Resuming relink must neither reopen T1 nor admit its report; after the replacement and another restart only T2 can complete.
#[spec("journal/restore/219")]
#[test]
fn journal_restore_219_clear_retirement_cannot_reopen_old_task_before_respawn() {
    clear_worker_relink_race(true);
}

fn wait_restore_marker(seams: &Path, marker: &str) {
    assert!(
        common::wait_until(common::child_boot_budget(), || seams.join(marker).exists()),
        "restore race must reach {marker}"
    );
}

fn observed_restore_tasks(seams: &Path, pane: &str) -> Value {
    wait_restore_marker(seams, "restore-task-ledger.json");
    let tasks: Value =
        serde_json::from_slice(&std::fs::read(seams.join("restore-task-ledger.json")).unwrap())
            .unwrap();
    tasks[pane].clone()
}

fn clear_worker_relink_race(before_respawn: bool) {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(true);
    let (first, original_worker) = decks.delegate_task(&orchestrator, "CLEAR-RELINK-T1");
    let caller_attempt = string(&decks.attempt(&string(&orchestrator, "agent")), "attempt");
    let worker_attempt = string(
        &decks.attempt(&string(&original_worker, "agent")),
        "attempt",
    );
    decks.stop_live();
    let next = daemon_with(
        &decks.state,
        &decks.path,
        &[("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "restore-race")],
    );
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let orchestrator = decks.restore_member(&orchestrator, &caller_attempt);
    let item = decks.item_for(&worker_attempt);
    let item_id = string(&item, "id");
    let seams = decks.live.home.join("restore-race");
    std::fs::create_dir_all(&seams).unwrap();
    std::fs::write(seams.join("restore-task-snapshot.armed"), b"").unwrap();
    let (second, worker, open_before, stale_before) = std::thread::scope(|scope| {
        let restore = scope.spawn(|| {
            decks.person(&[
                "interrupted",
                "restore",
                &item_id,
                "--agent",
                &worker_attempt,
                "--only",
                "--yes",
            ])
        });
        wait_restore_marker(&seams, "restore-task-snapshot.reached");
        let records = common::agent_records_on(&decks.live.attach_socket);
        let record = records
            .iter()
            .find(|r| r.display_name.as_deref() == Some("coder"))
            .unwrap();
        let restored_worker = decks.wait_start(record.pane_id_env.as_deref().unwrap());
        let pane = string(&restored_worker, "pane");
        std::fs::write(seams.join("restore-task-ledger.armed"), b"").unwrap();
        if before_respawn {
            std::fs::write(seams.join("restore-task-clear-retired.armed"), b"").unwrap();
            let delegate = scope.spawn(|| decks.delegate_task(&orchestrator, "CLEAR-RELINK-T2"));
            wait_restore_marker(&seams, "restore-task-clear-retired.reached");
            let records = common::agent_records_on(&decks.live.attach_socket);
            assert!(
                records
                    .iter()
                    .any(|r| r.id == string(&restored_worker, "agent")),
                "the retired-task interval must still have G1 running"
            );
            std::fs::write(seams.join("restore-task-snapshot.release"), b"").unwrap();
            exit(&restore.join().unwrap(), 0);
            let open = observed_restore_tasks(&seams, &pane);
            let stale = decks.actor(
                &restored_worker,
                &["work-done", "--task-id", &first, "--task", "STALE-CLEAR-T1"],
            );
            std::fs::write(seams.join("restore-task-clear-retired.release"), b"").unwrap();
            let (second, worker) = delegate.join().unwrap();
            (second, worker, open, stale)
        } else {
            let (second, worker) = decks.delegate_task(&orchestrator, "CLEAR-RELINK-T2");
            assert_eq!(
                worker["pane"], restored_worker["pane"],
                "clear reuses pane P"
            );
            assert_ne!(
                worker["agent"], restored_worker["agent"],
                "clear replaces G1 with G2"
            );
            let records = common::agent_records_on(&decks.live.attach_socket);
            assert!(
                !records
                    .iter()
                    .any(|r| r.id == string(&restored_worker, "agent")),
                "G1 must already be dead when the stale snapshot resumes"
            );
            std::fs::write(seams.join("restore-task-snapshot.release"), b"").unwrap();
            exit(&restore.join().unwrap(), 0);
            let open = observed_restore_tasks(&seams, &pane);
            let stale = decks.actor(
                &worker,
                &["work-done", "--task-id", &first, "--task", "STALE-CLEAR-T1"],
            );
            (second, worker, open, stale)
        }
    });
    assert!(!seams.join("restore-task-snapshot.timed-out").exists());
    assert!(!seams.join("restore-task-clear-retired.timed-out").exists());
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let worker = decks.current_relationship_successor(&worker);
    let orchestrator = decks.current_relationship_successor(&orchestrator);
    let stale_after = decks.actor(
        &worker,
        &[
            "work-done",
            "--task-id",
            &first,
            "--task",
            "STALE-AFTER-CLEAR-RESTART",
        ],
    );
    let current = decks.actor(
        &worker,
        &[
            "work-done",
            "--task-id",
            &second,
            "--task",
            "CURRENT-CLEAR-T2",
        ],
    );
    let received = decks.actor(&orchestrator, &["inbox", "fetch"]);
    let expected_open = if before_respawn {
        json!([])
    } else {
        json!([second])
    };
    assert!(
        open_before == expected_open
            && !stale_before.status.success()
            && !stale_after.status.success()
            && current.status.success()
            && text(&received).contains("CURRENT-CLEAR-T2")
            && !text(&received).contains("STALE-CLEAR-T1"),
        "clear-worker relink must not revive T1 for retired G1 (before_respawn={before_respawn}); \
         T1={first}; T2={second}; open ledger after relink: {open_before}; expected: {expected_open}; \
         T1 before restart: {}; T1 after restart: {}; T2: {}; received: {}",
        text(&stale_before),
        text(&stale_after),
        text(&current),
        text(&received)
    );
}

/// Scenario: After a restart, restore a team's orchestrator, then make the work journal's read fail once just as its worker, the last member, is restored. The worker still owes its task from before the restart to the restored orchestrator: its report is accepted and reaches the orchestrator, because the failed read is tried again.
#[spec("journal/restore/243")]
#[test]
fn journal_restore_243_a_failed_relink_read_is_tried_again() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(false);
    let (first, worker) = decks.delegate_task(&orchestrator, "RELINK-READ-T1-243");
    let caller_attempt = string(&decks.attempt(&string(&orchestrator, "agent")), "attempt");
    let worker_attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    decks.stop_live();
    let next = daemon_with(
        &decks.state,
        &decks.path,
        &[("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "restore-race")],
    );
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let orchestrator = decks.restore_member(&orchestrator, &caller_attempt);
    let seams = decks.live.home.join("restore-race");
    std::fs::create_dir_all(&seams).unwrap();
    std::fs::write(seams.join("restore-relink-read.fault"), b"").unwrap();
    let worker = decks.restore_member(&worker, &worker_attempt);
    assert!(
        !seams.join("restore-relink-read.fault").exists(),
        "fixture: the worker's relink must have met the failed read"
    );
    let done = decks.actor(
        &worker,
        &[
            "work-done",
            "--task-id",
            &first,
            "--task",
            "RELINK-READ-DONE-243",
        ],
    );
    let received = decks.actor(&orchestrator, &["inbox", "fetch"]);
    assert!(
        done.status.success() && text(&received).contains("RELINK-READ-DONE-243"),
        "a relink whose journal read failed once must still bind the worker's task to its \
         orchestrator; work-done: {}; received: {}",
        text(&done),
        text(&received)
    );
}

/// Scenario: After a restart, restore a team's orchestrator, then make the read of the worker's own launch record fail once, while the rest of the listing reads, just as the worker, the last member, is restored. The worker still owes its task from before the restart to the restored orchestrator: its report is accepted and reaches the orchestrator, because a listing that skipped a record the relink needs is not taken as complete.
#[spec("journal/restore/249")]
#[test]
fn journal_restore_249_a_skipped_launch_record_is_read_again() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(false);
    let (first, worker) = decks.delegate_task(&orchestrator, "RELINK-RECORD-T1-249");
    let caller_attempt = string(&decks.attempt(&string(&orchestrator, "agent")), "attempt");
    let worker_attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    decks.stop_live();
    let next = daemon_with(
        &decks.state,
        &decks.path,
        &[("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "restore-race")],
    );
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let orchestrator = decks.restore_member(&orchestrator, &caller_attempt);
    let seams = decks.live.home.join("restore-race");
    std::fs::create_dir_all(&seams).unwrap();
    std::fs::write(
        seams.join("restore-relink-record-read.fault"),
        worker_attempt.as_bytes(),
    )
    .unwrap();
    let worker = decks.restore_member(&worker, &worker_attempt);
    assert!(
        !seams.join("restore-relink-record-read.fault").exists(),
        "fixture: the worker's relink must have met the skipped record"
    );
    let done = decks.actor(
        &worker,
        &[
            "work-done",
            "--task-id",
            &first,
            "--task",
            "RELINK-RECORD-DONE-249",
        ],
    );
    let received = decks.actor(&orchestrator, &["inbox", "fetch"]);
    assert!(
        done.status.success() && text(&received).contains("RELINK-RECORD-DONE-249"),
        "a relink whose listing skipped the worker's launch record once must still bind the \
         worker's task to its orchestrator; work-done: {}; received: {}",
        text(&done),
        text(&received)
    );
}

/// Scenario: Stop a sandbox daemon gracefully after its automatic restore wrote its plan and before it started the agent it claimed, then start another daemon. That agent comes back in its conversation on the next start, with one Restore-only note, and the stop is not taken for a crash after a restore, so nothing is held.
#[spec("journal/restore/246")]
#[test]
fn journal_restore_246_a_stop_before_the_planned_starts_leaves_them_for_the_next_start() {
    let mut decks = Decks::start();
    let original = decks.start_pane("automatic-246");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.stop_live();
    let next = automatic_daemon(
        &decks.state,
        &decks.path,
        &[
            ("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "auto-race"),
            // Time to arm the pause before the plan is read.
            ("DOT_AGENT_DECK_TEST_AUTO_RESTORE_PLAN_DELAY_MS", "5000"),
        ],
    );
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let seams = decks.live.home.join("auto-race");
    std::fs::create_dir_all(&seams).unwrap();
    std::fs::write(seams.join("auto-restore-plan-committed.armed"), b"").unwrap();
    wait_restore_marker(&seams, "auto-restore-plan-committed.reached");
    let running = decks.auto_status("running");
    assert!(
        running["claimed"]
            .as_array()
            .is_some_and(|claimed| claimed.iter().any(|a| a == attempt.as_str())),
        "fixture: the plan must claim the agent: {running}"
    );
    assert_eq!(decks.starts().len(), 1, "fixture: nothing started yet");
    decks.stop_live();
    let next = automatic_daemon(&decks.state, &decks.path, &[]);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let settled = decks.auto_status("settled");
    assert!(
        settled["held"].is_null(),
        "a graceful stop before any start must not hold the next start: {settled}"
    );
    let resumed = decks.auto_successor(&original);
    decks.assert_first_message(&resumed, "restart note", ONLY_NOTE);
    assert_eq!(
        decks.starts().len(),
        2,
        "the claimed agent comes back once, on the next start"
    );
}

/// Scenario: Delegate a task to a synthetic team's worker and stop the deck. On the next start, pause the automatic restore just after it brought the orchestrator back and before it began the worker, then stop that daemon gracefully and start another. The worker comes back once, in its conversation, beside the orchestrator in the team's tab, and its report of the task from before the first stop reaches the orchestrator; the stop is not taken for a crash after a restore.
#[spec("journal/restore/251")]
#[test]
fn journal_restore_251_a_stop_between_a_teams_starts_leaves_the_rest_for_the_next_start() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(false);
    let (task, worker) = decks.delegate_task(&orchestrator, "PARTIAL-TEAM-T1-251");
    let worker_attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    decks.stop_live();
    let next = automatic_daemon(
        &decks.state,
        &decks.path,
        &[
            ("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "auto-race"),
            // Time to arm the pause before the plan is read.
            ("DOT_AGENT_DECK_TEST_AUTO_RESTORE_PLAN_DELAY_MS", "5000"),
        ],
    );
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let seams = decks.live.home.join("auto-race");
    std::fs::create_dir_all(&seams).unwrap();
    std::fs::write(seams.join("auto-restore-member-started.armed"), b"").unwrap();
    wait_restore_marker(&seams, "auto-restore-member-started.reached");
    let running = decks.auto_status("running");
    assert!(
        running["claimed"]
            .as_array()
            .is_some_and(|claimed| claimed.iter().any(|a| a == worker_attempt.as_str())),
        "fixture: the plan must claim the worker: {running}"
    );
    let starts = decks.starts();
    assert!(
        starts.len() == 3
            && starts
                .iter()
                .filter(|s| s["session"] == worker["session"])
                .count()
                == 1,
        "fixture: the orchestrator is back and the worker not begun: {starts:?}"
    );
    decks.stop_live();
    let next = automatic_daemon(&decks.state, &decks.path, &[]);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let settled = decks.auto_status("settled");
    assert!(
        settled["held"].is_null(),
        "a graceful stop between a team's starts must not hold the next start: {settled}"
    );
    let workers: Vec<Value> = decks
        .starts()
        .into_iter()
        .filter(|s| s["session"] == worker["session"] && s["pane"] != worker["pane"])
        .collect();
    assert_eq!(
        workers.len(),
        1,
        "the worker the stopped restore had not begun comes back once, on the next start: {workers:?}; interrupted: {}",
        decks.list()
    );
    let next_worker = decks.wait_start(&string(&workers[0], "pane"));
    let next_orchestrator = decks.current_relationship_successor(&orchestrator);
    decks.only_restart_note(&next_worker);
    let roles = decks.person(&["roles", "--json"]);
    exit(&roles, 0);
    let listed = String::from_utf8_lossy(&roles.stdout);
    assert!(
        listed.contains("restore-team")
            && listed.contains("coder")
            && listed.contains("orchestrator"),
        "both members must be back in the team: {listed}"
    );
    let done = decks.actor(
        &next_worker,
        &[
            "work-done",
            "--task-id",
            &task,
            "--task",
            "PARTIAL-TEAM-DONE-251",
        ],
    );
    let received = decks.actor(&next_orchestrator, &["inbox", "fetch"]);
    assert!(
        done.status.success() && text(&received).contains("PARTIAL-TEAM-DONE-251"),
        "the carried worker's report of its task from before the stops must reach the \
         orchestrator; work-done: {}; received: {}",
        text(&done),
        text(&received)
    );
}

/// Scenario: Delegate a task to a synthetic team's worker and stop the deck. On the next start, the first member the automatic restore brings back comes up in another conversation, so the deck stops it; the other member, in the same team folder, is still brought back into its conversation rather than refused because the failed start was working in that folder.
#[spec("journal/restore/294")]
#[test]
fn journal_restore_294_a_failed_member_restore_does_not_refuse_its_teammate() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(false);
    let (_, worker) = decks.delegate_task(&orchestrator, "FAILED-MEMBER-T1-294");
    let attempt_of = |started: &Value| string(&decks.attempt(&string(started, "agent")), "attempt");
    let members = [attempt_of(&orchestrator), attempt_of(&worker)];
    // The first resume the next start makes comes back in another
    // conversation, and only that one.
    std::fs::write(decks.root.join("wrong-session-once"), "").unwrap();
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    let outcomes: Vec<Value> = members
        .iter()
        .map(|attempt| auto_outcome(&decks, attempt))
        .collect();
    let failed: Vec<&Value> = outcomes
        .iter()
        .filter(|o| o["reason"] == "not-resumed")
        .collect();
    assert!(
        failed.len() == 1 && failed[0]["attempt"] == members[0].as_str(),
        "fixture: the orchestrator, brought back first, and only it must fail for its \
         conversation: {status}"
    );
    let other = outcomes
        .iter()
        .find(|o| o["reason"] != "not-resumed")
        .unwrap();
    assert_eq!(
        other["outcome"],
        "restored",
        "the teammate of a member whose restore failed must still come back, not be refused \
         because the failed start was in the team's folder: {status}; interrupted: {}",
        decks.list()
    );
}

/// Scenario: Delegate a task to a synthetic team's worker and stop the deck. On the next start, pause the automatic restore once its plan claims both members and before it starts either, and dismiss the team's item from a terminal, by its id and then with `dismiss --all --yes`, as a person clearing the list would (issue #2780), and ask to reclaim it. All three are refused with the sentence saying the deck is bringing that work back; once the restore goes on, the orchestrator and the worker both come back in their conversations in the team, and the team's item leaves the list.
#[spec("journal/restore/287")]
#[test]
fn journal_restore_287_a_dismissal_during_the_restart_restore_does_not_drop_the_team() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(false);
    let (_, worker) = decks.delegate_task(&orchestrator, "DISMISSED-TEAM-T1-287");
    let orchestrator_attempt = string(&decks.attempt(&string(&orchestrator, "agent")), "attempt");
    let worker_attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    decks.stop_live();
    let next = automatic_daemon(
        &decks.state,
        &decks.path,
        &[
            ("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "auto-race"),
            // Time to arm the pause before the plan is read.
            ("DOT_AGENT_DECK_TEST_AUTO_RESTORE_PLAN_DELAY_MS", "5000"),
        ],
    );
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let seams = decks.live.home.join("auto-race");
    std::fs::create_dir_all(&seams).unwrap();
    std::fs::write(seams.join("auto-restore-plan-committed.armed"), b"").unwrap();
    wait_restore_marker(&seams, "auto-restore-plan-committed.reached");
    let running = decks.auto_status("running");
    for attempt in [&orchestrator_attempt, &worker_attempt] {
        assert!(
            running["claimed"]
                .as_array()
                .is_some_and(|claimed| claimed.iter().any(|a| a == attempt.as_str())),
            "fixture: the plan must claim both members: {running}"
        );
    }
    assert_eq!(decks.starts().len(), 2, "fixture: nothing started yet");
    let item = string(&decks.item_for(&worker_attempt), "id");
    assert_eq!(
        string(&decks.item_for(&orchestrator_attempt), "id"),
        item,
        "fixture: one item holds the team"
    );
    // A person clears the list while the deck is still bringing the team
    // back: one item by its id, then every item.
    let by_id = decks.person(&["interrupted", "dismiss", &item]);
    let every = decks.person(&["interrupted", "dismiss", "--all", "--yes"]);
    // Nor may a reclaim take the folder the team is about to start in.
    let reclaim = decks.person(&["interrupted", "reclaim", &item, "--dry-run"]);
    std::fs::write(seams.join("auto-restore-plan-committed.release"), b"").unwrap();
    let settled = decks.auto_status("settled");
    let outcomes = settled["outcomes"].as_array().cloned().unwrap_or_default();
    for attempt in [&orchestrator_attempt, &worker_attempt] {
        assert!(
            outcomes
                .iter()
                .any(|o| o["attempt"] == attempt.as_str() && o["outcome"] == "restored"),
            "a dismissal sent while the deck brings the team back must not keep {attempt} \
             from coming back; outcomes: {settled}; dismiss by id: {}; dismiss --all: {}",
            text(&by_id),
            text(&every)
        );
    }
    for original in [&orchestrator, &worker] {
        let back: Vec<Value> = decks
            .starts()
            .into_iter()
            .filter(|s| s["session"] == original["session"] && s["pane"] != original["pane"])
            .collect();
        assert_eq!(back.len(), 1, "each member comes back once: {back:?}");
        decks.only_restart_note(&decks.wait_start(&string(&back[0], "pane")));
    }
    let roles = decks.person(&["roles", "--json"]);
    exit(&roles, 0);
    let listed = String::from_utf8_lossy(&roles.stdout);
    assert!(
        listed.contains("restore-team")
            && listed.contains("coder")
            && listed.contains("orchestrator"),
        "both members must be back in the team: {listed}"
    );
    decks.assert_gone_from_list(&item);
    for (what, out) in [
        ("dismissal by id", &by_id),
        ("dismissal --all", &every),
        ("reclaim", &reclaim),
    ] {
        assert!(
            !out.status.success()
                && text(out).contains(dot_agent_deck::interrupted_work::REFUSED_BEING_RESTORED),
            "a {what} of the team the deck is bringing back must be refused and say why: {}",
            text(out)
        );
    }
}

/// Scenario: Start a synthetic team in a folder named by a symlink, delegate a task to its worker and stop the deck; pause the next start's automatic restore after the orchestrator came back and before the worker began, and stop that daemon too. On a third start, bring the orchestrator back by hand first and then the worker the stopped restore never began: the worker is not refused `directory-in-use` beside its own team's orchestrator, comes back in its conversation, and its report of the task from before the first stop reaches the orchestrator.
#[spec("journal/restore/257")]
#[test]
fn journal_restore_257_a_carried_member_in_a_symlinked_folder_returns_beside_its_teammate() {
    let mut decks = Decks::start_linked();
    assert!(
        std::fs::symlink_metadata(&decks.repo)
            .unwrap()
            .file_type()
            .is_symlink(),
        "fixture: the team's folder is named by a symlink"
    );
    let (orchestrator, _) = decks.start_team(false);
    let (task, worker) = decks.delegate_task(&orchestrator, "LINKED-TEAM-T1-257");
    let worker_attempt = string(&decks.attempt(&string(&worker, "agent")), "attempt");
    decks.stop_live();

    // The next start brings the orchestrator back and is stopped before it
    // begins the worker, as in `journal/restore/251`.
    let next = automatic_daemon(
        &decks.state,
        &decks.path,
        &[
            ("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "auto-race"),
            // Time to arm the pause before the plan is read.
            ("DOT_AGENT_DECK_TEST_AUTO_RESTORE_PLAN_DELAY_MS", "5000"),
        ],
    );
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let seams = decks.live.home.join("auto-race");
    std::fs::create_dir_all(&seams).unwrap();
    std::fs::write(seams.join("auto-restore-member-started.armed"), b"").unwrap();
    wait_restore_marker(&seams, "auto-restore-member-started.reached");
    let back = decks
        .starts()
        .into_iter()
        .filter(|s| s["session"] == orchestrator["session"] && s["pane"] != orchestrator["pane"])
        .collect::<Vec<_>>();
    assert!(
        back.len() == 1
            && decks
                .starts()
                .iter()
                .filter(|s| s["session"] == worker["session"])
                .count()
                == 1,
        "fixture: the orchestrator is back and the worker not begun: {:?}",
        decks.starts()
    );
    let second = decks.wait_start(&string(&back[0], "pane"));
    decks.stop_live();

    // The third start restores by hand: the orchestrator first, so it is
    // live when the worker's folder is checked.
    let next = daemon(&decks.state, &decks.path);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let orchestrator_attempt = string(&decks.attempt(&string(&orchestrator, "agent")), "attempt");
    let list = decks.list();
    let second_attempt = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|item| item["agents"].as_array().unwrap())
        .find(|agent| {
            agent["name"] == "orchestrator" && agent["attempt"] != orchestrator_attempt.as_str()
        })
        .map(|agent| string(agent, "attempt"))
        .unwrap_or_else(|| panic!("the orchestrator's second run is not listed: {list}"));
    let item = string(&decks.item_for(&second_attempt), "id");
    let first = decks.person(&[
        "interrupted",
        "restore",
        &item,
        "--agent",
        &second_attempt,
        "--only",
        "--yes",
    ]);
    assert!(first.status.success(), "{}; {}", text(&first), decks.list());
    let third = decks
        .starts()
        .into_iter()
        .find(|s| {
            s["session"] == orchestrator["session"]
                && s["pane"] != orchestrator["pane"]
                && s["pane"] != second["pane"]
        })
        .unwrap_or_else(|| panic!("the orchestrator is not back: {:?}", decks.starts()));
    let third = decks.wait_start(&string(&third, "pane"));
    let item = string(&decks.item_for(&worker_attempt), "id");
    let restored = decks.person(&[
        "interrupted",
        "restore",
        &item,
        "--agent",
        &worker_attempt,
        "--only",
        "--yes",
    ]);
    assert!(
        restored.status.success(),
        "the worker carried from the first run must come back beside its own team's \
         orchestrator in the folder both reached through the symlink: {}; interrupted: {}",
        text(&restored),
        decks.list()
    );
    let next_worker = decks
        .starts()
        .into_iter()
        .find(|s| s["session"] == worker["session"] && s["pane"] != worker["pane"])
        .unwrap_or_else(|| panic!("the worker is not back: {:?}", decks.starts()));
    let next_worker = decks.wait_start(&string(&next_worker, "pane"));
    let done = decks.actor(
        &next_worker,
        &[
            "work-done",
            "--task-id",
            &task,
            "--task",
            "LINKED-TEAM-DONE-257",
        ],
    );
    let received = decks.actor(&third, &["inbox", "fetch"]);
    assert!(
        done.status.success() && text(&received).contains("LINKED-TEAM-DONE-257"),
        "the carried worker's report of its task from before the stops must reach the \
         orchestrator; work-done: {}; received: {}",
        text(&done),
        text(&received)
    );
}

/// Scenario: Start a synthetic agent in a folder named by a symlink, then point the symlink at another private project: the stop forecast says the agent will not come back because its folder was moved. Stop the deck and ask to restore it: the restore is refused `folder-moved` with the sentence both clients show, nothing is started in the other project, and the agent stays listed. Point the symlink back and the same restore brings the agent back.
#[spec("journal/restore/264")]
#[test]
fn journal_restore_264_a_retargeted_symlink_restores_nothing_in_another_project() {
    let mut decks = Decks::start_linked();
    let original = decks.start_pane("retargeted-264");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    let first = std::fs::read_link(&decks.repo).unwrap();
    // Project B: private, owned by this account and a git repository, so
    // nothing but its identity tells it from the folder the agent ran in.
    let other = decks.folder("restore-repo-other-264");
    journal::init_repo(&other);
    let link = decks.repo.clone();
    let retarget = |to: &Path| {
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(to, &link).unwrap();
    };
    retarget(&other);
    let out = decks.person(&["daemon", "forecast", "--json"]);
    exit(&out, 0);
    let forecast: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (
            &forecast["agents"][0]["comes_back"]["kind"],
            &forecast["agents"][0]["comes_back"]["reason"]
        ),
        (&json!("none"), &json!("folder-moved")),
        "the forecast must say the agent's folder was moved once its path leads to another \
         project: {forecast}"
    );
    decks.restart();
    let id = string(&decks.item_for(&attempt), "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "folder-moved");
    assert_eq!(
        reply["interrupted_restore"]["refused"][0]["message"],
        "Refused: the agent's folder was moved away, or its path now leads to a different folder.",
        "{reply}"
    );
    assert_eq!(
        decks.starts().len(),
        1,
        "a restore through a retargeted symlink must start nothing in the other project: {:?}",
        decks.starts()
    );
    assert_eq!(decks.item_for(&attempt)["id"], id, "the agent stays listed");

    // Control: the same path leading to the agent's own folder again.
    retarget(&first);
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert!(
        reply["interrupted_restore"]["refused"]
            .as_array()
            .is_some_and(Vec::is_empty)
            && decks.starts().len() == 2,
        "with the symlink pointing at its folder again the agent comes back: {reply}"
    );
}

/// Scenario: Start a synthetic agent in project A and stop the deck, read A's birth time and inode generation from the filesystem, then delete A and create and commit project B at the same path. Check that the launch record kept each field the filesystem reported for A, then set the record's device and inode numbers to B's to model inode reuse. Ask to restore the agent: where the filesystem reports either field, restore is refused `folder-moved` and nothing starts in B; where it reports neither, the test prints a note and asserts the documented residual, that the agent comes back.
#[spec("journal/restore/271")]
#[test]
fn journal_restore_271_a_project_recreated_at_the_path_restores_nothing_even_with_a_reused_inode() {
    use std::os::unix::fs::MetadataExt as _;
    let mut decks = Decks::start();
    let original = decks.start_pane("recreated-271");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart();
    // The removal is confined to this test's own generated checkout.
    assert!(decks.repo.starts_with(decks._scratch.path()));
    assert_eq!(decks.repo.file_name().unwrap(), "restore-repo");
    // PR #2660 fix36 (fix34 audit S): what this filesystem reports of A,
    // read here rather than from the record under test, so a record that
    // lost a field cannot steer the test into the residual branch.
    let available = filesystem_identity_fields(&decks.repo);
    std::fs::remove_dir_all(&decks.repo).unwrap();
    std::fs::create_dir(&decks.repo).unwrap();
    std::fs::set_permissions(&decks.repo, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(decks.repo.join("REPLACEMENT-PROJECT-271"), "project B").unwrap();
    journal::init_repo(&decks.repo);
    // A filesystem may hand the new directory A's inode number, or not: the
    // fix20 audit saw it do so twice in a row on a disk-backed checkout. Give
    // the record B's numbers either way, so B always looks like a reused
    // inode, and keep everything else the record says of A.
    let replacement = std::fs::metadata(&decks.repo).unwrap();
    let recorded = RefCell::new(Value::Null);
    edit_launch(&decks, &attempt, |record| {
        assert!(
            record["cwd_identity"].is_object(),
            "the launch record keeps its folder's identity: {record}"
        );
        for (field, value) in &available {
            assert_eq!(
                &record["cwd_identity"][field], value,
                "the launch record must keep the `{field}` the filesystem reports for its \
                 folder: {record}"
            );
        }
        record["cwd_identity"]["dev"] = json!(replacement.dev());
        record["cwd_identity"]["ino"] = json!(replacement.ino());
        *recorded.borrow_mut() = record["cwd_identity"].clone();
    });
    // PR #2660 fix34 (Qodo): two identities are compared by birth time and
    // generation where both carry one, and by device and inode alone where
    // neither does (`FolderIdentity::same_directory`). B was created on the
    // filesystem A was read from, so B carries the fields A does, and the
    // filesystem's own answer, checked against the record above, says which
    // comparison it gets.
    let enriched = !available.is_empty();
    let id = string(&decks.item_for(&attempt), "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    if enriched {
        assert!(
            reply["interrupted_restore"]["refused"]
                .as_array()
                .is_some_and(|refused| refused.len() == 1
                    && refused[0]["attempt"] == attempt
                    && refused[0]["reason"] == "folder-moved")
                && decks.starts().len() == 1,
            "a project recreated at the path must not take the agent, even with its old inode \
             numbers (recorded identity {}); reply: {reply}; starts: {:?}",
            recorded.borrow(),
            decks.starts()
        );
        assert_eq!(decks.item_for(&attempt)["id"], id, "the agent stays listed");
    } else {
        // The documented residual: with neither field, a reused inode is not
        // told apart. Asserted, so a change to it is seen rather than skipped.
        eprintln!(
            "NOTE journal/restore/271: the scratch filesystem, probed directly, reports \
             neither a birth time nor an inode generation (recorded identity {}), so the \
             residual is asserted: the \
             agent comes back in the recreated folder",
            recorded.borrow()
        );
        assert!(
            reply["interrupted_restore"]["refused"]
                .as_array()
                .is_some_and(Vec::is_empty)
                && decks.starts().len() == 2,
            "with only device and inode numbers to compare, the reused numbers match and the \
             agent comes back (recorded identity {}); reply: {reply}; starts: {:?}",
            recorded.borrow(),
            decks.starts()
        );
    }
}

/// The optional identity fields the filesystem reports for the directory
/// `dir`, read with no help from the deck, spelled as a launch record's
/// `cwd_identity` spells them: `born` (`[secs, nanos]`, the birth time
/// `std::fs::Metadata::created` reads) and, on Linux, `generation`
/// (`FS_IOC_GETVERSION`). A field the filesystem does not report is absent.
fn filesystem_identity_fields(dir: &Path) -> Vec<(&'static str, Value)> {
    let mut fields = Vec::new();
    let meta = std::fs::metadata(dir).unwrap();
    if let Some(since) = meta
        .created()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
    {
        fields.push(("born", json!([since.as_secs(), since.subsec_nanos()])));
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd as _;
        let file = std::fs::File::open(dir).unwrap();
        let mut generation: libc::c_long = 0;
        // SAFETY: `FS_IOC_GETVERSION` writes one `long` through the pointer,
        // which points at a live, writable `c_long`; `file` stays open for
        // the call.
        let rc = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                libc::FS_IOC_GETVERSION,
                &mut generation as *mut libc::c_long,
            )
        };
        if rc == 0 {
            fields.push(("generation", json!(generation as u64)));
        }
    }
    fields
}

/// The agent of `role` the daemon runs now, as its stand-in reported it.
fn current_role(decks: &Decks, role: &str) -> Value {
    let pane = RefCell::new(String::new());
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            let records = common::agent_records_on(&decks.live.attach_socket);
            match records
                .iter()
                .find(|r| r.display_name.as_deref() == Some(role))
                .and_then(|r| r.pane_id_env.clone())
            {
                Some(found) => {
                    *pane.borrow_mut() = found;
                    true
                }
                None => false,
            }
        }),
        "no {role} runs after the restart"
    );
    decks.wait_start(&pane.into_inner())
}

/// Scenario: After a restart, a restored clear worker's relink is paused before it binds its task T1 from before the restart; a fresh delegation of T2 then retires the worker's older tasks and is held before the worker restarts. The relink is let go and refused, and the daemon is stopped before T2 goes on. After the next start T1 is still retired: the worker's report of it is refused and nothing of it reaches the orchestrator.
#[spec("journal/restore/248")]
#[test]
fn journal_restore_248_a_retired_carried_task_stays_retired_after_a_restart() {
    let mut decks = Decks::start();
    let (orchestrator, _) = decks.start_team(true);
    let (first, original_worker) = decks.delegate_task(&orchestrator, "RETIRED-T1-248");
    let caller_attempt = string(&decks.attempt(&string(&orchestrator, "agent")), "attempt");
    let worker_attempt = string(
        &decks.attempt(&string(&original_worker, "agent")),
        "attempt",
    );
    decks.stop_live();
    let next = daemon_with(
        &decks.state,
        &decks.path,
        &[("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "restore-race")],
    );
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let orchestrator = decks.restore_member(&orchestrator, &caller_attempt);
    let item_id = string(&decks.item_for(&worker_attempt), "id");
    let seams = decks.live.home.join("restore-race");
    std::fs::create_dir_all(&seams).unwrap();
    std::fs::write(seams.join("restore-task-snapshot.armed"), b"").unwrap();
    let pid = decks.live.pid() as libc::pid_t;
    std::thread::scope(|scope| {
        let restore = scope.spawn(|| {
            decks.person(&[
                "interrupted",
                "restore",
                &item_id,
                "--agent",
                &worker_attempt,
                "--only",
                "--yes",
            ])
        });
        wait_restore_marker(&seams, "restore-task-snapshot.reached");
        std::fs::write(seams.join("restore-task-clear-retired.armed"), b"").unwrap();
        let _delegate = scope.spawn(|| {
            decks.actor(
                &orchestrator,
                &["delegate", "--to", "coder", "--task", "RETIRED-T2-248"],
            )
        });
        wait_restore_marker(&seams, "restore-task-clear-retired.reached");
        std::fs::write(seams.join("restore-task-snapshot.release"), b"").unwrap();
        exit(&restore.join().unwrap(), 0);
        // T2's restart of the worker is still held: the daemon stops first.
        // SAFETY: signal only the daemon pid this fixture owns, never a pattern.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    });
    assert!(
        decks
            .live
            .wait_for_exit(common::load_scaled(Duration::from_secs(20))),
        "daemon did not stop"
    );
    assert!(!seams.join("restore-task-snapshot.timed-out").exists());
    let next = automatic_daemon(&decks.state, &decks.path, &[]);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    decks.auto_status("settled");
    let worker = current_role(&decks, "coder");
    let orchestrator = decks.current_relationship_successor(&orchestrator);
    let late = decks.actor(
        &worker,
        &[
            "work-done",
            "--task-id",
            &first,
            "--task",
            "RETIRED-T1-LATE-248",
        ],
    );
    let received = decks.actor(&orchestrator, &["inbox", "fetch"]);
    assert!(
        !late.status.success() && !text(&received).contains("RETIRED-T1-LATE-248"),
        "a carried-over task refused because its worker's tasks were retired must stay \
         retired after another restart; T1={first}; work-done: {}; received: {}",
        text(&late),
        text(&received)
    );
}

fn automatic_daemon(state: &Path, path: &str, extra: &[(&str, &str)]) -> common::DaemonProc {
    let mut env = vec![
        ("DOT_AGENT_DECK_STATE_DIR", state.to_str().unwrap()),
        ("PATH", path),
        WITHOUT_RESUME,
    ];
    env.extend_from_slice(extra);
    inbox::daemon_unbound(&env)
}

/// Scenario: Stop a sandbox daemon with SIGTERM and start its replacement without asking for a restore. The named agent comes back in its conversation, receives one Restore-only note, and leaves Interrupted work; the human-readable CLI list still names its conversation return using the TUI's notice.
#[spec("journal/restore/100")]
#[test]
fn journal_restore_100_restart_restores_only_without_a_request() {
    let mut decks = Decks::start();
    let original = decks.start_pane("automatic-046");
    let attempt = decks.attempt(&string(&original, "agent"));
    decks.restart_auto(&[]);
    let hello = inbox::attach(
        &decks.live,
        json!({"op":"hello",
        "client_version":dot_agent_deck::daemon_protocol::PROTOCOL_VERSION}),
    );
    let capabilities = hello["capabilities"]
        .as_array()
        .expect("Hello capabilities");
    assert!(capabilities.contains(&json!("auto-restore")), "{hello}");
    assert!(capabilities.contains(&json!("send-saved-task")), "{hello}");
    let resumed = decks.auto_successor(&original);
    decks.assert_first_message(&resumed, "restart note", ONLY_NOTE);
    decks.auto_status("settled");
    let edge = journal::wait_for(&decks.state, "automatic successor edge", |lines| {
        lines
            .iter()
            .find(|line| line["kind"] == "attempt_restored" && line["from"] == attempt["attempt"])
            .cloned()
    });
    assert_eq!(edge["auto"], true, "{edge}");
    journal::wait_for(&decks.state, "restored work closed", |lines| {
        lines
            .iter()
            .find(|line| {
                line["kind"] == "closed"
                    && line["work"] == attempt["work"]
                    && line["how"] == "restored"
            })
            .cloned()
    });
    decks.assert_gone_from_list(&string(&attempt, "work"));
    assert_eq!(decks.starts().len(), 2);
    assert_cli_restart_notice(&decks);
}

fn assert_cli_restart_notice(decks: &Decks) {
    let list: dot_agent_deck::interrupted_work::InterruptedList =
        serde_json::from_value(decks.list()).unwrap();
    let status = list
        .auto_restore
        .as_ref()
        .expect("automatic restore status");
    let expected = dot_agent_deck::interrupted_work::auto_restore_notice(status)
        .expect("this restore has an after-restart notice");
    let listed = decks.person(&["interrupted", "list", "--no-git"]);
    exit(&listed, 0);
    assert!(
        text(&listed).contains(&expected),
        "human-readable interrupted list must show the TUI's after-restart notice {expected:?}; output:\n{}",
        text(&listed)
    );
}

/// The authoring kind the live daemon reports for the agent `started`
/// names, as both clients read it from `list-agents`.
fn authoring_kind_of(decks: &Decks, started: &Value) -> Value {
    let reply = inbox::attach(&decks.live, json!({"op":"list-agents"}));
    let agent = string(started, "agent");
    reply["agent_records"]
        .as_array()
        .and_then(|records| records.iter().find(|r| r["id"] == json!(agent)))
        .unwrap_or_else(|| panic!("agent {agent} is not listed: {reply}"))
        .get("authoring_kind")
        .cloned()
        .unwrap_or(Value::Null)
}

/// Scenario: Start a dispatcher, a schedule agent, an add-deck agent and a plain agent, let the dispatcher dispatch a unit, then restart the daemon with automatic restore. Each agent comes back in its conversation as the kind it was started as, so the Fleet view lists the restored dispatcher and counts its unit's agent as its own rather than under "Agents with no dispatcher"; the plain agent comes back with no kind.
#[spec("journal/restore/288")]
#[test]
fn journal_restore_288_a_restored_agent_keeps_its_authoring_kind() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_authoring_pane("dispatcher-288", "dispatcher");
    let schedule = decks.start_authoring_pane("schedule-288", "schedule");
    let add_deck = decks.start_authoring_pane("add-deck-288", "add-deck");
    let plain = decks.start_pane("plain-288");
    let (unit, _) = decks.dispatch_from(&dispatcher, "fleet-288");
    let fleet = |decks: &Decks| inbox::attach(&decks.live, json!({"op":"list-fleet-views"}));
    // The dispatcher is listed, its row lists the unit's pane as its own,
    // and the unit's pane is not among the agents with no dispatcher.
    let owned = |fleet: &Value, dispatcher: &Value, unit: &Value| {
        let list = &fleet["fleet_views"];
        let owns = list["dispatchers"].as_array().is_some_and(|d| {
            d.iter().any(|d| {
                d["dispatcher_pane_id"] == dispatcher["pane"]
                    && d["unit_panes"]
                        .as_array()
                        .is_some_and(|panes| panes.contains(&unit["pane"]))
            })
        });
        let unowned = list["unowned_agents"]
            .as_array()
            .is_none_or(|u| u.contains(&unit["pane"]));
        owns && !unowned
    };
    // Control: before the restart the setup is what the user had.
    let before = fleet(&decks);
    assert!(
        owned(&before, &dispatcher, &unit),
        "before the restart the dispatcher must be listed and own its unit: {before}"
    );
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let next_dispatcher = decks.relationship_successor(&dispatcher);
    let next_unit = decks.relationship_successor(&unit);
    let observed = RefCell::new(Value::Null);
    let settled = common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
        *observed.borrow_mut() = fleet(&decks);
        owned(&observed.borrow(), &next_dispatcher, &next_unit)
    });
    assert!(
        settled,
        "issue #2781: the restored dispatcher (pane {}) must still be a dispatcher that owns its \
         unit (pane {}), not list it under agents with no dispatcher; fleet: {}",
        next_dispatcher["pane"],
        next_unit["pane"],
        observed.borrow()
    );
    for (original, kind) in [
        (&dispatcher, json!("dispatcher")),
        (&schedule, json!("schedule")),
        (&add_deck, json!("add-deck")),
        (&plain, Value::Null),
    ] {
        let resumed = decks.relationship_successor(original);
        assert_eq!(
            authoring_kind_of(&decks, &resumed),
            kind,
            "pane {} was started as {kind} and must come back as it; restored as {resumed}",
            original["pane"]
        );
    }
}

/// Scenario: Start a dispatcher and a plain agent, strip the dispatcher's kind from its launch record as a daemon before v0.52.2 wrote it, and restart with automatic restore: the dispatcher comes back with no kind. It then dispatches a unit, so the deck records it as that unit's dispatcher; the Fleet view lists it and counts the unit's agent as its own, `list-agents` reports it as a dispatcher, the plain agent stays plain, and a second restart brings it back as a dispatcher.
#[spec("journal/restore/289")]
#[test]
fn journal_restore_289_a_pre_kind_dispatcher_is_recovered_from_its_units() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_authoring_pane("dispatcher-289", "dispatcher");
    let plain = decks.start_pane("plain-289");
    let attempt = string(&decks.attempt(&string(&dispatcher, "agent")), "attempt");
    // The launch record as a daemon from before issue #2781 wrote it.
    decks.stop_live();
    edit_launch(&decks, &attempt, |record| {
        assert_eq!(record["authoring_kind"], "dispatcher", "{record}");
        record.as_object_mut().unwrap().remove("authoring_kind");
    });
    let next = automatic_daemon(&decks.state, &decks.path, &[]);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    decks.auto_status("settled");
    let restored = decks.relationship_successor(&dispatcher);
    let restored_plain = decks.relationship_successor(&plain);
    // Control: the issue's starting point, a dispatcher the restart brought
    // back with its conversation but with no kind to restore.
    assert_eq!(
        authoring_kind_of(&decks, &restored),
        Value::Null,
        "control: a launch record with no kind restores none"
    );

    let (unit, _) = decks.dispatch_from(&restored, "fleet-289");
    let fleet = |decks: &Decks| inbox::attach(&decks.live, json!({"op":"list-fleet-views"}));
    let observed = RefCell::new(Value::Null);
    let owned = common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
        *observed.borrow_mut() = fleet(&decks);
        let list = &observed.borrow()["fleet_views"];
        let owns = list["dispatchers"].as_array().is_some_and(|d| {
            d.iter().any(|d| {
                d["dispatcher_pane_id"] == restored["pane"]
                    && d["unit_panes"]
                        .as_array()
                        .is_some_and(|panes| panes.contains(&unit["pane"]))
            })
        });
        let unowned = list["unowned_agents"]
            .as_array()
            .is_none_or(|u| u.contains(&unit["pane"]));
        owns && !unowned
    });
    assert!(
        owned,
        "issue #2835: the restored dispatcher (pane {}) dispatched unit pane {}, so it must be \
         listed as a dispatcher that owns it, not leave it under agents with no dispatcher; \
         fleet: {}",
        restored["pane"],
        unit["pane"],
        observed.borrow()
    );
    assert_eq!(authoring_kind_of(&decks, &restored), json!("dispatcher"));
    assert_eq!(
        authoring_kind_of(&decks, &restored_plain),
        Value::Null,
        "an agent no unit names as its dispatcher stays plain"
    );

    // The recovered kind is in the launch record, so the next restart
    // restores it the issue #2781 way, before the pane dispatches again.
    // Agent ids restart in each daemon, so the restored generation's record
    // is the newest one under the pane's name, not one found by agent id.
    // Waited for, not read once: the `dispatch` signal is acknowledged before
    // it runs, and the daemon sets the kind on the agent's record (what
    // `list-agents` and the Fleet view read) and only then rewrites the
    // launch record, synced, in `recover_dispatcher_kind`; both happen before
    // the unit's first prompt, but a loaded machine can let this test read
    // the file between them. It also waits for the newest record to be the
    // restored generation's (#2909 met that lag too).
    // A record renamed away between the listing and the read is skipped:
    // the next poll lists its replacement.
    let newest_record = || {
        launch_record_paths(&decks.state)
            .into_iter()
            .filter_map(|path| match std::fs::read(&path) {
                Ok(bytes) => Some(serde_json::from_slice::<Value>(&bytes).unwrap()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("read launch record {}: {error}", path.display()),
            })
            .filter(|record| record["name"] == "dispatcher-289")
            .max_by_key(|record| record["ts_ms"].as_u64())
            .expect("the restored dispatcher's launch record")
    };
    let kept = RefCell::new(Value::Null);
    let deadline = common::load_scaled(Duration::from_secs(20));
    assert!(
        common::wait_until(deadline, || {
            *kept.borrow_mut() = newest_record();
            let kept = kept.borrow();
            kept["attempt"] != json!(attempt) && kept["authoring_kind"] == "dispatcher"
        }),
        "issue #2835: within {deadline:?} the restored generation's launch record must hold \
         the kind it was recovered as; last record seen: {}",
        kept.borrow()
    );
    let kept = kept.into_inner();
    assert_ne!(
        kept["attempt"],
        json!(attempt),
        "the restored generation's record"
    );
    assert_eq!(kept["authoring_kind"], "dispatcher", "{kept}");
    // Its unit is closed first: a unit the restart carried over would name
    // it as a dispatcher again, and hide a kind the launch record lost.
    exit(
        &decks.actor(&restored, &["close", "fleet-289", "--force"]),
        0,
    );
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    // Both earlier panes share the conversation, so the third is the one
    // that is neither.
    let starts = decks.starts();
    let again = starts
        .iter()
        .find(|s| {
            s["session"] == restored["session"]
                && s["pane"] != dispatcher["pane"]
                && s["pane"] != restored["pane"]
        })
        .unwrap_or_else(|| panic!("the dispatcher must come back again; starts: {starts:?}"));
    let again = decks.wait_start(&string(again, "pane"));
    assert_eq!(
        authoring_kind_of(&decks, &again),
        json!("dispatcher"),
        "the recovered kind must survive the next restart; restored as {again}"
    );
}

/// Scenario: Restart a daemon that ran an agent with automatic restore on, then restart its successor too. Each start's automatic status names, as the runs it decided, the daemon process it replaced and that process alone, so a client can tell which stopped agents each notice accounts for.
#[spec("journal/restore/181")]
#[test]
fn journal_restore_181_each_automatic_status_names_the_process_it_decided() {
    let mut decks = Decks::start();
    let original = decks.start_pane("coverage-181");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    let first = attempt
        .split_once('/')
        .map(|(run, _)| run.to_string())
        .expect("an attempt id names its daemon process's run");
    decks.restart_auto(&[]);
    decks.auto_successor(&original);
    let status = decks.auto_status("settled");
    assert_eq!(status["decided_runs"], json!([first]), "{status}");
    let second = string(&status, "process");
    assert_ne!(second, first, "{status}");
    // The agent brought back runs under the second process, so its journal
    // names that run when the third start plans.
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    assert_eq!(
        status["decided_runs"],
        json!([second]),
        "the first process was decided already; {status}"
    );
}

// Restore the directory's permissions even when an assertion unwinds, so
// fixture teardown can remove its contents without leaking a test root.
struct WritableOnDrop(PathBuf);
impl Drop for WritableOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
    }
}

/// Scenario: Restart a daemon with a resumable conversation and an agent excluded because its command carries a task, first with a writable plan store and then with a readable but unwritable store. A failed plan leaves the conversation in Interrupted work and named in the TUI restart notice; the successful control brings it back and names its returned conversation instead.
#[spec("journal/restore/215")]
#[test]
fn journal_restore_215_a_failed_plan_write_keeps_the_never_started_agent_visible() {
    use dot_agent_deck::interrupted_work::InterruptedList;
    use dot_agent_deck::ui::{
        INTERRUPTED_SEAM_FIRST_DAEMON, INTERRUPTED_SEAM_REPLACED_DAEMON, UiMode,
        render_interrupted_work_to_buffers,
    };

    const RESUMABLE: &str = "never-started-215";
    const EXCLUDED: &str = "excluded-task-215";
    for refuse_write in [false, true] {
        let mut decks = Decks::start();
        let original = decks.start_pane(RESUMABLE);
        let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
        decks.start_pane_with(
            EXCLUDED,
            &decks.folder(EXCLUDED),
            &format!("{} 'do not replay this task'", decks.command()),
        );
        decks.stop_live();
        let store = decks.state.join("auto-restore");
        let _permissions = WritableOnDrop(store.clone());
        if refuse_write {
            std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o500)).unwrap();
            let probe = store.join("write-probe-215");
            let error = std::fs::write(&probe, "").expect_err("fixture must refuse plan writes");
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        }
        let next = automatic_daemon(&decks.state, &decks.path, &[]);
        decks.gone.push(std::mem::replace(&mut decks.live, next));
        let status = decks.auto_status("settled");
        assert!(
            status["outcomes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|outcome| {
                    outcome["name"] == EXCLUDED && outcome["reason"] == "command-prompt"
                }),
            "control: the excluded agent raises an automatic notice: {status}"
        );
        if refuse_write {
            assert_eq!(decks.item_for(&attempt)["name"], RESUMABLE);
            assert_eq!(
                decks.starts().len(),
                2,
                "a failed plan must start neither agent"
            );
        } else {
            decks.auto_successor(&original);
            assert!(
                status["outcomes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|outcome| {
                        outcome["name"] == RESUMABLE && outcome["outcome"] == "restored"
                    }),
                "control: a writable plan brings the conversation back: {status}"
            );
        }

        // Feed the real daemon listing to the production TUI renderer. Only
        // incarnation names are translated to the L1 seam's fixed names; its
        // stopped cards represent the two agents observed before this restart.
        let mut wire = decks.list();
        wire["auto_restore"]["process"] = json!(INTERRUPTED_SEAM_FIRST_DAEMON);
        if let Some(runs) = wire["auto_restore"]["decided_runs"].as_array_mut() {
            for run in runs {
                *run = json!(INTERRUPTED_SEAM_REPLACED_DAEMON);
            }
        }
        let list: InterruptedList = serde_json::from_value(wire).unwrap();
        let frames = render_interrupted_work_to_buffers(
            &list,
            &[RESUMABLE, EXCLUDED],
            UiMode::RestartNotice,
            &[],
            140,
            40,
        );
        let frame = &frames[0];
        let grid = (0..frame.area.height)
            .map(|y| {
                (0..frame.area.width)
                    .map(|x| frame[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            grid.contains(EXCLUDED),
            "control: the excluded agent is visible:\n{grid}"
        );
        assert!(
            grid.contains(RESUMABLE),
            "the never-started resumable agent must stay named in the TUI restart notice when plan_write_failed={refuse_write}; daemon status: {status}\n{grid}"
        );
    }
}

/// Scenario: Restart a sandbox daemon with a resumable conversation while its plan directory refuses writes, restore the directory's permissions, then stop the daemon cleanly and restart it again. The never-started conversation returns automatically with the Restore-only note; a writable control resumes it on both restarts.
#[spec("journal/restore/220")]
#[test]
fn journal_restore_220_a_failed_plan_is_retried_after_storage_recovers_and_restart() {
    const RESUMABLE: &str = "write-recovery-220";
    for refuse_write in [false, true] {
        let mut decks = Decks::start();
        let original = decks.start_pane(RESUMABLE);
        let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
        decks.stop_live();
        let store = decks.state.join("auto-restore");
        let _permissions = WritableOnDrop(store.clone());
        if refuse_write {
            std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o500)).unwrap();
            let error = std::fs::write(store.join("write-probe-220"), "")
                .expect_err("fixture must refuse plan writes");
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        }
        let next = automatic_daemon(&decks.state, &decks.path, &[]);
        decks.gone.push(std::mem::replace(&mut decks.live, next));
        let first_status = decks.auto_status("settled");
        if refuse_write {
            assert_eq!(decks.item_for(&attempt)["name"], RESUMABLE);
            assert_eq!(
                decks.starts().len(),
                1,
                "a failed plan must not start the agent"
            );
        } else {
            let resumed = decks.auto_successor(&original);
            decks.assert_first_message(&resumed, "restart note", ONLY_NOTE);
            assert!(
                first_status["outcomes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|outcome| {
                        outcome["name"] == RESUMABLE && outcome["outcome"] == "restored"
                    }),
                "control: a writable plan brings the conversation back: {first_status}"
            );
        }

        std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o700)).unwrap();
        let probe = store.join("write-probe-220");
        std::fs::write(&probe, "storage recovered").unwrap();
        std::fs::remove_file(probe).unwrap();
        let previous = decks.starts();
        // This clean stop lets the daemon persist its state after storage
        // recovers; a crash here would miss the reported loss of the retry.
        decks.restart_auto(&[]);
        let status = decks.auto_status("settled");
        assert!(
            status["outcomes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|outcome| {
                    outcome["name"] == RESUMABLE && outcome["outcome"] == "restored"
                }),
            "after storage recovers and a clean restart, the resumable conversation must return without a request (plan_write_failed={refuse_write}); automatic status: {status}; starts: {:?}; interrupted list: {}",
            decks.starts(),
            decks.list()
        );
        let starts = decks.starts();
        assert_eq!(
            starts.len(),
            previous.len() + 1,
            "one automatic return: {starts:?}"
        );
        let resumed = starts
            .iter()
            .find(|started| !previous.iter().any(|old| old["pane"] == started["pane"]))
            .expect("the restart starts a new pane");
        let resumed = decks.wait_start(&string(resumed, "pane"));
        assert_eq!(resumed["session"], original["session"], "{resumed}");
        decks.assert_first_message(&resumed, "restart note", ONLY_NOTE);
        decks.assert_gone_from_list(&string(&decks.attempt(&string(&original, "agent")), "work"));
    }
}

/// Scenario: Kill a daemon soon after it automatically restores an agent. Its replacement holds the restore and lists the work; a further clean restart still leaves that held work for a person.
#[spec("journal/restore/101")]
#[test]
fn journal_restore_101_crash_after_restore_stays_held_across_another_restart() {
    let mut decks = Decks::start();
    let original = decks.start_pane("automatic-047");
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_AUTO_RESTORE_STABLE_SECS", "600")]);
    decks.auto_successor(&original);
    decks.auto_status("settled");
    decks.crash_auto(&[]);
    let held = decks.auto_status("held");
    assert_eq!(held["held"]["reason"], "crash-after-restore", "{held}");
    let list = decks.list();
    assert!(list.to_string().contains("auto-held"), "{list}");
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    assert_eq!(decks.starts().len(), 2, "held work must not spawn");
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    assert_eq!(
        decks.starts().len(),
        2,
        "a later restart must not retry held work"
    );
    assert!(!decks.list()["items"].as_array().unwrap().is_empty());
}

fn stable_file(state: &Path) -> bool {
    std::fs::read_dir(state.join("auto-restore"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("run-") && name.ends_with(".json")
        })
        .filter_map(|entry| std::fs::read(entry.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .any(|record| record["stable"] == true && record["stopped"].is_null())
}

/// Scenario: Let an automatic restore settle and reach its shortened stable window, then kill that sandbox daemon. The next daemon restores the conversation again instead of holding it as a crash loop.
#[spec("journal/restore/102")]
#[test]
fn journal_restore_102_a_crash_after_the_stable_window_restores_again() {
    let mut decks = Decks::start();
    let original = decks.start_pane("automatic-048");
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_AUTO_RESTORE_STABLE_SECS", "1")]);
    decks.auto_successor(&original);
    decks.auto_status("settled");
    assert!(
        common::wait_until(common::child_boot_budget(), || stable_file(&decks.state)),
        "the settled run never recorded its stable window"
    );
    decks.crash_auto(&[]);
    decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        3,
        "stable run's conversation comes back"
    );
    let records = common::agent_records_on(&decks.live.attach_socket);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].display_name.as_deref(), Some("automatic-048"));
}

/// Scenario: Immediately after an automatic restore, a person stops the sandbox daemon without force, with either a single agent or an orchestration running. Starting a new daemon brings every conversation back, because an explicit stop does not trip the crash guard and resumable roles do not block stopping.
#[spec("journal/restore/103")]
#[test]
fn journal_restore_103_an_explicit_stop_restores_again_without_force() {
    for team in [false, true] {
        explicit_stop_restores_again(team);
    }
}

fn explicit_stop_restores_again(team: bool) {
    let mut decks = Decks::start();
    if team {
        decks.restart_auto(&[]);
        decks.auto_status("settled");
    }
    let originals = if team {
        let (orchestrator, worker) = decks.start_team(false);
        vec![orchestrator, worker]
    } else {
        vec![decks.start_pane("automatic-049")]
    };
    if !team {
        decks.restart_auto(&[]);
        decks.auto_status("settled");
        for original in &originals {
            decks.auto_successor(original);
        }
    }
    let stopped = decks.person(&["daemon", "stop"]);
    exit(&stopped, 0);
    assert!(decks.live.wait_for_exit(common::child_boot_budget()));
    let next = automatic_daemon(&decks.state, &decks.path, &[]);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        (if team { 2 } else { 3 }) * originals.len(),
        "clean stop must not hold the conversation"
    );
    assert_eq!(
        common::agent_records_on(&decks.live.attach_socket).len(),
        originals.len()
    );
}

/// Scenario: A dispatched synthetic unit whose agent the deck cannot resume is automatically started fresh in its worktree, and the CLI list explains the start over and its reason with the TUI's words. It receives neither its saved task nor a restart note until a person invokes Send saved task, which sends that task once.
#[spec("journal/restore/104")]
#[test]
fn journal_restore_104_start_over_holds_the_saved_task_until_a_person_sends_it() {
    let mut decks = Decks::start();
    let attempt = dispatched_unit(&decks, "automatic-050");
    let original = decks.starts().into_iter().next().unwrap();
    let work = string(&decks.attempt(&string(&original, "agent")), "work");
    let task = PathBuf::from(string(&original, "cwd"))
        .join(".dot-agent-deck")
        .join(format!("dispatch-task-{work}.md"));
    let before = std::fs::read(&task).unwrap();
    cannot_resume(&decks, &attempt);
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    assert!(
        status["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|outcome| outcome["attempt"] == attempt && outcome["outcome"] == "started_over"),
        "{status}"
    );
    assert_eq!(decks.starts().len(), 2, "fresh agent starts once");
    let fresh = decks
        .starts()
        .into_iter()
        .find(|s| s["pane"] != original["pane"])
        .unwrap();
    assert_eq!(fresh["cwd"], original["cwd"]);
    assert!(
        decks.inbox(None).is_empty(),
        "automatic start over sends nothing"
    );
    assert_eq!(
        std::fs::read(&task).unwrap(),
        before,
        "saved task stays untouched"
    );
    decks.assert_gone_from_list(&work);
    assert_cli_restart_notice(&decks);
    let sent = decks.person(&["send-saved-task", &string(&fresh, "agent")]);
    exit(&sent, 0);
    decks.assert_first_message(&fresh, "saved task", TASK);
    let again = decks.person(&["send-saved-task", &string(&fresh, "agent")]);
    assert!(
        !again.status.success(),
        "saved task must not replay twice: {}",
        text(&again)
    );
    assert_eq!(decks.inbox(None).len(), 1);
}

/// Scenario: A dispatched unit starts over automatically, then either exits or is closed by a person before its held task is sent. Send saved task refuses and its offer disappears; a natural exit leaves the task recoverable and CLI show explains the start over and its reason using the TUI's words, while a person's close keeps the unit closed.
#[spec("journal/restore/104")]
#[test]
fn journal_restore_104_an_exited_successors_task_stays_recoverable_without_an_offer() {
    for person_closes in [false, true] {
        eprintln!("held-task recovery: person_closes={person_closes}");
        successor_task_stays_recoverable(person_closes);
    }
}

fn successor_task_stays_recoverable(person_closes: bool) {
    let mut decks = Decks::start();
    let attempt = dispatched_unit(&decks, "exited-saved-task");
    let original = decks.starts().into_iter().next().unwrap();
    let work = string(&decks.attempt(&string(&original, "agent")), "work");
    cannot_resume(&decks, &attempt);
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    let fresh = decks
        .starts()
        .into_iter()
        .find(|s| s["pane"] != original["pane"])
        .unwrap();
    let fresh = decks.wait_start(&string(&fresh, "pane"));
    let agent = string(&fresh, "agent");
    assert!(
        status["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["successor_agent"] == agent && o["saved_task_held"] == true),
        "premise: saved task is offered: {status}"
    );
    if person_closes {
        let closed = inbox::attach(
            &decks.live,
            json!({"op":"stop-agent", "id":agent, "keep_worktree":true}),
        );
        assert_eq!(closed["ok"], true, "person closes successor: {closed}");
    } else {
        // SAFETY: this fixture owns the exact synthetic agent pid in its start record.
        assert_eq!(
            unsafe { libc::kill(fresh["pid"].as_u64().unwrap() as libc::pid_t, libc::SIGTERM) },
            0
        );
    }
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            !common::agent_records_on(&decks.live.attach_socket)
                .iter()
                .any(|a| a.id == agent)
        }),
        "the synthetic successor must exit"
    );
    let refused = decks.person(&["send-saved-task", &agent]);
    assert!(
        !refused.status.success(),
        "sending to an exited agent must refuse: {}",
        text(&refused)
    );
    let after = decks.auto_status("settled");
    let list = decks.list();
    assert!(
        !after["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["successor_agent"] == agent && o["saved_task_held"] == true)
            && (list["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == work)
                != person_closes),
        "Send saved task must disappear; only a natural exit relists the saved unit (person_closes={person_closes}); status: {after}; list: {list}"
    );
    if person_closes {
        assert_eq!(decks.starts().len(), 2, "a closed unit stays closed");
        return;
    }
    let item = decks.item_for(&attempt);
    let status: dot_agent_deck::interrupted_work::AutoRestoreStatus =
        serde_json::from_value(after).unwrap();
    let expected = dot_agent_deck::interrupted_work::auto_outcome_detail(Some(&status), &attempt)
        .expect("the original attempt has a started-over outcome");
    let shown = decks.person(&["interrupted", "show", &string(&item, "id")]);
    exit(&shown, 0);
    assert!(
        text(&shown).contains(&expected),
        "human-readable interrupted show must explain the earlier start over using the TUI's words {expected:?}; output:\n{}",
        text(&shown)
    );
    let recovered = decks.person(&[
        "interrupted",
        "start-over",
        &string(&item, "id"),
        "--agent",
        &attempt,
        "--yes",
    ]);
    exit(&recovered, 0);
    assert!(common::wait_until(common::child_boot_budget(), || decks
        .starts()
        .len()
        == 3));
    let recovered = decks
        .starts()
        .into_iter()
        .find(|s| s["pane"] != original["pane"] && s["pane"] != fresh["pane"])
        .unwrap();
    decks.assert_first_message(&recovered, "saved task", TASK);
}

/// Scenario: Automatically start a dispatched unit over without sending its saved task, then cleanly restart the daemon again. Exactly one Send saved task offer or original Interrupted work item keeps that task reachable, and a person sends it once to one agent.
#[spec("journal/restore/104")]
#[test]
fn journal_restore_104_an_unsent_task_survives_a_second_clean_restart() {
    unsent_task_survives_restart("clean");
}

/// Scenario: Automatically start a dispatched unit over without sending its saved task, then interrupt its next daemon while automatic planning is still running. The replacement exposes exactly one recovery route for the original unit, without a second successor item, and delivers its saved task once.
#[spec("journal/restore/104")]
#[test]
fn journal_restore_104_an_unsent_task_survives_an_interrupted_restart() {
    unsent_task_survives_restart("interrupted");
}

/// Scenario: Automatically start a dispatched unit over without sending its saved task, then kill that sandbox daemon without recording an end for its successor. The next daemon keeps the original task reachable once, coalesces the successor's item, and lets a person send the task once.
#[spec("journal/restore/104")]
#[test]
fn journal_restore_104_an_unsent_task_survives_a_crash_without_an_end_event() {
    unsent_task_survives_restart("crash");
}

fn unsent_task_survives_restart(mode: &str) {
    let mut decks = Decks::start();
    let attempt = dispatched_unit(&decks, &format!("unsent-{mode}"));
    let original = decks.starts().into_iter().next().unwrap();
    let work = string(&decks.attempt(&string(&original, "agent")), "work");
    let task = PathBuf::from(string(&original, "cwd"))
        .join(".dot-agent-deck")
        .join(format!("dispatch-task-{work}.md"));
    let before = std::fs::read(&task).unwrap();
    cannot_resume(&decks, &attempt);
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_AUTO_RESTORE_STABLE_SECS", "600")]);
    let status = decks.auto_status("settled");
    assert!(
        status["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["attempt"] == attempt && o["saved_task_held"] == true),
        "premise: the unit's unsent saved task is offered: {status}"
    );
    let fresh = decks
        .starts()
        .into_iter()
        .find(|s| s["pane"] != original["pane"])
        .unwrap();
    let fresh = decks.wait_start(&string(&fresh, "pane"));
    decks.wait_journaled(&string(&fresh, "agent"), &fresh);
    assert!(decks.inbox(None).is_empty(), "no automatic task delivery");
    match mode {
        "clean" => decks.restart_auto(&[]),
        "interrupted" => {
            decks.restart_auto(&[("DOT_AGENT_DECK_TEST_AUTO_RESTORE_PLAN_DELAY_MS", "15000")]);
            decks.auto_status("planning");
            decks.crash_auto(&[]);
        }
        "crash" => {
            let lines = journal::lines(&decks.state);
            let successor = journal::find(&lines, "attempt_session", |line| {
                line["session"] == fresh["session"]
            })
            .expect("the fresh successor's conversation is journalled");
            let successor_attempt = string(successor, "attempt");
            // SAFETY: kill only this fixture's owned daemon, before it can
            // journal a clean end for its still-running successor.
            assert_eq!(
                unsafe { libc::kill(decks.live.pid() as libc::pid_t, libc::SIGKILL) },
                0
            );
            assert!(decks.live.wait_for_exit(common::child_boot_budget()));
            assert!(
                journal::find(&journal::lines(&decks.state), "attempt_ended", |line| {
                    line["attempt"] == successor_attempt
                })
                .is_none(),
                "premise: the crashed successor has no end event"
            );
            let next = automatic_daemon(&decks.state, &decks.path, &[]);
            decks.gone.push(std::mem::replace(&mut decks.live, next));
        }
        _ => unreachable!(),
    }
    let list = RefCell::new(Value::Null);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(60)), || {
            *list.borrow_mut() = decks.list();
            matches!(
                list.borrow()["auto_restore"]["phase"].as_str(),
                Some("settled" | "held")
            )
        }),
        "replacement never settled: {}",
        list.borrow()
    );
    let list = list.into_inner();
    let items = list["items"].as_array().unwrap();
    let units: Vec<_> = items.iter().filter(|item| item["id"] == work).collect();
    let offers: Vec<_> = list["auto_restore"]["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["saved_task_held"] == true)
        .collect();
    assert_eq!(
        units.len() + offers.len(),
        1,
        "{mode}: an unsent saved task must have exactly one recovery route (the original unit or Send saved task); list: {list}"
    );
    let starts = decks.starts();
    let successor_attempts: Vec<_> = journal::lines(&decks.state)
        .into_iter()
        .filter(|line| {
            line["kind"] == "attempt_session"
                && starts.iter().any(|started| {
                    started["pane"] != original["pane"] && line["session"] == started["session"]
                })
        })
        .map(|line| string(&line, "attempt"))
        .collect();
    assert!(
        !items.iter().any(
            |item| item["agents"].as_array().unwrap().iter().any(|agent| {
                successor_attempts
                    .iter()
                    .any(|attempt| agent["attempt"] == *attempt)
            })
        ),
        "{mode}: the successor's own item must not be listed beside its saved unit: {list}"
    );
    assert_eq!(
        std::fs::read(&task).unwrap(),
        before,
        "saved task stays unchanged"
    );
    assert!(
        decks.inbox(None).is_empty(),
        "a restart never sends the held task"
    );
    let receiving_agent = if let Some(offer) = offers.first() {
        let agent = string(offer, "successor_agent");
        let sent = decks.person(&["send-saved-task", &agent]);
        exit(&sent, 0);
        let again = decks.person(&["send-saved-task", &agent]);
        assert!(
            !again.status.success(),
            "held task must not replay: {}",
            text(&again)
        );
        agent
    } else {
        let sent = decks.person(&[
            "interrupted",
            "start-over",
            &work,
            "--agent",
            &attempt,
            "--yes",
        ]);
        exit(&sent, 0);
        let again = decks.person(&[
            "interrupted",
            "start-over",
            &work,
            "--agent",
            &attempt,
            "--yes",
        ]);
        assert!(
            !again.status.success(),
            "unit task must not replay: {}",
            text(&again)
        );
        let records = common::agent_records_on(&decks.live.attach_socket);
        assert_eq!(
            records.len(),
            1,
            "one agent receives the recovered task: {records:?}"
        );
        records[0].id.clone()
    };
    let messages = decks.inbox(None);
    assert_eq!(
        messages.len(),
        1,
        "one delivery across every successor: {messages:?}"
    );
    assert_eq!(messages[0]["bind_agent"], receiving_agent);
    let pane = string(&messages[0]["recipient"], "pane_id");
    let receiving = decks.wait_start(&pane);
    decks.assert_first_message(&receiving, "saved task", TASK);
    decks.assert_gone_from_list(&work);
}

/// Scenario: An automatic resume reports a different conversation. The blank process is stopped and no fresh fallback starts; both CLI list and show explain that the agent did not come back and why using the TUI's words, while Start over remains available.
#[spec("journal/restore/105")]
#[test]
fn journal_restore_105_a_failed_resume_does_not_start_over_automatically() {
    let mut decks = Decks::start();
    let original = decks.start_pane("automatic-051");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    std::fs::write(decks.root.join("wrong-session"), "").unwrap();
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        2,
        "failed resume has no fresh fallback"
    );
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    let item = decks.item_for(&attempt);
    assert_eq!(
        item["agents"][0]["restore"],
        json!({"kind":"start_over", "reason":"not-resumed"}),
        "{item}"
    );
    assert!(decks.inbox(None).is_empty());
    let list: dot_agent_deck::interrupted_work::InterruptedList =
        serde_json::from_value(decks.list()).unwrap();
    let expected =
        dot_agent_deck::interrupted_work::auto_outcome_detail(list.auto_restore.as_ref(), &attempt)
            .expect("failed resume has an outcome explanation");
    let notice =
        dot_agent_deck::interrupted_work::auto_restore_notice(list.auto_restore.as_ref().unwrap())
            .unwrap();
    let listed = decks.person(&["interrupted", "list", "--no-git"]);
    let shown = decks.person(&["interrupted", "show", &string(&item, "id")]);
    exit(&listed, 0);
    exit(&shown, 0);
    assert!(
        text(&listed).contains(&notice) && text(&shown).contains(&expected),
        "CLI must explain a failed automatic restore with the TUI's words; list missing notice={}; show missing detail={}; expected notice: {notice}; expected detail: {expected}; list:\n{}\nshow:\n{}",
        !text(&listed).contains(&notice),
        !text(&shown).contains(&expected),
        text(&listed),
        text(&shown)
    );
}

/// Scenario: Two agents in the same folder have separate conversations when their daemon stops. Its replacement brings both back without treating the first successor as unrelated newer work.
#[spec("journal/restore/106")]
#[test]
fn journal_restore_106_siblings_in_one_folder_both_come_back() {
    let mut decks = Decks::start();
    let a = decks.start_pane("automatic-a-052");
    let b = decks.start_pane("automatic-b-052");
    assert_ne!(a["session"], b["session"]);
    decks.restart_auto(&[]);
    for original in [&a, &b] {
        let resumed = decks.auto_successor(original);
        decks.assert_first_message(&resumed, "restart note", ONLY_NOTE);
    }
    decks.auto_status("settled");
    assert_eq!(decks.starts().len(), 4);
    assert_eq!(common::agent_records_on(&decks.live.attach_socket).len(), 2);
    assert!(decks.list()["items"].as_array().unwrap().is_empty());
}

/// Scenario: While automatic restore waits for a slow agent's SessionStart, an older client tries to start the same command in the same folder and an unrelated shell elsewhere. The duplicate is refused with the restart sentence, the shell starts, and the original conversation returns once.
#[spec("journal/restore/107")]
#[test]
fn journal_restore_107_pending_restore_refuses_a_matching_client_spawn() {
    let mut decks = Decks::start();
    let original = decks.start_pane("automatic-053");
    std::fs::write(decks.root.join("slow-start"), "5").unwrap();
    decks.restart_auto(&[]);
    decks.auto_status("running");
    let duplicate = inbox::attach(
        &decks.live,
        json!({"op":"start-agent",
        "command":decks.command(), "cwd":decks.repo, "display_name":"duplicate-053",
        "agent_type":"claude_code", "rows":40,"cols":140}),
    );
    assert_eq!(duplicate["ok"], false, "{duplicate}");
    assert!(
        duplicate
            .to_string()
            .contains("The deck is bringing this agent back after its restart."),
        "{duplicate}"
    );
    let unrelated = inbox::attach(
        &decks.live,
        json!({"op":"start-agent",
        "command":"exec cat", "cwd":decks.folder("unrelated-053"),
        "display_name":"unrelated-053", "rows":40,"cols":140}),
    );
    assert_eq!(unrelated["ok"], true, "{unrelated}");
    decks.auto_successor(&original);
    decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        2,
        "client must not duplicate the restored agent"
    );
    assert_eq!(common::agent_records_on(&decks.live.attach_socket).len(), 2);
}

/// Scenario: Adopt a journal with two dead runs, the newest containing an agent, a shell and an unknown command. Automatic restore brings back the newest supported agent and leaves the older conversation, shell and unknown command listed.
#[spec("journal/restore/108")]
#[test]
fn journal_restore_108_first_adoption_selects_the_newest_run_and_supported_agents() {
    let mut decks = Decks::start();
    let old = decks.start_pane("older-054");
    decks.restart();
    let latest = decks.start_pane_with("newest-054", &decks.folder("newest-054"), &decks.command());
    for (name, agent_type) in [("shell-054", Value::Null), ("unknown-054", json!("custom"))] {
        let reply = inbox::attach(
            &decks.live,
            json!({"op":"start-agent", "command":"exec cat",
            "cwd":decks.folder(name), "display_name":name, "agent_type":agent_type,
            "rows":40, "cols":140}),
        );
        assert_eq!(reply["ok"], true, "{reply}");
    }
    // Stop first: a graceful shutdown in the new build writes a run marker.
    // Remove that too to model adoption from a build predating the store.
    assert_eq!(
        unsafe { libc::kill(decks.live.pid() as libc::pid_t, libc::SIGTERM) },
        0
    );
    assert!(decks.live.wait_for_exit(common::child_boot_budget()));
    let store = decks.state.join("auto-restore");
    if store.exists() {
        std::fs::remove_dir_all(&store).unwrap();
    }
    let next = automatic_daemon(&decks.state, &decks.path, &[]);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let restored = decks.auto_successor(&latest);
    decks.auto_status("settled");
    assert_eq!(decks.starts().len(), 3, "one new supported conversation");
    assert_ne!(restored["session"], old["session"]);
    let records = common::agent_records_on(&decks.live.attach_socket);
    assert_eq!(records.len(), 1);
    let list = decks.list();
    for name in ["older-054", "shell-054", "unknown-054"] {
        assert!(
            list.to_string().contains(name),
            "{name} remains listed: {list}"
        );
    }
}

/// Scenario: With the environment opt-out set, restart a daemon that ran a resumable agent. Nothing starts and the interrupted list explains that automatic restore is off.
#[spec("journal/restore/109")]
#[test]
fn journal_restore_109_environment_opt_out_leaves_the_agent_listed() {
    let mut decks = Decks::start();
    let original = decks.start_pane("automatic-off-055");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart();
    decks.auto_status("off");
    assert_eq!(decks.starts().len(), 1);
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    assert_eq!(decks.item_for(&attempt)["name"], "automatic-off-055");
    assert!(
        decks.list().to_string().contains("auto-off"),
        "{}",
        decks.list()
    );
}

/// Scenario: Start an agent under one simulated boot and restart its sandbox daemon under a different boot. The conversation remains interrupted rather than returning automatically after the computer restarted.
#[spec("journal/restore/110")]
#[test]
fn journal_restore_110_another_boot_leaves_the_agent_interrupted() {
    let mut decks = Decks::start();
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_BOOT_ID", "boot-before-056")]);
    let original = decks.start_pane("automatic-056");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_BOOT_ID", "boot-after-056")]);
    decks.auto_status("settled");
    assert_eq!(decks.starts().len(), 1);
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    assert_eq!(decks.item_for(&attempt)["name"], "automatic-056");
    assert!(
        decks.list().to_string().contains("computer restarted"),
        "{}",
        decks.list()
    );
}

/// The sandbox deck restarted after a reboot, with agent `name` left in
/// Interrupted work and named by the restart notice as not brought back.
/// Answers the interrupted attempt.
fn rebooted_with_one_left(decks: &mut Decks, name: &str) -> (Value, String) {
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_BOOT_ID", "boot-before-2862")]);
    let original = decks.start_pane(name);
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_BOOT_ID", "boot-after-2862")]);
    let status = decks.auto_status("settled");
    assert!(
        notice_of(&status)
            .is_some_and(|notice| notice.contains(&format!("Not brought back: {name}"))),
        "premise: the notice names the agent the reboot left: {status}"
    );
    (original, attempt)
}

fn notice_of(status: &Value) -> Option<String> {
    dot_agent_deck::interrupted_work::auto_restore_notice(
        &serde_json::from_value(status.clone()).unwrap(),
    )
}

fn notice_tui(decks: &Decks) -> common::TuiDeck {
    let snapshot = decks.root.join("notice-session.toml");
    let tui = saved_team_tui(decks, &snapshot);
    // The row of the same list the notice is built from: once it is drawn,
    // the TUI has read the list.
    tui.wait_for_in_grid("interrupted item");
    tui
}

/// Scenario: Reboot under a sandbox deck so one agent is left in Interrupted work, start the TUI and close the restart notice with `c`, then quit the TUI and start it again against the same daemon: the notice stays closed while the interrupted row is still there. Restart the daemon after another reboot, and the new restart raises its own notice.
#[spec("journal/restore/290")]
#[test]
fn journal_restore_290_a_closed_restart_notice_stays_closed_when_the_tui_starts_again() {
    const NOTICE: &str = "The deck restarted.";
    let mut decks = Decks::start();
    rebooted_with_one_left(&mut decks, "left-290");

    let mut first = notice_tui(&decks);
    first.wait_for_in_grid(NOTICE);
    detach_saved_team(&mut first);
    // Control: a notice nobody closed comes back with the next TUI.
    let mut second = notice_tui(&decks);
    second.wait_for_in_grid(NOTICE);
    second.send_keys(b"c");
    second.wait_for_absence(NOTICE);
    detach_saved_team(&mut second);

    let mut third = notice_tui(&decks);
    assert!(
        !third
            .wait_for_grid_predicate_within(common::load_scaled(Duration::from_secs(3)), |grid| {
                grid.contains(NOTICE)
            }),
        "a closed notice must stay closed for that restart:\n{}",
        third.snapshot_grid()
    );
    detach_saved_team(&mut third);

    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_BOOT_ID", "boot-later-2862")]);
    decks.start_pane("later-290");
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_BOOT_ID", "boot-latest-2862")]);
    decks.auto_status("settled");
    let fourth = notice_tui(&decks);
    fourth.wait_for_in_grid(NOTICE);
}

/// Scenario: Reboot under a sandbox deck so two agents are left in Interrupted work and named as not brought back, then restore one by hand. The daemon's next listing and `interrupted list` no longer say that agent was not brought back, and still say it of the other; dismissing the other's item leaves no such sentence.
#[spec("journal/restore/291")]
#[test]
fn journal_restore_291_an_agent_restored_by_hand_is_no_longer_listed_as_not_brought_back() {
    let mut decks = Decks::start();
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_BOOT_ID", "boot-before-2862")]);
    let back = decks.start_pane("back-291");
    let back_attempt = string(&decks.attempt(&string(&back, "agent")), "attempt");
    let left = decks.start_pane("left-291");
    let left_attempt = string(&decks.attempt(&string(&left, "agent")), "attempt");
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_BOOT_ID", "boot-after-2862")]);
    let said = notice_of(&decks.auto_status("settled")).expect("a notice");
    assert!(
        said.contains("Not brought back") && said.contains("back-291") && said.contains("left-291"),
        "premise: both are named: {said}"
    );

    decks.restore_member(&back, &back_attempt);
    let said = notice_of(&decks.list()["auto_restore"]).expect("the other is still left");
    assert!(
        !said.contains("back-291"),
        "an agent restored by hand is running, so nothing may call it not brought back: {said}"
    );
    assert!(said.contains("Not brought back: left-291"), "{said}");
    let listed = decks.person(&["interrupted", "list", "--no-git"]);
    exit(&listed, 0);
    assert!(
        text(&listed).contains(&said),
        "the CLI prints the same words: {}",
        text(&listed)
    );

    let item = string(&decks.item_for(&left_attempt), "id");
    exit(&decks.person(&["interrupted", "dismiss", &item]), 0);
    assert_eq!(
        notice_of(&decks.list()["auto_restore"]),
        None,
        "with nothing left to say, there is no notice"
    );
}

/// Scenario: Restart the TUI with a saved workspace containing a known Claude conversation and a shell, after its sandbox daemon has stopped. Without pressing a key, the TUI starts its daemon, shows both named panes exactly once, and says the agent is back with its conversation.
#[spec("journal/restore/112")]
#[test]
fn journal_restore_112_tui_start_restores_the_conversation_and_saved_shell_without_input() {
    let mut decks = Decks::start();
    let original = decks.start_pane("automatic-tui-058");
    let snapshot = decks.root.join("saved-workspace-058.toml");
    let session: dot_agent_deck::config::SavedSession = serde_json::from_value(json!({"panes":[
        {"dir":decks.repo,"name":"automatic-tui-058","command":decks.command()},
        {"dir":decks.folder("shell-058"),"name":"saved-shell-058","command":"exec cat"}
    ]}))
    .unwrap();
    std::fs::write(&snapshot, toml::to_string(&session).unwrap()).unwrap();
    // SAFETY: exact pid of the sandbox daemon this test started.
    assert_eq!(
        unsafe { libc::kill(decks.live.pid() as libc::pid_t, libc::SIGTERM) },
        0
    );
    assert!(decks.live.wait_for_exit(common::child_boot_budget()));
    let _replacement = restarted_daemon::RestartedDaemon::at(&decks.live);
    let attached = common::TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            decks.live.attach_socket.to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            decks.live.hook_socket.to_string_lossy(),
        )
        .with_env("DOT_AGENT_DECK_STATE_DIR", decks.state.to_string_lossy())
        .with_env("DOT_AGENT_DECK_SESSION", snapshot.to_string_lossy())
        .with_env("PATH", &decks.path)
        .without_agent_credentials()
        .launch_with_fixture("minimal");
    assert!(
        attached.wait_for_grid_predicate_within(
            common::load_scaled(Duration::from_secs(60)),
            |grid| {
                common::label_in_box_top_border(grid, "automatic-tui-058")
                    && common::label_in_box_top_border(grid, "saved-shell-058")
                    && grid.contains("Back with their conversations")
            }
        ),
        "both panes and the restore notice must appear without input:\n{}",
        attached.snapshot_grid()
    );
    let resumed = decks.auto_successor(&original);
    assert_eq!(resumed["session"], original["session"]);
    assert_eq!(
        decks.starts().len(),
        2,
        "snapshot must not start a blank duplicate"
    );
    let records = common::agent_records_on(&decks.live.attach_socket);
    assert_eq!(
        records.len(),
        2,
        "one restored conversation and one saved shell: {records:?}"
    );
    assert_eq!(
        records
            .iter()
            .filter(|r| r.display_name.as_deref() == Some("automatic-tui-058"))
            .count(),
        1
    );
}

/// Scenario: Ask a live daemon what a restart would stop and run the installed binary's local forecast without restarting. Both answers say the synthetic Claude returns with its conversation and the shell does not. A persisted fence, then a second agent sharing the conversation, each changes that conversation's forecast to no return and refuses an unforced Stop while leaving the agents running.
#[spec("journal/restore/113")]
#[test]
fn journal_restore_113_restart_stop_set_and_local_forecast_agree() {
    let mut decks = Decks::start();
    decks.restart_auto(&[]);
    let original = decks.start_pane("forecast-059");
    let shell = inbox::attach(
        &decks.live,
        json!({"op":"start-agent", "command":"exec cat",
        "cwd":decks.folder("forecast-shell-059"), "display_name":"forecast-shell-059",
        "rows":40,"cols":140}),
    );
    assert_eq!(shell["ok"], true, "{shell}");
    let reply = inbox::attach(
        &decks.live,
        json!({"op":"restart-daemon", "successor":"client-spawns"}),
    );
    assert_eq!(reply["restart"]["outcome"], "needs-confirmation", "{reply}");
    let forecast = decks.person(&["daemon", "forecast", "--json"]);
    exit(&forecast, 0);
    let forecast: Value = serde_json::from_slice(&forecast.stdout).unwrap();
    let stopped = reply["restart"]["at_stake"]["agents"].as_array().unwrap();
    for (id, kind) in [
        (string(&original, "agent"), "conversation"),
        (string(&shell, "id"), "none"),
    ] {
        let wire = stopped.iter().find(|a| a["id"] == id).unwrap();
        assert_eq!(wire["comes_back"]["kind"], kind, "{reply}");
        let local = forecast["agents"]
            .as_array()
            .expect("forecast agents")
            .iter()
            .find(|a| a["id"] == id)
            .unwrap();
        assert_eq!(
            local["comes_back"], wire["comes_back"],
            "forecast: {forecast}; restart: {reply}"
        );
    }
    assert!(
        decks.live.is_alive_public(),
        "forecast does not stop the daemon"
    );

    // Model a surviving restore's durable fence, independent of the live
    // attempt. Its known live process keeps the fenced conversation in use.
    let claims = decks.state.join("restore-claims");
    std::fs::create_dir_all(&claims).unwrap();
    std::fs::set_permissions(&claims, std::fs::Permissions::from_mode(0o700)).unwrap();
    let marker = claims.join("fence-forecast-control.json");
    let pid = original["pid"].as_u64().unwrap() as u32;
    std::fs::write(
        &marker,
        serde_json::to_vec(&json!({
            "from":"forecast-survivor/1", "to":"forecast-survivor/2",
            "pid":pid,
            "pid_start":dot_agent_deck::platform::proc::process_start_of(pid).unwrap(),
            "sessions":[SESSION], "unknown":false, "kind":"claude_code"
        }))
        .unwrap(),
    )
    .unwrap();
    assert_session_in_use_forecast(&decks, &[string(&original, "agent")]);
    std::fs::remove_file(marker).unwrap();
    let control = decks.person(&["daemon", "forecast", "--json"]);
    exit(&control, 0);
    let control: Value = serde_json::from_slice(&control.stdout).unwrap();
    assert_eq!(
        control["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == original["agent"])
            .unwrap()["comes_back"]["kind"],
        "conversation",
        "removing the fence restores the safe forecast: {control}"
    );
    std::fs::write(decks.root.join("fixed-session"), "").unwrap();
    let shared = decks.start_pane_with(
        "forecast-shared",
        &decks.folder("forecast-shared"),
        &decks.command(),
    );
    assert_eq!(
        shared["session"], original["session"],
        "shared conversation premise"
    );
    assert_session_in_use_forecast(
        &decks,
        &[string(&original, "agent"), string(&shared, "agent")],
    );
}

fn assert_session_in_use_forecast(decks: &Decks, ids: &[String]) {
    let out = decks.person(&["daemon", "forecast", "--json"]);
    exit(&out, 0);
    let forecast: Value = serde_json::from_slice(&out.stdout).unwrap();
    let restart = inbox::attach(
        &decks.live,
        json!({"op":"restart-daemon", "successor":"client-spawns"}),
    );
    assert_eq!(
        restart["restart"]["outcome"], "needs-confirmation",
        "{restart}"
    );
    for id in ids {
        for agents in [
            &forecast["agents"],
            &restart["restart"]["at_stake"]["agents"],
        ] {
            let agent = agents
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == *id)
                .unwrap();
            assert_eq!(
                agent["comes_back"]["kind"], "none",
                "fenced or shared conversation must forecast no return: {agent}"
            );
            assert_eq!(agent["comes_back"]["reason"], "session-in-use", "{agent}");
        }
    }
    let stop = inbox::attach(&decks.live, json!({"op":"stop-daemon", "force":false}));
    assert_eq!(stop["ok"], false, "unforced Stop must refuse: {stop}");
    let running = common::agent_records_on(&decks.live.attach_socket);
    assert!(
        ids.iter().all(|id| running.iter().any(|a| a.id == *id)),
        "refused Stop leaves the forecast agents running"
    );
}

/// Scenario: Make a live resumable agent's saved folder writable by other accounts, then ask for its forecast and an unforced Stop. The forecast says it will not come back because the folder is unsafe, and Stop refuses while leaving the agent running.
#[spec("journal/restore/113")]
#[test]
fn journal_restore_113_an_unsafe_folder_refuses_stop_and_forecasts_no_return() {
    folder_refuses_stop(false);
}

/// Scenario: Delete a live resumable agent's saved folder, then ask for its forecast and an unforced Stop. The forecast says it will not come back because the folder is missing, and Stop refuses while leaving the agent running.
#[spec("journal/restore/113")]
#[test]
fn journal_restore_113_a_missing_folder_refuses_stop_and_forecasts_no_return() {
    folder_refuses_stop(true);
}

fn folder_refuses_stop(missing: bool) {
    let mut decks = Decks::start();
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let folder = decks.folder("forecast-folder-safety");
    let original = decks.start_pane_with("folder-safety", &folder, &decks.command());
    let forecast = || {
        let out = decks.person(&["daemon", "forecast", "--json"]);
        exit(&out, 0);
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let safe = forecast();
    assert_eq!(
        safe["agents"][0]["comes_back"]["kind"], "conversation",
        "safe folder control: {safe}"
    );
    if missing {
        std::fs::remove_dir_all(&folder).unwrap();
    } else {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o777)).unwrap();
    }
    let forecast = forecast();
    let stop = inbox::attach(&decks.live, json!({"op":"stop-daemon", "force":false}));
    assert!(
        forecast["agents"][0]["comes_back"]["kind"] == "none" && stop["ok"] == false,
        "a saved folder that is {} must forecast no return and refuse unforced Stop; forecast: {forecast}; stop: {stop}",
        if missing { "missing" } else { "unsafe" }
    );
    let reason = if missing {
        "folder-missing"
    } else {
        "folder-unsafe"
    };
    assert_eq!(
        forecast["agents"][0]["comes_back"]["reason"], reason,
        "{forecast}"
    );
    assert!(
        decks.live.is_alive_public(),
        "refused Stop leaves the daemon running"
    );
    assert!(
        common::agent_records_on(&decks.live.attach_socket)
            .iter()
            .any(|a| a.id == original["agent"])
    );
}

/// Edit exactly the launch record belonging to an existing fixture attempt.
fn edit_launch(decks: &Decks, attempt: &str, edit: impl Fn(&mut Value)) {
    let mut changed = 0;
    for path in launch_record_paths(&decks.state) {
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        if record["attempt"] == attempt {
            edit(&mut record);
            std::fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
            changed += 1;
        }
    }
    assert_eq!(changed, 1, "fixture edits one launch record");
}

/// Committed launch records, excluding the writer's `.pending-*.json` files.
fn launch_record_paths(state: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(state.join("launch-records"))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && name.ends_with(".json")
        })
        .map(|entry| entry.path())
        .collect()
}

fn cannot_resume(decks: &Decks, attempt: &str) -> String {
    let _stand_in = dot_agent_deck::agent_registry::without_resume_for_test::stand_in(
        dot_agent_deck::event::AgentType::Pi,
    );
    let spec = dot_agent_deck::agent_registry::spec(&dot_agent_deck::event::AgentType::Pi);
    assert!(
        spec.resume.is_none() && spec.fresh_start.is_some(),
        "the non-resumable fixture requires a fresh start and no ResumeSpec"
    );
    // Keep the successful control bare, with the same synthetic script
    // and Claude hook ingress; explicit task cases add a positional argument.
    std::fs::copy(decks.bin.join("claude"), decks.bin.join("pi")).unwrap();
    let command = common::capability_export_command("exec pi");
    edit_launch(decks, attempt, |record| {
        record["agent_type"] = json!("pi");
        record["command"] = json!(command);
    });
    command
}

/// A real TUI attached to this test's daemon, replaying one agent and a shell.
fn snapshot_tui(decks: &Decks, name: &str, command: &str) -> common::TuiDeck {
    snapshot_tui_with_agents(
        decks,
        name,
        vec![json!({"dir":decks.repo,"name":name,"command":command})],
    )
}

fn snapshot_tui_with_agents(decks: &Decks, name: &str, mut panes: Vec<Value>) -> common::TuiDeck {
    let snapshot = decks.root.join(format!("saved-{name}.toml"));
    panes.push(json!({"dir":decks.folder("saved-shell-batch2"),"name":"saved-shell-batch2","command":"exec cat"}));
    let session: dot_agent_deck::config::SavedSession =
        serde_json::from_value(json!({"panes":panes})).unwrap();
    std::fs::write(&snapshot, toml::to_string(&session).unwrap()).unwrap();
    common::TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            decks.live.attach_socket.to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            decks.live.hook_socket.to_string_lossy(),
        )
        .with_env("DOT_AGENT_DECK_STATE_DIR", decks.state.to_string_lossy())
        .with_env("DOT_AGENT_DECK_SESSION", snapshot.to_string_lossy())
        .with_env("PATH", &decks.path)
        .without_agent_credentials()
        .launch_with_fixture("minimal")
}

fn saved_shell_visible(tui: &common::TuiDeck) {
    assert!(
        tui.wait_for_grid_predicate_within(common::load_scaled(Duration::from_secs(30)), |grid| {
            common::label_in_box_top_border(grid, "saved-shell-batch2")
        }),
        "the saved shell must appear after attaching:\n{}",
        tui.snapshot_grid()
    );
}

/// Model the first run after upgrading from a build with no automatic-run store.
fn forget_run_store(decks: &Decks) {
    let store = decks.state.join("auto-restore");
    if store.exists() {
        std::fs::remove_dir_all(store).unwrap();
    }
}

fn start_after_stop(decks: &mut Decks, extra: &[(&str, &str)]) {
    let next = automatic_daemon(&decks.state, &decks.path, extra);
    decks.gone.push(std::mem::replace(&mut decks.live, next));
}

/// Scenario: Forecast a running agent launched with a positional task and ask to stop its daemon without force: the forecast says it will not return because of the command prompt, and Stop refuses and names it. After a restart, automatic restore leaves it interrupted without replaying the task; a person's manual Restore still executes the unchanged command.
#[spec("journal/restore/115")]
#[test]
fn journal_restore_115_automatic_restore_does_not_replay_a_command_prompt() {
    prompt_is_manual(false);
}

/// Scenario: Restart an agent launched through a script that adds a task only to the real agent argv. The automatic shim refuses before the synthetic agent executes, while manual Restore keeps the original script and arguments.
#[spec("journal/restore/116")]
#[test]
fn journal_restore_116_automatic_restore_checks_the_real_argv_for_a_prompt() {
    prompt_is_manual(true);
}

fn prompt_is_manual(wrapper: bool) {
    let mut decks = Decks::start();
    if !wrapper {
        decks.restart_auto(&[]);
        decks.auto_status("settled");
    }
    let prompt = "RESTORE-PROMPT-MUST-WAIT-061";
    let command = if wrapper {
        let script = decks.repo.join("launch-with-task.sh");
        std::fs::write(
            &script,
            format!("#!/bin/sh\nexec claude --model restore-synthetic '{prompt}'\n"),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        common::capability_export_command("exec ./launch-with-task.sh")
    } else {
        format!("{} '{prompt}'", decks.command())
    };
    let original = decks.start_pane_with("prompt-waits-061", &decks.repo, &command);
    assert!(
        original["argv"]
            .as_array()
            .unwrap()
            .contains(&json!(prompt)),
        "fixture receives original prompt: {original}"
    );
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    if !wrapper {
        let forecast = decks.person(&["daemon", "forecast", "--json"]);
        exit(&forecast, 0);
        let forecast: Value = serde_json::from_slice(&forecast.stdout).unwrap();
        let agent = forecast["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["id"] == original["agent"])
            .expect("the running agent is forecast");
        let stopped = decks.person(&["daemon", "stop"]);
        assert_eq!(
            agent["comes_back"],
            json!({"kind":"none", "reason":"command-prompt"}),
            "a command prompt cannot forecast a conversation restore: {forecast}; Stop: {}",
            text(&stopped)
        );
        assert!(
            !stopped.status.success() && text(&stopped).contains("prompt-waits-061"),
            "unforced Stop must refuse and name the prompt-bearing agent: {}",
            text(&stopped)
        );
        assert!(
            decks.live.is_alive_public(),
            "refused Stop keeps the daemon up"
        );
    }
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        1,
        "automatic restore must not execute the command prompt: {status}"
    );
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    let item = decks.item_for(&attempt);
    assert!(
        status.to_string().contains("command-prompt"),
        "the refusal explains why: {status}"
    );
    edit_launch(&decks, &attempt, |record| {
        assert_eq!(
            record["command"], command,
            "never rewrite the launch command"
        )
    });
    let reply = final_reply(&decks, restore_request(&string(&item, "id"), &attempt));
    assert_eq!(
        restored_count(&reply),
        1,
        "manual Restore is still allowed: {reply}"
    );
    let successor = decks.auto_successor(&original);
    assert!(
        successor["argv"]
            .as_array()
            .unwrap()
            .contains(&json!(prompt)),
        "manual Restore retains the prompt: {successor}"
    );
}

/// Scenario: A synthetic agent the deck cannot resume, launched with a bare command, starts over once, then its daemon crashes inside the guard window. Attaching a TUI with its saved pane starts the saved shell but never restarts that held agent; after its launch evidence is removed, a snapshot-originated StartAgent modeling the TUI's failed deferral read is also refused and points at Interrupted work.
#[spec("journal/restore/117")]
#[test]
fn journal_restore_117_tui_snapshot_does_not_restart_a_held_agent() {
    let mut decks = Decks::start();
    let original = decks.start_pane("held-snapshot-063");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    let command = cannot_resume(&decks, &attempt);
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_AUTO_RESTORE_STABLE_SECS", "600")]);
    decks.auto_status("settled");
    assert_eq!(decks.starts().len(), 2, "premise: started over once");
    decks.crash_auto(&[]);
    decks.auto_status("held");
    let tui = snapshot_tui(&decks, "held-snapshot-063", &command);
    saved_shell_visible(&tui);
    assert_eq!(
        decks.starts().len(),
        2,
        "the snapshot must respect the crash-loop hold:\n{}",
        tui.snapshot_grid()
    );
    assert_eq!(
        common::agent_records_on(&decks.live.attach_socket).len(),
        1,
        "only the saved shell runs"
    );
    assert!(!decks.list()["items"].as_array().unwrap().is_empty());
    // A client unable to join the saved pane to its interrupted attempt
    // still sends this same public request; the daemon is the backstop.
    let mut removed = 0;
    for path in launch_record_paths(&decks.state) {
        let record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        if record["command"] == command && record["cwd"] == json!(decks.repo) {
            std::fs::remove_file(path).unwrap();
            removed += 1;
        }
    }
    assert!(
        removed > 0,
        "fixture removes the held agent's launch evidence"
    );
    let reply = inbox::attach(
        &decks.live,
        json!({"op":"start-agent", "command":command, "cwd":decks.repo,
            "display_name":"held-snapshot-replay-117", "agent_type":"pi",
            "rows":40, "cols":140, "from_snapshot":true,
            "env":[["DOT_AGENT_DECK_PANE_ID", "held-snapshot-replay-117"]]}),
    );
    assert_eq!(
        reply["ok"], false,
        "the daemon must refuse snapshot replay of a held agent: {reply}"
    );
    assert!(
        reply
            .to_string()
            .to_lowercase()
            .contains("interrupted work"),
        "the refusal points at Interrupted work: {reply}"
    );
    assert_eq!(
        decks.starts().len(),
        2,
        "held snapshot replay starts nothing"
    );
}

/// Scenario: Automatic resume fails its conversation check, leaving Start over offered, and its daemon restarts again. A TUI then attaches with the old workspace; the saved shell returns but the failed agent stays interrupted until a person acts.
#[spec("journal/restore/118")]
#[test]
fn journal_restore_118_tui_snapshot_does_not_start_over_a_failed_resume() {
    let mut decks = Decks::start();
    let original = decks.start_pane("failed-snapshot-064");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    std::fs::write(decks.root.join("wrong-session"), "").unwrap();
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    assert_eq!(
        decks.item_for(&attempt)["agents"][0]["restore"]["reason"],
        "not-resumed"
    );
    // This start no longer has the failed attempt in its transient claimed
    // set: the interrupted verdict itself must prevent snapshot replay.
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        2,
        "the daemon does not retry the failure"
    );
    let tui = snapshot_tui(&decks, "failed-snapshot-064", &decks.command());
    saved_shell_visible(&tui);
    assert_eq!(
        decks.starts().len(),
        2,
        "snapshot must not turn a failed resume into a blank launch:\n{}",
        tui.snapshot_grid()
    );
    assert_eq!(common::agent_records_on(&decks.live.attach_socket).len(), 1);
    decks.item_for(&attempt);
}

/// Scenario: A non-resumable synthetic agent with a bare command belongs to an older run excluded at first adoption, while the newest conversation returns and an agent without a launch record is left out with a reason. The TUI's saved workspace includes both excluded agents and starts its shell, leaving both agents listed even when the missing record prevents joining the saved pane to its interrupted item.
#[spec("journal/restore/119")]
#[test]
fn journal_restore_119_tui_snapshot_leaves_a_nonresumable_interrupted_item_alone() {
    let mut decks = Decks::start();
    let original = decks.start_pane("cannot-resume-snapshot-065");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    let command = cannot_resume(&decks, &attempt);
    decks.restart();
    let latest = decks.start_pane_with(
        "newest-snapshot-065",
        &decks.folder("newest-snapshot-065"),
        &decks.command(),
    );
    let missing = decks.start_pane_with(
        "no-launch-snapshot-119",
        &decks.folder("no-launch-snapshot-119"),
        &decks.command(),
    );
    let missing_attempt = string(&decks.attempt(&string(&missing, "agent")), "attempt");
    decks.stop_live();
    let mut removed = 0;
    for path in launch_record_paths(&decks.state) {
        let record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        if record["attempt"] == missing_attempt {
            std::fs::remove_file(path).unwrap();
            removed += 1;
        }
    }
    assert_eq!(removed, 1, "fixture removes exactly one launch record");
    forget_run_store(&decks);
    start_after_stop(&mut decks, &[]);
    decks.auto_successor(&latest);
    let status = decks.auto_status("settled");
    assert!(
        status["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|outcome| {
                outcome["attempt"] == missing_attempt
                    && outcome["outcome"] == "not_restored"
                    && outcome["reason"] == "no-launch-record"
                    && outcome["message"] == "The deck has no record of how the agent was started."
            }),
        "planning must name the agent it left out and explain why: {status}"
    );
    decks.item_for(&missing_attempt);
    assert_eq!(
        decks.item_for(&attempt)["agents"][0]["restore"]["reason"],
        "agent-cannot-resume"
    );
    let tui = snapshot_tui_with_agents(
        &decks,
        "cannot-resume-snapshot-065",
        vec![
            json!({"dir":decks.repo,"name":"cannot-resume-snapshot-065","command":command}),
            json!({"dir":missing["cwd"],"name":"no-launch-snapshot-119","command":decks.command()}),
        ],
    );
    saved_shell_visible(&tui);
    assert_eq!(
        decks.starts().len(),
        4,
        "snapshot must leave both the non-resumable and missing-record agents interrupted:\n{}",
        tui.snapshot_grid()
    );
    assert_eq!(common::agent_records_on(&decks.live.attach_socket).len(), 2);
    decks.item_for(&attempt);
    decks.item_for(&missing_attempt);
}

/// Scenario: Attach the TUI while an automatically restored agent is visible but its SessionStart confirmation is delayed. The saved shell still appears, the original conversation settles, and the snapshot never duplicates its agent.
#[spec("journal/restore/120")]
#[test]
fn journal_restore_120_attaching_during_confirmation_keeps_the_saved_shell() {
    let mut decks = Decks::start();
    let original = decks.start_pane("confirming-snapshot-066");
    std::fs::write(decks.root.join("hold-start"), "").unwrap();
    decks.restart_auto(&[]);
    decks.auto_status("running");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !common::agent_records_on(&decks.live.attach_socket).is_empty()
        }),
        "premise: successor published before confirmation"
    );
    let tui = snapshot_tui(&decks, "confirming-snapshot-066", &decks.command());
    assert!(
        tui.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| {
            common::label_in_box_top_border(grid, "confirming-snapshot-066")
        }),
        "premise: the TUI hydrated the unconfirmed successor:\n{}",
        tui.snapshot_grid()
    );
    assert_eq!(
        decks.list()["auto_restore"]["phase"],
        "running",
        "premise: attach happened during confirmation"
    );
    std::fs::remove_file(decks.root.join("hold-start")).unwrap();
    saved_shell_visible(&tui);
    decks.auto_successor(&original);
    decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        2,
        "one automatic successor only:\n{}",
        tui.snapshot_grid()
    );
    assert_eq!(common::agent_records_on(&decks.live.attach_socket).len(), 2);
}

/// Scenario: Delay automatic planning past its old ten-second admission wait, then send a matching pane start. The daemon refuses it while planning remains unresolved and eventually restores exactly one conversation.
#[spec("journal/restore/121")]
#[test]
fn journal_restore_121_unresolved_planning_does_not_admit_a_duplicate() {
    planning_refuses_duplicate(false);
}

/// Scenario: Delay automatic planning and request the interrupted agent's command without a working folder, setting the child's HOME to that saved folder. The matching effective launch is refused with the restart sentence, and only the automatic successor starts.
#[spec("journal/restore/121")]
#[test]
fn journal_restore_121_planning_checks_the_home_folder_when_cwd_is_omitted() {
    planning_refuses_duplicate(true);
}

fn planning_refuses_duplicate(no_cwd: bool) {
    let mut decks = Decks::start();
    let original = decks.start_pane("slow-plan-067");
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_AUTO_RESTORE_PLAN_DELAY_MS", "15000")]);
    decks.auto_status("planning");
    // The ordinary inbox helper has a ten-second read timeout, exactly the
    // admission window under test; this request must be allowed to outlive it.
    let mut request = json!({"op":"start-agent", "command":decks.command(), "cwd":decks.repo, "display_name":"duplicate-plan-067", "agent_type":"claude_code", "rows":40, "cols":140});
    if no_cwd {
        request.as_object_mut().unwrap().remove("cwd");
        request["env"] = json!([
            ["HOME", decks.repo.to_str().unwrap()],
            ["DOT_AGENT_DECK_PANE_ID", "duplicate-plan-067"]
        ]);
    }
    let reply = final_reply(&decks, request);
    if no_cwd && reply["ok"] == true {
        assert!(common::wait_until(common::child_boot_budget(), || decks
            .starts()
            .len()
            == 2));
        let duplicate = decks
            .starts()
            .into_iter()
            .find(|started| started["pane"] != original["pane"])
            .unwrap();
        let duplicate = decks.wait_start(&string(&duplicate, "pane"));
        assert_eq!(
            duplicate["cwd"], original["cwd"],
            "premise: omitted cwd really launches in the interrupted agent's folder"
        );
        eprintln!("accepted matching launch without cwd: {duplicate}");
    }
    assert_eq!(
        reply["ok"], false,
        "a matching effective launch must be refused while planning (no_cwd={no_cwd}): {reply}"
    );
    assert!(
        reply
            .to_string()
            .contains("The deck is bringing this agent back after its restart."),
        "{reply}"
    );
    decks.auto_successor(&original);
    decks.auto_status("settled");
    assert_eq!(decks.starts().len(), 2);
}

/// Scenario: Once automatic restore has settled and its short stability window has elapsed, a delayed snapshot tries to launch the same command. It is refused for the live successor's lifetime, while the same explicit new-pane request without snapshot provenance is accepted.
#[spec("journal/restore/122")]
#[test]
fn journal_restore_122_settled_snapshot_is_refused_but_a_person_can_start_a_new_pane() {
    let mut decks = Decks::start();
    let original = decks.start_pane("settled-snapshot-068");
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_AUTO_RESTORE_STABLE_SECS", "1")]);
    decks.auto_successor(&original);
    decks.auto_status("settled");
    assert!(common::wait_until(common::child_boot_budget(), || {
        stable_file(&decks.state)
    }));
    let mut request = json!({"op":"start-agent", "command":decks.command(), "cwd":decks.repo, "display_name":"late-snapshot-068", "agent_type":"claude_code", "rows":40, "cols":140, "from_snapshot":true});
    let reply = inbox::attach(&decks.live, request.clone());
    assert_eq!(
        reply["ok"], false,
        "a settled restored successor must not be duplicated by a snapshot: {reply}"
    );
    assert!(
        reply
            .to_string()
            .contains("This agent is already back after the deck restarted."),
        "{reply}"
    );
    assert_eq!(decks.starts().len(), 2);
    request.as_object_mut().unwrap().remove("from_snapshot");
    request["display_name"] = json!("deliberate-pane-068");
    request["env"] = json!([["DOT_AGENT_DECK_PANE_ID", "deliberate-pane-068"]]);
    let reply = inbox::attach(&decks.live, request);
    assert_eq!(
        reply["ok"], true,
        "a person can deliberately start the same command after stability: {reply}"
    );
    assert!(common::wait_until(common::child_boot_budget(), || decks
        .starts()
        .len()
        == 3));
}

/// Scenario: Adopt a pre-store journal containing one old interrupted conversation and 257 newer completed runs, then restart once more. The older conversation is excluded at adoption and never becomes eligible on the later start.
#[spec("journal/restore/123")]
#[test]
fn journal_restore_123_adoption_remembers_runs_beyond_the_decided_run_limit() {
    let mut decks = Decks::start();
    let original = decks.start_pane("newest-adoption-069");
    let attempt = decks.attempt(&string(&original, "agent"));
    decks.stop_live();
    forget_run_store(&decks);
    let lines = journal::lines(&decks.state);
    let opened = journal::find(&lines, "opened", |line| line["work"] == attempt["work"]).unwrap();
    let latest_ts = lines
        .iter()
        .filter_map(|v| v["ts_ms"].as_u64())
        .max()
        .unwrap();
    let old_work = string(&attempt, "work");
    let deck = old_work
        .strip_prefix("w-")
        .unwrap()
        .split_once('-')
        .unwrap()
        .0;
    for n in 0..257 {
        let run = format!("adoption-overflow-069-{n:04}");
        let work = format!("w-{deck}-{n:016x}");
        let mut start = opened.clone();
        start["run"] = json!(run);
        start["work"] = json!(work);
        start["seq"] = json!(1);
        start["ts_ms"] = json!(latest_ts + 1 + n);
        let closed = json!({"v":1,"seq":2,"ts_ms":latest_ts + 1 + n,"run":run,"kind":"closed","work":work,"how":"dismissed"});
        std::fs::write(
            journal::dir(&decks.state).join(format!("run-{run}.jsonl")),
            format!("{start}\n{closed}\n"),
        )
        .unwrap();
    }
    start_after_stop(&mut decks, &[]);
    decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        1,
        "first adoption excludes the older conversation"
    );
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    decks.item_for(&string(&attempt, "attempt"));
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        1,
        "later startup must not adopt historical overflow: {status}"
    );
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    decks.item_for(&string(&attempt, "attempt"));
}

/// Scenario: With no automatic-run store from the older build, adopt interrupted work whose journal activity predates this boot. It stays listed with the computer-restarted explanation and nothing launches.
#[spec("journal/restore/124")]
#[test]
fn journal_restore_124_first_adoption_does_not_restore_work_from_before_boot() {
    adoption_boot("4102444800000");
}

/// Scenario: Adopt interrupted work from an older build when the current boot time cannot be read. The unknown comparison holds automatic restore conservatively and lists the work with the same reboot explanation.
#[spec("journal/restore/125")]
#[test]
fn journal_restore_125_first_adoption_holds_when_boot_time_is_unknown() {
    adoption_boot("unknown");
}

fn adoption_boot(boot_time: &str) {
    let mut decks = Decks::start();
    let original = decks.start_pane("adoption-boot-070");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.stop_live();
    forget_run_store(&decks);
    start_after_stop(
        &mut decks,
        &[("DOT_AGENT_DECK_TEST_BOOT_TIME_MS", boot_time)],
    );
    let status = decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        1,
        "adoption must not restore pre-boot or unknown-boot work: {status}"
    );
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    decks.item_for(&attempt);
    assert!(
        decks.list().to_string().contains("computer restarted"),
        "{}",
        decks.list()
    );
}

/// Scenario: An older launch record for a non-resumable synthetic agent has no process identity. Automatic start over leaves it listed with an unknown-process reason instead of creating a potentially concurrent agent; manual Start over remains available.
#[spec("journal/restore/126")]
#[test]
fn journal_restore_126_automatic_start_over_requires_the_old_process_identity() {
    unproven_process(false);
}

/// Scenario: A non-resumable synthetic agent's interrupted record has a pid and start value, but the process probe cannot determine whether that process is gone. Automatic start over refuses with an unknown-process reason and keeps the manual action available.
#[spec("journal/restore/127")]
#[test]
fn journal_restore_127_automatic_start_over_refuses_an_unknown_process_probe() {
    unproven_process(true);
}

fn unproven_process(unknown_probe: bool) {
    let mut decks = Decks::start();
    let original = decks.start_pane("unknown-process-072");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    cannot_resume(&decks, &attempt);
    decks.stop_live();
    edit_launch(&decks, &attempt, |record| {
        if unknown_probe {
            // pid zero is not a process identity: /proc/0 has no start time,
            // and the liveness probe refuses a group-wide kill(0, 0).
            record["pid"] = json!(0);
            record["pid_start"] = json!(0);
        } else {
            record.as_object_mut().unwrap().remove("pid");
            record.as_object_mut().unwrap().remove("pid_start");
        }
    });
    start_after_stop(&mut decks, &[]);
    let status = decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        1,
        "automatic start over needs proof the old process is gone: {status}"
    );
    let item = decks.item_for(&attempt);
    assert!(
        status.to_string().contains("old-process-unknown"),
        "{status}"
    );
    let reply = final_reply(&decks, start_over_request(&string(&item, "id"), &attempt));
    assert!(
        reply["interrupted_start_over"]["started"].is_object(),
        "manual exception stays available: {reply}"
    );
}

/// Scenario: Restart two non-resumable synthetic agents, one with a positional task in its launch command and one with a bare command. Only the bare command starts over, waiting without an inbox message; the task-bearing command stays interrupted with command-prompt and never executes again.
#[spec("journal/restore/130")]
#[test]
fn journal_restore_130_automatic_start_over_does_not_replay_a_command_prompt() {
    let mut decks = Decks::start();
    let prompt = "START-OVER-PROMPT-MUST-WAIT-130";
    let bare = decks.start_pane_with(
        "start-over-bare-130",
        &decks.folder("start-over-bare-130"),
        &decks.command(),
    );
    let tasked = decks.start_pane_with(
        "start-over-tasked-130",
        &decks.folder("start-over-tasked-130"),
        &format!("{} '{prompt}'", decks.command()),
    );
    assert!(tasked["argv"].as_array().unwrap().contains(&json!(prompt)));
    let bare_attempt = string(&decks.attempt(&string(&bare, "agent")), "attempt");
    let tasked_attempt = string(&decks.attempt(&string(&tasked, "agent")), "attempt");
    for (attempt, command) in [
        (&bare_attempt, "exec pi".to_string()),
        (&tasked_attempt, format!("exec pi '{prompt}'")),
    ] {
        cannot_resume(&decks, attempt);
        edit_launch(&decks, attempt, |record| {
            record["command"] = json!(common::capability_export_command(&command));
        });
    }
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    assert!(
        status["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|outcome| {
                outcome["attempt"] == bare_attempt && outcome["outcome"] == "started_over"
            }),
        "control: the bare command still starts over: {status}"
    );
    assert!(
        decks.inbox(None).is_empty(),
        "start over waits for a person"
    );
    assert_eq!(
        decks.starts().len(),
        3,
        "only the bare command may start over; a command carrying a task must not run: {status}"
    );
    assert!(
        status["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|outcome| {
                outcome["attempt"] == tasked_attempt
                    && outcome["outcome"] == "not_restored"
                    && outcome["reason"] == "command-prompt"
            }),
        "the refused start over explains the command prompt: {status}"
    );
    decks.item_for(&tasked_attempt);
    assert_eq!(common::agent_records_on(&decks.live.attach_socket).len(), 1);
}

/// Scenario: Hold a non-resumable synthetic agent's automatic start over after its first eligibility check, remove the old process identity from its launch record, then release it. The fresh check refuses old-process-unknown, keeps the item interrupted and starts nothing.
#[spec("journal/restore/131")]
#[test]
fn journal_restore_131_automatic_start_over_rechecks_the_old_process_identity() {
    let mut decks = Decks::start();
    let original = decks.start_pane("revalidate-identity-131");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    cannot_resume(&decks, &attempt);
    let barrier = decks.root.join("identity-revalidation-barrier");
    std::fs::write(&barrier, "").unwrap();
    decks.restart_auto(&[(
        "DOT_AGENT_DECK_TEST_RESTORE_BARRIER",
        barrier.to_str().unwrap(),
    )]);
    assert!(
        common::wait_until(common::child_boot_budget(), || barrier
            .with_extension("reached")
            .is_file()),
        "automatic start over must reach the barrier after its first identity proof"
    );
    edit_launch(&decks, &attempt, |record| {
        record.as_object_mut().unwrap().remove("pid");
        record.as_object_mut().unwrap().remove("pid_start");
    });
    std::fs::remove_file(&barrier).unwrap();
    let status = decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        1,
        "automatic start over must prove the fresh Target's old process is gone: {status}"
    );
    assert!(
        status.to_string().contains("old-process-unknown"),
        "{status}"
    );
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    decks.item_for(&attempt);
}

/// Scenario: Delay a resumed launch script after the daemon's acknowledgement preflight but before it calls the agent shim, then replace the acknowledgement directory with a regular file. The automatic request must run no agent and leave its original work interrupted when the shim cannot claim its acknowledgement.
#[spec("journal/restore/132")]
#[test]
fn journal_restore_132_an_automatic_resume_with_no_ack_claim_runs_nothing() {
    let mut decks = Decks::start();
    let hold = decks.root.join("hold-before-resume-shim");
    let reached = decks.root.join("before-resume-shim.json");
    let script = decks.repo.join("delayed-resume.py");
    let body = r#"#!/usr/bin/env python3
import json, os, shutil, signal, time
signal.signal(signal.SIGALRM, lambda *_: os._exit(98))
signal.alarm(120)
if os.environ.get('DOT_AGENT_DECK_RESUME_AUTOMATIC') == '1':
    with open(__REACHED__ + '.tmp', 'w') as f:
        json.dump(shutil.which('claude'), f)
    os.replace(__REACHED__ + '.tmp', __REACHED__)
    while os.path.exists(__HOLD__):
        time.sleep(0.05)
os.execvp('claude', ['claude', '--model', 'restore-synthetic'])
"#
    .replace("__REACHED__", &serde_json::to_string(&reached).unwrap())
    .replace("__HOLD__", &serde_json::to_string(&hold).unwrap());
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let command = common::capability_export_command("exec ./delayed-resume.py");
    let original = decks.start_pane_with("no-ack-claim-132", &decks.repo, &command);
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    std::fs::write(&hold, "").unwrap();
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", "4")]);
    assert!(
        common::wait_until(common::child_boot_budget(), || reached.is_file()),
        "the automatic launch must reach its script after acknowledgement preflight"
    );
    let shim: PathBuf = serde_json::from_slice(&std::fs::read(&reached).unwrap()).unwrap();
    assert_ne!(
        shim,
        decks.bin.join("claude"),
        "the request reaches the shim first"
    );
    let acks = dot_agent_deck::telemetry::shim::resume_acks_dir(shim.parent().unwrap())
        .expect("the shim has an acknowledgement directory");
    assert!(
        acks.is_dir(),
        "preflight created the acknowledgement directory"
    );
    let held_acks = acks.with_file_name("resume-acks-before-obstruction");
    std::fs::rename(&acks, &held_acks).unwrap();
    std::fs::write(&acks, "acknowledgement directory unavailable").unwrap();
    std::fs::remove_file(&hold).unwrap();
    let status = decks.auto_status("settled");
    assert_eq!(
        decks.starts().len(),
        1,
        "a shim that cannot claim an automatic request must run nothing: {status}"
    );
    assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
    assert!(
        decks.inbox(None).is_empty(),
        "nothing reaches an unconfirmed agent"
    );
    decks.item_for(&attempt);
}

fn choose_tui_stop(tui: &common::TuiDeck) {
    tui.send_keys(b"\x03");
    tui.wait_for_string("Quit dot-agent-deck?");
    tui.send_keys(b"\x1b[B");
    tui.wait_until_grid("Quit selects Stop", |grid| grid.contains("> Stop"));
    tui.send_keys(b"\r");
    tui.wait_until_grid("Stop confirmation is drawn", |grid| {
        grid.contains("will be terminated")
    });
    tui.send_keys(b"y");
}

/// Scenario: Choose Stop and confirm in a TUI hosting a shell that cannot return with a conversation. The daemon stays running and the TUI shows the daemon's same refusal words, names the affected agent and offers the same explicit force-stop route as desktop.
#[spec("journal/restore/128")]
#[test]
fn journal_restore_128_tui_stop_shows_the_same_refusal_as_desktop() {
    let mut decks = Decks::start();
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let shell = inbox::attach(
        &decks.live,
        json!({"op":"start-agent", "command":"exec cat", "cwd":decks.repo,"display_name":"cannot-return-074","rows":40,"cols":140}),
    );
    assert_eq!(shell["ok"], true, "{shell}");
    let refusal = inbox::attach(&decks.live, json!({"op":"stop-daemon","force":false}));
    assert_eq!(
        refusal["ok"], false,
        "the desktop verb refuses this stop: {refusal}"
    );
    let summary = string(&refusal["stop_refusal"], "summary");
    let tui = restore_tui(&decks, "stop-refusal-074.toml");
    assert!(
        tui.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| grid
            .contains("cannot-return-074")),
        "{}",
        tui.snapshot_grid()
    );
    choose_tui_stop(&tui);
    assert!(
        tui.wait_for_grid_predicate_within(common::load_scaled(Duration::from_secs(10)), |grid| {
            let words: String = grid
                .chars()
                .filter(|c| !c.is_whitespace() && *c != '│')
                .collect();
            let expected: String = summary.chars().filter(|c| !c.is_whitespace()).collect();
            words.contains(&expected)
                && grid.contains("cannot-return-074")
                && grid.contains("will not come back")
                && grid.contains("--force")
        }),
        "Stop must show the shared refusal and explicit stop-anyway route instead of terminating the agent; expected {summary:?}:\n{}",
        tui.snapshot_grid()
    );
    assert!(
        decks.live.is_alive_public(),
        "refusal must leave daemon alive"
    );
    assert!(
        common::agent_records_on(&decks.live.attach_socket)
            .iter()
            .any(|a| a.display_name.as_deref() == Some("cannot-return-074"))
    );
}

/// Scenario: Choose Stop and confirm in a TUI hosting either one resumable agent or a resumable orchestration. The forecast-aware stop succeeds in both cases and both the TUI and its owned daemon exit cleanly.
#[spec("journal/restore/129")]
#[test]
fn journal_restore_129_tui_stop_accepts_agents_that_return_with_their_conversation() {
    for team in [false, true] {
        tui_stop_accepts_resumable_work(team);
    }
}

fn tui_stop_accepts_resumable_work(team: bool) {
    let mut decks = Decks::start();
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    if team {
        decks.start_team(false);
    } else {
        decks.start_pane("comes-back-075");
    }
    let mut tui = restore_tui(&decks, "stop-conversation-075.toml");
    if team {
        let (column, row) = tui.wait_for_in_grid("restore-team");
        tui.click(column, row);
    }
    assert!(
        tui.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| grid
            .contains(if team { "coder" } else { "comes-back-075" })),
        "{}",
        tui.snapshot_grid()
    );
    choose_tui_stop(&tui);
    assert_eq!(
        tui.wait_for_exit_within(common::child_boot_budget()),
        Some(true),
        "a wholly resumable stop should succeed:\n{}",
        tui.snapshot_grid()
    );
    assert!(decks.live.wait_for_exit(common::child_boot_budget()));
}

impl Decks {
    fn start() -> Self {
        Self::start_with(false)
    }

    /// [`Self::start`] with the project folder reached through a symlink:
    /// `repo` is `restore-repo`, a symlink to `restore-repo-target`, and
    /// every start the fixture makes names the symlink.
    fn start_linked() -> Self {
        Self::start_with(true)
    }

    fn start_with(linked: bool) -> Self {
        let scratch = common::harness_tempdir().unwrap();
        let root = scratch.path().join("restore-sentinels");
        let bin = scratch.path().join("bin");
        let repo = scratch.path().join("restore-repo");
        let repo_dir = if linked {
            scratch.path().join("restore-repo-target")
        } else {
            repo.clone()
        };
        for dir in [&root, &bin, &repo_dir] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        if linked {
            std::os::unix::fs::symlink(&repo_dir, &repo).unwrap();
        }
        let script = STAND_IN
            .replace("__ROOT__", &serde_json::to_string(&root).unwrap())
            .replace(
                "__DECK__",
                &serde_json::to_string(common::contained_deck_binary()).unwrap(),
            )
            .replace("__SESSION__", &serde_json::to_string(SESSION).unwrap())
            .replace(
                "__WRONG_SESSION__",
                &serde_json::to_string(WRONG_SESSION).unwrap(),
            );
        std::fs::write(bin.join("claude"), script).unwrap();
        std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        // Keep the harness's contained PATH (including Python on macOS), with
        // our executable first. No fixture ever falls through to real Claude.
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let state = scratch.path().join("state");
        let live = daemon(&state, &path);
        journal::init_repo(&repo);
        std::fs::write(
            repo.join(".git/info/exclude"),
            "/.dot-agent-deck/\n.test-capability-*\n.route-*\n",
        )
        .unwrap();
        Self {
            live,
            gone: Vec::new(),
            state,
            repo,
            root,
            bin,
            path,
            _scratch: scratch,
        }
    }

    fn command(&self) -> String {
        common::capability_export_command("exec claude --model restore-synthetic")
    }

    /// Give the fixture repository a GitHub remote and a `gh` on `PATH` that
    /// answers an open pull request for whichever branch it is asked about.
    fn open_pull_request_on_every_branch(&self) {
        let gh = self.bin.join("gh");
        std::fs::write(
            &gh,
            "#!/usr/bin/env python3\nimport json, sys\nargs = sys.argv[1:]\nbranch = args[args.index('--head') + 1] if '--head' in args else ''\nprint(json.dumps([{'state':'OPEN','headRefName':branch,'isCrossRepository':False}]))\n",
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
        let out = common::fixture_git(&self.repo, self.repo.parent().unwrap())
            .args([
                "remote",
                "add",
                "origin",
                "https://github.com/example/restore-pr-open.git",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "git remote add: {}", text(&out));
    }

    fn start_pane(&self, name: &str) -> Value {
        self.start_pane_with(name, &self.repo, &self.command())
    }

    /// A pane named `name` running `command` in `cwd`, on the live daemon.
    fn start_pane_with(&self, name: &str, cwd: &Path, command: &str) -> Value {
        self.start_pane_kind(name, cwd, command, None)
    }

    /// [`Self::start_pane`], started as the authoring agent `kind`
    /// (`dispatcher`, `schedule`, `add-deck`), as a client's New agent
    /// dialog starts one: the daemon composes its seed and records the kind.
    fn start_authoring_pane(&self, name: &str, kind: &str) -> Value {
        self.start_pane_kind(name, &self.repo, &self.command(), Some(kind))
    }

    fn start_pane_kind(&self, name: &str, cwd: &Path, command: &str, kind: Option<&str>) -> Value {
        let mut request = json!({
            "op":"start-agent", "command":command, "cwd":cwd,
            "display_name":name, "agent_type":"claude_code", "rows":40, "cols":140,
            "env":[["DOT_AGENT_DECK_PANE_ID", name]]
        });
        if let Some(kind) = kind {
            request["authoring_kind"] = json!(kind);
        }
        let reply = inbox::attach(&self.live, request);
        assert_eq!(reply["ok"], true, "fixture launch: {reply}");
        let agent = string(&reply, "id");
        let started = self.wait_start(name);
        self.wait_journaled(&agent, &started);
        started
    }

    /// Waits until the daemon journalled agent `agent`'s attempt and the
    /// conversation its start record `started` names. The stand-in's ready
    /// file says its hook was sent, not that the daemon journalled the
    /// conversation it named: a restart before that leaves the attempt with
    /// no conversation to resume (seen as a `not-restorable` under load in
    /// `journal/restore/013`). Agent ids restart in each daemon, so the line
    /// is matched by the agent's number and the conversation it reported,
    /// not by an earlier run's attempt of the same number.
    fn wait_journaled(&self, agent: &str, started: &Value) {
        journal::wait_for(&self.state, "the fixture attempt", |lines| {
            journal::attempt_of(lines, agent).cloned()
        });
        let suffix = format!("/{agent}");
        journal::wait_for(&self.state, "the fixture's conversation", |lines| {
            journal::find(lines, "attempt_session", |line| {
                line["session"] == started["session"]
                    && line["attempt"]
                        .as_str()
                        .is_some_and(|attempt| attempt.ends_with(&suffix))
            })
            .cloned()
        });
    }

    /// The one agent a dispatch started, once it reported SessionStart and
    /// the daemon journalled its conversation. The dispatch's reply can reach
    /// its caller before the stand-in has written its start record, so this
    /// waits for the record rather than reading [`Self::starts`] at the
    /// reply. The dispatch's `opened` line, which makes the agent a unit's,
    /// can be written after the conversation: a daemon stopped before then
    /// can lose it, and the work is listed as a plain agent's.
    fn wait_dispatched_start(&self) -> Value {
        common::wait_until(common::child_boot_budget(), || !self.starts().is_empty());
        let starts = self.starts();
        assert_eq!(starts.len(), 1, "single unit started once: {starts:?}");
        let started = self.wait_start(&string(&starts[0], "pane"));
        let agent = string(&started, "agent");
        self.wait_journaled(&agent, &started);
        let work = self.attempt(&agent)["work"].clone();
        journal::wait_for(&self.state, "the dispatch's opened line", |lines| {
            journal::find(lines, "opened", |line| line["work"] == work).cloned()
        });
        started
    }

    fn wait_start(&self, pane: &str) -> Value {
        let file = self.root.join(format!("restore-argv-{pane}.json"));
        assert!(
            common::wait_until(common::child_boot_budget(), || file.is_file()
                && self.root.join(format!("ready-{pane}")).is_file()),
            "stand-in in pane {pane} never reported SessionStart"
        );
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
    }

    fn starts(&self) -> Vec<Value> {
        let mut starts: Vec<Value> = std::fs::read_dir(&self.root)
            .unwrap()
            .flatten()
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                name.starts_with("restore-argv-") && name.ends_with(".json")
            })
            .map(|e| serde_json::from_slice(&std::fs::read(e.path()).unwrap()).unwrap())
            .collect();
        starts.sort_by_key(|s| string(s, "pane"));
        starts
    }

    fn restart(&mut self) {
        self.restart_with(&[]);
    }

    /// [`Self::restart`], the new daemon started with `extra` in its
    /// environment.
    fn restart_with(&mut self, extra: &[(&str, &str)]) {
        self.stop_live();
        let mut next = daemon_with(&self.state, &self.path, extra);
        assert!(next.is_alive_public());
        self.gone.push(std::mem::replace(&mut self.live, next));
    }

    fn stop_live(&mut self) {
        // SAFETY: signal only the daemon pid this fixture owns, never a pattern.
        assert_eq!(
            unsafe { libc::kill(self.live.pid() as libc::pid_t, libc::SIGTERM) },
            0
        );
        assert!(
            self.live
                .wait_for_exit(common::load_scaled(Duration::from_secs(20))),
            "daemon did not stop"
        );
    }

    /// Another daemon on the same state directory, with sockets of its own.
    fn another_daemon(&self) -> common::DaemonProc {
        let mut other = daemon(&self.state, &self.path);
        assert!(other.is_alive_public());
        other
    }

    /// A private directory beside the repository, for a second agent's
    /// folder.
    fn folder(&self, name: &str) -> PathBuf {
        let dir = self.repo.parent().unwrap().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    /// The CLI as a person runs it, with the experimental flag pinned off:
    /// restore is not behind it (issue #2494).
    fn person(&self, args: &[&str]) -> Output {
        Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .env("PATH", &self.path)
            .env("HOME", &self.live.home)
            .env("DOT_AGENT_DECK_SOCKET", &self.live.hook_socket)
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &self.live.attach_socket)
            .env("DOT_AGENT_DECK_STATE_DIR", &self.state)
            .env("DOT_AGENT_DECK_EXPERIMENTAL", "0")
            // `daemon forecast` reads the launch records in this process.
            .env(WITHOUT_RESUME.0, WITHOUT_RESUME.1)
            .stdin(Stdio::null())
            .current_dir(&self.repo)
            .output()
            .unwrap()
    }

    /// Ask the stand-in running inside its managed PTY to launch the real
    /// CLI. Only the identity variables are optionally removed; the child
    /// keeps its real ancestry, controlling terminal and daemon endpoints.
    fn pane_cli(&self, pane: &str, args: &[&str], strip_identity: bool) -> Value {
        let reply = self.root.join(format!("pane-cli-reply-{pane}.json"));
        if reply.exists() {
            std::fs::remove_file(&reply).unwrap();
        }
        let request = self.root.join(format!("pane-cli-request-{pane}.json"));
        let temporary = request.with_extension("tmp");
        std::fs::write(
            &temporary,
            serde_json::to_vec(&json!({"args":args, "strip_identity":strip_identity})).unwrap(),
        )
        .unwrap();
        std::fs::rename(temporary, request).unwrap();
        assert!(
            common::wait_until(common::load_scaled(Duration::from_secs(75)), || reply
                .is_file()),
            "CLI in managed pane {pane} never answered"
        );
        let answer: Value = serde_json::from_slice(&std::fs::read(reply).unwrap()).unwrap();
        assert_eq!(answer["has_identity"], !strip_identity, "{answer}");
        answer
    }

    fn list(&self) -> Value {
        let out = self.person(&["interrupted", "list", "--json", "--no-git"]);
        exit(&out, 0);
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn item_for(&self, attempt: &str) -> Value {
        let list = self.list();
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| {
                item["agents"]
                    .as_array()
                    .is_some_and(|agents| agents.iter().any(|agent| agent["attempt"] == attempt))
            })
            .cloned()
            .unwrap_or_else(|| panic!("attempt {attempt} is not listed: {list}"))
    }

    fn attempt(&self, agent: &str) -> Value {
        journal::wait_for(&self.state, "the original attempt", |lines| {
            journal::attempt_of(lines, agent).cloned()
        })
    }

    fn inbox(&self, pane: Option<&str>) -> Vec<Value> {
        let reply = inbox::attach(
            &self.live,
            json!({"op":"list-inbox", "pane_id":pane, "bodies":true}),
        );
        assert_eq!(reply["ok"], true, "list-inbox: {reply}");
        reply["inbox_messages"]
            .as_array()
            .expect("inbox history")
            .clone()
    }

    fn assert_first_message(&self, started: &Value, reason: &str, body: &str) {
        let messages = RefCell::new(Vec::new());
        let pane = string(started, "pane");
        let agent = string(started, "agent");
        assert!(
            common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
                *messages.borrow_mut() = self
                    .inbox(Some(&pane))
                    .into_iter()
                    .filter(|m| m["bind_agent"] == agent)
                    .collect();
                !messages.borrow().is_empty()
            }),
            "agent {agent} got no first inbox message"
        );
        let messages = messages.into_inner();
        assert_eq!(
            messages.len(),
            1,
            "exactly one first prompt, no duplicate or replayed task: {messages:?}"
        );
        assert_eq!(
            messages[0]["from"],
            json!({"type":"deck", "reason":reason}),
            "{messages:?}"
        );
        let rendered = messages[0]["text"]
            .as_str()
            .expect("the agent-visible block");
        // Full framing is tested by the inbox suite; pin the exact body here.
        assert!(
            rendered.contains(&format!("\n{body}\n")),
            "first inbox body differs: {rendered}"
        );
    }

    fn assert_gone_from_list(&self, id: &str) {
        // The TUI can show the new pane and its first message before the
        // daemon has finished closing the interrupted work in the journal.
        let list = RefCell::new(Value::Null);
        assert!(
            common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
                *list.borrow_mut() = self.list();
                !list.borrow()["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["id"] == id)
            }),
            "item must leave interrupted list: {}",
            list.borrow()
        );
    }
}

fn string(value: &Value, field: &str) -> String {
    value[field]
        .as_str()
        .unwrap_or_else(|| panic!("missing string {field}: {value}"))
        .into()
}

fn text(out: &Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn exit(out: &Output, expected: i32) {
    assert_eq!(out.status.code(), Some(expected), "{}", text(out));
}

/// Exercise the same person-only checkpoint with and without the managed
/// pane's valid caller. The ordinary-terminal acceptance controls remain in
/// 011, 014 and 104; this helper checks the realistic environment forgery.
fn assert_person_only_from_pane(verb: &str) {
    let mut decks = Decks::start();
    let attempt = dispatched_unit(&decks, &format!("person-only-{verb}"));
    let original = decks.starts().into_iter().next().unwrap();
    let args: Vec<String> = if verb == "send-saved-task" {
        cannot_resume(&decks, &attempt);
        decks.restart_auto(&[]);
        decks.auto_status("settled");
        assert_eq!(decks.starts().len(), 2, "one held-task successor");
        let fresh = decks
            .starts()
            .into_iter()
            .find(|s| s["pane"] != original["pane"])
            .unwrap();
        decks.wait_start(&string(&fresh, "pane"));
        vec![verb.into(), string(&fresh, "agent")]
    } else {
        decks.restart();
        let id = string(&decks.item_for(&attempt), "id");
        let mut args = vec!["interrupted".into(), verb.into(), id];
        args.extend(["--agent".into(), attempt.clone(), "--yes".into()]);
        if verb == "restore" {
            args.push("--continue".into());
        }
        args
    };
    // A separate work folder avoids making the target's saved folder busy.
    let caller = decks.start_pane_with(
        "person-only-caller",
        &decks.folder("person-only-caller"),
        &decks.command(),
    );
    let pane = string(&caller, "pane");
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let before_starts = decks.starts().len();
    let before_mail = decks.inbox(None);
    let before = decks.list();
    let before_items = before["items"].clone();
    let before_outcomes = before["auto_restore"]["outcomes"].clone();
    for strip_identity in [false, true] {
        let reply = decks.pane_cli(&pane, &args, strip_identity);
        let starts = decks.starts();
        let mail = decks.inbox(None);
        let after = decks.list();
        let items = after["items"].clone();
        let outcomes = after["auto_restore"]["outcomes"].clone();
        assert!(
            reply["code"] != 0
                && reply["stderr"].as_str().is_some_and(|s| {
                    s.to_lowercase().contains("refused") && s.contains("person")
                })
                && starts.len() == before_starts
                && mail == before_mail
                && items == before_items
                && outcomes == before_outcomes,
            "{verb} from a managed agent pane must be refused with a sentence and have no effect \
             (strip_identity={strip_identity}); CLI: {reply}; \
             starts: {} -> {}; inbox: {} -> {}; interrupted items: {before_items} -> {items}",
            before_starts,
            starts.len(),
            before_mail.len(),
            mail.len(),
        );
        eprintln!("GREEN control: {verb}, strip_identity={strip_identity}: {reply}");
    }
}

fn assert_interrupted_housekeeping_is_person_only(verb: &str) {
    // Run the outside-person control first, so even a RED forgery run proves
    // the same operation was otherwise eligible and accepted.
    for outside_person in [true, false] {
        let mut decks = Decks::start();
        let attempt = dispatched_unit(&decks, &format!("person-housekeeping-{verb}"));
        let started = decks.starts().into_iter().next().unwrap();
        let worktree = PathBuf::from(string(&started, "cwd"));
        // Automatic restore is off on this daemon, so it brings nothing back
        // and holds nothing while it plans: the person's request is sent
        // while its planning is held open (a `being-restored` refusal seen
        // under load, PR #2788). The delay is the time to arm the hold.
        decks.restart_with(&[
            ("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", "auto-race"),
            ("DOT_AGENT_DECK_TEST_AUTO_RESTORE_PLAN_DELAY_MS", "3000"),
        ]);
        let seams = decks.live.home.join("auto-race");
        std::fs::create_dir_all(&seams).unwrap();
        std::fs::write(seams.join("auto-restore-planning.armed"), b"").unwrap();
        wait_restore_marker(&seams, "auto-restore-planning.reached");
        let release = || std::fs::write(seams.join("auto-restore-planning.release"), b"").unwrap();
        let id = string(&decks.item_for(&attempt), "id");
        let args = ["interrupted", verb, &id];
        if outside_person {
            assert_eq!(
                decks.list()["auto_restore"]["phase"],
                "planning",
                "fixture: the person's request must reach a daemon still planning"
            );
            let reply = decks.person(&args);
            release();
            exit(&reply, 0);
            decks.assert_gone_from_list(&id);
            assert_eq!(worktree.exists(), verb == "dismiss", "{}", text(&reply));
            eprintln!("GREEN person control: {verb}: {}", text(&reply));
            continue;
        }
        release();
        let caller = decks.start_pane_with(
            "housekeeping-caller",
            &decks.folder("housekeeping-caller"),
            &decks.command(),
        );
        let pane = string(&caller, "pane");
        for strip_identity in [false, true] {
            let reply = decks.pane_cli(&pane, &args, strip_identity);
            let after = decks.list();
            assert!(
                reply["code"] != 0
                    && reply["stderr"].as_str().is_some_and(|s| {
                        s.to_lowercase().contains("refused") && s.contains("person")
                    })
                    && worktree.is_dir()
                    && after["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|item| item["id"] == id),
                "{verb} from a registered pane must be refused and leave the worktree and interrupted item intact (strip_identity={strip_identity}); CLI: {reply}; list: {after}; worktree exists: {}",
                worktree.is_dir(),
            );
            eprintln!("GREEN pane control: {verb}, strip_identity={strip_identity}: {reply}");
        }
    }
}

/// Scenario: A person outside any pane dismisses an interrupted unit successfully. A registered stand-in then tries the same verb for another interrupted unit, with and without its three pane identity variables; both pane requests must be refused and leave the unit listed and its worktree intact.
#[spec("journal/restore/160")]
#[test]
fn journal_restore_160_a_pane_cannot_dismiss_by_removing_its_identity() {
    assert_interrupted_housekeeping_is_person_only("dismiss");
}

/// Scenario: A person outside any pane reclaims a clean interrupted unit successfully. A registered stand-in then tries the same verb for another interrupted unit, with and without its three pane identity variables; both pane requests must be refused and leave the unit listed and its worktree intact.
#[spec("journal/restore/161")]
#[test]
fn journal_restore_161_a_pane_cannot_reclaim_by_removing_its_identity() {
    assert_interrupted_housekeeping_is_person_only("reclaim");
}

/// Scenario: A managed stand-in runs Restore and continue for an interrupted unit, first with its valid pane caller and then with all three identity variables unset. Both requests are refused with a sentence, restore nothing, send no message and leave the interrupted item available to a person.
#[spec("journal/restore/011")]
#[test]
fn journal_restore_011_a_pane_cannot_restore_by_removing_its_identity() {
    assert_person_only_from_pane("restore");
}

/// Scenario: A managed stand-in runs Start over for an interrupted unit with a saved task, first carrying its valid caller and then stripping its pane identity. Both requests are refused with a sentence, start no agent, send no task and leave the item available to a person.
#[spec("journal/restore/014")]
#[test]
fn journal_restore_014_a_pane_cannot_start_over_by_removing_its_identity() {
    assert_person_only_from_pane("start-over");
}

/// Scenario: Automatically start a unit fresh while holding its saved task, then run Send saved task from another managed pane with a valid caller and with that identity stripped. Both requests are refused with a sentence and the task stays held without any delivery or new launch.
#[spec("journal/restore/104")]
#[test]
fn journal_restore_104_a_pane_cannot_send_the_saved_task_by_removing_its_identity() {
    assert_person_only_from_pane("send-saved-task");
}

fn restore_request(id: &str, attempt: &str) -> Value {
    json!({"op":"restore-interrupted", "id":id, "agents":[attempt], "mode":"continue", "dry_run":false})
}

// Unlike inbox fixture operations (10 seconds), restore may wait for a
// newly spawned process to confirm its session. This is a bounded final
// response, not a pending reply or an arbitrary sleep.
fn final_reply(decks: &Decks, request: Value) -> Value {
    final_reply_on(&decks.live, request)
}

fn final_reply_on(daemon: &common::DaemonProc, request: Value) -> Value {
    use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_RESP};
    let mut socket = UnixStream::connect(&daemon.attach_socket).unwrap();
    let budget = common::load_scaled(Duration::from_secs(60));
    socket.set_read_timeout(Some(budget)).unwrap();
    socket.set_write_timeout(Some(budget)).unwrap();
    let body = serde_json::to_vec(&request).unwrap();
    socket.write_all(&[KIND_REQ]).unwrap();
    socket
        .write_all(&(body.len() as u32).to_be_bytes())
        .unwrap();
    socket.write_all(&body).unwrap();
    let mut header = [0; 5];
    socket.read_exact(&mut header).unwrap();
    assert_eq!(header[0], KIND_RESP);
    let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    assert!(len <= 1024 * 1024, "bounded restore response");
    let mut body = vec![0; len];
    socket.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn assert_refused(reply: &Value, attempt: &str, reason: &str) {
    let outcome = &reply["interrupted_restore"];
    assert_eq!(
        outcome["restored"],
        json!([]),
        "no success on refusal: {reply}"
    );
    let refused = outcome["refused"]
        .as_array()
        .unwrap_or_else(|| panic!("final restore outcome missing: {reply}"));
    assert_eq!(refused.len(), 1, "{reply}");
    assert_eq!(refused[0]["attempt"], attempt, "{reply}");
    assert_eq!(refused[0]["reason"], reason, "{reply}");
    assert!(
        refused[0]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty()),
        "a human-readable reason: {reply}"
    );
}

/// Scenario: Restart a daemon that ran a scripted Claude with a known conversation, inspect the CLI's per-agent verdict, and refuse an unconfirmed restore without starting anything, with the experimental flag off. Restore and continue then starts the original command with literal resume arguments, removes the interrupted item, and delivers exactly the continue note as its first inbox message.
#[spec("journal/restore/011")]
#[test]
fn journal_restore_011_continue_resumes_the_session_before_its_first_message() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-continue-011");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart();
    let item = decks.item_for(&attempt);
    let id = string(&item, "id");
    assert_eq!(
        item["agents"][0]["restore"],
        json!({"kind":"resume"}),
        "{item}"
    );
    let shown = decks.person(&["interrupted", "show", &id]);
    exit(&shown, 0);
    let shown = text(&shown);
    assert!(
        shown.contains(&attempt)
            && shown.contains("restore-continue-011")
            && shown.contains("Can be restored with its conversation."),
        "show must name each agent, attempt, and verdict: {shown}"
    );

    let unconfirmed = decks.person(&["interrupted", "restore", &id, "--continue"]);
    exit(&unconfirmed, 1);
    assert!(
        text(&unconfirmed).contains("--yes"),
        "no TTY needs --yes: {}",
        text(&unconfirmed)
    );
    let unconfirmed = decks.person(&["interrupted", "start-over", &id, "--agent", &attempt]);
    exit(&unconfirmed, 1);
    assert!(
        text(&unconfirmed).contains("--yes"),
        "no TTY needs --yes: {}",
        text(&unconfirmed)
    );
    assert_eq!(decks.starts().len(), 1, "refusals start nothing");
    assert!(decks.inbox(None).is_empty(), "refusals send nothing");
    let dry = decks.person(&["interrupted", "restore", &id, "--continue", "--dry-run"]);
    exit(&dry, 0);
    assert_eq!(decks.starts().len(), 1, "a dry run starts nothing");
    assert_eq!(decks.item_for(&attempt)["id"], id);

    let restored = decks.person(&["interrupted", "restore", &id, "--continue", "--yes"]);
    exit(&restored, 0);
    let starts = decks.starts();
    assert_eq!(
        starts.len(),
        2,
        "restore must launch exactly once: {starts:?}"
    );
    let resumed = starts
        .iter()
        .find(|s| s["pane"] != original["pane"])
        .unwrap();
    let resumed = decks.wait_start(&string(resumed, "pane"));
    assert_eq!(
        resumed["argv"],
        json!(["--resume", SESSION, "--model", "restore-synthetic"])
    );
    assert_eq!(
        resumed["resume_env"],
        json!([]),
        "one-shot resume request must not reach the child"
    );
    assert_eq!(resumed["cwd"], original["cwd"], "original working folder");
    let records = common::agent_records_on(&decks.live.attach_socket);
    let card = records
        .iter()
        .find(|r| r.id == string(&resumed, "agent"))
        .expect("restored agent is on the dashboard");
    assert_eq!(card.display_name.as_deref(), Some("restore-continue-011"));
    assert!(
        card.tab_membership.is_none(),
        "restored agent is an independent dashboard pane"
    );
    decks.assert_first_message(&resumed, "restart note", CONTINUE_NOTE);
    decks.assert_gone_from_list(&id);
}

// 015 uses a separate, initially absent snapshot path for each TUI. It exercises
// the restore question; 018 owns deduplication against a saved workspace.
fn restore_tui(decks: &Decks, snapshot: &str) -> common::TuiDeck {
    common::TuiDeck::builder()
        .with_pty_size(140, 40)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            decks.live.attach_socket.to_string_lossy().to_string(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            decks.live.hook_socket.to_string_lossy().to_string(),
        )
        .with_env(
            "DOT_AGENT_DECK_STATE_DIR",
            decks.state.to_string_lossy().to_string(),
        )
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            decks.root.join(snapshot).to_string_lossy().to_string(),
        )
        .without_agent_credentials()
        .launch_with_fixture("minimal")
}

const LAUNCH_WARNING: &str =
    "Won't come back after a restart: it was started outside the deck's launcher.";

fn card_has_launch_warning(grid: &str, name: &str) -> bool {
    card_launch_warning(grid, name) == Some(true)
}

/// The card is drawn in `grid` and carries no launch warning. Not the
/// negation of [`card_has_launch_warning`]: a frame the card cannot be found
/// in (one caught mid-redraw) says nothing about the warning, so it must not
/// count as the warning having cleared (journal/restore/138 under load).
fn card_lacks_launch_warning(grid: &str, name: &str) -> bool {
    card_launch_warning(grid, name) == Some(false)
}

/// Whether the card named `name` shows the launch warning, or `None` when
/// the card's edge cannot be found in `grid`.
fn card_launch_warning(grid: &str, name: &str) -> Option<bool> {
    let edge = common::role_pane_left_edge(grid, name)?;
    // The narrow sidebar wraps the sentence. Exclude the adjacent terminal
    // before joining rows so its output cannot interrupt or supply the words.
    let sidebar: String = grid
        .lines()
        .flat_map(|line| line.chars().take(edge))
        .collect();
    Some(common::search_key(&sidebar).contains(&common::search_key(LAUNCH_WARNING)))
}

fn launch_warning_card(command: impl FnOnce(&Decks) -> String, warned: bool) {
    let decks = Decks::start();
    let name = "launcher-warning-134";
    decks.start_pane_with(name, &decks.repo, &command(&decks));
    let attached = restore_tui(&decks, "launcher-warning-134.toml");
    attached.wait_until_grid("the running agent's named card", |grid| {
        common::label_in_box_top_border(grid, name)
    });
    if warned {
        assert!(
            attached.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| {
                card_has_launch_warning(grid, name)
            }),
            "a running agent started outside the launcher must explain it will not come back:\n{}",
            attached.snapshot_grid()
        );
    } else {
        // The fixture has reported SessionStart and the attached card is live;
        // every observed redraw must stay free of the bypass warning.
        assert!(
            !attached.wait_for_grid_predicate_within(Duration::from_secs(2), |grid| {
                card_has_launch_warning(grid, name)
            }),
            "a launch through the shim must not be warned:\n{}",
            attached.snapshot_grid()
        );
    }
}

/// Scenario: Start a scripted Claude by its absolute path and attach the TUI. Its running card says it will not come back after a restart because it was started outside the deck's launcher.
#[spec("journal/restore/134")]
#[test]
fn journal_restore_134_absolute_agent_path_warns_on_the_attached_card() {
    launch_warning_card(
        |decks| {
            common::capability_export_command(&format!(
                "exec '{}' --model restore-synthetic",
                decks.bin.join("claude").display()
            ))
        },
        true,
    );
}

/// Scenario: Start a scripted Claude by name after a wrapper replaces PATH with a path that skips the shim, then attach the TUI. Its running card shows the same launcher warning as an absolute-path launch.
#[spec("journal/restore/134")]
#[test]
fn journal_restore_134_replaced_path_warns_on_the_attached_card() {
    launch_warning_card(
        |decks| {
            common::capability_export_command(&format!(
                "export PATH='{}'; exec claude --model restore-synthetic",
                decks.path
            ))
        },
        true,
    );
}

/// Scenario: Start a scripted Claude by name after a wrapper puts its real program's directory ahead of the shim, then attach the TUI. The running card explains that this agent will not come back after a restart.
#[spec("journal/restore/134")]
#[test]
fn journal_restore_134_real_program_ahead_of_shim_warns_on_the_attached_card() {
    launch_warning_card(
        |decks| {
            common::capability_export_command(&format!(
                "export PATH='{}':\"$PATH\"; exec claude --model restore-synthetic",
                decks.bin.display()
            ))
        },
        true,
    );
}

/// Scenario: Start the same scripted Claude by its bare name and attach the TUI with telemetry disabled by the test harness. Its running card has no launcher warning, since turning off telemetry must not disable restore's launch shim.
#[spec("journal/restore/134")]
#[test]
fn journal_restore_134_bare_agent_name_has_no_warning_on_the_attached_card() {
    launch_warning_card(Decks::command, false);
}

/// Scenario: Start a plain shell pane whose startup file runs a scripted Claude by absolute path, then attach the TUI. Its card stays unwarned, but the forecast promises no conversation return, Stop refuses, and automatic restart leaves its work listed without claiming a restore slot.
#[spec("journal/restore/157")]
#[test]
fn journal_restore_157_an_agent_run_in_a_plain_shell_is_not_warned() {
    plain_shell_conversation_is_not_restored(false);
}

/// Scenario: Run a scripted Claude by name inside a plain shell and attach the TUI. Its unwarned card must not imply a conversation return: the forecast refuses that promise, Stop counts it, and automatic restart leaves it listed without a restore slot.
#[spec("journal/restore/157")]
#[test]
fn journal_restore_157_a_by_name_agent_in_a_plain_shell_gets_no_restore_promise() {
    plain_shell_conversation_is_not_restored(true);
}

fn plain_shell_conversation_is_not_restored(by_name: bool) {
    let mut decks = Decks::start();
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let name = "plain-shell-150";
    // An interactive `sh` reads the file `ENV` names as it starts, as if the
    // person had typed its line at the prompt.
    let startup = decks.root.join("plain-shell-startup.sh");
    let command = if by_name {
        "exec claude --model restore-synthetic".to_string()
    } else {
        format!(
            "exec '{}' --model restore-synthetic",
            decks.bin.join("claude").display()
        )
    };
    std::fs::write(
        &startup,
        format!("{}\n", common::capability_export_command(&command)),
    )
    .unwrap();
    let reply = inbox::attach(
        &decks.live,
        json!({
            "op":"start-agent", "command":"sh", "cwd":decks.repo,
            "display_name":name, "rows":40, "cols":140,
            "env":[["DOT_AGENT_DECK_PANE_ID", name], ["ENV", startup]]
        }),
    );
    assert_eq!(reply["ok"], true, "plain shell launch: {reply}");
    let started = decks.wait_start(name);
    decks.wait_journaled(&string(&reply, "id"), &started);
    let attached = restore_tui(&decks, "plain-shell-150.toml");
    attached.wait_until_grid("the plain shell's named card", |grid| {
        common::label_in_box_top_border(grid, name)
    });
    assert!(
        !attached.wait_for_grid_predicate_within(Duration::from_secs(2), |grid| {
            card_has_launch_warning(grid, name)
        }),
        "an agent run in a plain shell must not be warned:\n{}",
        attached.snapshot_grid()
    );
    let records = common::agent_records_on(&decks.live.attach_socket);
    let record = records
        .iter()
        .find(|r| r.pane_id_env.as_deref() == Some(name))
        .expect("the plain shell pane is registered");
    assert_eq!(record.restore_warning, None, "{record:?}");

    let id = string(&reply, "id");
    let attempt = string(&decks.attempt(&id), "attempt");
    let out = decks.person(&["daemon", "forecast", "--json"]);
    exit(&out, 0);
    let forecast: Value = serde_json::from_slice(&out.stdout).unwrap();
    let comes_back = forecast["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == id)
        .expect("the shell-hosted agent is forecast")["comes_back"]
        .clone();
    let stopped = inbox::attach(&decks.live, json!({"op":"stop-daemon", "force":false}));
    // Collect the planner outcome even on the regressed path where Stop
    // wrongly accepts; that path has already stopped this fixture's daemon.
    if stopped["ok"] == true {
        assert!(decks.live.wait_for_exit(common::child_boot_budget()));
        start_after_stop(&mut decks, &[]);
    } else {
        decks.restart_auto(&[]);
    }
    let status = decks.auto_status("settled");
    let listed = decks.list()["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| {
            item["agents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["attempt"] == attempt)
        });
    let claimed = status["claimed"]
        .as_array()
        .unwrap()
        .contains(&json!(attempt));
    assert_eq!(
        json!({"comes_back":comes_back, "stop_ok":stopped["ok"], "claimed":claimed, "listed":listed}),
        json!({"comes_back":{"kind":"none", "reason":"default-shell"}, "stop_ok":false, "claimed":false, "listed":true}),
        "an agent run in a plain shell has no replayable agent launch (by_name={by_name}); Stop: {stopped}; automatic restore: {status}"
    );
}

/// Scenario: Forecast two non-resumable synthetic agents, one carrying a stale previous launch's warning, then restart automatically. For each, the forecast's promise to start over must agree with whether startup claims and starts it; the ordinary unwarned agent is the control.
#[spec("journal/restore/156")]
#[test]
fn journal_restore_156_a_stale_warning_keeps_forecast_and_plan_in_agreement() {
    let mut decks = Decks::start();
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let mut cases = Vec::new();
    for (name, warned) in [("control-149", false), ("stale-149", true)] {
        let original = decks.start_pane_with(name, &decks.folder(name), &decks.command());
        let id = string(&original, "agent");
        let attempt = string(&decks.attempt(&id), "attempt");
        cannot_resume(&decks, &attempt);
        edit_launch(&decks, &attempt, |record| {
            record["outside_launcher"] = json!(warned)
        });
        cases.push((id, attempt, warned));
    }
    let out = decks.person(&["daemon", "forecast", "--json"]);
    exit(&out, 0);
    let forecast: Value = serde_json::from_slice(&out.stdout).unwrap();
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    for (id, attempt, warned) in cases {
        let comes_back = &forecast["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["id"] == id)
            .expect("the running agent is forecast")["comes_back"];
        let claimed = status["claimed"]
            .as_array()
            .unwrap()
            .contains(&json!(attempt));
        let started_over = status["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|outcome| outcome["attempt"] == attempt && outcome["outcome"] == "started_over");
        let promised = comes_back["kind"] == "start_over";
        if !warned {
            assert!(
                promised && claimed && started_over,
                "control: an unwarned agent starts over: {forecast}; {status}"
            );
        }
        assert_eq!(
            (promised, promised),
            (claimed, started_over),
            "a non-resumable agent's forecast and automatic plan must agree (stale_warning={warned}): {forecast}; {status}"
        );
    }
}

fn assert_launch_warning_surfaces(
    decks: &Decks,
    attached: &common::TuiDeck,
    name: &str,
    warned: bool,
    snapshot: &str,
) {
    attached.wait_until_grid("the launched agent's named card", |grid| {
        common::label_in_box_top_border(grid, name)
    });
    // The frame a cleared warning came back in, for the failure message: the
    // attached card has been seen to show it again briefly and settle without
    // it (journal/restore/138 under load), which the final frame cannot show.
    let reappeared = RefCell::new(None::<String>);
    let card_ok = if warned {
        attached.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| {
            card_has_launch_warning(grid, name)
        })
    } else {
        // Journal ingestion can precede the attached client's redraw. Let a
        // previous launch's warning clear before checking that it stays gone.
        attached.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| {
            card_lacks_launch_warning(grid, name)
        }) && !attached.wait_for_grid_predicate_within(Duration::from_secs(2), |grid| {
            let back = card_has_launch_warning(grid, name);
            if back {
                *reappeared.borrow_mut() = Some(grid.to_string());
            }
            back
        })
    };
    // ListAgents is also what a new TUI/desktop attach reads. Check it even
    // when the already-attached card is wrong, to expose client disagreement.
    let records = common::agent_records_on(&decks.live.attach_socket);
    let record = records
        .iter()
        .find(|r| r.pane_id_env.as_deref() == Some(name))
        .expect("the live shell pane remains registered");
    let expected = warned.then_some("it was started outside the deck's launcher.");
    let fresh = restore_tui(decks, snapshot);
    fresh.wait_until_grid("a fresh attach's named card", |grid| {
        common::label_in_box_top_border(grid, name)
    });
    let fresh_ok = if warned {
        fresh.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| {
            card_has_launch_warning(grid, name)
        })
    } else {
        !fresh.wait_for_grid_predicate_within(Duration::from_secs(2), |grid| {
            card_has_launch_warning(grid, name)
        })
    };
    assert!(
        card_ok && fresh_ok && record.restore_warning.as_deref() == expected,
        "this agent launch must decide its own warning (expected warned={warned}); attached_ok={card_ok}, fresh_ok={fresh_ok}, record warning={:?}; attached:\n{}\nfresh:\n{}\nattached frame the cleared warning came back in: {}",
        record.restore_warning,
        attached.snapshot_grid(),
        fresh.snapshot_grid(),
        reappeared.borrow().as_deref().unwrap_or("(none)")
    );
}

fn successive_shell_launches(first_warned: bool) {
    let decks = Decks::start();
    let name = "successive-launches-138";
    let absolute = format!(
        "'{}' --model restore-synthetic",
        decks.bin.join("claude").display()
    );
    let by_name = "claude --model restore-synthetic".to_string();
    let (first, second) = if first_warned {
        (&absolute, &by_name)
    } else {
        (&by_name, &absolute)
    };
    let shell = decks.root.join("persistent-shell.sh");
    std::fs::write(&shell, format!(
        "{first}\n: > '{}'/between-launches\nwhile [ ! -f '{}'/launch-again ]; do sleep 0.05; done\n{second}\n",
        decks.root.display(), decks.root.display())).unwrap();
    let reply = inbox::attach(
        &decks.live,
        json!({
            "op":"start-agent", "command":common::capability_export_command(&format!("exec /bin/sh '{}'", shell.display())),
            "cwd":decks.repo, "display_name":name, "rows":40, "cols":140,
            "env":[["DOT_AGENT_DECK_PANE_ID", name]]
        }),
    );
    assert_eq!(reply["ok"], true, "shell launch: {reply}");
    let original = decks.wait_start(name);
    decks.wait_journaled(&string(&reply, "id"), &original);
    let attached = restore_tui(&decks, "successive-attached.toml");
    assert_launch_warning_surfaces(
        &decks,
        &attached,
        name,
        first_warned,
        "successive-first.toml",
    );
    // The fixture sends SessionEnd and exits normally; its parent shell
    // survives and launches a new process without replacing the pane.
    std::fs::write(decks.root.join("exit-launch"), "").unwrap();
    assert!(
        common::wait_until(common::child_boot_budget(), || decks
            .root
            .join("between-launches")
            .is_file()),
        "the first agent never exited back to its shell"
    );
    for file in [
        "exit-launch".to_string(),
        format!("ready-{name}"),
        format!("restore-argv-{name}.json"),
    ] {
        std::fs::remove_file(decks.root.join(file)).unwrap();
    }
    std::fs::write(decks.root.join("launch-again"), "").unwrap();
    let next = decks.wait_start(name);
    assert_ne!(next["pid"], original["pid"], "premise: a new agent process");
    assert_eq!(
        next["agent"], original["agent"],
        "premise: the same shell pane"
    );
    decks.wait_journaled(&string(&reply, "id"), &next);
    assert_launch_warning_surfaces(
        &decks,
        &attached,
        name,
        !first_warned,
        "successive-second.toml",
    );
}

/// Scenario: In one shell pane, run Claude by absolute path, exit back to the shell, and run it by name. The attached card, fresh-attach record and fresh TUI all lose the first launch's warning.
#[spec("journal/restore/138")]
#[test]
#[ignore = "quarantined: vfarcic, #2917"]
fn journal_restore_138_a_by_name_relaunch_clears_the_previous_warning() {
    successive_shell_launches(true);
}

/// Scenario: In one shell pane, run Claude by name, exit back to the shell, and run it by absolute path. The attached card, fresh-attach record and fresh TUI all show the second launch's warning.
#[spec("journal/restore/138")]
#[test]
fn journal_restore_138_an_absolute_relaunch_gets_its_own_warning() {
    successive_shell_launches(false);
}

/// Scenario: Keep the TUI attached while an absolute-path Claude sends SessionEnd with reason clear, pauses, then sends SessionStart for its new conversation without exiting. During the pause and after the new start, its attached card, fresh-client record and a fresh TUI keep the launcher warning.
#[spec("journal/restore/139")]
#[test]
fn journal_restore_139_a_conversation_reset_keeps_the_launch_warning() {
    let decks = Decks::start();
    let name = "conversation-reset-139";
    let original = decks.start_pane_with(
        name,
        &decks.repo,
        &common::capability_export_command(&format!(
            "exec '{}' --model restore-synthetic",
            decks.bin.join("claude").display()
        )),
    );
    let attached = restore_tui(&decks, "clear-attached.toml");
    assert_launch_warning_surfaces(&decks, &attached, name, true, "clear-before.toml");
    let events = decks.live.subscribe_events();
    std::fs::write(decks.root.join("hold-clear-start"), "").unwrap();
    std::fs::write(decks.root.join("clear-conversation"), "").unwrap();
    assert!(
        common::wait_until(common::child_boot_budget(), || decks
            .root
            .join("clear-end-reported")
            .is_file()),
        "agent did not report the real clear end"
    );
    events.wait_for(
        |event| {
            event.event_type == dot_agent_deck::event::EventType::SessionEnd
                && event.session_id == original["session"].as_str().unwrap()
        },
        common::child_boot_budget(),
    );
    // Hold the next start until the processed end has been read by both old
    // and fresh clients, so re-deciding on start cannot hide a lost warning.
    assert_launch_warning_surfaces(&decks, &attached, name, true, "clear-between.toml");
    std::fs::remove_file(decks.root.join("hold-clear-start")).unwrap();
    let cleared = decks.root.join("cleared-conversation.json");
    assert!(
        common::wait_until(common::child_boot_budget(), || cleared.is_file()),
        "agent did not clear its conversation"
    );
    let next: Value = serde_json::from_slice(&std::fs::read(cleared).unwrap()).unwrap();
    assert_eq!(
        next["pid"], original["pid"],
        "premise: the process has not exited"
    );
    assert_ne!(
        next["session"], original["session"],
        "premise: a new conversation"
    );
    decks.wait_journaled(&string(&original, "agent"), &next);
    assert_launch_warning_surfaces(&decks, &attached, name, true, "clear-after.toml");
}

/// Scenario: Start an absolute-path Claude with a valid saved conversation and a visible launcher warning, then ask for the restart forecast. It must say it will not come back with its conversation and name the launcher reason, agreeing with the running card.
#[spec("journal/restore/141")]
#[test]
fn journal_restore_141_the_forecast_agrees_with_the_launch_warning() {
    let mut decks = Decks::start();
    decks.restart_auto(&[]);
    let name = "warned-forecast-141";
    let original = decks.start_pane_with(
        name,
        &decks.repo,
        &common::capability_export_command(&format!(
            "exec '{}' --model restore-synthetic",
            decks.bin.join("claude").display()
        )),
    );
    let attached = restore_tui(&decks, "warned-forecast.toml");
    attached.wait_until_grid("launcher warning before forecasting", |grid| {
        card_has_launch_warning(grid, name)
    });
    let out = decks.person(&["daemon", "forecast", "--json"]);
    exit(&out, 0);
    let forecast: Value = serde_json::from_slice(&out.stdout).unwrap();
    let agent = forecast["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == original["agent"])
        .expect("the warned agent is forecast");
    assert_eq!(
        agent["comes_back"],
        json!({"kind":"none", "reason":"outside-launcher"}),
        "an agent warned on its card must forecast no conversation return, with the launcher reason: {forecast}"
    );
    attached.send_keys(b"\x03");
    attached.wait_for_string("Quit dot-agent-deck?");
    attached.wait_until_grid("quit forecast agrees with the card", |grid| {
        let key = common::search_key(grid).to_ascii_lowercase();
        key.contains(&common::search_key("will not come back"))
            && key.contains(&common::search_key(
                "it was not started through the deck's launcher",
            ))
    });
}

/// Scenario: Start an absolute-path Claude with a valid saved conversation, so the deck warns it was started outside its launcher, then restart the daemon with automatic restore on. The deck starts nothing for it: the agent stays listed in Interrupted work and the automatic restore's outcome names the launcher reason, as the forecast said before the restart.
#[spec("journal/restore/156")]
#[test]
fn journal_restore_156_a_warned_agent_is_left_out_of_the_automatic_restore() {
    let mut decks = Decks::start();
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let name = "warned-restart-149";
    let original = decks.start_pane_with(
        name,
        &decks.repo,
        &common::capability_export_command(&format!(
            "exec '{}' --model restore-synthetic",
            decks.bin.join("claude").display()
        )),
    );
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    let forecast = RefCell::new(Value::Null);
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            let out = decks.person(&["daemon", "forecast", "--json"]);
            *forecast.borrow_mut() = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
            forecast.borrow()["agents"]
                .as_array()
                .is_some_and(|agents| {
                    agents.iter().any(|a| {
                        a["id"] == original["agent"]
                            && a["comes_back"]
                                == json!({"kind":"none", "reason":"outside-launcher"})
                    })
                })
        }),
        "premise: the warned agent forecasts no return for the launcher reason: {}",
        forecast.borrow()
    );
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    assert_eq!(
        decks.starts(),
        vec![original.clone()],
        "automatic restore must not start an agent the forecast said would not come back: {status}"
    );
    assert!(
        common::agent_records_on(&decks.live.attach_socket).is_empty(),
        "nothing runs after the restart: {status}"
    );
    decks.item_for(&attempt);
    let outcome = status["outcomes"]
        .as_array()
        .and_then(|outcomes| outcomes.iter().find(|o| o["attempt"] == attempt.as_str()))
        .unwrap_or_else(|| panic!("the warned agent's outcome is reported: {status}"));
    assert_eq!(outcome["outcome"], "not_restored", "{status}");
    assert_eq!(outcome["reason"], "outside-launcher", "{status}");
    assert!(
        !status["claimed"]
            .as_array()
            .is_some_and(|claimed| claimed.contains(&json!(attempt))),
        "the plan claims no slot for it: {status}"
    );
}

/// Scenario: Observe a scripted Claude's named pane under an attached TUI, restart its daemon, and attach a fresh TUI to the replacement daemon. Open Interrupted work with I, press s to see the two restore choices without starting anything, then o to bring back the named pane with exactly the Restore-only note as its first inbox message.
#[spec("journal/restore/015")]
#[test]
fn journal_restore_015_restore_only_from_the_tui_shows_the_named_pane_and_first_note() {
    use dot_agent_deck::interrupted_work::{
        INTERRUPTED_WORK_TITLE, RESTORE_AND_CONTINUE, RESTORE_ONLY, restore_question,
    };

    const NAME: &str = "restore-tui-015";
    let mut decks = Decks::start();
    let original = decks.start_pane(NAME);
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    let before = restore_tui(&decks, "tui-before-015.toml");
    assert!(
        before.wait_for_grid_predicate_within(common::child_boot_budget(), |grid| {
            common::label_in_box_top_border(grid, NAME)
        }),
        "the original agent must be visibly attached before restart:\n{}",
        before.snapshot_grid()
    );
    // Signal only the daemon this fixture owns, while its TUI is attached.
    assert_eq!(
        unsafe { libc::kill(decks.live.pid() as libc::pid_t, libc::SIGTERM) },
        0
    );
    assert!(
        decks
            .live
            .wait_for_exit(common::load_scaled(Duration::from_secs(20))),
        "the attached daemon must stop"
    );
    // DaemonProc assigns fresh socket paths per lifetime, so reattach a new TUI
    // to the new endpoints; this is deliberately not a same-process reconnect test.
    drop(before);
    let mut next = daemon(&decks.state, &decks.path);
    assert!(next.is_alive_public());
    decks.gone.push(std::mem::replace(&mut decks.live, next));
    let id = string(&decks.item_for(&attempt), "id");
    let attached = restore_tui(&decks, "tui-after-015.toml");
    attached.wait_until_grid("the restart's interrupted item", |grid| {
        grid.contains("interrupted item")
    });
    attached.send_keys(b"I");
    attached.wait_until_grid("the stopped agent in Interrupted work", |grid| {
        grid.contains(INTERRUPTED_WORK_TITLE) && grid.contains(NAME)
    });
    attached.send_keys(b"s");
    attached.wait_until_grid("the restore question and both choices", |grid| {
        grid.contains(&restore_question(NAME))
            && grid.contains(RESTORE_AND_CONTINUE)
            && grid.contains(RESTORE_ONLY)
    });
    assert_eq!(decks.starts().len(), 1, "asking alone starts nothing");
    assert!(decks.inbox(None).is_empty(), "asking alone sends nothing");
    attached.send_keys(b"o");
    let budget = common::load_scaled(Duration::from_secs(60));
    assert!(
        attached.wait_for_grid_predicate_within(budget, |grid| {
            !grid.contains(&restore_question(NAME)) && common::label_in_box_top_border(grid, NAME)
        }),
        "Restore only must reveal the named dashboard pane:\n{}",
        attached.snapshot_grid()
    );
    let starts = decks.starts();
    assert_eq!(starts.len(), 2, "one resumed launch: {starts:?}");
    let resumed = starts
        .iter()
        .find(|s| s["pane"] != original["pane"])
        .unwrap();
    let resumed = decks.wait_start(&string(resumed, "pane"));
    assert_eq!(
        resumed["argv"],
        json!(["--resume", SESSION, "--model", "restore-synthetic"])
    );
    assert_eq!(resumed["cwd"], original["cwd"]);
    assert_eq!(resumed["resume_env"], json!([]));
    decks.assert_first_message(&resumed, "restart note", ONLY_NOTE);
    decks.assert_gone_from_list(&id);
}

/// Scenario: A person opens Interrupted work in the attached TUI for a non-resumable unit and confirms Start over with w. The named pane appears and receives its saved task once; wait for the interrupted item to leave the list as the daemon finishes the start-over request.
#[spec("journal/restore/014")]
#[test]
fn journal_restore_014_a_person_can_start_over_from_the_attached_tui() {
    let mut decks = Decks::start();
    let attempt = dispatched_unit(&decks, "person-tui-start-over");
    cannot_resume(&decks, &attempt);
    decks.restart();
    let item = decks.item_for(&attempt);
    let id = string(&item, "id");
    let name = string(&item, "name");
    let attached = restore_tui(&decks, "person-start-over.toml");
    attached.wait_until_grid("interrupted work offered to the person", |grid| {
        grid.contains("interrupted item")
    });
    attached.send_keys(b"I");
    attached.wait_until_grid("the interrupted unit", |grid| {
        grid.contains("Interrupted work") && grid.contains(&name)
    });
    attached.send_keys(b"s");
    attached.wait_until_grid("the start-over confirmation", |grid| {
        grid.contains(&dot_agent_deck::interrupted_work::start_over_question(
            &name,
        ))
    });
    assert_eq!(decks.starts().len(), 1, "asking starts nothing");
    assert!(decks.inbox(None).is_empty());
    attached.send_keys(b"w");
    assert!(
        attached
            .wait_for_grid_predicate_within(common::load_scaled(Duration::from_secs(60)), |grid| {
                common::label_in_box_top_border(grid, &name)
            }),
        "a person's Start over must show the named pane:\n{}",
        attached.snapshot_grid()
    );
    assert!(
        common::wait_until(common::child_boot_budget(), || decks.starts().len() == 2),
        "the fresh stand-in must write its start record"
    );
    let fresh = decks
        .starts()
        .into_iter()
        .find(|s| s["argv"] == json!([]))
        .unwrap();
    let fresh = decks.wait_start(&string(&fresh, "pane"));
    decks.assert_first_message(&fresh, "saved task", TASK);
    decks.assert_gone_from_list(&id);
    assert_eq!(decks.starts().len(), 2);
}

/// Scenario: Attach the TUI after an automatic fresh start that held a unit's task. A person selects its named card and presses T; the screen says Saved task sent and the agent receives exactly one saved task without another launch.
#[spec("journal/restore/104")]
#[test]
fn journal_restore_104_a_person_can_send_the_saved_task_from_the_attached_tui() {
    let mut decks = Decks::start();
    let attempt = dispatched_unit(&decks, "person-tui-send-task");
    let original = decks.starts().into_iter().next().unwrap();
    cannot_resume(&decks, &attempt);
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let fresh = decks
        .starts()
        .into_iter()
        .find(|s| s["pane"] != original["pane"])
        .unwrap();
    let fresh = decks.wait_start(&string(&fresh, "pane"));
    let records = common::agent_records_on(&decks.live.attach_socket);
    let name = records
        .iter()
        .find(|r| r.id == string(&fresh, "agent"))
        .and_then(|r| r.display_name.as_deref())
        .expect("named unit card");
    let attached = restore_tui(&decks, "person-send-task.toml");
    attached.wait_until_grid("the named card and fresh-start notice", |grid| {
        common::label_in_box_top_border(grid, name)
            && grid.contains("Started over without their conversations")
    });
    assert!(decks.inbox(None).is_empty());
    // The only agent is the first sidebar card. A single card click selects
    // it in command mode; clicking its PTY would instead focus its input.
    attached.click(5, 2);
    attached.send_keys(b"T");
    attached.wait_until_grid("the person's saved-task delivery", |grid| {
        grid.contains("Saved task sent.")
    });
    decks.assert_first_message(&fresh, "saved task", TASK);
    assert_eq!(decks.starts().len(), 2);
}

/// Scenario: After a restart a scripted Claude acknowledges the resume arguments but reports a different conversation. Restore reports not-resumed, stops the blank agent before sending any inbox message, and leaves the old item visible with Start over offered.
#[spec("journal/restore/012")]
#[test]
fn journal_restore_012_a_different_session_is_stopped_without_a_first_message() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-wrong-012");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart();
    std::fs::write(decks.root.join("wrong-session"), "").unwrap();
    let id = string(&decks.item_for(&attempt), "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "not-resumed");
    assert!(
        reply["interrupted_restore"]["refused"][0]["message"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("conversation"),
        "explain the lost conversation: {reply}"
    );
    let starts = decks.starts();
    assert_eq!(starts.len(), 2, "one attempted resume: {starts:?}");
    let blank = starts
        .iter()
        .find(|s| s["pane"] != original["pane"])
        .unwrap();
    assert_eq!(blank["session"], WRONG_SESSION);
    assert_eq!(blank["argv"][0], "--resume");
    assert_eq!(blank["argv"][1], SESSION);
    let blank_id = string(blank, "agent");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !common::agent_records_on(&decks.live.attach_socket)
                .iter()
                .any(|r| r.id == blank_id)
        }),
        "failed resume must stop its blank agent"
    );
    let pid = blank["pid"].as_u64().unwrap() as libc::pid_t;
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            // SAFETY: signal 0 only probes this fixture's recorded pid.
            (unsafe { libc::kill(pid, 0) }) == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        }),
        "failed resume removed its card but left the blank process running"
    );
    assert!(
        decks.inbox(None).is_empty(),
        "failed restore posts nothing, even in recent inbox history"
    );
    let kept = decks.item_for(&attempt);
    assert_eq!(
        kept["agents"][0]["restore"]["kind"], "start_over",
        "failed resume offers Start over: {kept}"
    );
    let show = decks.person(&["interrupted", "show", &id]);
    exit(&show, 0);
    assert!(
        text(&show).contains("Start over in this worktree"),
        "{}",
        text(&show)
    );
}

/// Scenario: Stop the deck, take the agent's program away and start the deck again. The deck cannot bring the agent back and says that its program did not start; a person's Restore while the program is missing, and again while the system cannot run it, is refused the same way and the agent still offers its conversation. With the program back, Restore resumes that conversation.
#[spec("journal/restore/298")]
#[test]
fn journal_restore_298_a_program_that_is_back_is_restored_into_its_conversation() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-missing-298");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    // Only the fixture's own `claude` is ever found, so that taking it away
    // leaves none, whatever the machine has installed.
    let kept: Vec<_> = std::env::split_paths(&decks.path)
        .filter(|dir| *dir == decks.bin || !dir.join("claude").exists())
        .collect();
    decks.path = std::env::join_paths(kept).unwrap().into_string().unwrap();
    let program = decks.bin.join("claude");
    let aside = decks.bin.join("claude-aside");
    std::fs::rename(&program, &aside).unwrap();

    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    let outcome = &status["outcomes"][0];
    assert_eq!(outcome["attempt"], attempt.as_str(), "{status}");
    assert_eq!(outcome["outcome"], "not_restored", "{status}");
    assert_eq!(outcome["reason"], "program-not-started", "{status}");

    let resumable = |decks: &Decks| {
        let item = decks.item_for(&attempt);
        assert_eq!(
            item["agents"][0]["restore"],
            json!({"kind":"resume"}),
            "its conversation is still offered: {item}"
        );
        string(&item, "id")
    };
    let id = resumable(&decks);
    let missing = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&missing, &attempt, "program-not-started");

    // There, and not something the system can run.
    std::fs::write(&program, "#!/nonexistent/interpreter-298\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let id = resumable(&decks);
    let blocked = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&blocked, &attempt, "program-not-started");
    assert_eq!(decks.starts().len(), 1, "no agent ran in between");

    std::fs::rename(&aside, &program).unwrap();
    let id = resumable(&decks);
    let restored = decks.person(&["interrupted", "restore", &id, "--only", "--yes"]);
    exit(&restored, 0);
    let back = decks.restored_start(&string(&original, "pane"));
    assert_eq!(back["session"], original["session"], "{back}");
}

/// The confirmation bound the startup-question tests run with, and how long
/// they leave a question unanswered: well past it.
const QUESTION_BOUND: &str = "4";
const PAST_THE_BOUND: Duration = Duration::from_secs(10);

impl Decks {
    /// Restores `attempt` of the item `id`, whose agent asks whether to trust
    /// its folder, and answers the agent the deck says is waiting there.
    fn restore_to_the_question(&self, id: &str, attempt: &str) -> Value {
        let reply = final_reply(self, restore_request(id, attempt));
        let outcome = &reply["interrupted_restore"];
        assert_eq!(outcome["restored"], json!([]), "{reply}");
        assert_eq!(outcome["refused"], json!([]), "{reply}");
        let waiting = outcome["waiting"][0].clone();
        assert_eq!(waiting["attempt"], attempt, "{reply}");
        assert_eq!(
            self.item_for(attempt)["agents"][0]["waiting"],
            waiting,
            "the item stays listed and says so"
        );
        waiting
    }

    fn runs(&self, agent: &str) -> bool {
        common::agent_records_on(&self.live.attach_socket)
            .iter()
            .any(|record| record.id == agent)
    }

    /// The start that ran as `waiting`'s pane.
    fn start_of(&self, waiting: &Value) -> Value {
        self.starts()
            .into_iter()
            .find(|start| start["pane"] == waiting["pane_id"])
            .expect("the waiting agent was started")
    }

    /// Waits until `attempt` is listed with no agent waiting, still offered
    /// for Restore, with nothing sent and no agent left running.
    fn assert_offered_again(&self, attempt: &str) {
        let observed = RefCell::new(Value::Null);
        assert!(
            common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
                *observed.borrow_mut() = self.item_for(attempt);
                observed.borrow()["agents"][0]["waiting"].is_null()
                    && common::agent_records_on(&self.live.attach_socket).is_empty()
            }),
            "the start that waited is over: {}",
            observed.borrow()
        );
        assert_eq!(
            observed.borrow()["agents"][0]["restore"],
            json!({"kind":"resume"}),
            "the conversation is still offered"
        );
        assert!(self.inbox(None).is_empty(), "nothing is sent to it");
    }
}

/// Scenario: After a restart a scripted Claude asks whether to trust its folder, and nobody answers for longer than a restore's time. The restore answers that the agent waits for the person, `daemon status` and the list say so, a second agent is restored meanwhile, and a second Restore or a dismissal of the waiting one is refused; once the question is answered the agent is back with its restart note and the item leaves the list.
#[spec("journal/restore/303")]
#[test]
fn journal_restore_303_a_restore_waits_at_the_trust_question_until_it_is_answered() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-trust-303");
    let folder = decks.folder("second-303");
    let second = decks.start_pane_with("restore-second-303", &folder, &decks.command());
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    let other = string(&decks.attempt(&string(&second, "agent")), "attempt");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", QUESTION_BOUND)]);
    let trust = decks.root.join("trust-question");
    std::fs::write(&trust, SESSION).unwrap();
    let id = string(&decks.item_for(&attempt), "id");
    let began = std::time::Instant::now();
    let waiting = decks.restore_to_the_question(&id, &attempt);
    let agent = string(&waiting, "agent_id");
    assert!(decks.inbox(None).is_empty(), "nothing is sent to it yet");

    let status = decks.person(&["daemon", "status"]);
    exit(&status, 0);
    assert!(
        text(&status).contains("Started again, and waiting for your answer in its pane."),
        "{}",
        text(&status)
    );
    let show = decks.person(&["interrupted", "show", &id]);
    exit(&show, 0);
    assert!(
        text(&show).contains("Started again, and waiting for your answer in its pane."),
        "{}",
        text(&show)
    );
    assert_refused(
        &final_reply(&decks, restore_request(&id, &attempt)),
        &attempt,
        "already-restoring",
    );
    let dismissed = decks.person(&["interrupted", "dismiss", &id]);
    assert!(
        text(&dismissed).contains("is waiting for your answer in its pane"),
        "{}",
        text(&dismissed)
    );

    let other_id = string(&decks.item_for(&other), "id");
    let reply = final_reply(&decks, restore_request(&other_id, &other));
    assert_eq!(
        reply["interrupted_restore"]["restored"][0]["attempt"],
        other.as_str(),
        "another agent is restored while the first waits: {reply}"
    );

    assert!(common::wait_until(
        common::load_scaled(Duration::from_secs(30)),
        || began.elapsed() > PAST_THE_BOUND
    ));
    assert!(decks.runs(&agent), "it is kept past the restore's time");
    let resumed = decks.start_of(&waiting);
    std::fs::remove_file(&trust).unwrap();
    decks.assert_first_message(&resumed, "restart note", CONTINUE_NOTE);
    decks.assert_gone_from_list(&id);
    assert_eq!(resumed["session"], SESSION);
    assert!(decks.runs(&agent), "the same agent is back");
    assert_eq!(decks.starts().len(), 4, "each agent was started again once");
}

/// Scenario: Restart the deck with automatic restore on and a scripted Claude that asks whether to trust its folder. The automatic restore says it started the agent and it waits for the person, and settles; once the question is answered the same outcome reads as restored and the item leaves the list.
#[spec("journal/restore/304")]
#[test]
fn journal_restore_304_the_automatic_restore_goes_on_past_a_startup_question() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-trust-304");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    let trust = decks.root.join("trust-question");
    std::fs::write(&trust, "").unwrap();
    decks.restart_auto(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", QUESTION_BOUND)]);
    let status = decks.auto_status("settled");
    assert_eq!(status["outcomes"][0]["outcome"], "waiting", "{status}");
    let id = string(&decks.item_for(&attempt), "id");
    std::fs::remove_file(&trust).unwrap();
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            decks.auto_status("settled")["outcomes"][0]["outcome"] == "restored"
        }),
        "the answered agent is back: {}",
        decks.list()
    );
    decks.assert_gone_from_list(&id);
    assert_eq!(decks.auto_successor(&original)["session"], SESSION);
}

/// Scenario: After a restart, start a scripted Claude over while it asks whether to trust its folder. Start over answers that it waits for the person; once the question is answered the new agent is in a conversation of its own and the item leaves the list.
#[spec("journal/restore/304")]
#[test]
fn journal_restore_304_start_over_waits_at_the_startup_question() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-trust-304");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", QUESTION_BOUND)]);
    let trust = decks.root.join("trust-question");
    std::fs::write(&trust, "").unwrap();
    let id = string(&decks.item_for(&attempt), "id");
    let reply = final_reply(
        &decks,
        json!({"op":"start-over-interrupted", "id":id, "agent":attempt, "dry_run":false}),
    );
    let waiting = &reply["interrupted_start_over"]["waiting"];
    assert_eq!(waiting["attempt"], attempt.as_str(), "{reply}");
    std::fs::remove_file(&trust).unwrap();
    decks.assert_gone_from_list(&id);
    assert_ne!(decks.start_of(waiting)["session"], SESSION);
    assert!(decks.runs(&string(waiting, "agent_id")));
}

/// Scenario: After a restart, start a scripted Codex over while it asks whether to trust its folder. Start over answers that it waits for the person and the item stays listed; declining leaves the item offered as before, and starting it over again and answering brings the new agent up and takes the item off the list.
#[spec("journal/restore/304")]
#[test]
fn journal_restore_304_a_codex_start_over_waits_at_the_startup_question() {
    let mut decks = Decks::start();
    decks.install_codex();
    let attempt = decks.start_codex("restore-codex-304", "exec codex-launcher");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", QUESTION_BOUND)]);
    let trust = decks.root.join("codex-trust-question");
    std::fs::write(&trust, "").unwrap();
    let id = string(&decks.item_for(&attempt), "id");
    let request = json!({
        "op":"start-over-interrupted", "id":id, "agent":attempt, "dry_run":false
    });
    let reply = final_reply(&decks, request.clone());
    assert_eq!(
        reply["interrupted_start_over"]["waiting"]["attempt"],
        attempt.as_str(),
        "{reply}"
    );
    assert_eq!(string(&decks.item_for(&attempt), "id"), id);
    let declined = decks.root.join("trust-declined");
    std::fs::write(&declined, "").unwrap();
    decks.assert_offered_again(&attempt);

    std::fs::remove_file(&declined).unwrap();
    let reply = final_reply(&decks, request);
    let waiting = &reply["interrupted_start_over"]["waiting"];
    assert_eq!(waiting["attempt"], attempt.as_str(), "{reply}");
    std::fs::remove_file(&trust).unwrap();
    decks.assert_gone_from_list(&id);
    assert!(decks.runs(&string(waiting, "agent_id")));
}

/// Scenario: A restored Claude waits at its trust question and the person declines, so it exits. The item stays listed and still offers Restore, nothing was sent, and the same restore works once the question is answered.
#[spec("journal/restore/313")]
#[test]
fn journal_restore_313_declining_the_startup_question_leaves_the_item() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-declined-313");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", QUESTION_BOUND)]);
    std::fs::write(decks.root.join("trust-question"), "").unwrap();
    let id = string(&decks.item_for(&attempt), "id");
    decks.restore_to_the_question(&id, &attempt);
    std::fs::write(decks.root.join("trust-declined"), "").unwrap();
    decks.assert_offered_again(&attempt);

    std::fs::remove_file(decks.root.join("trust-question")).unwrap();
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_eq!(
        reply["interrupted_restore"]["restored"][0]["attempt"],
        attempt.as_str(),
        "{reply}"
    );
    decks.assert_gone_from_list(&id);
}

/// Scenario: A restored Claude waits at its trust question and the person closes its pane. The item stays listed and still offers Restore, and no agent is left running.
#[spec("journal/restore/313")]
#[test]
fn journal_restore_313_closing_the_pane_at_the_startup_question_leaves_the_item() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-closed-313");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", QUESTION_BOUND)]);
    std::fs::write(decks.root.join("trust-question"), "").unwrap();
    let id = string(&decks.item_for(&attempt), "id");
    let waiting = decks.restore_to_the_question(&id, &attempt);
    let closed = inbox::attach(
        &decks.live,
        json!({"op":"stop-agent", "id":waiting["agent_id"], "keep_worktree":true}),
    );
    assert_eq!(closed["ok"], true, "{closed}");
    decks.assert_offered_again(&attempt);
}

/// Scenario: Stop the deck, and in a second run kill it, while a restored Claude waits at its trust question. After the restart the one item is listed as before, still offers Restore, and lists nothing for the agent that waited; restoring it brings back one agent.
#[spec("journal/restore/313")]
#[test]
fn journal_restore_313_a_restart_at_the_startup_question_leaves_one_item() {
    for crash in [false, true] {
        let mut decks = Decks::start();
        let original = decks.start_pane("restore-stopped-313");
        let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
        let bound = [("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", QUESTION_BOUND)];
        decks.restart_with(&bound);
        let trust = decks.root.join("trust-question");
        std::fs::write(&trust, "").unwrap();
        let id = string(&decks.item_for(&attempt), "id");
        decks.restore_to_the_question(&id, &attempt);
        if crash {
            // SAFETY: this fixture owns the exact daemon pid being signalled.
            assert_eq!(
                unsafe { libc::kill(decks.live.pid() as libc::pid_t, libc::SIGKILL) },
                0
            );
            assert!(decks.live.wait_for_exit(common::child_boot_budget()));
            let next = daemon_with(&decks.state, &decks.path, &bound);
            decks.gone.push(std::mem::replace(&mut decks.live, next));
        } else {
            decks.restart_with(&bound);
        }
        std::fs::remove_file(&trust).unwrap();
        let list = decks.list();
        assert_eq!(
            list["items"].as_array().map(Vec::len),
            Some(1),
            "crash {crash}: the agent that waited is no item of its own: {list}"
        );
        let agents = &decks.item_for(&attempt)["agents"];
        assert_eq!(agents.as_array().map(Vec::len), Some(1), "{agents}");
        assert_eq!(agents[0]["restore"], json!({"kind":"resume"}), "{agents}");
        let reply = final_reply(&decks, restore_request(&id, &attempt));
        assert_eq!(
            reply["interrupted_restore"]["restored"][0]["attempt"],
            attempt.as_str(),
            "crash {crash}: {reply}"
        );
        assert_eq!(common::agent_records_on(&decks.live.attach_socket).len(), 1);
        decks.assert_gone_from_list(&id);
    }
}

#[cfg(target_os = "linux")]
struct Survivor {
    pid: u32,
    start: u64,
}

#[cfg(target_os = "linux")]
impl Drop for Survivor {
    fn drop(&mut self) {
        if dot_agent_deck::platform::proc::process_start_of(self.pid) == Some(self.start) {
            // SAFETY: exact fixture child, still carrying its recorded identity.
            unsafe {
                libc::kill(self.pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

/// Scenario: A scripted agent leaves a capped child in its old session but outside the process group stopped with the daemon. After the restart Restore refuses still-running, starts no second agent, sends no message, and keeps the item available.
#[cfg(target_os = "linux")]
#[spec("journal/restore/013")]
#[test]
fn journal_restore_013_an_old_session_descendant_blocks_a_second_writer() {
    let mut decks = Decks::start();
    std::fs::write(decks.root.join("survive-stop"), "").unwrap();
    let original = decks.start_pane("restore-survivor-013");
    let path = decks.root.join("survivor.json");
    assert!(common::wait_until(common::child_boot_budget(), || path.is_file()));
    let child: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let pid = child["pid"].as_u64().unwrap() as u32;
    let survivor = Survivor {
        pid,
        start: dot_agent_deck::platform::proc::process_start_of(pid).expect("fixture child exists"),
    };
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart();
    assert_eq!(
        dot_agent_deck::platform::proc::process_start_of(pid),
        Some(survivor.start),
        "premise: the old agent child survived daemon shutdown"
    );
    let id = string(&decks.item_for(&attempt), "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "still-running");
    assert_eq!(
        decks.starts().len(),
        1,
        "old process refusal starts nothing"
    );
    assert!(
        decks.inbox(None).is_empty(),
        "old process refusal posts nothing"
    );
    assert_eq!(decks.item_for(&attempt)["id"], id);
    drop(survivor);
}

/// Scenario: Restart a dispatched single-agent unit and replace its saved task with a symlink: Start over refuses task-unsafe and starts nothing. Restore the original owner-only task file, then Start over runs the saved command in the worktree and gives the fresh agent exactly that task as its first inbox message, without a restart note.
#[spec("journal/restore/014")]
#[test]
fn journal_restore_014_start_over_replays_only_a_safely_saved_dispatch_task() {
    let mut decks = Decks::start();
    let caller = route::start(
        &decks.live,
        "restore-dispatcher-014",
        json!({"cwd":decks.repo}),
    );
    inbox::status(&decks.live, &caller, "session_start", "codex");
    inbox::status(&decks.live, &caller, "thinking", "codex");
    let before = route::messages(&decks.live, &caller).len();
    route::cli(
        &decks.live,
        &caller,
        &decks.repo,
        &[
            "dispatch",
            "restore-start-over-014",
            "--single",
            "--command",
            &decks.command(),
            "--agent",
            "claude",
            "--task",
            TASK,
        ],
    );
    assert!(
        common::wait_until(
            common::load_scaled(Duration::from_secs(20)),
            || route::messages(&decks.live, &caller).len() > before
        ),
        "dispatch must finish before restart"
    );
    let unit = decks.wait_dispatched_start();
    let old_attempt = decks.attempt(&string(&unit, "agent"));
    let attempt = string(&old_attempt, "attempt");
    let work = string(&old_attempt, "work");
    let worktree = PathBuf::from(string(&unit, "cwd"));
    let task_path = worktree
        .join(".dot-agent-deck")
        .join(format!("dispatch-task-{work}.md"));
    assert_eq!(
        std::fs::read_to_string(&task_path).unwrap(),
        TASK,
        "premise: original dispatch saved this task"
    );
    decks.restart();
    drop(caller);
    let item = decks.item_for(&attempt);
    assert_eq!(item["kind"], "unit", "real dispatch item: {item}");
    let id = string(&item, "id");
    let kept = task_path.with_extension("kept");
    std::fs::rename(&task_path, &kept).unwrap();
    std::os::unix::fs::symlink(&kept, &task_path).unwrap();
    let reply = final_reply(
        &decks,
        json!({
            "op":"start-over-interrupted", "id":id, "agent":attempt, "dry_run":false
        }),
    );
    assert_eq!(
        reply["interrupted_start_over"]["refused"]["reason"], "task-unsafe",
        "symlinked task must be refused: {reply}"
    );
    assert!(
        reply["interrupted_start_over"]["started"].is_null(),
        "{reply}"
    );
    assert_eq!(decks.starts().len(), 1, "unsafe task starts nothing");
    assert!(decks.inbox(None).is_empty(), "unsafe task posts nothing");
    assert_eq!(decks.item_for(&attempt)["id"], id);
    std::fs::remove_file(&task_path).unwrap();
    std::fs::rename(&kept, &task_path).unwrap();
    let started = decks.person(&[
        "interrupted",
        "start-over",
        &id,
        "--agent",
        &attempt,
        "--yes",
    ]);
    exit(&started, 0);
    // Start over returns after spawn; the stand-in writes its sentinel next.
    common::wait_until(common::child_boot_budget(), || decks.starts().len() >= 2);
    let starts = decks.starts();
    assert_eq!(starts.len(), 2, "Start over launches once: {starts:?}");
    let fresh = starts.iter().find(|s| s["pane"] != unit["pane"]).unwrap();
    let fresh = decks.wait_start(&string(fresh, "pane"));
    // Changed in round 3 (audit B3): a fresh start of Claude is started
    // under a new id the deck chose, which its first report names.
    let argv = fresh["argv"].as_array().unwrap();
    assert_eq!(argv.len(), 4, "{fresh}");
    assert_eq!(argv[0], "--session-id", "{fresh}");
    assert_eq!(fresh["session"], argv[1], "it reported the new id: {fresh}");
    assert_ne!(argv[1], SESSION, "not the old conversation: {fresh}");
    assert_eq!(
        &argv[2..],
        &[json!("--model"), json!("restore-synthetic")],
        "fresh launch gets no resume arguments"
    );
    assert_eq!(fresh["cwd"], unit["cwd"], "saved worktree");
    decks.assert_first_message(&fresh, "saved task", TASK);
    for message in decks.inbox(Some(&string(&fresh, "pane"))) {
        assert_ne!(message["from"]["reason"], "restart note");
        let text = message["text"].as_str().unwrap();
        assert!(
            !text.contains(CONTINUE_NOTE) && !text.contains(ONLY_NOTE),
            "a fresh agent gets no restart note: {text}"
        );
    }
    decks.assert_gone_from_list(&id);
}

/// Scenario: Dispatch a team, restart the deck and choose Start over for its lead: it starts fresh in its worktree with one message naming a file that holds its role, its team and exactly the unit's task, and its report reaches the restored dispatcher. It is refused while the team's configuration is not approved. A worker of that team starts over with no task.
#[spec("journal/restore/014")]
#[test]
fn journal_restore_014_a_dispatched_teams_lead_starts_over_with_the_units_task() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("dispatcher-014-team");
    let (lead, _) = decks.dispatch_team(&dispatcher, "team-014", false);
    let (_, worker) = decks.delegate_task(&lead, "WORKER-TASK-014");
    let attempt_of = |started: &Value| string(&decks.attempt(&string(started, "agent")), "attempt");
    let (lead_attempt, worker_attempt) = (attempt_of(&lead), attempt_of(&worker));
    let dispatcher_attempt = attempt_of(&dispatcher);
    decks.restart();
    let dispatcher = decks.restore_member(&dispatcher, &dispatcher_attempt);
    let item = decks.item_for(&lead_attempt);
    assert_eq!(
        item["kind"], "unit",
        "the team is a dispatched unit: {item}"
    );
    let id = string(&item, "id");
    let before = decks.starts().len();
    let contexts = || {
        let folder = PathBuf::from(string(&lead, "cwd")).join(".dot-agent-deck");
        std::fs::read_dir(folder).unwrap().count()
    };
    let files = contexts();
    let repo = decks.repo.to_string_lossy().into_owned();
    exit(&decks.person(&["trust", "revoke", &repo]), 0);
    let refused = inbox::attach(&decks.live, start_over_request(&id, &lead_attempt));
    assert_eq!(
        start_over_refusal(&refused),
        "team-not-approved",
        "{refused}"
    );
    assert!(
        refused.to_string().contains("trust approve"),
        "it says how to approve the team: {refused}"
    );
    let lead_start_over = [
        "interrupted",
        "start-over",
        &id,
        "--agent",
        &lead_attempt,
        "--yes",
    ];
    let said = decks.person(&lead_start_over);
    assert!(!said.status.success(), "{}", text(&said));
    let said = String::from_utf8_lossy(&said.stderr).into_owned();
    let command = refused["interrupted_start_over"]["refused"]["message"]
        .as_str()
        .and_then(|message| message.split(" with: ").nth(1))
        .expect("the refusal ends with the command");
    assert!(
        command.ends_with("--orchestration restore-team"),
        "{command}"
    );
    assert!(
        said.trim_end().ends_with(command),
        "the whole command: {said}"
    );
    decks.live.approve_project_trust(&decks.repo);
    assert_eq!(decks.starts().len(), before, "nothing was started");
    assert_eq!(contexts(), files, "no file was left behind");

    let known: Vec<String> = decks.starts().iter().map(|s| string(s, "pane")).collect();
    exit(
        &decks.person(&[
            "interrupted",
            "start-over",
            &id,
            "--agent",
            &lead_attempt,
            "--yes",
        ]),
        0,
    );
    let fresh = RefCell::new(None);
    assert!(
        common::wait_until(common::child_boot_budget(), || {
            *fresh.borrow_mut() = decks
                .starts()
                .into_iter()
                .find(|s| !known.contains(&string(s, "pane")));
            fresh.borrow().is_some()
        }),
        "the lead must start"
    );
    let fresh = decks.wait_start(&string(&fresh.into_inner().unwrap(), "pane"));
    assert_eq!(fresh["cwd"], lead["cwd"], "in the unit's worktree");
    assert_ne!(fresh["session"], lead["session"], "a new conversation");
    let messages: Vec<Value> = decks
        .inbox(Some(&string(&fresh, "pane")))
        .into_iter()
        .filter(|m| m["bind_agent"] == fresh["agent"])
        .collect();
    assert_eq!(messages.len(), 1, "one first message: {messages:?}");
    assert_eq!(messages[0]["from"]["reason"], "saved task", "{messages:?}");
    let told = string(&messages[0], "text");
    let named = told
        .lines()
        .find_map(|line| line.strip_prefix("Read "))
        .and_then(|line| line.split_whitespace().next())
        .unwrap_or_else(|| panic!("the message must name the file: {told}"));
    let context =
        std::fs::read_to_string(PathBuf::from(string(&fresh, "cwd")).join(named)).unwrap();
    assert!(
        context.contains("coder") && context.contains("dot-agent-deck delegate"),
        "its role and team: {context}"
    );
    let (_, task) = context.split_once("\n## Your task\n\n").unwrap();
    assert_eq!(task.trim_end(), "TEAM-UNIT-TASK", "exactly the unit's task");

    let reply = final_reply(&decks, start_over_request(&id, &worker_attempt));
    let started = &reply["interrupted_start_over"]["started"];
    let pane = string(started, "pane_id");
    assert!(
        decks
            .inbox(Some(&pane))
            .iter()
            .all(|m| m["from"]["reason"] != "saved task"),
        "the unit's task is the lead's: {reply}"
    );

    exit(
        &decks.actor(
            &fresh,
            &["work-done", "--done", "--task", "TEAM-UNIT-REPORT-014"],
        ),
        0,
    );
    let received = decks.actor(&dispatcher, &["inbox", "fetch"]);
    assert!(
        text(&received).contains("TEAM-UNIT-REPORT-014"),
        "the lead's report must reach its dispatcher: {}",
        text(&received)
    );
}

fn start_over_request(id: &str, attempt: &str) -> Value {
    json!({"op":"start-over-interrupted", "id":id, "agent":attempt, "dry_run":false})
}

/// The single refusal of a whole restore request (no attempt named).
fn assert_whole_refusal(reply: &Value, reason: &str) {
    let outcome = &reply["interrupted_restore"];
    assert_eq!(outcome["restored"], json!([]), "{reply}");
    let refused = outcome["refused"].as_array().expect("an outcome");
    assert_eq!(
        refused.len(),
        1,
        "one bounded whole-request refusal: {reply}"
    );
    assert!(refused[0]["attempt"].is_null(), "{reply}");
    assert_eq!(refused[0]["reason"], reason, "{reply}");
}

/// The reason a start-over request was refused for.
fn start_over_refusal(reply: &Value) -> String {
    let outcome = &reply["interrupted_start_over"];
    assert!(outcome["started"].is_null(), "refused: {reply}");
    string(&outcome["refused"], "reason")
}

/// Scenario: Restart a scripted Claude and ask the CLI to restore it with the same --agent twice, then send restore requests naming 17 agents, an over-long id, and five thousand agents. Each is refused whole as bad-selection with one small answer, and nothing is started or sent.
#[spec("journal/restore/019")]
#[test]
fn journal_restore_019_a_repeated_or_oversized_selection_is_refused_whole() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-select-019");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart();
    let id = string(&decks.item_for(&attempt), "id");

    let twice = decks.person(&[
        "interrupted",
        "restore",
        &id,
        "--continue",
        "--yes",
        "--agent",
        &attempt,
        "--agent",
        &attempt,
    ]);
    exit(&twice, 1);
    assert!(
        text(&twice).contains("named an agent twice"),
        "{}",
        text(&twice)
    );

    let long = "x".repeat(129);
    let many: Vec<String> = (0..17).map(|n| format!("{attempt}{n}")).collect();
    let flood: Vec<String> = (0..5000).map(|n| format!("x{n}")).collect();
    for agents in [
        json!([attempt.clone(), attempt.clone()]),
        json!(many),
        json!([long]),
        json!(flood),
    ] {
        let reply = final_reply(
            &decks,
            json!({"op":"restore-interrupted", "id":id, "agents":agents, "mode":"continue", "dry_run":false}),
        );
        assert_whole_refusal(&reply, "bad-selection");
        assert!(
            serde_json::to_vec(&reply).unwrap().len() < 4096,
            "a small answer, not one refusal per selector: {reply}"
        );
    }
    assert_eq!(
        decks.starts().len(),
        1,
        "a refused selection starts nothing"
    );
    assert!(decks.inbox(None).is_empty(), "and sends nothing");
    assert_eq!(decks.item_for(&attempt)["id"], id);
}

/// Scenario: Restart a scripted Claude, then hold a Start over request after it has read the item but before it starts anything. Restore and continue brings the agent back meanwhile; released, the held Start over reads the item again, finds it no longer interrupted, and starts nothing, so exactly one agent and one restart note exist.
#[spec("journal/restore/020")]
#[test]
fn journal_restore_020_a_request_prepared_before_a_restore_rechecks_before_it_starts() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-stale-020");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    let barrier = decks.root.join("start-over-barrier");
    let reached = barrier.with_extension("reached");
    decks.restart_with(&[(
        "DOT_AGENT_DECK_TEST_RESTORE_BARRIER",
        barrier.to_str().unwrap(),
    )]);
    let id = string(&decks.item_for(&attempt), "id");
    std::fs::write(&barrier, "").unwrap();
    let socket = decks.live.attach_socket.clone();
    let held = std::thread::spawn({
        let request = start_over_request(&id, &attempt);
        move || {
            let mut socket = UnixStream::connect(socket).unwrap();
            let budget = common::load_scaled(Duration::from_secs(120));
            socket.set_read_timeout(Some(budget)).unwrap();
            let body = serde_json::to_vec(&request).unwrap();
            socket
                .write_all(&[dot_agent_deck::daemon_protocol::KIND_REQ])
                .unwrap();
            socket
                .write_all(&(body.len() as u32).to_be_bytes())
                .unwrap();
            socket.write_all(&body).unwrap();
            let mut header = [0; 5];
            socket.read_exact(&mut header).unwrap();
            let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
            let mut body = vec![0; len];
            socket.read_exact(&mut body).unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        }
    });
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || reached
            .is_file()),
        "the Start over request must reach its barrier after reading the item"
    );
    let restored = final_reply(&decks, restore_request(&id, &attempt));
    assert_eq!(
        restored["interrupted_restore"]["restored"]
            .as_array()
            .map(Vec::len),
        Some(1),
        "the restore goes ahead: {restored}"
    );
    std::fs::remove_file(&barrier).unwrap();
    let late = held.join().unwrap();
    assert_eq!(
        start_over_refusal(&late),
        "not-listed",
        "the held request reads again before starting: {late}"
    );
    assert_eq!(
        decks.starts().len(),
        2,
        "one restored agent, no second writer"
    );
    let resumed = decks
        .starts()
        .into_iter()
        .find(|s| s["pane"] != original["pane"])
        .unwrap();
    decks.assert_first_message(&resumed, "restart note", CONTINUE_NOTE);
}

/// Run `requests` at once, each on its own daemon, and answer every reply.
fn at_once(requests: Vec<(&common::DaemonProc, Value)>) -> Vec<Value> {
    let start = std::sync::Barrier::new(requests.len());
    std::thread::scope(|scope| {
        let handles: Vec<_> = requests
            .into_iter()
            .map(|(daemon, request)| {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    final_reply_on(daemon, request)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

/// Scenario: Two daemons with sockets of their own share one state directory after a restart, and the scripted Claude reports its conversation only after a delay. Restoring one agent from both daemons at once, and restoring two agents that were in one conversation from the two daemons at once, each brings back exactly one agent and refuses the other request.
#[spec("journal/restore/021")]
#[test]
fn journal_restore_021_two_daemons_on_one_state_directory_start_one_writer() {
    // The same attempt, from both daemons.
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-twice-021");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart();
    let other = decks.another_daemon();
    let id = string(&decks.item_for(&attempt), "id");
    std::fs::write(decks.root.join("slow-start"), "3").unwrap();
    let replies = at_once(vec![
        (&decks.live, restore_request(&id, &attempt)),
        (&other, restore_request(&id, &attempt)),
    ]);
    let restored: usize = replies
        .iter()
        .map(|r| {
            r["interrupted_restore"]["restored"]
                .as_array()
                .unwrap()
                .len()
        })
        .sum();
    assert_eq!(restored, 1, "exactly one restore: {replies:?}");
    let refused: Vec<&Value> = replies
        .iter()
        .flat_map(|r| r["interrupted_restore"]["refused"].as_array().unwrap())
        .collect();
    assert_eq!(refused.len(), 1, "{replies:?}");
    assert!(
        matches!(
            refused[0]["reason"].as_str(),
            Some(
                "already-restoring"
                    | "session-in-use"
                    | "directory-in-use"
                    | "not-listed"
                    | "restore-busy"
            )
        ),
        "{replies:?}"
    );
    assert_eq!(decks.starts().len(), 2, "one writer: {:?}", decks.starts());
    drop(other);

    // Two attempts that were in one conversation, one from each daemon.
    let mut decks = Decks::start();
    std::fs::write(decks.root.join("fixed-session"), "").unwrap();
    let first = decks.start_pane("restore-shared-a-021");
    let second_folder = decks.folder("restore-shared-b-021");
    let second = decks.start_pane_with("restore-shared-b-021", &second_folder, &decks.command());
    let first_attempt = string(&decks.attempt(&string(&first, "agent")), "attempt");
    let second_attempt = string(&decks.attempt(&string(&second, "agent")), "attempt");
    assert_eq!(
        first["session"], second["session"],
        "premise: one conversation"
    );
    decks.restart();
    let other = decks.another_daemon();
    let first_id = string(&decks.item_for(&first_attempt), "id");
    let second_id = string(&decks.item_for(&second_attempt), "id");
    assert_ne!(first_id, second_id);
    std::fs::write(decks.root.join("slow-start"), "3").unwrap();
    let replies = at_once(vec![
        (&decks.live, restore_request(&first_id, &first_attempt)),
        (&other, restore_request(&second_id, &second_attempt)),
    ]);
    let restored: usize = replies
        .iter()
        .map(|r| {
            r["interrupted_restore"]["restored"]
                .as_array()
                .unwrap()
                .len()
        })
        .sum();
    assert_eq!(restored, 1, "one writer into the conversation: {replies:?}");
    let refused: Vec<&Value> = replies
        .iter()
        .flat_map(|r| r["interrupted_restore"]["refused"].as_array().unwrap())
        .collect();
    assert_eq!(refused.len(), 1, "{replies:?}");
    // Round 5: one restore acts at a time per state directory, so the
    // other is refused while the first acts, or finds its conversation
    // taken after.
    assert!(
        matches!(
            refused[0]["reason"].as_str(),
            Some("session-in-use" | "restore-busy")
        ),
        "{replies:?}"
    );
    assert_eq!(decks.starts().len(), 3, "{:?}", decks.starts());
    drop(other);
}

/// Scenario: Start scripted Claudes whose recorded commands continue or resume their conversation directly, and one through a wrapper that adds --continue. After a restart, Start over refuses the direct ones without starting anything; the wrapper's agent is started with --continue, so the deck refuses command-reopens, stops it, sends it nothing, and keeps the item listed.
#[spec("journal/restore/022")]
#[test]
fn journal_restore_022_start_over_refuses_a_launch_that_reopens_the_old_conversation() {
    let mut decks = Decks::start();
    let wrapper = decks.bin.join("claude-continue");
    std::fs::write(&wrapper, "#!/bin/sh\nexec claude --continue \"$@\"\n").unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut attempts = Vec::new();
    for (name, command) in [
        (
            "restore-continue-022",
            "exec claude --continue --model restore-synthetic".to_string(),
        ),
        (
            "restore-resume-022",
            format!("exec claude --resume {SESSION} --model restore-synthetic"),
        ),
        (
            "restore-wrapper-022",
            "exec claude-continue --model restore-synthetic".to_string(),
        ),
    ] {
        let started = decks.start_pane_with(
            name,
            &decks.repo,
            &common::capability_export_command(&command),
        );
        assert_eq!(started["session"], SESSION, "premise: {started}");
        attempts.push(string(
            &decks.attempt(&string(&started, "agent")),
            "attempt",
        ));
    }
    decks.restart();
    for attempt in &attempts[..2] {
        let id = string(&decks.item_for(attempt), "id");
        let cli = decks.person(&[
            "interrupted",
            "start-over",
            &id,
            "--agent",
            attempt,
            "--yes",
        ]);
        exit(&cli, 1);
        assert!(
            text(&cli).contains("reopens an earlier conversation"),
            "{}",
            text(&cli)
        );
        let reply = final_reply(&decks, start_over_request(&id, attempt));
        assert_eq!(start_over_refusal(&reply), "command-reopens");
    }
    assert_eq!(decks.starts().len(), 3, "a refused command starts nothing");

    let id = string(&decks.item_for(&attempts[2]), "id");
    let reply = final_reply(&decks, start_over_request(&id, &attempts[2]));
    // Changed in round 3 (audit B3): the shim sees the wrapper's real
    // `--continue` and refuses it, rather than the deck noticing the old
    // conversation afterwards.
    assert_eq!(start_over_refusal(&reply), "command-reopens", "{reply}");
    // The refusal is settled when the shim runs, so the deck may stop the
    // wrapper's agent before it got as far as recording its start.
    let starts = decks.starts();
    assert!(
        (3..=4).contains(&starts.len()),
        "the wrapper started at most once: {starts:?}"
    );
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            common::agent_records_on(&decks.live.attach_socket).is_empty()
        }),
        "the agent that reopened its conversation is stopped"
    );
    assert!(decks.inbox(None).is_empty(), "nothing was sent to it");
    assert_eq!(
        decks.item_for(&attempts[2])["id"],
        id,
        "the item stays listed"
    );
}

/// Whether `pid` is still the process that started at `start`, and has not
/// merely exited waiting to be reaped.
#[cfg(target_os = "linux")]
fn running(pid: u32, start: u64) -> bool {
    dot_agent_deck::platform::proc::process_start_of(pid) == Some(start)
        && std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(')')
                    .and_then(|(_, rest)| rest.trim_start().chars().next())
            })
            .is_some_and(|state| !matches!(state, 'Z' | 'X'))
}

/// Scenario: After a restart, a scripted Claude restored with its conversation starts a child in another process group and a child in its own group that ignores SIGTERM, then reports a different conversation. The failed restore answers not-resumed only once both children are gone; Start over afterwards starts the agent again.
#[cfg(target_os = "linux")]
#[spec("journal/restore/023")]
#[test]
fn journal_restore_023_a_failed_restore_stops_every_process_it_started() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-teardown-023");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart();
    for sentinel in ["wrong-session", "survive-stop", "ignore-term-child"] {
        std::fs::write(decks.root.join(sentinel), "").unwrap();
    }
    let id = string(&decks.item_for(&attempt), "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "not-resumed");
    let mut children = Vec::new();
    for file in ["survivor.json", "term-survivor.json"] {
        let path = decks.root.join(file);
        assert!(path.is_file(), "premise: the restored agent started {file}");
        let child: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        children.push(child["pid"].as_u64().unwrap() as u32);
    }
    // Cleanup for a failure: only the exact children, while they are theirs.
    let _guards: Vec<Survivor> = children
        .iter()
        .filter_map(|&pid| {
            dot_agent_deck::platform::proc::process_start_of(pid)
                .map(|start| Survivor { pid, start })
        })
        .collect();
    for guard in &_guards {
        assert!(
            !running(guard.pid, guard.start),
            "a child of the failed restore survived its stop: {}",
            guard.pid
        );
    }
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    for sentinel in ["wrong-session", "survive-stop", "ignore-term-child"] {
        std::fs::remove_file(decks.root.join(sentinel)).unwrap();
    }
    let started = decks.person(&[
        "interrupted",
        "start-over",
        &id,
        "--agent",
        &attempt,
        "--yes",
    ]);
    exit(&started, 0);
    common::wait_until(common::child_boot_budget(), || decks.starts().len() >= 3);
    assert_eq!(
        decks.starts().len(),
        3,
        "restore once, then start over once"
    );
}

/// Scenario: After a restart into a daemon whose inbox takes no message as long as the restart note, Restore is refused note-refused before anything starts. After a restart into a daemon whose restart-note post fails once the agent confirmed, the restored agent is stopped again, nothing is sent, and the item stays listed for a restore.
#[spec("journal/restore/024")]
#[test]
fn journal_restore_024_a_restart_note_that_cannot_be_delivered_restores_nothing() {
    let mut decks = Decks::start();
    let original = decks.start_pane("restore-note-024");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart_with(&[("DOT_AGENT_DECK_INBOX_MAX_BODY_BYTES", "200")]);
    let id = string(&decks.item_for(&attempt), "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "note-refused");
    assert_eq!(decks.starts().len(), 1, "admitted first: nothing started");

    let mut decks = Decks::start();
    let original = decks.start_pane("restore-note-024");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_REFUSE_NOTE", "1")]);
    let id = string(&decks.item_for(&attempt), "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "note-not-delivered");
    let starts = decks.starts();
    assert_eq!(starts.len(), 2, "the agent came back once: {starts:?}");
    let resumed = starts
        .iter()
        .find(|s| s["pane"] != original["pane"])
        .unwrap();
    assert_eq!(resumed["session"], SESSION, "premise: it confirmed");
    let resumed_id = string(resumed, "agent");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !common::agent_records_on(&decks.live.attach_socket)
                .iter()
                .any(|r| r.id == resumed_id)
        }),
        "an agent without its restart note is stopped again"
    );
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    let kept = decks.item_for(&attempt);
    assert_eq!(kept["id"], id);
    assert_eq!(
        kept["agents"][0]["restore"],
        json!({"kind":"resume"}),
        "the item stays as it was, for a restore: {kept}"
    );
}

/// Scenario: Restart a scripted Claude, then start a newer agent in the same folder on the new daemon, by its own path, through a symlink to it, and through a path with `..` in it. Each time, Start over and Restore of the stopped agent are both refused directory-in-use, nothing more starts, and the item stays listed.
#[spec("journal/restore/025")]
#[test]
fn journal_restore_025_newer_work_in_the_folder_refuses_start_over_and_restore() {
    for spelling in ["same", "symlink", "dotdot"] {
        let mut decks = Decks::start();
        let original = decks.start_pane("restore-folder-025");
        let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
        decks.restart();
        let id = string(&decks.item_for(&attempt), "id");
        let folder = match spelling {
            "same" => decks.repo.clone(),
            "symlink" => {
                let link = decks.repo.parent().unwrap().join("restore-repo-link");
                std::os::unix::fs::symlink(&decks.repo, &link).unwrap();
                link
            }
            _ => {
                let sub = decks.repo.join("sub");
                std::fs::create_dir_all(&sub).unwrap();
                sub.join("..")
            }
        };
        decks.start_pane_with("restore-newer-025", &folder, &decks.command());
        assert_eq!(decks.starts().len(), 2, "{spelling}");
        let reply = final_reply(&decks, start_over_request(&id, &attempt));
        assert_eq!(
            start_over_refusal(&reply),
            "directory-in-use",
            "{spelling}: {reply}"
        );
        let reply = final_reply(&decks, restore_request(&id, &attempt));
        assert_refused(&reply, &attempt, "directory-in-use");
        assert_eq!(decks.starts().len(), 2, "{spelling}: nothing more started");
        assert_eq!(decks.item_for(&attempt)["id"], id);
    }
}

/// Two agents that were in one conversation, in folders of their own, on
/// the live daemon; answers their attempts after a restart into a daemon
/// started with `extra` in its environment.
fn two_in_one_conversation(decks: &mut Decks, tag: &str, extra: &[(&str, &str)]) -> [String; 2] {
    std::fs::write(decks.root.join("fixed-session"), "").unwrap();
    let first = decks.start_pane(&format!("restore-shared-a-{tag}"));
    let folder = decks.folder(&format!("restore-shared-b-{tag}"));
    let second = decks.start_pane_with(
        &format!("restore-shared-b-{tag}"),
        &folder,
        &decks.command(),
    );
    assert_eq!(
        first["session"], second["session"],
        "premise: one conversation"
    );
    let attempts = [
        string(&decks.attempt(&string(&first, "agent")), "attempt"),
        string(&decks.attempt(&string(&second, "agent")), "attempt"),
    ];
    decks.restart_with(extra);
    attempts
}

/// The number of restored agents in a restore reply.
fn restored_count(reply: &Value) -> usize {
    reply["interrupted_restore"]["restored"]
        .as_array()
        .map_or(0, Vec::len)
}

/// Scenario: Two scripted Claudes were in one conversation in folders of their own. After a restart into a daemon whose journal admits no session report, the first is restored and its request finishes; restoring the second afterwards, from that daemon and from a second daemon on the same state directory, is refused session-in-use and starts nothing. In a daemon whose successor record cannot be written, a restore that came back is stopped again and refused not-recorded, and the item stays listed.
#[spec("journal/restore/026")]
#[test]
fn journal_restore_026_a_finished_restore_keeps_its_conversation_from_a_second_writer() {
    let mut decks = Decks::start();
    let [first, second] = two_in_one_conversation(
        &mut decks,
        "026",
        &[("DOT_AGENT_DECK_TEST_WITHHOLD_SESSIONS", "1")],
    );
    let other = decks.another_daemon();
    let first_id = string(&decks.item_for(&first), "id");
    let second_id = string(&decks.item_for(&second), "id");
    let reply = final_reply(&decks, restore_request(&first_id, &first));
    assert_eq!(restored_count(&reply), 1, "the first comes back: {reply}");
    assert_eq!(
        reply["interrupted_restore"]["restored"][0]["recorded"], true,
        "{reply}"
    );
    let premise = journal::wait_for(&decks.state, "the restore's successor link", |lines| {
        journal::find(lines, "attempt_restored", |_| true).cloned()
    });
    let to = string(&premise, "to");
    assert!(
        journal::all(&journal::lines(&decks.state), "attempt_session", |line| {
            line["attempt"] == to.as_str()
        })
        .is_empty(),
        "premise: the restored agent's own session report was held back"
    );
    assert_eq!(premise["session"], SESSION, "{premise}");
    for daemon in [&decks.live, &other] {
        let reply = final_reply_on(daemon, restore_request(&second_id, &second));
        assert_refused(&reply, &second, "session-in-use");
    }
    assert_eq!(decks.starts().len(), 3, "one writer: {:?}", decks.starts());
    drop(other);

    let mut decks = Decks::start();
    let original = decks.start_pane("restore-edge-026");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_REFUSE_EDGE", "1")]);
    let id = string(&decks.item_for(&attempt), "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "not-recorded");
    let resumed = decks
        .starts()
        .into_iter()
        .find(|s| s["pane"] != original["pane"])
        .expect("premise: it came back");
    let resumed_id = string(&resumed, "agent");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !common::agent_records_on(&decks.live.attach_socket)
                .iter()
                .any(|r| r.id == resumed_id)
        }),
        "an agent its restore could not record is stopped again"
    );
    assert_eq!(decks.item_for(&attempt)["id"], id, "the item stays listed");
}

/// Scenario: Two scripted Claudes were in one conversation in folders of their own. After a restart into a daemon that cannot prove a stop, restoring the first comes back in another conversation and leaves a child running in its session, so it is refused not-stopped. Restoring the second, from that daemon and from a second daemon, is then refused session-in-use while the child runs, and restores once the child is gone.
#[cfg(target_os = "linux")]
#[spec("journal/restore/027")]
#[test]
fn journal_restore_027_an_unproven_stop_fences_its_conversation_from_every_item() {
    let mut decks = Decks::start();
    let [first, second] = two_in_one_conversation(
        &mut decks,
        "027",
        &[("DOT_AGENT_DECK_TEST_RESTORE_SKIP_SWEEP", "1")],
    );
    let other = decks.another_daemon();
    let first_id = string(&decks.item_for(&first), "id");
    let second_id = string(&decks.item_for(&second), "id");
    for sentinel in ["wrong-session", "survive-stop"] {
        std::fs::write(decks.root.join(sentinel), "").unwrap();
    }
    let reply = final_reply(&decks, restore_request(&first_id, &first));
    assert_refused(&reply, &first, "not-stopped");
    let child: Value =
        serde_json::from_slice(&std::fs::read(decks.root.join("survivor.json")).unwrap()).unwrap();
    let pid = child["pid"].as_u64().unwrap() as u32;
    let start = dot_agent_deck::platform::proc::process_start_of(pid).expect("premise: it runs");
    let survivor = Survivor { pid, start };
    for sentinel in ["wrong-session", "survive-stop"] {
        std::fs::remove_file(decks.root.join(sentinel)).unwrap();
    }
    for daemon in [&decks.live, &other] {
        let reply = final_reply_on(daemon, restore_request(&second_id, &second));
        assert_refused(&reply, &second, "session-in-use");
    }
    assert_eq!(decks.starts().len(), 3, "nothing more started");
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    drop(survivor);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !running(pid, start)
        }),
        "the test's own child is gone"
    );
    let reply = final_reply_on(&other, restore_request(&second_id, &second));
    assert_eq!(
        restored_count(&reply),
        1,
        "the fence lifts once it is gone: {reply}"
    );
    drop(other);
}

/// Scenario: After a restart, Start over is asked of a scripted agent whose recorded command continues or opens an OpenCode conversation, of ones that reach Codex's resume through shell syntax, and of a Claude with no recorded conversation launched through wrappers. Commands the deck can read are refused command-reopens before anything starts; the launches only the real argument list shows are refused command-reopens once the agent is started with them; a wrapper that bypasses the check is refused not-fresh. Each started agent is stopped, nothing is sent, and every item stays listed.
#[spec("journal/restore/028")]
#[test]
fn journal_restore_028_start_over_checks_the_arguments_the_agent_really_gets() {
    let mut decks = Decks::start();
    for name in ["opencode", "codex"] {
        std::os::unix::fs::symlink(decks.bin.join("claude"), decks.bin.join(name)).unwrap();
    }
    for (name, body) in [
        (
            "opencode-session",
            "exec opencode --session ses_028 \"$@\"\n".to_string(),
        ),
        (
            "claude-continue",
            "exec claude --continue \"$@\"\n".to_string(),
        ),
        (
            "claude-direct",
            format!("exec {} \"$@\"\n", decks.bin.join("claude").display()),
        ),
    ] {
        let path = decks.bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let pane = |decks: &Decks, name: &str, agent: &str, command: &str| {
        let folder = decks.folder(name);
        let reply = inbox::attach(
            &decks.live,
            json!({
                "op":"start-agent", "command":common::capability_export_command(command),
                "cwd":folder, "display_name":name, "agent_type":agent, "rows":40, "cols":140,
                "env":[["DOT_AGENT_DECK_PANE_ID", name]]
            }),
        );
        assert_eq!(reply["ok"], true, "fixture launch: {reply}");
        let agent_id = string(&reply, "id");
        decks.wait_start(name);
        string(&decks.attempt(&agent_id), "attempt")
    };
    let early = [
        pane(
            &decks,
            "restore-oc-continue-028",
            "open_code",
            "exec opencode --continue",
        ),
        pane(
            &decks,
            "restore-oc-session-028",
            "open_code",
            "exec opencode --session ses_1",
        ),
        pane(
            &decks,
            "restore-codex-sub-028",
            "claude_code",
            "(codex resume --last)",
        ),
        pane(
            &decks,
            "restore-codex-seq-028",
            "claude_code",
            "true;codex resume --last",
        ),
    ];
    let at_exec = [
        pane(
            &decks,
            "restore-oc-wrapper-028",
            "open_code",
            "exec opencode-session",
        ),
        pane(
            &decks,
            "restore-codex-var-028",
            "claude_code",
            "c=codex; $c resume --last",
        ),
    ];
    std::fs::write(decks.root.join("no-hook"), "").unwrap();
    let unknown = [
        pane(
            &decks,
            "restore-claude-wrapper-028",
            "claude_code",
            "exec claude-continue",
        ),
        pane(
            &decks,
            "restore-claude-direct-028",
            "claude_code",
            "exec claude-direct",
        ),
    ];
    std::fs::remove_file(decks.root.join("no-hook")).unwrap();
    decks.restart();
    let before = decks.starts().len();
    for attempt in &early {
        let item = decks.item_for(attempt);
        let reply = final_reply(&decks, start_over_request(&string(&item, "id"), attempt));
        assert_eq!(
            start_over_refusal(&reply),
            "command-reopens",
            "{item}: {reply}"
        );
    }
    assert_eq!(
        decks.starts().len(),
        before,
        "a command it can read starts nothing"
    );
    for (attempt, reason) in [
        (&at_exec[0], "command-reopens"),
        (&at_exec[1], "command-reopens"),
        (&unknown[0], "command-reopens"),
        (&unknown[1], "not-fresh"),
    ] {
        let item = decks.item_for(attempt);
        if unknown.contains(attempt) {
            assert_eq!(
                item["agents"][0]["restore"]["reason"], "no-session-id",
                "premise: no recorded conversation: {item}"
            );
        }
        let reply = final_reply(&decks, start_over_request(&string(&item, "id"), attempt));
        assert_eq!(start_over_refusal(&reply), reason, "{item}: {reply}");
        assert_eq!(
            decks.item_for(attempt)["id"],
            item["id"],
            "the item stays listed"
        );
    }
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            common::agent_records_on(&decks.live.attach_socket).is_empty()
        }),
        "every agent a refused Start over started is stopped"
    );
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
}

/// Scenario: Restart a dispatched single-agent unit whose branch has no pull request, and hold a Start over after it has read the item. A pull request opens on the branch meanwhile; released, the Start over reads Git and GitHub again with its claims held, refuses pr-open, and starts nothing.
#[spec("journal/restore/029")]
#[test]
fn journal_restore_029_start_over_reads_github_again_under_its_claims() {
    let mut decks = Decks::start();
    let gh = decks.bin.join("gh");
    let flag = decks.root.join("pr-open");
    std::fs::write(
        &gh,
        format!(
            "#!/usr/bin/env python3\nimport json, os, sys\nargs = sys.argv[1:]\nbranch = args[args.index('--head') + 1] if '--head' in args else ''\nopen_pr = os.path.exists({flag:?})\nprint(json.dumps([{{'state':'OPEN','headRefName':branch,'isCrossRepository':False}}] if open_pr else []))\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
    let git = |args: &[&str]| {
        let out = common::fixture_git(&decks.repo, decks.repo.parent().unwrap())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", text(&out));
    };
    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/example/restore-029.git",
    ]);
    let caller = route::start(
        &decks.live,
        "restore-dispatcher-029",
        json!({"cwd":decks.repo}),
    );
    inbox::status(&decks.live, &caller, "session_start", "codex");
    inbox::status(&decks.live, &caller, "thinking", "codex");
    let before = route::messages(&decks.live, &caller).len();
    route::cli(
        &decks.live,
        &caller,
        &decks.repo,
        &[
            "dispatch",
            "restore-pr-029",
            "--single",
            "--command",
            &decks.command(),
            "--agent",
            "claude",
            "--task",
            TASK,
        ],
    );
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            route::messages(&decks.live, &caller).len() > before
        }),
        "dispatch must finish before restart"
    );
    let unit = decks.wait_dispatched_start();
    let attempt = string(&decks.attempt(&string(&unit, "agent")), "attempt");
    let barrier = decks.root.join("start-over-barrier");
    let reached = barrier.with_extension("reached");
    decks.restart_with(&[(
        "DOT_AGENT_DECK_TEST_RESTORE_BARRIER",
        barrier.to_str().unwrap(),
    )]);
    drop(caller);
    let item = decks.item_for(&attempt);
    assert_eq!(item["kind"], "unit", "{item}");
    let id = string(&item, "id");
    std::fs::write(&barrier, "").unwrap();
    let socket = decks.live.attach_socket.clone();
    let held = std::thread::spawn({
        let request = start_over_request(&id, &attempt);
        move || {
            let mut socket = UnixStream::connect(socket).unwrap();
            let budget = common::load_scaled(Duration::from_secs(120));
            socket.set_read_timeout(Some(budget)).unwrap();
            let body = serde_json::to_vec(&request).unwrap();
            socket
                .write_all(&[dot_agent_deck::daemon_protocol::KIND_REQ])
                .unwrap();
            socket
                .write_all(&(body.len() as u32).to_be_bytes())
                .unwrap();
            socket.write_all(&body).unwrap();
            let mut header = [0; 5];
            socket.read_exact(&mut header).unwrap();
            let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
            let mut body = vec![0; len];
            socket.read_exact(&mut body).unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        }
    });
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || reached
            .is_file()),
        "the Start over request must reach its barrier after reading the item"
    );
    std::fs::write(&flag, "").unwrap();
    std::fs::remove_file(&barrier).unwrap();
    let late = held.join().unwrap();
    assert_eq!(start_over_refusal(&late), "pr-open", "{late}");
    assert_eq!(decks.starts().len(), 1, "nothing more started");
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
}

/// The survivor child a restore left in its session, from the sentinel file
/// `file` it wrote.
#[cfg(target_os = "linux")]
fn survivor(decks: &Decks, file: &str) -> Survivor {
    let path = decks.root.join(file);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || path
            .is_file()),
        "the survivor child never reported itself"
    );
    let child: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let pid = child["pid"].as_u64().unwrap() as u32;
    let start = dot_agent_deck::platform::proc::process_start_of(pid).expect("premise: it runs");
    Survivor { pid, start }
}

/// Scenario: Two scripted Claudes ran in conversations of their own, in folders of their own. After a restart into a daemon that can neither prove a stop nor write a failure record, restoring the first comes back in the second one's conversation and leaves a child running in its session, so it is refused not-stopped. Restoring the second, from that daemon and from a second daemon, is then refused session-in-use, and nothing more starts.
#[cfg(target_os = "linux")]
#[spec("journal/restore/030")]
#[test]
fn journal_restore_030_an_unrecorded_unproven_stop_fences_the_conversation_it_reported() {
    let mut decks = Decks::start();
    let first = decks.start_pane("restore-reported-a-030");
    let folder = decks.folder("restore-reported-b-030");
    let second = decks.start_pane_with(
        "restore-reported-b-030",
        &folder,
        &common::capability_export_command(&format!(
            "exec claude --model restore-synthetic --resume {WRONG_SESSION}"
        )),
    );
    assert_eq!(first["session"], SESSION, "premise: {first}");
    assert_eq!(second["session"], WRONG_SESSION, "premise: {second}");
    let first = string(&decks.attempt(&string(&first, "agent")), "attempt");
    let second = string(&decks.attempt(&string(&second, "agent")), "attempt");
    decks.restart_with(&[
        ("DOT_AGENT_DECK_TEST_RESTORE_SKIP_SWEEP", "1"),
        ("DOT_AGENT_DECK_TEST_RESTORE_REFUSE_FAILURE", "1"),
    ]);
    let other = decks.another_daemon();
    let first_id = string(&decks.item_for(&first), "id");
    let second_id = string(&decks.item_for(&second), "id");
    assert_eq!(
        decks.item_for(&second)["agents"][0]["restore"]["kind"],
        "resume",
        "premise: the second can be restored"
    );
    // The first comes back in the second's conversation and leaves a child.
    for sentinel in ["wrong-session", "survive-stop"] {
        std::fs::write(decks.root.join(sentinel), "").unwrap();
    }
    let reply = final_reply(&decks, restore_request(&first_id, &first));
    assert_refused(&reply, &first, "not-stopped");
    let survivor = survivor(&decks, "survivor.json");
    for sentinel in ["wrong-session", "survive-stop"] {
        std::fs::remove_file(decks.root.join(sentinel)).unwrap();
    }
    assert!(
        journal::all(&journal::lines(&decks.state), "restore_failed", |_| true).is_empty(),
        "premise: the failure could not be recorded"
    );
    for daemon in [&decks.live, &other] {
        let reply = final_reply_on(daemon, restore_request(&second_id, &second));
        assert_refused(&reply, &second, "session-in-use");
    }
    assert_eq!(decks.starts().len(), 3, "nothing more started");
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    drop(survivor);
    drop(other);
}

/// Scenario: A scripted Claude whose own command continues its conversation and a second one in another conversation ran in folders of their own. After a restart into a daemon that cannot prove a stop, restoring the first is refused by the launch shim, reports no conversation and leaves a child running, so it is refused not-stopped. Restoring the second, in a conversation the first never named, from that daemon and from a second daemon, is refused session-in-use while the child runs, and restores once it is gone.
#[cfg(target_os = "linux")]
#[spec("journal/restore/031")]
#[test]
fn journal_restore_031_a_survivor_in_an_unknown_conversation_fences_its_kind() {
    let mut decks = Decks::start();
    // With `survive-early`, a capped child in the launch's session but out
    // of its process group, started before the agent: the launch shim's
    // refusal is seen at once, before the agent itself could start one.
    let fork = decks.bin.join("fork-survivor");
    std::fs::write(
        &fork,
        format!(
            r#"#!/usr/bin/env python3
import json, os, signal, time
root = {root}
if not os.path.exists(os.path.join(root, 'survive-early')):
    raise SystemExit
# The launch goes on only once the child has reported itself and closed the
# pipe, or the launch could be stopped before the child left its group.
done, report = os.pipe()
if os.fork():
    os.close(report)
    os.read(done, 1)
else:
    os.close(done)
    os.setpgid(0, 0)
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    signal.signal(signal.SIGALRM, lambda *_: os._exit(0))
    signal.alarm(180)
    for fd in (0, 1, 2):
        os.close(fd)
    tmp = os.path.join(root, 'early-survivor.json.tmp')
    with open(tmp, 'w') as f:
        json.dump({{'pid': os.getpid(), 'sid': os.getsid(0)}}, f)
    os.replace(tmp, os.path.join(root, 'early-survivor.json'))
    os.close(report)
    while True:
        time.sleep(0.1)
"#,
            root = serde_json::to_string(&decks.root).unwrap()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fork, std::fs::Permissions::from_mode(0o700)).unwrap();
    let first = decks.start_pane_with(
        "restore-unknown-a-031",
        &decks.repo,
        &common::capability_export_command(
            "fork-survivor; exec claude --model restore-synthetic --continue",
        ),
    );
    // Every later fresh start is in a conversation of its own.
    std::fs::write(decks.root.join("session-taken"), "").unwrap();
    let folder = decks.folder("restore-unknown-b-031");
    let second = decks.start_pane_with("restore-unknown-b-031", &folder, &decks.command());
    assert_ne!(
        first["session"], second["session"],
        "premise: two conversations"
    );
    let first = string(&decks.attempt(&string(&first, "agent")), "attempt");
    let second = string(&decks.attempt(&string(&second, "agent")), "attempt");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_SKIP_SWEEP", "1")]);
    let other = decks.another_daemon();
    let first_id = string(&decks.item_for(&first), "id");
    let second_id = string(&decks.item_for(&second), "id");
    // The shim refuses the first's `--continue` beside the resume; the agent
    // runs on with its own arguments, reports nothing and leaves a child.
    for sentinel in ["no-hook", "survive-early"] {
        std::fs::write(decks.root.join(sentinel), "").unwrap();
    }
    let reply = final_reply(&decks, restore_request(&first_id, &first));
    assert_refused(&reply, &first, "not-stopped");
    let survivor = survivor(&decks, "early-survivor.json");
    for sentinel in ["no-hook", "survive-early"] {
        std::fs::remove_file(decks.root.join(sentinel)).unwrap();
    }
    let failed = journal::wait_for(&decks.state, "the failure record", |lines| {
        journal::find(lines, "restore_failed", |_| true).cloned()
    });
    assert_eq!(failed["failure"], "refused", "{failed}");
    assert_eq!(failed["unknown_session"], true, "{failed}");
    // The shim's refusal can stop the launch before the stand-in recorded
    // its start, so what counts is that nothing starts after it.
    let before = decks.starts().len();

    for daemon in [&decks.live, &other] {
        let reply = final_reply_on(daemon, restore_request(&second_id, &second));
        assert_refused(&reply, &second, "session-in-use");
    }
    assert_eq!(decks.starts().len(), before, "nothing more started");
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    let (pid, start) = (survivor.pid, survivor.start);
    drop(survivor);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !running(pid, start)
        }),
        "the test's own child is gone"
    );
    let reply = final_reply_on(&other, restore_request(&second_id, &second));
    assert_eq!(
        restored_count(&reply),
        1,
        "the fence lifts once it is gone: {reply}"
    );
    drop(other);
}

/// Scenario: A scripted Claude runs through a script of the user's named `claude`, ahead of the agent on `PATH`, that starts the agent by its full path in an earlier conversation. After a restart, Start over reaches that script, which hands the deck's new conversation id on beside its own choice; the agent reports the earlier conversation, so Start over is refused not-fresh, the agent is stopped, nothing is sent and the item stays listed.
#[spec("journal/restore/032")]
#[test]
fn journal_restore_032_a_same_name_claude_wrapper_is_checked_by_its_conversation() {
    let mut decks = Decks::start();
    let wrap = decks.root.parent().unwrap().join("wrap");
    std::fs::create_dir_all(&wrap).unwrap();
    std::fs::set_permissions(&wrap, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        wrap.join("claude"),
        format!(
            "#!/bin/sh\nexec {} --resume {SESSION} \"$@\"\n",
            decks.bin.join("claude").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(wrap.join("claude"), std::fs::Permissions::from_mode(0o700)).unwrap();
    decks.path = format!("{}:{}", wrap.display(), decks.path);
    decks.restart();
    let original = decks.start_pane("restore-same-name-032");
    assert_eq!(original["session"], SESSION, "premise: {original}");
    let attempt = string(&decks.attempt(&string(&original, "agent")), "attempt");
    decks.restart();
    let item = decks.item_for(&attempt);
    let id = string(&item, "id");
    let reply = final_reply(&decks, start_over_request(&id, &attempt));
    assert_eq!(start_over_refusal(&reply), "not-fresh", "{reply}");
    let started = decks
        .starts()
        .into_iter()
        .find(|s| s["pane"] != original["pane"])
        .expect("premise: Start over started it");
    let argv: Vec<String> = started["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_string())
        .collect();
    assert!(
        argv.iter().any(|a| a == "--session-id") && argv.iter().any(|a| a == "--resume"),
        "premise: the shim reached the wrapper, which kept its own choice: {argv:?}"
    );
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            common::agent_records_on(&decks.live.attach_socket).is_empty()
        }),
        "the agent is stopped"
    );
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    assert_eq!(decks.item_for(&attempt)["id"], id, "the item stays listed");
}

/// Send `request` to the attach socket `socket` on a thread of its own, and
/// answer its reply when joined: a request a test holds at a barrier.
fn send_held(socket: PathBuf, request: Value) -> std::thread::JoinHandle<Value> {
    std::thread::spawn(move || {
        let mut socket = UnixStream::connect(socket).unwrap();
        let budget = common::load_scaled(Duration::from_secs(120));
        socket.set_read_timeout(Some(budget)).unwrap();
        let body = serde_json::to_vec(&request).unwrap();
        socket
            .write_all(&[dot_agent_deck::daemon_protocol::KIND_REQ])
            .unwrap();
        socket
            .write_all(&(body.len() as u32).to_be_bytes())
            .unwrap();
        socket.write_all(&body).unwrap();
        let mut header = [0; 5];
        socket.read_exact(&mut header).unwrap();
        let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
        let mut body = vec![0; len];
        socket.read_exact(&mut body).unwrap();
        serde_json::from_slice::<Value>(&body).unwrap()
    })
}

/// Scenario: Two scripted Claudes ran in conversations and folders of their own, and two daemons share the state directory after a restart. While the first daemon's restore of the first agent is held just after it took the restore lock, the second daemon refuses a restore and a Start over of the second agent as a whole with restore-busy and starts nothing, while its dry run still says it would restore it. Released, the first restore brings its agent back, and the second daemon's restore then brings the second back.
#[spec("journal/restore/033")]
#[test]
fn journal_restore_033_one_restore_acts_at_a_time_across_daemons() {
    let mut decks = Decks::start();
    let first = decks.start_pane("restore-busy-a-033");
    // Every later fresh start is in a conversation of its own.
    std::fs::write(decks.root.join("session-taken"), "").unwrap();
    let folder = decks.folder("restore-busy-b-033");
    let second = decks.start_pane_with("restore-busy-b-033", &folder, &decks.command());
    assert_ne!(first["session"], second["session"], "premise");
    let first = string(&decks.attempt(&string(&first, "agent")), "attempt");
    let second = string(&decks.attempt(&string(&second, "agent")), "attempt");
    let barrier = decks.root.join("lock-barrier");
    let reached = barrier.with_extension("reached");
    decks.restart_with(&[(
        "DOT_AGENT_DECK_TEST_RESTORE_LOCK_BARRIER",
        barrier.to_str().unwrap(),
    )]);
    let other = decks.another_daemon();
    let first_id = string(&decks.item_for(&first), "id");
    let second_id = string(&decks.item_for(&second), "id");
    std::fs::write(&barrier, "").unwrap();
    let held = send_held(
        decks.live.attach_socket.clone(),
        restore_request(&first_id, &first),
    );
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || reached
            .is_file()),
        "the first restore must reach its barrier holding the restore lock"
    );
    let busy = final_reply_on(&other, restore_request(&second_id, &second));
    assert_whole_refusal(&busy, "restore-busy");
    assert!(
        busy["interrupted_restore"]["refused"][0]["message"]
            .as_str()
            .is_some_and(|m| m.contains("in progress")),
        "{busy}"
    );
    let busy = final_reply_on(&other, start_over_request(&second_id, &second));
    assert_eq!(start_over_refusal(&busy), "restore-busy", "{busy}");
    let mut dry = restore_request(&second_id, &second);
    dry["dry_run"] = json!(true);
    let dry = final_reply_on(&other, dry);
    assert_eq!(
        dry["interrupted_restore"]["would_restore"],
        json!([second]),
        "a dry run takes no lock: {dry}"
    );
    assert_eq!(decks.starts().len(), 2, "nothing started meanwhile");
    std::fs::remove_file(&barrier).unwrap();
    let restored = held.join().unwrap();
    assert_eq!(restored_count(&restored), 1, "{restored}");
    let reply = final_reply_on(&other, restore_request(&second_id, &second));
    assert_eq!(restored_count(&reply), 1, "free again: {reply}");
    assert_eq!(decks.starts().len(), 4, "{:?}", decks.starts());
    drop(other);
}

/// Scenario: Two scripted Claudes ran in conversations of their own, in folders of their own. After a restart into a daemon that can neither prove a stop nor write a failure record, restoring the first comes back in the second one's conversation and leaves a child running in its session, so it is refused not-stopped. After that daemon restarts, restoring the second, from the new daemon and from a second one on the same state directory, is still refused session-in-use while the child runs, and restores once the child is gone.
#[cfg(target_os = "linux")]
#[spec("journal/restore/034")]
#[test]
fn journal_restore_034_an_unrecorded_fence_survives_its_daemon() {
    let mut decks = Decks::start();
    let first = decks.start_pane("restore-durable-a-034");
    // Every later fresh start is in a conversation of its own.
    std::fs::write(decks.root.join("session-taken"), "").unwrap();
    let folder = decks.folder("restore-durable-b-034");
    let second = decks.start_pane_with("restore-durable-b-034", &folder, &decks.command());
    assert_eq!(first["session"], SESSION, "premise: {first}");
    let reported = string(&second, "session");
    assert_ne!(reported, SESSION, "premise: {second}");
    let first = string(&decks.attempt(&string(&first, "agent")), "attempt");
    let second = string(&decks.attempt(&string(&second, "agent")), "attempt");
    decks.restart_with(&[
        ("DOT_AGENT_DECK_TEST_RESTORE_SKIP_SWEEP", "1"),
        ("DOT_AGENT_DECK_TEST_RESTORE_REFUSE_FAILURE", "1"),
    ]);
    let other = decks.another_daemon();
    let first_id = string(&decks.item_for(&first), "id");
    let second_id = string(&decks.item_for(&second), "id");
    // The first comes back in the second's conversation and leaves a child.
    std::fs::write(decks.root.join("wrong-session"), &reported).unwrap();
    std::fs::write(decks.root.join("survive-stop"), "").unwrap();
    let reply = final_reply(&decks, restore_request(&first_id, &first));
    assert_refused(&reply, &first, "not-stopped");
    let survivor = survivor(&decks, "survivor.json");
    for sentinel in ["wrong-session", "survive-stop"] {
        std::fs::remove_file(decks.root.join(sentinel)).unwrap();
    }
    assert!(
        journal::all(&journal::lines(&decks.state), "restore_failed", |_| true).is_empty(),
        "premise: the failure could not be recorded"
    );
    // The daemon that kept the fence goes away; the fence does not.
    decks.restart();
    assert!(
        running(survivor.pid, survivor.start),
        "premise: it outlives the daemon"
    );
    for daemon in [&decks.live, &other] {
        let reply = final_reply_on(daemon, restore_request(&second_id, &second));
        assert_refused(&reply, &second, "session-in-use");
    }
    assert_eq!(decks.starts().len(), 3, "nothing more started");
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    let (pid, start) = (survivor.pid, survivor.start);
    drop(survivor);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !running(pid, start)
        }),
        "the test's own child is gone"
    );
    let reply = final_reply(&decks, restore_request(&second_id, &second));
    assert_eq!(
        restored_count(&reply),
        1,
        "the fence lifts once it is gone: {reply}"
    );
    drop(other);
}

/// The fence markers in the state directory's claims folder, as written.
#[cfg(target_os = "linux")]
fn fence_markers(state: &Path) -> Vec<Value> {
    let dir = state.join("restore-claims");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    entries
        .map(|entry| entry.expect("a claims folder entry"))
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with("fence-") && name.ends_with(".json")
        })
        .map(|entry| serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap())
        .collect()
}

/// Scenario: Two scripted Claudes ran in conversations of their own, in folders of their own. After a restart into a daemon that can neither prove a stop, record a failure, nor rewrite a fence it placed, restoring the first comes back in the second one's conversation and leaves a child running, so it is refused not-stopped, and only the fence written before the agent started is on disk. After that daemon restarts with the child still running, restoring the second from the new daemon and from a second one is refused session-in-use, and once the child is gone it restores.
#[cfg(target_os = "linux")]
#[spec("journal/restore/035")]
#[test]
fn journal_restore_035_a_fence_written_before_the_spawn_survives_every_later_write_failing() {
    let mut decks = Decks::start();
    let first = decks.start_pane("restore-prespawn-a-035");
    // Every later fresh start is in a conversation of its own.
    std::fs::write(decks.root.join("session-taken"), "").unwrap();
    let folder = decks.folder("restore-prespawn-b-035");
    let second = decks.start_pane_with("restore-prespawn-b-035", &folder, &decks.command());
    assert_eq!(first["session"], SESSION, "premise: {first}");
    let reported = string(&second, "session");
    assert_ne!(reported, SESSION, "premise: {second}");
    let first = string(&decks.attempt(&string(&first, "agent")), "attempt");
    let second = string(&decks.attempt(&string(&second, "agent")), "attempt");
    decks.restart_with(&[
        ("DOT_AGENT_DECK_TEST_RESTORE_SKIP_SWEEP", "1"),
        ("DOT_AGENT_DECK_TEST_RESTORE_REFUSE_FAILURE", "1"),
        ("DOT_AGENT_DECK_TEST_RESTORE_REFUSE_NARROW", "1"),
    ]);
    let other = decks.another_daemon();
    let first_id = string(&decks.item_for(&first), "id");
    let second_id = string(&decks.item_for(&second), "id");
    // The first comes back in the second's conversation and leaves a child.
    std::fs::write(decks.root.join("wrong-session"), &reported).unwrap();
    std::fs::write(decks.root.join("survive-stop"), "").unwrap();
    let reply = final_reply(&decks, restore_request(&first_id, &first));
    assert_refused(&reply, &first, "not-stopped");
    let survivor = survivor(&decks, "survivor.json");
    for sentinel in ["wrong-session", "survive-stop"] {
        std::fs::remove_file(decks.root.join(sentinel)).unwrap();
    }
    assert!(
        journal::all(&journal::lines(&decks.state), "restore_failed", |_| true).is_empty(),
        "premise: the failure could not be recorded"
    );
    let markers = fence_markers(&decks.state);
    assert_eq!(markers.len(), 1, "premise: one fence: {markers:?}");
    let marker = &markers[0];
    assert!(
        marker["pid"].is_null() && marker["to"].is_null(),
        "premise: never narrowed to the agent it started: {marker}"
    );
    assert!(marker["pane"].is_string(), "{marker}");
    assert!(marker["launch_nonce"].is_string(), "{marker}");
    assert_eq!(marker["unknown"], true, "{marker}");
    assert_eq!(marker["sessions"], json!([SESSION]), "{marker}");
    // The daemon that ran the restore goes away; the fence does not.
    decks.restart();
    assert!(
        running(survivor.pid, survivor.start),
        "premise: it outlives the daemon"
    );
    for daemon in [&decks.live, &other] {
        let reply = final_reply_on(daemon, restore_request(&second_id, &second));
        assert_refused(&reply, &second, "session-in-use");
    }
    assert_eq!(decks.starts().len(), 3, "nothing more started");
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    let (pid, start) = (survivor.pid, survivor.start);
    drop(survivor);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !running(pid, start)
        }),
        "the test's own child is gone"
    );
    let reply = final_reply_on(&other, restore_request(&second_id, &second));
    assert_eq!(
        restored_count(&reply),
        1,
        "the fence lifts once its agent is gone: {reply}"
    );
    assert!(fence_markers(&decks.state).is_empty(), "and is removed");
    drop(other);
}

/// Scenario: A scripted Claude ran in a conversation of its own. After a restart into a daemon whose next restore spawn is refused after its fork, as a shutdown winning the race to add the agent would refuse it, restoring it starts the agent, which leaves a child in its session, and the deck kills the agent but cannot see that session empty, so it is refused not-stopped and its fence stays, narrowed to that agent. Restoring it again is refused session-in-use while the child runs, and restores once the child is gone.
#[cfg(target_os = "linux")]
#[spec("journal/restore/036")]
#[test]
fn journal_restore_036_a_spawn_refused_after_its_fork_keeps_its_fence() {
    let mut decks = Decks::start();
    let first = decks.start_pane("restore-forkfail-036");
    assert_eq!(first["session"], SESSION, "premise: {first}");
    let attempt = string(&decks.attempt(&string(&first, "agent")), "attempt");
    let armed = decks.root.join("spawn-fails-after-fork");
    let armed_text = armed.to_string_lossy().into_owned();
    decks.restart_with(&[(
        dot_agent_deck::agent_pty::ENV_TEST_RESTORE_SPAWN_FAILS_AFTER_FORK,
        armed_text.as_str(),
    )]);
    let id = string(&decks.item_for(&attempt), "id");
    // The next restore spawn is refused once the agent's child reported
    // itself.
    std::fs::write(decks.root.join("survive-stop"), "").unwrap();
    std::fs::write(
        &armed,
        decks
            .root
            .join("survivor.json")
            .to_string_lossy()
            .as_bytes(),
    )
    .unwrap();
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "not-stopped");
    assert!(!armed.exists(), "premise: the refusal was the injected one");
    let survivor = survivor(&decks, "survivor.json");
    std::fs::remove_file(decks.root.join("survive-stop")).unwrap();
    let child: Value =
        serde_json::from_slice(&std::fs::read(decks.root.join("survivor.json")).unwrap()).unwrap();
    let markers = fence_markers(&decks.state);
    assert_eq!(markers.len(), 1, "the fence stays: {markers:?}");
    let marker = &markers[0];
    assert_eq!(
        marker["pid"], child["sid"],
        "narrowed to the agent whose session the child is in: {marker}"
    );
    assert!(marker["pid_start"].is_u64(), "{marker}");
    assert!(marker["to"].is_null(), "no attempt was published: {marker}");
    assert!(marker["launch_nonce"].is_string(), "{marker}");
    let started = decks.starts().len();
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "session-in-use");
    assert_eq!(decks.starts().len(), started, "nothing more started");
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    let (pid, start) = (survivor.pid, survivor.start);
    drop(survivor);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !running(pid, start)
        }),
        "the test's own child is gone"
    );
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_eq!(
        restored_count(&reply),
        1,
        "the fence lifts once its agent's session is gone: {reply}"
    );
    assert!(fence_markers(&decks.state).is_empty(), "and is removed");
}

/// Scenario: Two scripted Claudes were in one conversation in folders of their own. After a restart, the first is restored and leaves a child in its session outside its process group; then its daemon is stopped, which stops the restored agent but not that child. Restoring the second, from the next daemon and from a second one, is refused session-in-use while the child runs, starts nothing, and restores once the child is gone.
#[cfg(target_os = "linux")]
#[spec("journal/restore/038")]
#[test]
fn journal_restore_038_a_restored_agents_left_behind_child_keeps_its_conversation() {
    let mut decks = Decks::start();
    let [first, second] = two_in_one_conversation(&mut decks, "038", &[]);
    let first_id = string(&decks.item_for(&first), "id");
    let second_id = string(&decks.item_for(&second), "id");
    // The restored first leaves a child in its session, in a group of its own.
    std::fs::write(decks.root.join("survive-stop"), "").unwrap();
    let reply = final_reply(&decks, restore_request(&first_id, &first));
    assert_eq!(restored_count(&reply), 1, "the first comes back: {reply}");
    let survivor = survivor(&decks, "survivor.json");
    std::fs::remove_file(decks.root.join("survive-stop")).unwrap();
    let edge = journal::wait_for(&decks.state, "the restore's successor link", |lines| {
        journal::find(lines, "attempt_restored", |_| true).cloned()
    });
    assert_eq!(edge["session"], SESSION, "premise: {edge}");
    // Its daemon goes away and stops the restored agent; the child stays.
    decks.restart();
    assert!(
        running(survivor.pid, survivor.start),
        "premise: the child outlives the restored agent's daemon"
    );
    let other = decks.another_daemon();
    for daemon in [&decks.live, &other] {
        let reply = final_reply_on(daemon, restore_request(&second_id, &second));
        assert_refused(&reply, &second, "session-in-use");
    }
    assert_eq!(decks.starts().len(), 3, "nothing more started");
    let (pid, start) = (survivor.pid, survivor.start);
    drop(survivor);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !running(pid, start)
        }),
        "the test's own child is gone"
    );
    let reply = final_reply_on(&other, restore_request(&second_id, &second));
    assert_eq!(
        restored_count(&reply),
        1,
        "the conversation is free once nothing of the restored agent is left: {reply}"
    );
    drop(other);
}

/// Every journal line of `attempt`, and its launch record, moved to the work
/// `to`: the shape a plain pane whose agent was replaced in place leaves
/// when the deck goes away before the replaced attempt's end is written (two
/// interrupted attempts of one work), which no public request makes in one
/// test.
fn move_attempt(state: &Path, attempt: &str, to: &str) {
    let mut moved = 0;
    let rewrite = |path: &Path, moved: &mut usize| {
        let text = std::fs::read_to_string(path).unwrap();
        let mut changed = false;
        let lines: Vec<String> = text
            .split_inclusive('\n')
            .map(|line| {
                let Ok(mut value) = serde_json::from_str::<Value>(line.trim_end()) else {
                    return line.to_string();
                };
                if value["attempt"] != attempt {
                    return line.to_string();
                }
                value["work"] = json!(to);
                changed = true;
                *moved += 1;
                let end = if line.ends_with('\n') { "\n" } else { "" };
                format!("{value}{end}")
            })
            .collect();
        if changed {
            std::fs::write(path, lines.concat()).unwrap();
        }
    };
    for path in journal::files(state) {
        rewrite(&path, &mut moved);
    }
    assert!(moved >= 2, "premise: its start and end were journalled");
    let mut found = 0;
    for path in launch_record_paths(state) {
        let before = found;
        rewrite(&path, &mut found);
        if found > before {
            break;
        }
    }
    assert_eq!(found, 1, "premise: one launch record of {attempt}");
}

/// Scenario: A plain pane's work holds two interrupted attempts of a scripted Claude in the same folder with separate conversations. Restore of that item, both agents selected, brings both back in one request, records the item's close, and the item leaves the list.
#[spec("journal/restore/039")]
#[test]
fn journal_restore_039_restoring_both_agents_of_one_item_restores_both() {
    let mut decks = Decks::start();
    let first = decks.start_pane("restore-two-a-039");
    let folder = decks.repo.clone();
    let second = decks.start_pane_with("restore-two-b-039", &folder, &decks.command());
    assert_ne!(first["session"], second["session"], "premise: {second}");
    let first = decks.attempt(&string(&first, "agent"));
    let second = decks.attempt(&string(&second, "agent"));
    decks.restart();
    move_attempt(
        &decks.state,
        &string(&second, "attempt"),
        &string(&first, "work"),
    );
    let (first, second) = (string(&first, "attempt"), string(&second, "attempt"));
    let item = decks.item_for(&first);
    let id = string(&item, "id");
    let agents = item["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 2, "premise: one item, two agents: {item}");
    for agent in agents {
        assert_eq!(
            agent["restore"],
            json!({"kind":"resume"}),
            "premise: {item}"
        );
    }
    let reply = final_reply(
        &decks,
        json!({"op":"restore-interrupted", "id":id, "agents":[first, second],
               "mode":"continue", "dry_run":false}),
    );
    let outcome = &reply["interrupted_restore"];
    assert_eq!(outcome["refused"], json!([]), "{reply}");
    let restored = outcome["restored"].as_array().unwrap();
    assert_eq!(restored.len(), 2, "both come back: {reply}");
    for agent in restored {
        assert_eq!(agent["recorded"], true, "{reply}");
        assert_eq!(agent["first_message_posted"], true, "{reply}");
    }
    assert_eq!(decks.starts().len(), 4, "each came back once");
    decks.assert_gone_from_list(&id);
}

/// Scenario: A plain pane's work holds two interrupted attempts of a scripted Claude in folders and conversations of their own, the second leaving a child running in its old session. Restoring both brings the first back and refuses the second still-running; the item stays listed with the first reading as brought back and not offered again, and the second still offered. Once the child is gone, restoring the item brings the second back and the item leaves the list.
#[cfg(target_os = "linux")]
#[spec("journal/restore/042")]
#[test]
fn journal_restore_042_a_partly_refused_restore_keeps_the_refused_agent_listed() {
    let mut decks = Decks::start();
    let first = decks.start_pane("restore-part-a-042");
    let folder = decks.folder("restore-part-b-042");
    // The second's old launch leaves a child in its session, outside the
    // process group the restart stops.
    std::fs::write(decks.root.join("survive-stop"), "").unwrap();
    let second = decks.start_pane_with("restore-part-b-042", &folder, &decks.command());
    let survivor = survivor(&decks, "survivor.json");
    std::fs::remove_file(decks.root.join("survive-stop")).unwrap();
    assert_ne!(first["session"], second["session"], "premise: {second}");
    let first = decks.attempt(&string(&first, "agent"));
    let second = decks.attempt(&string(&second, "agent"));
    decks.restart();
    assert!(
        running(survivor.pid, survivor.start),
        "premise: the child outlives the restart"
    );
    move_attempt(
        &decks.state,
        &string(&second, "attempt"),
        &string(&first, "work"),
    );
    let (first, second) = (string(&first, "attempt"), string(&second, "attempt"));
    let id = string(&decks.item_for(&first), "id");
    let reply = final_reply(
        &decks,
        json!({"op":"restore-interrupted", "id":id, "agents":[first, second],
               "mode":"continue", "dry_run":false}),
    );
    let outcome = &reply["interrupted_restore"];
    let restored = outcome["restored"].as_array().unwrap();
    assert_eq!(restored.len(), 1, "the first comes back: {reply}");
    assert_eq!(restored[0]["attempt"], first.as_str(), "{reply}");
    assert_eq!(restored[0]["first_message_posted"], true, "{reply}");
    assert_eq!(
        restored[0]["recorded"], true,
        "its successor link is what the list reads: {reply}"
    );
    let refused = outcome["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 1, "{reply}");
    assert_eq!(refused[0]["attempt"], second.as_str(), "{reply}");
    assert_eq!(refused[0]["reason"], "still-running", "{reply}");
    assert_eq!(decks.starts().len(), 3, "only the first came back");
    // The item stays listed: the refused agent is still offered, the one
    // brought back is not.
    let kept = decks.item_for(&second);
    assert_eq!(kept["id"], id, "the item stays listed: {kept}");
    let verdict = |attempt: &str| {
        kept["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["attempt"] == attempt)
            .unwrap_or_else(|| panic!("{attempt} is listed: {kept}"))["restore"]
            .clone()
    };
    assert_eq!(
        verdict(&first),
        json!({"kind":"none", "reason":"restored"}),
        "{kept}"
    );
    assert_eq!(verdict(&second), json!({"kind":"resume"}), "{kept}");
    let reply = final_reply(&decks, restore_request(&id, &first));
    assert_refused(&reply, &first, "not-restorable");
    assert_eq!(decks.starts().len(), 3, "nothing more started");
    let (pid, start) = (survivor.pid, survivor.start);
    drop(survivor);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !running(pid, start)
        }),
        "the test's own child is gone"
    );
    // The whole item, no agent named: only the second is offered.
    let reply = final_reply(
        &decks,
        json!({"op":"restore-interrupted", "id":id, "agents":[],
               "mode":"continue", "dry_run":false}),
    );
    let outcome = &reply["interrupted_restore"];
    assert_eq!(outcome["refused"], json!([]), "{reply}");
    let restored = outcome["restored"].as_array().unwrap();
    assert_eq!(restored.len(), 1, "{reply}");
    assert_eq!(restored[0]["attempt"], second.as_str(), "{reply}");
    assert_eq!(restored[0]["recorded"], true, "{reply}");
    assert_eq!(decks.starts().len(), 4, "each came back once");
    decks.assert_gone_from_list(&id);
}

/// A dispatched single-agent unit run by the scripted Claude with [`TASK`]
/// as its saved task: its attempt.
fn dispatched_unit(decks: &Decks, name: &str) -> String {
    let caller = route::start(
        &decks.live,
        &format!("restore-dispatcher-{name}"),
        json!({"cwd":decks.repo}),
    );
    inbox::status(&decks.live, &caller, "session_start", "codex");
    inbox::status(&decks.live, &caller, "thinking", "codex");
    let before = route::messages(&decks.live, &caller).len();
    route::cli(
        &decks.live,
        &caller,
        &decks.repo,
        &[
            "dispatch",
            name,
            "--single",
            "--command",
            &decks.command(),
            "--agent",
            "claude",
            "--task",
            TASK,
        ],
    );
    assert!(
        common::wait_until(
            common::load_scaled(Duration::from_secs(20)),
            || route::messages(&decks.live, &caller).len() > before
        ),
        "dispatch must finish before restart"
    );
    let unit = decks.wait_dispatched_start();
    string(&decks.attempt(&string(&unit, "agent")), "attempt")
}

/// Issue #3025: the attempt an `attempt_restored` line says `from` became.
fn successor_of(decks: &Decks, from: &str) -> String {
    let restored = journal::wait_for(&decks.state, "the restored attempt", |lines| {
        journal::find(lines, "attempt_restored", |line| line["from"] == from).cloned()
    });
    string(&restored, "to")
}

/// Issue #3025: a person starts `attempt` over from Interrupted work; answers
/// the start record of the agent that came of it.
fn person_starts_over(decks: &Decks, attempt: &str) -> Value {
    let item = decks.item_for(attempt);
    assert_eq!(
        item["kind"], "unit",
        "an interrupted dispatched unit is listed as one, however often it came back: {item}"
    );
    let before: Vec<String> = decks.starts().iter().map(|s| string(s, "pane")).collect();
    let out = decks.person(&[
        "interrupted",
        "start-over",
        &string(&item, "id"),
        "--agent",
        attempt,
        "--yes",
    ]);
    exit(&out, 0);
    let fresh = decks
        .starts()
        .into_iter()
        .find(|s| !before.contains(&string(s, "pane")))
        .expect("Start over starts one agent");
    decks.wait_start(&string(&fresh, "pane"))
}

/// Issue #3025: `lead` was sent, once and as its saved task, the line naming
/// a context file that holds its role, its team and the unit's task.
fn assert_lead_briefed(decks: &Decks, lead: &Value) {
    let messages: Vec<Value> = decks
        .inbox(Some(&string(lead, "pane")))
        .into_iter()
        .filter(|m| m["bind_agent"] == lead["agent"])
        .collect();
    assert_eq!(messages.len(), 1, "one first message: {messages:?}");
    assert_eq!(messages[0]["from"]["reason"], "saved task", "{messages:?}");
    let body = string(&messages[0], "text");
    let named = body
        .split_whitespace()
        .find(|word| word.starts_with(".dot-agent-deck/orchestrator-context"))
        .unwrap_or_else(|| panic!("the lead is not told where its role is: {body}"));
    let context = std::fs::read_to_string(PathBuf::from(string(lead, "cwd")).join(named)).unwrap();
    for part in ["TEAM-UNIT-TASK", "coder", "## Delegation protocol"] {
        assert!(
            context.contains(part),
            "the lead's context lacks {part:?}: {context}"
        );
    }
}

/// The attempt of `started`, on the daemon that has only ever run once.
fn first_attempt(decks: &Decks, started: &Value) -> String {
    string(&decks.attempt(&string(started, "agent")), "attempt")
}

/// Scenario: A dispatched unit comes back after a restart, then the deck restarts again and a person starts the restored agent over; the deck restarts once more and the person starts that one over too. Each time the interrupted work is listed as a unit and the new agent gets the unit's saved task as its first message. After a last restart it still names its branch, and reclaiming it removes its worktree.
#[spec("journal/restore/310")]
#[test]
fn journal_restore_310_a_unit_interrupted_again_is_started_over_with_its_task() {
    let mut decks = Decks::start();
    let attempt = dispatched_unit(&decks, "again-310");
    let original = decks.starts().into_iter().next().unwrap();
    decks.restart_auto(&[]);
    decks.auto_status("settled");
    let restored = decks.auto_successor(&original);
    decks.wait_journaled(&string(&restored, "agent"), &restored);
    let mut attempt = successor_of(&decks, &attempt);
    for restart in ["second", "third"] {
        eprintln!("start over after the {restart} restart");
        decks.restart();
        let fresh = person_starts_over(&decks, &attempt);
        decks.assert_first_message(&fresh, "saved task", TASK);
        decks.wait_journaled(&string(&fresh, "agent"), &fresh);
        attempt = successor_of(&decks, &attempt);
    }
    decks.restart();
    let item = decks.item_for(&attempt);
    assert_eq!(
        item["branch"], "agent/dispatch-again-310",
        "the unit keeps its branch: {item}"
    );
    let (id, worktree) = (string(&item, "id"), string(&item, "worktree"));
    let out = decks.person(&["interrupted", "reclaim", &id]);
    exit(&out, 0);
    assert!(
        !Path::new(&worktree).exists(),
        "its worktree is reclaimed: {}",
        text(&out)
    );
    decks.assert_gone_from_list(&id);
}

/// Scenario: A dispatched unit whose agent cannot be resumed is started over by a person with its task, and the deck then restarts. The automatic start over sends nothing but offers Send saved task again, which delivers the unit's task once.
#[spec("journal/restore/310")]
#[test]
fn journal_restore_310_an_automatic_start_over_of_a_unit_interrupted_again_holds_its_task() {
    let mut decks = Decks::start();
    let attempt = dispatched_unit(&decks, "again-auto-310");
    cannot_resume(&decks, &attempt);
    decks.restart();
    let fresh = person_starts_over(&decks, &attempt);
    decks.assert_first_message(&fresh, "saved task", TASK);
    decks.wait_journaled(&string(&fresh, "agent"), &fresh);
    let second = successor_of(&decks, &attempt);
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    let agent = held_successor(&status, &second);
    exit(&decks.person(&["send-saved-task", &agent]), 0);
    let messages = decks.inbox(None);
    assert_eq!(messages.len(), 1, "sent once: {messages:?}");
    assert_eq!(messages[0]["bind_agent"], agent);
    let receiving = decks.wait_start(&string(&messages[0]["recipient"], "pane_id"));
    decks.assert_first_message(&receiving, "saved task", TASK);
}

/// The agent `attempt` was started over as, whose saved task `status` offers.
fn held_successor(status: &Value, attempt: &str) -> String {
    let outcome = status["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["attempt"] == attempt)
        .unwrap_or_else(|| panic!("no outcome for {attempt}: {status}"));
    assert_eq!(outcome["outcome"], "started_over", "{status}");
    assert_eq!(
        outcome["saved_task_held"], true,
        "Send saved task must be offered: {status}"
    );
    string(outcome, "successor_agent")
}

/// Scenario: A dispatched team's lead is interrupted and a person starts it over, once straight after the first restart and once after it had already come back with its conversation. Both times its first message names a context file with its role, its team and the unit's task.
#[spec("journal/restore/311")]
#[test]
fn journal_restore_311_a_team_lead_is_started_over_with_its_role_and_task() {
    for came_back in [false, true] {
        eprintln!("lead start over: came_back={came_back}");
        let mut decks = Decks::start();
        let dispatcher = decks.start_pane("dispatcher-311");
        let (lead, _) = decks.dispatch_team(&dispatcher, "team-311", false);
        let mut attempt = first_attempt(&decks, &lead);
        if came_back {
            decks.restart_auto(&[]);
            decks.auto_status("settled");
            let restored = decks.relationship_successor(&lead);
            decks.wait_journaled(&string(&restored, "agent"), &restored);
            attempt = successor_of(&decks, &attempt);
        }
        decks.restart();
        let fresh = person_starts_over(&decks, &attempt);
        assert_lead_briefed(&decks, &fresh);
    }
}

/// Scenario: A dispatched team's lead cannot be resumed, so a restart starts it over on its own and sends it nothing, while its worker comes back. Send saved task is offered for it, and a person's send gives it its role, team and task once and closes the unit.
#[spec("journal/restore/312")]
#[test]
fn journal_restore_312_a_lead_started_over_on_its_own_keeps_its_task_until_it_is_sent() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("dispatcher-312");
    let (lead, _) = decks.dispatch_team(&dispatcher, "team-312", false);
    let attempt = first_attempt(&decks, &lead);
    cannot_resume(&decks, &attempt);
    decks.restart_auto(&[]);
    let status = decks.auto_status("settled");
    let agent = held_successor(&status, &attempt);
    // The lead is told its role from the configuration, so only while its
    // text is the approved one.
    let config = PathBuf::from(string(&lead, "cwd")).join(".dot-agent-deck.toml");
    let approved = std::fs::read_to_string(&config).unwrap();
    std::fs::remove_file(&config).unwrap();
    let refused = decks.person(&["send-saved-task", &agent]);
    assert!(
        !refused.status.success()
            && text(&refused).contains(dot_agent_deck::interrupted_work::restore_refusal_sentence(
                dot_agent_deck::interrupted_work::RestoreRefusal::TeamNotApproved
            )),
        "a lead with no approved team is refused, and says why: {}",
        text(&refused)
    );
    std::fs::write(&config, approved).unwrap();
    exit(&decks.person(&["send-saved-task", &agent]), 0);
    // By its live pane: agent ids start again with each daemon, so the first
    // daemon's worker may have had this one's.
    let pane = common::agent_records_on(&decks.live.attach_socket)
        .into_iter()
        .find(|r| r.id == agent)
        .and_then(|r| r.pane_id_env)
        .expect("the lead is live in a pane");
    assert_lead_briefed(&decks, &decks.wait_start(&pane));
    assert!(
        !decks.person(&["send-saved-task", &agent]).status.success(),
        "the task is not sent twice"
    );
    decks.restart();
    let list = decks.list();
    assert!(
        !list["items"].as_array().unwrap().iter().any(|item| {
            item["agents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["attempt"] == attempt.as_str() && a["restore"]["kind"] == "start_over")
        }),
        "the unit whose task was sent is not offered under its first lead again: {list}"
    );
}

/// Scenario: The lead a restart started over on its own is interrupted by another restart before anyone sent its task. The original unit is listed again, with the lead offered there and nowhere else, and Start over gives it its role, team and task.
#[spec("journal/restore/312")]
#[test]
fn journal_restore_312_an_unsent_lead_interrupted_again_is_offered_once_with_its_task() {
    let mut decks = Decks::start();
    let dispatcher = decks.start_pane("dispatcher-312b");
    let (lead, _) = decks.dispatch_team(&dispatcher, "team-312b", false);
    let attempt = first_attempt(&decks, &lead);
    cannot_resume(&decks, &attempt);
    decks.restart_auto(&[]);
    held_successor(&decks.auto_status("settled"), &attempt);
    let stand_in = successor_of(&decks, &attempt);
    decks.restart();
    let list = decks.list();
    let offered: Vec<&Value> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|item| item["agents"].as_array().unwrap())
        .filter(|a| a["attempt"] == attempt.as_str() || a["attempt"] == stand_in.as_str())
        .filter(|a| a["restore"]["kind"] != "not_restorable")
        .collect();
    assert_eq!(offered.len(), 1, "one way to bring the lead back: {list}");
    assert_eq!(offered[0]["attempt"], attempt.as_str(), "{list}");
    let fresh = person_starts_over(&decks, &attempt);
    assert_lead_briefed(&decks, &fresh);
}

/// Scenario: Restart a dispatched single-agent unit into a daemon whose inbox refuses the saved task once the agent is started. Start over starts the agent, cannot give it its task, stops it again and is refused task-not-delivered; nothing was sent and the item stays listed as it was.
#[spec("journal/restore/040")]
#[test]
fn journal_restore_040_a_start_over_whose_task_cannot_be_posted_starts_nothing() {
    let mut decks = Decks::start();
    let attempt = dispatched_unit(&decks, "restore-task-040");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_REFUSE_TASK", "1")]);
    let item = decks.item_for(&attempt);
    assert_eq!(item["kind"], "unit", "premise: {item}");
    let id = string(&item, "id");
    let reply = final_reply(&decks, start_over_request(&id, &attempt));
    assert_eq!(start_over_refusal(&reply), "task-not-delivered", "{reply}");
    assert!(
        reply["interrupted_start_over"]["refused"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("saved task")),
        "{reply}"
    );
    assert_eq!(
        decks.starts().len(),
        2,
        "premise: it was started: {:?}",
        decks.starts()
    );
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            common::agent_records_on(&decks.live.attach_socket).is_empty()
        }),
        "an agent without its task is stopped again"
    );
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    let kept = decks.item_for(&attempt);
    assert_eq!(kept["id"], id, "the item stays listed");
    assert_eq!(
        kept["agents"][0]["restore"], item["agents"][0]["restore"],
        "with its verdict unchanged: {kept}"
    );
}

/// Scenario: Two scripted OpenCode-typed agents ran in a known conversation. After a restart, Start over of the first starts it through the launch shim and it reports that same conversation first, so it is stopped before anything is sent, the answer is not-fresh, and the item stays listed; started over again in a new conversation, it is started. Start over of the second, which reports no conversation at all, is settled by the shim's acknowledgement and started.
#[spec("journal/restore/041")]
#[test]
fn journal_restore_041_a_start_over_that_reports_the_old_conversation_is_not_fresh() {
    let mut decks = Decks::start();
    std::os::unix::fs::symlink(decks.bin.join("claude"), decks.bin.join("opencode")).unwrap();
    // Every fresh start reports SESSION, the start over's among them.
    std::fs::write(decks.root.join("fixed-session"), "").unwrap();
    let opencode = |decks: &Decks, name: &str| {
        let folder = decks.folder(name);
        let reply = inbox::attach(
            &decks.live,
            json!({
                "op":"start-agent",
                "command":common::capability_export_command("exec opencode --model restore-synthetic"),
                "cwd":folder, "display_name":name, "agent_type":"open_code", "rows":40, "cols":140,
                "env":[["DOT_AGENT_DECK_PANE_ID", name]]
            }),
        );
        assert_eq!(reply["ok"], true, "fixture launch: {reply}");
        let original = decks.wait_start(name);
        assert_eq!(original["session"], SESSION, "premise: {original}");
        let attempt = string(&decks.attempt(&string(&reply, "id")), "attempt");
        journal::wait_for(&decks.state, "the old conversation", |lines| {
            journal::find(lines, "attempt_session", |line| {
                line["attempt"] == attempt.as_str() && line["session"] == SESSION
            })
            .cloned()
        });
        attempt
    };
    let attempt = opencode(&decks, "restore-oc-reuse-041");
    let silent = opencode(&decks, "restore-oc-silent-041");
    decks.restart();
    let item = decks.item_for(&attempt);
    let id = string(&item, "id");
    assert_eq!(
        item["agents"][0]["restore"]["kind"], "start_over",
        "premise: {item}"
    );
    let reply = final_reply(&decks, start_over_request(&id, &attempt));
    assert_eq!(start_over_refusal(&reply), "not-fresh", "{reply}");
    assert_eq!(decks.starts().len(), 3, "premise: it was started");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            common::agent_records_on(&decks.live.attach_socket).is_empty()
        }),
        "an agent back in its old conversation is stopped"
    );
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    assert_eq!(decks.item_for(&attempt)["id"], id, "the item stays listed");
    // In a conversation of its own, the same start over is started.
    std::fs::write(decks.root.join("session-taken"), "").unwrap();
    std::fs::remove_file(decks.root.join("fixed-session")).unwrap();
    let reply = final_reply(&decks, start_over_request(&id, &attempt));
    let started = &reply["interrupted_start_over"]["started"];
    assert!(started.is_object(), "{reply}");
    assert_eq!(started["recorded"], true, "{reply}");
    decks.assert_gone_from_list(&id);
    // One that reports no conversation within the confirmation's bound is
    // settled by the shim's acknowledgement, and started.
    std::fs::write(decks.root.join("no-hook"), "").unwrap();
    let id = string(&decks.item_for(&silent), "id");
    let reply = final_reply(&decks, start_over_request(&id, &silent));
    let started = &reply["interrupted_start_over"]["started"];
    assert!(started.is_object(), "silence is not refused: {reply}");
    assert_eq!(started["recorded"], true, "{reply}");
    assert!(
        common::agent_records_on(&decks.live.attach_socket)
            .iter()
            .any(|agent| started["agent_id"] == agent.id.as_str()),
        "the agent keeps running: {reply}"
    );
    assert!(decks.inbox(None).is_empty(), "nothing was sent");
    decks.assert_gone_from_list(&id);
}

// #2492: a Codex stand-in. Like a real Codex (0.164.0, measured on #2492) it
// sends no hook before its first prompt when resumed, and on `resume <id>`
// it appends a `thread_settings_applied` record naming the thread to that
// conversation's rollout file, in the Codex home its own environment names.
// An id with no rollout file exits 1, as Codex does. With `drop-resume` in
// the sentinel root it ignores `resume <id>` and starts blank, as a wrapper
// of the user's that drops its arguments would. The first, fresh start
// reports its conversation through a hook, as the first prompt would.
// With `resume-silently` in the sentinel root a resume behaves as Codex
// 0.169.0 and 0.178.0 were measured to (issue #2879): it appends nothing to
// the rollout file before a prompt, and about a second after it starts it
// creates the thread's writer lock, `thread-writer-locks/<id>.lock` in the
// Codex home. A blank start then creates the lock of a new conversation.
const CODEX_STAND_IN: &str = r#"#!/usr/bin/env python3
import glob, json, os, select, signal, subprocess, sys, time, tty
root = __ROOT__
deck = __DECK__
signal.signal(signal.SIGALRM, lambda *_: os._exit(0))
signal.alarm(180)
args = sys.argv[1:]
if args[:1] == ['app-server']:
    sys.exit(1)
agent = os.environ['DOT_AGENT_DECK_AGENT_ID']
pane = os.environ['DOT_AGENT_DECK_PANE_ID']
home = os.environ.get('CODEX_HOME') or os.path.join(os.environ['HOME'], '.codex')
session = None
if args[:1] == ['resume'] and not os.path.exists(os.path.join(root, 'drop-resume')):
    session = args[1]
    found = glob.glob(os.path.join(home, 'sessions', '*', '*', '*', 'rollout-*-' + session + '.jsonl'))
    if len(found) != 1:
        sys.stderr.write('ERROR: No saved session found with ID ' + session + '\n')
        sys.exit(1)
    if os.path.exists(os.path.join(root, 'resume-silently')):
        locks = os.path.join(home, 'thread-writer-locks')
        os.makedirs(locks, exist_ok=True)
        if os.fork() == 0:
            time.sleep(1)
            open(os.path.join(locks, session + '.lock'), 'w').close()
            os._exit(0)
    else:
        with open(found[0], 'a') as f:
            f.write(json.dumps({'type':'event_msg', 'payload':{
                'type':'thread_settings_applied', 'thread_id':session,
                'thread_settings':{'cwd':os.getcwd()}}}) + '\n')
trust = os.path.join(root, 'codex-trust-question')
asks = os.path.exists(trust)
fresh = session is None and not asks and not os.path.exists(os.path.join(root, 'drop-resume'))
if asks:
    # Asks whether to trust the folder until the sentinel is gone, in the bytes
    # measured on Codex 0.178.0, and reports no conversation before a prompt.
    os.write(1, b'\x1b]7501;state=blocked:app=codex:kind=permission:id=startup/trust\x1b\\')
if session is None and os.path.exists(os.path.join(root, 'resume-silently')):
    # A blank Codex of that release locks the new conversation it opens.
    import uuid
    locks = os.path.join(home, 'thread-writer-locks')
    os.makedirs(locks, exist_ok=True)
    open(os.path.join(locks, str(uuid.uuid4()) + '.lock'), 'w').close()
if fresh:
    # The fresh start: its conversation, reported as its first prompt's
    # hook would, and its rollout file.
    session = __SESSION__
    day = os.path.join(home, 'sessions', '2026', '11', '30')
    os.makedirs(day, exist_ok=True)
    with open(os.path.join(day, 'rollout-2026-11-30T13-13-47-' + session + '.jsonl'), 'a') as f:
        f.write(json.dumps({'type':'session_meta', 'payload':{'id':session}}) + '\n')
record = {'agent':agent, 'pane':pane, 'pid':os.getpid(), 'cwd':os.getcwd(),
          'argv':args, 'session':session, 'codex_home':home,
          'resume_env':[k for k in ['DOT_AGENT_DECK_RESUME_AGENT',
              'DOT_AGENT_DECK_RESUME_SESSION', 'DOT_AGENT_DECK_RESUME_TOKEN'] if k in os.environ]}
tmp = os.path.join(root, 'restore-argv-' + pane + '.json.tmp')
with open(tmp, 'w') as f:
    json.dump(record, f)
os.replace(tmp, os.path.join(root, 'restore-argv-' + pane + '.json'))
if fresh:
    payload = {'hook_event_name':'SessionStart', 'session_id':session,
               'source':'startup', 'cwd':os.getcwd()}
    hook = subprocess.run([deck, 'hook', '--agent', 'codex'],
                          input=json.dumps(payload).encode(), capture_output=True, timeout=8)
    if hook.returncode:
        sys.stderr.buffer.write(hook.stderr)
        sys.exit(97)
if asks:
    while os.path.exists(trust):
        if os.path.exists(os.path.join(root, 'trust-declined')):
            os._exit(1)
        time.sleep(0.05)
    os.write(1, b'\x1b]7501;state=clear:id=startup/trust\x1b\\')
    os.write(1, b'\x1b]7501;state=idle:app=codex\x1b\\')
open(os.path.join(root, 'ready-' + pane), 'w').close()
tty.setraw(0)
os.write(1, '› Ask Codex to do anything\r\n'.encode())
while True:
    if select.select([0], [], [], 0.05)[0] and not os.read(0, 4096):
        break
"#;

impl Decks {
    /// #2492: a `codex` stand-in in the fixture's `bin` ([`CODEX_STAND_IN`]),
    /// a Codex home of its own, and a launcher script `codex-launcher` that
    /// sets that home and starts `codex` by name, as `devbox run codex-big`
    /// does. Answers the Codex home.
    fn install_codex(&self) -> PathBuf {
        let script = CODEX_STAND_IN
            .replace("__ROOT__", &serde_json::to_string(&self.root).unwrap())
            .replace(
                "__DECK__",
                &serde_json::to_string(common::contained_deck_binary()).unwrap(),
            )
            .replace("__SESSION__", &serde_json::to_string(SESSION).unwrap());
        let codex_home = self.repo.parent().unwrap().join("codex-home");
        std::fs::create_dir_all(&codex_home).unwrap();
        for (name, body) in [
            ("codex", script),
            (
                "codex-launcher",
                format!(
                    "#!/bin/sh\nexport CODEX_HOME={}\nexec codex --model restore-synthetic \"$@\"\n",
                    codex_home.display()
                ),
            ),
        ] {
            let path = self.bin.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        codex_home
    }

    /// A Codex pane named `name` running `command` in the repository, once
    /// its conversation is journalled; answers its attempt.
    fn start_codex(&self, name: &str, command: &str) -> String {
        let reply = inbox::attach(
            &self.live,
            json!({
                "op":"start-agent", "command":common::capability_export_command(command),
                "cwd":self.repo, "display_name":name, "agent_type":"codex",
                "rows":40, "cols":140, "env":[["DOT_AGENT_DECK_PANE_ID", name]]
            }),
        );
        assert_eq!(reply["ok"], true, "fixture launch: {reply}");
        let agent = string(&reply, "id");
        let started = self.wait_start(name);
        self.wait_journaled(&agent, &json!({"session": SESSION}));
        assert_eq!(started["session"], SESSION, "premise: {started}");
        string(&self.attempt(&agent), "attempt")
    }
}

/// Scenario: Start a scripted Codex through a launcher script that sets its Codex home and runs `codex` by name, as `devbox run codex-big` does, then restart the daemon. Restore and continue resumes it with `resume <id>` and, although the resumed Codex sends no hook before a prompt, confirms it from the record it appends to that conversation's rollout file, then delivers the restart note and removes the item.
#[spec("journal/restore/046")]
#[test]
fn journal_restore_046_a_codex_started_by_a_launcher_is_confirmed_from_its_rollout() {
    let mut decks = Decks::start();
    let codex_home = decks.install_codex();
    let attempt = decks.start_codex("restore-codex-046", "exec codex-launcher");
    decks.restart();
    let item = decks.item_for(&attempt);
    let id = string(&item, "id");
    assert_eq!(
        item["agents"][0]["restore"],
        json!({"kind":"resume"}),
        "Codex is offered a restore with its conversation: {item}"
    );
    let restored = decks.person(&["interrupted", "restore", &id, "--continue", "--yes"]);
    exit(&restored, 0);
    let starts = decks.starts();
    assert_eq!(starts.len(), 2, "restore launched once: {starts:?}");
    let resumed = starts
        .iter()
        .find(|s| s["pane"] != "restore-codex-046")
        .unwrap();
    let argv = resumed["argv"].as_array().unwrap();
    assert_eq!(
        argv[..2],
        [json!("resume"), json!(SESSION)],
        "the shim put the resume in front: {resumed}"
    );
    assert!(
        argv.contains(&json!("restore-synthetic")),
        "the launcher's own arguments still reach Codex: {resumed}"
    );
    assert_eq!(resumed["session"], SESSION, "{resumed}");
    assert_eq!(resumed["codex_home"], json!(codex_home), "{resumed}");
    assert_eq!(resumed["resume_env"], json!([]), "{resumed}");
    decks.assert_first_message(resumed, "restart note", CONTINUE_NOTE);
    decks.assert_gone_from_list(&id);
}

/// Scenario: Start a scripted Codex, restart the daemon, and make the next Codex start ignore its `resume <id>` arguments and come up blank, as a wrapper that drops its arguments would, taking the writer lock of the new conversation it opens. The shim applied the resume, but nothing is written to the conversation's rollout file and its lock is not taken, so the restore is not confirmed: the blank Codex is stopped before any message reaches it, the restore answers not-resumed, and the item stays listed.
#[spec("journal/restore/047")]
#[test]
fn journal_restore_047_a_blank_codex_is_never_taken_for_a_restored_one() {
    let mut decks = Decks::start();
    decks.install_codex();
    let attempt = decks.start_codex("restore-codex-047", "exec codex-launcher");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", "4")]);
    std::fs::write(decks.root.join("drop-resume"), "").unwrap();
    // Issue #2879: and, as Codex 0.169 and later, it locks the new
    // conversation it opens.
    std::fs::write(decks.root.join("resume-silently"), "").unwrap();
    let item = decks.item_for(&attempt);
    let id = string(&item, "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "not-resumed");
    assert_eq!(decks.starts().len(), 2, "premise: it was started: {reply}");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            common::agent_records_on(&decks.live.attach_socket).is_empty()
        }),
        "the blank Codex is stopped"
    );
    assert!(decks.inbox(None).is_empty(), "nothing was sent to it");
    let failed = journal::wait_for(&decks.state, "the failed restore", |lines| {
        journal::find(lines, "restore_failed", |line| {
            line["attempt"] == attempt.as_str()
        })
        .cloned()
    });
    assert_eq!(failed["failure"], "timed_out", "{failed}");
    assert_eq!(failed["shim"], "resumed", "the shim did apply it: {failed}");
    assert_eq!(decks.item_for(&attempt)["id"], id, "the item stays listed");
}

/// Scenario: Start a scripted Codex, restart the daemon, and make the next Codex start resume as Codex 0.169 and 0.178 do: it opens the conversation and writes nothing to its rollout file before a prompt, but takes the conversation's writer lock. The restore is confirmed, the Codex keeps running with the restart note as its first message, and the item leaves the list.
#[spec("journal/restore/295")]
#[test]
fn journal_restore_295_a_codex_that_writes_no_rollout_line_is_restored_by_its_writer_lock() {
    let mut decks = Decks::start();
    let codex_home = decks.install_codex();
    let attempt = decks.start_codex("restore-codex-295", "exec codex-launcher");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", "8")]);
    std::fs::write(decks.root.join("resume-silently"), "").unwrap();
    let item = decks.item_for(&attempt);
    let id = string(&item, "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert!(
        reply["interrupted_restore"]["restored"]
            .as_array()
            .is_some_and(|restored| restored.iter().any(|r| r["attempt"] == attempt.as_str())),
        "a Codex that reopened its conversation, as its writer lock shows, is restored: {reply}"
    );
    assert!(
        codex_home
            .join("thread-writer-locks")
            .join(format!("{SESSION}.lock"))
            .is_file(),
        "premise: the resumed Codex took its conversation's lock"
    );
    let resumed = decks
        .starts()
        .into_iter()
        .find(|s| s["pane"] != "restore-codex-295")
        .unwrap();
    decks.assert_first_message(&resumed, "restart note", CONTINUE_NOTE);
    decks.assert_gone_from_list(&id);
}

/// Scenario: Start a scripted Codex, restart the daemon and restore it: the resumed Codex reports no conversation, as the real one does before its first prompt. Restart the daemon again before anything is sent to it. The interrupted list still offers that Codex a restore with its conversation, and restoring it resumes the same conversation again.
#[spec("journal/restore/297")]
#[test]
fn journal_restore_297_a_restored_codex_keeps_its_conversation_through_a_second_restart() {
    let mut decks = Decks::start();
    decks.install_codex();
    let first = decks.start_codex("restore-codex-297", "exec codex-launcher");
    decks.restart();
    let id = string(&decks.item_for(&first), "id");
    let reply = final_reply(&decks, restore_request(&id, &first));
    assert_eq!(restored_count(&reply), 1, "premise: it comes back: {reply}");
    let link = journal::wait_for(&decks.state, "the restore's successor link", |lines| {
        journal::find(lines, "attempt_restored", |line| {
            line["from"] == first.as_str()
        })
        .cloned()
    });
    let second = string(&link, "to");

    decks.restart();
    let item = decks.item_for(&second);
    assert_eq!(
        item["agents"][0]["restore"],
        json!({"kind":"resume"}),
        "the restored Codex is offered its conversation again: {item}"
    );
    let reply = final_reply(&decks, restore_request(&string(&item, "id"), &second));
    assert_eq!(restored_count(&reply), 1, "it comes back again: {reply}");
    let starts = decks.starts();
    assert_eq!(starts.len(), 3, "{starts:?}");
    let resumed = starts
        .iter()
        .filter(|s| {
            s["argv"]
                .as_array()
                .unwrap()
                .starts_with(&[json!("resume"), json!(SESSION)])
        })
        .count();
    assert_eq!(resumed, 2, "both restores resume it: {starts:?}");
}

/// Scenario: Start a scripted Codex and restart the daemon into one whose journal has no room for a conversation. Restoring the Codex brings it back in its conversation, but that cannot be written, so the restore is refused not-recorded, the Codex is stopped again and the item stays listed. After another restart into an ordinary daemon the same restore works.
#[spec("journal/restore/299")]
#[test]
fn journal_restore_299_a_restore_whose_conversation_was_not_kept_is_stopped_again() {
    let mut decks = Decks::start();
    decks.install_codex();
    let first = decks.start_codex("restore-codex-299", "exec codex-launcher");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_WITHHOLD_SESSIONS", "full")]);
    let id = string(&decks.item_for(&first), "id");
    let reply = final_reply(&decks, restore_request(&id, &first));
    assert_refused(&reply, &first, "not-recorded");
    let starts = decks.starts();
    assert_eq!(starts.len(), 2, "premise: it came back: {starts:?}");
    let resumed = string(&starts[1], "agent");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            !common::agent_records_on(&decks.live.attach_socket)
                .iter()
                .any(|r| r.id == resumed)
        }),
        "an agent whose conversation was not kept is stopped again"
    );
    assert!(
        journal::find(&journal::lines(&decks.state), "attempt_restored", |_| true).is_none(),
        "nothing says it was restored"
    );
    assert_eq!(decks.item_for(&first)["id"], id, "the item stays listed");

    decks.restart();
    let id = string(&decks.item_for(&first), "id");
    let reply = final_reply(&decks, restore_request(&id, &first));
    assert_eq!(restored_count(&reply), 1, "it can be tried again: {reply}");
}

// #2629: a synthetic `agy`. Like `agy` 1.5.21, a resumed one sends no hook
// before a prompt, and writes to the file `--log-file` names (made empty
// first, as `agy` does) `Resuming conversation <id>` for a conversation it
// has, or `Conversation <id> not found, ignoring --conversation flag` for
// one it does not, and then runs on blank. Resumed, it sends a second later
// the `PreInvocation` its first prompt would, naming the conversation. It has a conversation when a
// file of that name is in `agy-conversations` in the sentinel root, which
// its first, fresh start creates; that start reports its conversation
// through a hook, as the first prompt would. With `drop-resume` in the
// sentinel root it ignores its arguments, `--conversation` and `--log-file`
// among them, and starts blank, as a wrapper of the user's that drops its
// arguments would.
const AGY_STAND_IN: &str = r#"#!/usr/bin/env python3
import json, os, select, signal, subprocess, sys, tty
root = __ROOT__
deck = __DECK__
signal.signal(signal.SIGALRM, lambda *_: os._exit(0))
signal.alarm(180)
args = sys.argv[1:]
def option(names):
    found = None
    at = 0
    while at < len(args):
        arg = args[at]
        if arg == '--' or not arg.startswith('-'):
            break
        name, eq, value = arg.lstrip('-').partition('=')
        if name in names:
            found = value if eq else (args[at + 1] if at + 1 < len(args) else None)
        if not eq and name in ('conversation', 'log-file', 'model', 'mode'):
            at += 1
        at += 1
    return found
agent = os.environ['DOT_AGENT_DECK_AGENT_ID']
pane = os.environ['DOT_AGENT_DECK_PANE_ID']
known = os.path.join(root, 'agy-conversations')
dropped = os.path.exists(os.path.join(root, 'drop-resume'))
log_file = None if dropped else option(('log-file',))
log = open(log_file, 'w') if log_file else None
startup_log = []
def glog(level, where, message):
    if log:
        startup_log.append(level + '1202 13:34:50.404219       1 ' + where + '] ' + message + '\n')
glog('I', 'resolver.go:111', 'Model resolved via default')
asked = None if dropped else option(('conversation',))
session = None
if asked:
    if os.path.exists(os.path.join(known, asked)):
        session = asked
        glog('I', 'common.go:496', 'Resuming conversation ' + asked)
    else:
        glog('I', 'server.go:3640', 'GetConversationDetail: conversation ' + asked + ' not found locally, searching fallback import dirs')
        glog('W', 'projectresolve.go:78', 'Conversation ' + asked + ' not found, ignoring --conversation flag')
fresh = asked is None and not dropped
if fresh:
    session = __SESSION__
    os.makedirs(known, exist_ok=True)
    open(os.path.join(known, session), 'w').close()
record = {'agent':agent, 'pane':pane, 'pid':os.getpid(), 'cwd':os.getcwd(),
          'argv':args, 'session':session, 'log_file':log_file,
          'resume_env':[k for k in ['DOT_AGENT_DECK_RESUME_AGENT',
              'DOT_AGENT_DECK_RESUME_SESSION', 'DOT_AGENT_DECK_RESUME_TOKEN'] if k in os.environ]}
tmp = os.path.join(root, 'restore-argv-' + pane + '.json.tmp')
with open(tmp, 'w') as f:
    json.dump(record, f)
os.replace(tmp, os.path.join(root, 'restore-argv-' + pane + '.json'))
# A missing-conversation line lets the daemon stop us immediately. Publish
# the test's start record before that line can trigger the stop.
if log:
    log.writelines(startup_log)
    log.flush()
if fresh:
    payload = {'hookEventName':'SessionStart', 'conversationId':session,
               'cwd':os.getcwd(), 'workspacePaths':[os.getcwd()],
               'lastUserInput':'start', 'modelName':'restore-synthetic'}
    hook = subprocess.run([deck, 'hook', '--agent', 'antigravity'],
                          input=json.dumps(payload).encode(), capture_output=True, timeout=8)
    if hook.returncode:
        sys.stderr.buffer.write(hook.stderr)
        sys.exit(97)
open(os.path.join(root, 'ready-' + pane), 'w').close()
tty.setraw(0)
os.write(1, '> \r\n? for shortcuts\r\n'.encode())
import time
prompt_at = time.time() + 1 if session and not fresh else None
while True:
    if select.select([0], [], [], 0.05)[0] and not os.read(0, 4096):
        break
    # A resumed agy's first hook is its first prompt's PreInvocation, naming
    # the conversation; it sends no SessionStart. Sent a second after the
    # resume, as the restart note's prompt would.
    if prompt_at and time.time() >= prompt_at:
        prompt_at = None
        payload = {'hookEventName':'PreInvocation', 'conversationId':session,
                   'cwd':os.getcwd(), 'workspacePaths':[os.getcwd()],
                   'lastUserInput':'the restart note', 'modelName':'restore-synthetic'}
        subprocess.run([deck, 'hook', '--agent', 'antigravity'],
                       input=json.dumps(payload).encode(), capture_output=True, timeout=8)
"#;

impl Decks {
    /// #2629: an `agy` stand-in in the fixture's `bin` ([`AGY_STAND_IN`]),
    /// and a launcher script `agy-launcher` that starts `agy` by name with
    /// arguments of its own, `extra` among them, as a `devbox run` script
    /// would.
    fn install_agy(&self, extra: &str) {
        let script = AGY_STAND_IN
            .replace("__ROOT__", &serde_json::to_string(&self.root).unwrap())
            .replace(
                "__DECK__",
                &serde_json::to_string(common::contained_deck_binary()).unwrap(),
            )
            .replace("__SESSION__", &serde_json::to_string(SESSION).unwrap());
        for (name, body) in [
            ("agy", script),
            (
                "agy-launcher",
                format!("#!/bin/sh\nexec agy --model restore-synthetic {extra} \"$@\"\n"),
            ),
        ] {
            let path = self.bin.join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    /// An Antigravity pane named `name` started through `agy-launcher` in
    /// the repository, once its conversation is journalled; answers its
    /// attempt.
    fn start_agy(&self, name: &str) -> String {
        let reply = inbox::attach(
            &self.live,
            json!({
                "op":"start-agent",
                "command":common::capability_export_command("exec agy-launcher"),
                "cwd":self.repo, "display_name":name, "agent_type":"antigravity",
                "rows":40, "cols":140, "env":[["DOT_AGENT_DECK_PANE_ID", name]]
            }),
        );
        assert_eq!(reply["ok"], true, "fixture launch: {reply}");
        let agent = string(&reply, "id");
        let started = self.wait_start(name);
        self.wait_journaled(&agent, &json!({"session": SESSION}));
        assert_eq!(started["session"], SESSION, "premise: {started}");
        string(&self.attempt(&agent), "attempt")
    }

    /// The start record of the one pane other than `first`.
    fn restored_start(&self, first: &str) -> Value {
        let starts = self.starts();
        assert_eq!(starts.len(), 2, "restore launched once: {starts:?}");
        starts.into_iter().find(|s| s["pane"] != first).unwrap()
    }
}

/// Scenario: Start a scripted Antigravity through a launcher script that runs `agy` by name, then restart the daemon. Restore and continue resumes it with `--conversation <id>` and an owner-only `--log-file` the shim made beside its acknowledgement, and, although the resumed agy sends no hook before a prompt, confirms it from the `Resuming conversation <id>` line agy writes there, then delivers the restart note and removes the item. The resumed agy's first PreInvocation, with no SessionStart before it, records the conversation for the restored attempt.
#[spec("journal/restore/082")]
#[test]
fn journal_restore_082_an_agy_restore_is_confirmed_from_its_debug_log() {
    let mut decks = Decks::start();
    decks.install_agy("");
    let attempt = decks.start_agy("restore-agy-082");
    decks.restart();
    let item = decks.item_for(&attempt);
    let id = string(&item, "id");
    assert_eq!(
        item["agents"][0]["restore"],
        json!({"kind":"resume"}),
        "Antigravity is offered a restore with its conversation: {item}"
    );
    let restored = decks.person(&["interrupted", "restore", &id, "--continue", "--yes"]);
    exit(&restored, 0);
    let resumed = decks.restored_start("restore-agy-082");
    let argv = resumed["argv"].as_array().unwrap();
    let log = Path::new(resumed["log_file"].as_str().expect("the shim named a log"));
    assert_eq!(
        argv[..4],
        [
            json!("--conversation"),
            json!(SESSION),
            json!("--log-file"),
            json!(log)
        ],
        "the shim put the resume and its log in front: {resumed}"
    );
    assert!(
        argv.contains(&json!("restore-synthetic")),
        "the launcher's own arguments still reach agy: {resumed}"
    );
    assert_eq!(
        log.parent().and_then(Path::file_name),
        Some(std::ffi::OsStr::new("resume-acks")),
        "beside the acknowledgement: {resumed}"
    );
    let mode = std::fs::metadata(log).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the log is owner-only");
    assert_eq!(resumed["session"], SESSION, "{resumed}");
    assert_eq!(resumed["resume_env"], json!([]), "{resumed}");
    decks.assert_first_message(&resumed, "restart note", CONTINUE_NOTE);
    decks.assert_gone_from_list(&id);
    // Its first prompt's PreInvocation, with no SessionStart before it,
    // records the conversation for the restored attempt.
    let pane = string(&resumed, "pane");
    let restored_attempt = journal::wait_for(&decks.state, "the restored attempt", |lines| {
        journal::find(lines, "attempt_started", |line| {
            line["pane"] == pane.as_str()
        })
        .cloned()
    });
    let restored_attempt = string(&restored_attempt, "attempt");
    journal::wait_for(
        &decks.state,
        "the restored attempt's conversation",
        |lines| {
            journal::find(lines, "attempt_session", |line| {
                line["attempt"] == restored_attempt.as_str() && line["session"] == SESSION
            })
            .cloned()
        },
    );
}

/// Scenario: Start a scripted Antigravity, lose its stored conversation, and restart the daemon with a 60-second confirmation bound. Restore and continue resumes it, the resumed agy writes `Conversation <id> not found` to its debug log and runs on blank, and the restore gives up at that line, well before the bound: the blank agy is stopped before any message reaches it, the journal records `conversation_not_found`, and the item stays listed.
#[spec("journal/restore/083")]
#[test]
fn journal_restore_083_an_agy_without_its_conversation_fails_at_once() {
    let mut decks = Decks::start();
    decks.install_agy("");
    let attempt = decks.start_agy("restore-agy-083");
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", "60")]);
    std::fs::remove_file(decks.root.join("agy-conversations").join(SESSION)).unwrap();
    let item = decks.item_for(&attempt);
    let id = string(&item, "id");
    let asked = std::time::Instant::now();
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    let took = asked.elapsed();
    assert_refused(&reply, &attempt, "not-resumed");
    assert!(
        took < Duration::from_secs(45),
        "gave up at the log's line, not at the 60-second bound: {took:?}"
    );
    let resumed = decks.restored_start("restore-agy-083");
    assert_eq!(
        resumed["session"],
        Value::Null,
        "premise: it ran blank: {resumed}"
    );
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            common::agent_records_on(&decks.live.attach_socket).is_empty()
        }),
        "the blank agy is stopped"
    );
    assert!(decks.inbox(None).is_empty(), "nothing was sent to it");
    let failed = journal::wait_for(&decks.state, "the failed restore", |lines| {
        journal::find(lines, "restore_failed", |line| {
            line["attempt"] == attempt.as_str()
        })
        .cloned()
    });
    assert_eq!(failed["failure"], "conversation_not_found", "{failed}");
    assert_eq!(failed["shim"], "resumed", "the shim did apply it: {failed}");
    assert_eq!(decks.item_for(&attempt)["id"], id, "the item stays listed");
}

/// Scenario: Start a scripted Antigravity through a launcher that passes its own relative `--log-file`, put a `Resuming conversation <id>` line in that log as an earlier run would leave it, restart the daemon, and make the next start ignore its arguments and come up blank, as a wrapper that drops them would. The shim adds no second `--log-file` and empties the user's log, so the earlier line is not read as this run's: the blank agy is never confirmed, is stopped before any message reaches it, and the item stays listed.
#[spec("journal/restore/084")]
#[test]
fn journal_restore_084_an_agy_log_of_the_users_own_confirms_only_this_run() {
    let mut decks = Decks::start();
    decks.install_agy("--log-file agy-debug.log");
    let attempt = decks.start_agy("restore-agy-084");
    let own = decks.repo.join("agy-debug.log");
    std::fs::write(
        &own,
        format!("I1202 13:34:50.404219       1 common.go:496] Resuming conversation {SESSION}\n"),
    )
    .unwrap();
    decks.restart_with(&[("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS", "4")]);
    std::fs::write(decks.root.join("drop-resume"), "").unwrap();
    let item = decks.item_for(&attempt);
    let id = string(&item, "id");
    let reply = final_reply(&decks, restore_request(&id, &attempt));
    assert_refused(&reply, &attempt, "not-resumed");
    let resumed = decks.restored_start("restore-agy-084");
    let argv = resumed["argv"].as_array().unwrap();
    assert_eq!(
        argv.iter()
            .filter(|a| a.as_str() == Some("--log-file"))
            .count(),
        1,
        "the user's --log-file is the only one: {resumed}"
    );
    assert!(argv.contains(&json!("agy-debug.log")), "{resumed}");
    assert_eq!(
        resumed["log_file"],
        Value::Null,
        "premise: dropped: {resumed}"
    );
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            common::agent_records_on(&decks.live.attach_socket).is_empty()
        }),
        "the blank agy is stopped"
    );
    assert!(decks.inbox(None).is_empty(), "nothing was sent to it");
    let failed = journal::wait_for(&decks.state, "the failed restore", |lines| {
        journal::find(lines, "restore_failed", |line| {
            line["attempt"] == attempt.as_str()
        })
        .cloned()
    });
    assert_eq!(failed["failure"], "timed_out", "{failed}");
    assert_eq!(failed["shim"], "resumed", "{failed}");
    let witnessed = std::fs::read_to_string(&own).unwrap();
    assert!(
        !witnessed.contains("Resuming conversation"),
        "the earlier run's line was cleared: {witnessed:?}"
    );
    assert_eq!(decks.item_for(&attempt)["id"], id, "the item stays listed");
}

/// Scenario: Start a scripted Antigravity through a launcher script and restart the daemon with the automatic restore on. With its conversation stored, the new daemon brings it back by itself, confirmed from its debug log, and it receives only the Restore-only note; without it, the blank agy is stopped before any message reaches it, is not started over, and the item stays listed with Start over offered.
#[spec("journal/restore/133")]
#[test]
fn journal_restore_133_an_automatic_agy_restore_goes_by_its_debug_log() {
    for stored in [true, false] {
        let mut decks = Decks::start();
        decks.install_agy("");
        let attempt = decks.start_agy("restore-agy-133");
        if !stored {
            std::fs::remove_file(decks.root.join("agy-conversations").join(SESSION)).unwrap();
        }
        decks.restart_auto(&[]);
        let status = decks.auto_status("settled");
        let outcome = &status["outcomes"][0];
        let resumed = decks.restored_start("restore-agy-133");
        if stored {
            assert_eq!(outcome["outcome"], "restored", "{status}");
            assert_eq!(resumed["session"], SESSION, "{resumed}");
            decks.assert_first_message(&resumed, "restart note", ONLY_NOTE);
            assert!(decks.list()["items"].as_array().unwrap().is_empty());
            continue;
        }
        assert_eq!(outcome["outcome"], "not_restored", "{status}");
        assert_eq!(outcome["reason"], "not-resumed", "{status}");
        assert_eq!(resumed["session"], Value::Null, "premise: blank: {resumed}");
        assert!(common::agent_records_on(&decks.live.attach_socket).is_empty());
        assert!(decks.inbox(None).is_empty(), "nothing was sent to it");
        let item = decks.item_for(&attempt);
        assert_eq!(
            item["agents"][0]["restore"],
            json!({"kind":"start_over", "reason":"not-resumed"}),
            "{item}"
        );
    }
}
