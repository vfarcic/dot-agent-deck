#![cfg(all(feature = "e2e", unix))]

//! Lane-1 coverage of restoring the agents a restore resumes with
//! `--session <id>` (issue #2495): Pi and OpenCode. Every agent here is a
//! fixture executable named `pi` or `opencode`, never a real agent: each
//! reports through the deck's own CLI what the agent's integration reports
//! (Pi's extension, OpenCode's plugins). The CLI is run without a pane
//! identity, as a person runs it.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/work_journal.rs"]
mod journal;

use serde_json::{Value, json};
use spec::spec;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// Pi's own session id, a UUID as Pi reports it.
const PI_SESSION: &str = "01a232be-71af-7657-adc2-22b8a848f425";
/// The folder's first OpenCode session, which the plugin files every later
/// session in the folder under (`session_id`).
const OPENCODE_FIRST: &str = "ses_0000000000firstAAAAAAAAAA";
/// The OpenCode session the agent was really in when the deck stopped: a
/// later root session in the same folder, reported only as `agent_session`.
const OPENCODE_SESSION: &str = "ses_dcd3fa97affeKRgAjkAjbDbTwm";
// Literal expected text, independent of the production constant.
const CONTINUE_NOTE: &str = "The deck restarted and resumed this session. If your previous turn was cut off before it finished, first check the current state — `git status`, `git log`, whether anything was already pushed, opened or sent — then continue from where you stopped without repeating what already happened. If your previous turn had finished, do nothing and wait for the next message.";

// One script stands in for both agents, by the name it is started under.
// Each process enforces a 180-second cap itself with SIGALRM, far below the
// rule-11 maximum, so no live daemon or Rust Drop is needed for it to end.
const STAND_IN: &str = r#"#!/usr/bin/env python3
import json, os, select, signal, subprocess, sys, tty
root = __ROOT__
deck = __DECK__
signal.signal(signal.SIGALRM, lambda *_: os._exit(0))
signal.alarm(180)
name = os.path.basename(sys.argv[0])
args = sys.argv[1:]
if '--version' in args:
    print('2.4.2' if name == 'opencode' else '1.3.0')
    sys.exit(0)
pane = os.environ['DOT_AGENT_DECK_PANE_ID']
resumed = args[args.index('--session') + 1] if '--session' in args else None
record = {'name':name, 'agent':os.environ['DOT_AGENT_DECK_AGENT_ID'], 'pane':pane,
          'cwd':os.getcwd(), 'argv':args,
          'resume_env':[k for k in ['DOT_AGENT_DECK_RESUME_AGENT',
              'DOT_AGENT_DECK_RESUME_SESSION', 'DOT_AGENT_DECK_RESUME_TOKEN'] if k in os.environ]}
def write_json(path, value):
    tmp = path + '.tmp'
    with open(tmp, 'w') as f:
        json.dump(value, f)
    os.replace(tmp, path)
write_json(os.path.join(root, 'start-' + pane + '.json'), record)
def run(argv, stdin=None):
    done = subprocess.run(argv, input=stdin, capture_output=True, timeout=8)
    if done.returncode:
        sys.stderr.buffer.write(done.stderr)
        sys.exit(97)
def opencode(session_id, own, event, status=None):
    payload = {'session_id':session_id, 'agent_session':own, 'event':event, 'cwd':os.getcwd()}
    if status:
        payload['status'] = status
    run([deck, 'hook', '--agent', 'opencode'], json.dumps(payload).encode())
if name == 'pi':
    # Pi's extension on `session_start`, before any prompt: its own id.
    run([deck, 'agent-event', '--type', 'finished', '--cwd=' + os.getcwd(),
         '--agent-session=' + (resumed or __PI_SESSION__)])
elif resumed:
    # OpenCode's TUI plugin, at start: the session it opened.
    opencode(resumed, resumed, 'session.created')
else:
    # A first turn in the folder's first session, then the person's later
    # session, which the plugin files under the first one.
    opencode(__OC_FIRST__, __OC_FIRST__, 'session.created')
    opencode(__OC_FIRST__, __OC_FIRST__, 'session.status', 'idle')
    opencode(__OC_FIRST__, __OC_SESSION__, 'session.status', 'busy')
    opencode(__OC_FIRST__, __OC_SESSION__, 'session.status', 'idle')
open(os.path.join(root, 'ready-' + pane), 'w').close()
tty.setraw(0)
os.write(1, '────────────────────\r\n❯\r\n────────────────────\r\n'.encode())
while True:
    if select.select([0], [], [], 0.05)[0] and not os.read(0, 4096):
        break
"#;

struct Decks {
    live: common::DaemonProc,
    gone: Vec<common::DaemonProc>,
    state: PathBuf,
    repo: PathBuf,
    root: PathBuf,
    launchers: PathBuf,
    path: String,
    _scratch: tempfile::TempDir,
}

fn daemon(state: &Path, path: &str) -> common::DaemonProc {
    inbox::daemon_unbound(&[
        ("DOT_AGENT_DECK_STATE_DIR", state.to_str().unwrap()),
        // The test restores by hand.
        ("DOT_AGENT_DECK_AUTO_RESTORE", "off"),
        ("PATH", path),
    ])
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

impl Decks {
    fn start() -> Self {
        let scratch = common::harness_tempdir().unwrap();
        let root = scratch.path().join("sentinels");
        let bin = scratch.path().join("bin");
        let launchers = scratch.path().join("launchers");
        let repo = scratch.path().join("repo");
        for dir in [&root, &bin, &launchers, &repo] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let quoted = |value: &str| serde_json::to_string(value).unwrap();
        let script = STAND_IN
            .replace("__ROOT__", &serde_json::to_string(&root).unwrap())
            .replace(
                "__DECK__",
                &serde_json::to_string(common::contained_deck_binary()).unwrap(),
            )
            .replace("__PI_SESSION__", &quoted(PI_SESSION))
            .replace("__OC_FIRST__", &quoted(OPENCODE_FIRST))
            .replace("__OC_SESSION__", &quoted(OPENCODE_SESSION));
        for program in ["pi", "opencode"] {
            std::fs::write(bin.join(program), &script).unwrap();
            std::fs::set_permissions(bin.join(program), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        // The harness's contained PATH (Python on macOS included), with the
        // stand-ins first. No fixture falls through to a real agent.
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let state = scratch.path().join("state");
        let live = daemon(&state, &path);
        journal::init_repo(&repo);
        std::fs::write(repo.join(".git/info/exclude"), "/.dot-agent-deck/\n").unwrap();
        Self {
            live,
            gone: Vec::new(),
            state,
            repo,
            root,
            launchers,
            path,
            _scratch: scratch,
        }
    }

    /// A private folder beside the repository, for a second agent: a
    /// restore is refused while newer work runs in the agent's folder.
    fn folder(&self, name: &str) -> PathBuf {
        let dir = self.repo.parent().unwrap().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    /// A pane named `name` running `command` in `cwd`, typed `agent_type`, on
    /// the live daemon; answers its start record and attempt once its reports
    /// were sent and the journal holds `session` for its attempt.
    fn start_pane(
        &self,
        name: &str,
        agent_type: &str,
        cwd: &Path,
        command: &str,
        session: &str,
    ) -> Value {
        let reply = inbox::attach(
            &self.live,
            json!({
                "op":"start-agent", "command":command, "cwd":cwd,
                "display_name":name, "agent_type":agent_type, "rows":40, "cols":140,
                "env":[["DOT_AGENT_DECK_PANE_ID", name]]
            }),
        );
        assert_eq!(reply["ok"], true, "fixture launch: {reply}");
        let agent = string(&reply, "id");
        let started = self.wait_start(name);
        let attempt = journal::wait_for(&self.state, "the fixture attempt", |lines| {
            journal::attempt_of(lines, &agent).cloned()
        });
        let attempt = string(&attempt, "attempt");
        journal::wait_for(&self.state, "the agent's own conversation", |lines| {
            journal::find(lines, "attempt_session", |line| {
                line["attempt"] == attempt.as_str() && line["session"] == session
            })
            .cloned()
        });
        json!({"start": started, "attempt": attempt})
    }

    fn wait_start(&self, pane: &str) -> Value {
        let file = self.root.join(format!("start-{pane}.json"));
        assert!(
            common::wait_until(common::child_boot_budget(), || file.is_file()
                && self.root.join(format!("ready-{pane}")).is_file()),
            "stand-in in pane {pane} never reported"
        );
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
    }

    fn starts(&self) -> Vec<Value> {
        std::fs::read_dir(&self.root)
            .unwrap()
            .flatten()
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                name.starts_with("start-") && name.ends_with(".json")
            })
            .map(|e| serde_json::from_slice(&std::fs::read(e.path()).unwrap()).unwrap())
            .collect()
    }

    fn restart(&mut self) {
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
        let mut next = daemon(&self.state, &self.path);
        assert!(next.is_alive_public());
        self.gone.push(std::mem::replace(&mut self.live, next));
    }

    /// The CLI as a person runs it.
    fn person(&self, args: &[&str]) -> Output {
        Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .env("PATH", &self.path)
            .env("HOME", &self.live.home)
            .env("DOT_AGENT_DECK_SOCKET", &self.live.hook_socket)
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &self.live.attach_socket)
            .env("DOT_AGENT_DECK_STATE_DIR", &self.state)
            .stdin(Stdio::null())
            .current_dir(&self.repo)
            .output()
            .unwrap()
    }

    fn list(&self) -> Value {
        let out = self.person(&["interrupted", "list", "--json", "--no-git"]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out));
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn item_for(&self, attempt: &str) -> Option<Value> {
        self.list()["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| {
                item["agents"]
                    .as_array()
                    .is_some_and(|agents| agents.iter().any(|agent| agent["attempt"] == attempt))
            })
            .cloned()
    }

    /// The deck messages bound to agent `agent` in pane `pane`.
    fn messages(&self, pane: &str, agent: &str) -> Vec<Value> {
        let reply = inbox::attach(
            &self.live,
            json!({"op":"list-inbox", "pane_id":pane, "bodies":true}),
        );
        assert_eq!(reply["ok"], true, "list-inbox: {reply}");
        reply["inbox_messages"]
            .as_array()
            .expect("inbox history")
            .iter()
            .filter(|m| m["bind_agent"] == agent)
            .cloned()
            .collect()
    }
}

/// Scenario: A scripted Pi started directly and a scripted OpenCode started through a launch script of the user's each report their own conversation id, the OpenCode one beside the folder's first session its plugin files every later session under. After the daemon restarts, both are listed as restorable; restoring each from the CLI with --continue --yes starts its original command with `--session <its own id>` in front of its own arguments, through the script for OpenCode, confirms the conversation from the agent's first report, delivers exactly the continue note as its first message, and takes the item off the list.
#[spec("journal/restore/071")]
#[test]
fn journal_restore_071_pi_and_opencode_resume_their_own_session_through_the_launch_shim() {
    let mut decks = Decks::start();
    // The indirect launch: a script that starts OpenCode by name, with the
    // arguments it was given, as `devbox run` or a wrapper of the user's does.
    let launcher = decks.launchers.join("start-opencode.sh");
    std::fs::write(&launcher, "#!/bin/sh\nexec opencode \"$@\"\n").unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let pi = decks.start_pane(
        "restore-pi-071",
        "pi",
        &decks.repo,
        "exec pi --provider synthetic --model restore-synthetic",
        PI_SESSION,
    );
    let opencode = decks.start_pane(
        "restore-opencode-071",
        "open_code",
        &decks.folder("opencode-folder"),
        &format!("exec {} --standalone", launcher.display()),
        OPENCODE_SESSION,
    );
    decks.restart();

    for (original, expected_argv) in [
        (
            &pi,
            json!([
                "--session",
                PI_SESSION,
                "--provider",
                "synthetic",
                "--model",
                "restore-synthetic"
            ]),
        ),
        (
            &opencode,
            json!(["--session", OPENCODE_SESSION, "--standalone"]),
        ),
    ] {
        let attempt = string(original, "attempt");
        let item = decks
            .item_for(&attempt)
            .unwrap_or_else(|| panic!("attempt {attempt} is not listed: {}", decks.list()));
        assert_eq!(
            item["agents"][0]["restore"],
            json!({"kind":"resume"}),
            "{item}"
        );
        let id = string(&item, "id");
        let before = decks.starts().len();
        let restored = decks.person(&["interrupted", "restore", &id, "--continue", "--yes"]);
        assert_eq!(
            restored.status.code(),
            Some(0),
            "{}\njournal: {}",
            text(&restored),
            journal::dump(&decks.state)
        );
        let pane = string(&original["start"], "pane");
        let resumed: Vec<Value> = decks
            .starts()
            .into_iter()
            .filter(|s| s["pane"] != pane.as_str())
            .filter(|s| s["name"] == original["start"]["name"])
            .collect();
        assert_eq!(
            resumed.len(),
            1,
            "restore launches exactly once: {resumed:?}"
        );
        assert_eq!(decks.starts().len(), before + 1);
        let resumed = decks.wait_start(&string(&resumed[0], "pane"));
        assert_eq!(resumed["argv"], expected_argv, "{resumed}");
        assert_eq!(
            resumed["resume_env"],
            json!([]),
            "the one-shot resume request does not reach the agent"
        );
        assert_eq!(resumed["cwd"], original["start"]["cwd"]);
        let agent = string(&resumed, "agent");
        let new_pane = string(&resumed, "pane");
        let messages = std::cell::RefCell::new(Vec::new());
        assert!(
            common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
                *messages.borrow_mut() = decks.messages(&new_pane, &agent);
                !messages.borrow().is_empty()
            }),
            "the restored agent got no first message"
        );
        let messages = messages.into_inner();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(
            messages[0]["from"],
            json!({"type":"deck", "reason":"restart note"})
        );
        assert!(
            messages[0]["text"]
                .as_str()
                .is_some_and(|body| body.contains(&format!("\n{CONTINUE_NOTE}\n"))),
            "{messages:?}"
        );
        assert!(
            decks.item_for(&attempt).is_none(),
            "the restored item leaves the list"
        );
    }
}
