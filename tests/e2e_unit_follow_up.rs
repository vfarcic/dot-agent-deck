#![cfg(all(feature = "e2e", unix))]

//! PRD #1590: credential-free coverage of a dispatcher following up with a
//! unit it dispatched (`inbox send --unit`) and the unit's answer back
//! (`inbox reply`), through a real daemon and an attached TUI. The pane probes
//! record their own minted identities outside the checkout; tokens are never
//! printed or included in assertion diagnostics.

dot_agent_deck_test_harness::link!();

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use dot_agent_deck::daemon_protocol::AttachRequest;
use dot_agent_deck::event::AgentType;
use dot_agent_deck::unit_follow_up::ANSWER_OPENING;
use spec::spec;

const WAIT: Duration = Duration::from_secs(60);

struct FollowUpDeck {
    deck: TuiDeck,
    scratch: tempfile::TempDir,
    worktrees: Vec<PathBuf>,
}

impl Drop for FollowUpDeck {
    fn drop(&mut self) {
        // Dispatch creates siblings outside the fixture TempDir; reclaim just
        // this test's, including when an assertion unwinds.
        for path in &self.worktrees {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

impl FollowUpDeck {
    fn new() -> Self {
        let scratch = common::race_safe_tempdir();
        let probe = scratch.path().join("follow-up-probe.py");
        std::fs::write(
            &probe,
            r#"import json, os, pathlib, subprocess, sys
identity = {key: os.environ[key] for key in (
    "DOT_AGENT_DECK_PANE_ID", "DOT_AGENT_DECK_AGENT_ID", "DOT_AGENT_DECK_PANE_CAPABILITY")}
path = pathlib.Path(sys.argv[1]) / (identity["DOT_AGENT_DECK_PANE_ID"] + ".json")
temporary = path.with_suffix(".pending")
temporary.write_text(json.dumps(identity))
temporary.chmod(0o600)
temporary.replace(path)
subprocess.run([sys.argv[2], "hook", "--agent", "claude-code"],
    input=json.dumps({"hook_event_name": "SessionStart", "session_id": "follow-up-probe-" + identity["DOT_AGENT_DECK_PANE_ID"]}),
    text=True, check=True, stdout=subprocess.DEVNULL)
print("FOLLOW-UP-PROBE-READY", flush=True)
os.execvp("cat", ["cat"])
"#,
        )
        .expect("write identity-recording stand-in");
        let quote = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "'\\''"));
        let command = format!(
            "python3 -u {} {} {}",
            quote(&probe),
            quote(scratch.path()),
            quote(Path::new(env!("CARGO_BIN_EXE_dot-agent-deck")))
        );
        let encoded = toml::Value::String(command.clone()).to_string();
        let config = scratch.path().join("config.toml");
        std::fs::write(&config, format!("default_command = {encoded}\n"))
            .expect("write stand-in config");
        let bin_dir = Path::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
            .parent()
            .expect("binary parent");
        let deck = TuiDeck::builder()
            .with_pty_size(220, 60)
            .with_env(
                "PATH",
                format!(
                    "{}:{}",
                    bin_dir.display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .with_env("DOT_AGENT_DECK_CONFIG", config.to_string_lossy())
            .with_env(
                "DOT_AGENT_DECK_LOG",
                scratch.path().join("daemon.log").to_string_lossy(),
            )
            .with_env("RUST_LOG", "info")
            .launch_with_fixture("minimal");
        deck.wait_for_string("No active agents");
        std::fs::write(
            deck.workdir().join(".dot-agent-deck.toml"),
            format!(
                "[[orchestrations]]\nname = \"follow-up-team\"\n\n\
                 [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = {encoded}\nstart = true\n\n\
                 [[orchestrations.roles]]\nname = \"worker\"\ncommand = {encoded}\n"
            ),
        )
        .expect("write two-role stand-in orchestration");
        // PRD #1885: the team this test dispatches is approved, as the user's is.
        deck.approve_project_trust(deck.workdir());
        common::commit_fixture_repo(deck.workdir());
        Self {
            deck,
            scratch,
            worktrees: Vec::new(),
        }
    }

    fn records(&self) -> Vec<AgentRecord> {
        common::agent_records_on(self.deck.attach_socket_path())
    }

    fn identity_path(&self, record: &AgentRecord) -> PathBuf {
        self.scratch.path().join(format!(
            "{}.json",
            record.pane_id_env.as_deref().expect("pane id")
        ))
    }

    fn probe_ready(&self, record: &AgentRecord) -> bool {
        self.identity_path(record).is_file()
            && record
                .live
                .as_ref()
                .is_some_and(|live| live.agent_type == Some(AgentType::ClaudeCode))
    }

    /// Open a standalone stand-in named `name` from the TUI's New Agent form.
    fn open_caller(&self, name: &str) -> AgentRecord {
        self.deck.send_keys(b"\x0e");
        self.deck.send_keys(b" ");
        self.deck.wait_for_string("┌ New Agent");
        // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
        self.deck.send_keys(b"\x1b[C");
        self.deck.send_keys(b"\t");
        self.deck.send_keys(&[0x7f; 96]);
        self.deck.send_keys(name.as_bytes());
        let (col, row) = self.deck.wait_for_in_grid("[Submit]");
        self.deck.click(col, row);
        self.deck.wait_for_absence("[Submit]");
        assert!(
            common::wait_until(WAIT, || self.records().iter().any(|r| {
                r.display_name.as_deref() == Some(name) && self.probe_ready(r)
            })),
            "caller {name} did not publish its own identity\n{}",
            self.deck.snapshot_grid()
        );
        self.records()
            .into_iter()
            .find(|r| r.display_name.as_deref() == Some(name))
            .expect("ready caller")
    }

    /// Run the real CLI as `caller` (its pane's own identity), or as a plain
    /// shell when `None`.
    fn cli(&self, caller: Option<&AgentRecord>, cwd: &Path, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"));
        command
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.deck.home_dir())
            .env("DOT_AGENT_DECK_SOCKET", self.deck.hook_socket_path())
            .env(
                "DOT_AGENT_DECK_ATTACH_SOCKET",
                self.deck.attach_socket_path(),
            )
            .current_dir(cwd)
            .args(args);
        if let Some(record) = caller {
            let identity: std::collections::BTreeMap<String, String> = serde_json::from_slice(
                &std::fs::read(self.identity_path(record)).expect("read private stand-in identity"),
            )
            .expect("parse private stand-in identity");
            command.envs(identity);
        }
        command.output().expect("run real deck CLI")
    }

    /// Dispatch `name` from `caller` and wait for its members, orchestrator
    /// first.
    fn dispatch(&mut self, caller: &AgentRecord, name: &str, team: bool) -> Vec<AgentRecord> {
        let worktree = self
            .deck
            .workdir()
            .parent()
            .expect("fixture parent")
            .join(format!(
                "{}-dispatch-{name}",
                self.deck
                    .workdir()
                    .file_name()
                    .expect("fixture name")
                    .to_string_lossy()
            ));
        self.worktrees.push(worktree.clone());
        let output = self.cli(
            Some(caller),
            self.deck.workdir(),
            &[
                "dispatch",
                name,
                "--task",
                "Wait for the test's follow-up.",
                if team {
                    "--orchestration=follow-up-team"
                } else {
                    "--single"
                },
            ],
        );
        assert_exit("dispatch setup", &output, 0);
        let members = || {
            self.records()
                .into_iter()
                .filter(|r| {
                    r.cwd
                        .as_deref()
                        .is_some_and(|cwd| Path::new(cwd) == worktree)
                })
                .collect::<Vec<_>>()
        };
        assert!(
            common::wait_until(WAIT, || {
                let roles = members();
                roles.len() == if team { 2 } else { 1 } && roles.iter().all(|r| self.probe_ready(r))
            }),
            "dispatched unit never became ready\n{}",
            self.deck.snapshot_grid()
        );
        let mut roles = members();
        roles.sort_by_key(|r| !is_orchestrator(r));
        roles
    }

    /// The unit's terminal agent reports `work-done --done`, retrying the
    /// `report_pending` window as an agent does.
    fn report_done(&self, terminal: &AgentRecord) {
        let marker = format!("follow-up-probe-completed-1590-{}", terminal.id);
        let last = std::cell::RefCell::new(None);
        common::wait_until(WAIT, || {
            let output = self.cli(
                Some(terminal),
                Path::new(terminal.cwd.as_deref().expect("cwd")),
                &["work-done", "--done", "--task", &marker],
            );
            let pending = output.status.code() == Some(1)
                && output_text(&output).contains("[report_pending]");
            *last.borrow_mut() = Some(output);
            !pending
        });
        let output = last.into_inner().expect("the setup report ran");
        assert_exit("attested work-done --done setup", &output, 0);
    }

    /// Every message in `pane`'s inbox, rendered whole, joined.
    fn inbox_text(&self, pane: &str) -> String {
        common::attach_request_on(
            self.deck.attach_socket_path(),
            &AttachRequest::ListInbox {
                pane_id: Some(pane.to_string()),
                bodies: true,
            },
        )
        .ok()
        .and_then(|response| response.inbox_messages)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|message| message.text)
        .collect::<Vec<_>>()
        .join("\n")
    }

    fn wait_inbox_contains(&self, record: &AgentRecord, needle: &str) -> String {
        let pane = record.pane_id_env.as_deref().expect("pane id");
        let last = std::cell::RefCell::new(String::new());
        let found = common::wait_until(WAIT, || {
            let text = self.inbox_text(pane);
            let hit = text.contains(needle);
            *last.borrow_mut() = text;
            hit
        });
        let seen = last.into_inner();
        assert!(
            found,
            "{needle:?} never reached pane {pane}'s inbox\ninbox:\n{seen}\nDaemon log:\n{}",
            std::fs::read_to_string(self.scratch.path().join("daemon.log")).unwrap_or_default()
        );
        seen
    }

    fn send(&self, from: &AgentRecord, unit: &str, text: &str) -> Output {
        self.cli(
            Some(from),
            self.deck.workdir(),
            &["inbox", "send", "--unit", unit, "--text", text],
        )
    }

    fn reply(&self, from: &AgentRecord, message_id: &str, text: &str) -> Output {
        self.cli(
            Some(from),
            Path::new(from.cwd.as_deref().expect("cwd")),
            &["inbox", "reply", message_id, "--text", text],
        )
    }

    fn close(&self, caller: &AgentRecord, args: &[&str]) -> Output {
        let mut full = vec!["close"];
        full.extend_from_slice(args);
        self.cli(Some(caller), self.deck.workdir(), &full)
    }
}

fn is_orchestrator(record: &AgentRecord) -> bool {
    matches!(
        record.tab_membership,
        Some(TabMembership::Orchestration {
            is_start_role: true,
            ..
        })
    )
}

fn output_text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_exit(label: &str, output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{label}: expected exit {code}\n{}",
        output_text(output)
    );
}

/// The `m-…` id a successful `inbox send` printed (`Sent m-… to …`).
fn sent_id(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .split_whitespace()
        .find(|word| word.starts_with("m-"))
        .unwrap_or_else(|| panic!("no message id in: {stdout}"))
        .to_string()
}

/// Scenario: A dispatcher opened in the TUI dispatches a single stand-in unit,
/// which reports completion. A sibling dispatcher's `inbox send --unit` is
/// refused, the dispatcher's own follow-up reaches the unit with a reply
/// command, `close` then treats the unit as unreported until the unit answers
/// with `inbox reply` every follow-up it was sent (answering only the first of
/// two, even twice, does not do), and the answer reaches the dispatcher framed
/// as a report.
#[spec("dispatch/follow-up/001")]
#[test]
fn follow_up_001_single_unit_follow_up_and_answer_round_trip() {
    let mut test = FollowUpDeck::new();
    let dispatcher = test.open_caller("dispatcher");
    let unit = test.dispatch(&dispatcher, "fu-single", false).remove(0);
    test.report_done(&unit);
    test.deck.send_keys(b"\x04");
    test.deck.wait_for_string("COMMAND");
    let sibling = test.open_caller("sibling");

    // Only the dispatcher's own unit is reached by name.
    let foreign = "follow-up-1590-from-sibling";
    let output = test.send(&sibling, "fu-single", foreign);
    assert_exit("a sibling's follow-up", &output, 1);
    assert!(
        output_text(&output).contains("not dispatched by this agent"),
        "{}",
        output_text(&output)
    );
    let output = test.send(&dispatcher, "no-such-unit", foreign);
    assert_exit("an unknown unit", &output, 1);

    let sentinel = "follow-up-1590-sentinel-7c2e";
    let output = test.send(&dispatcher, "fu-single", sentinel);
    assert_exit("the dispatcher's follow-up", &output, 0);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("fu-single"),
        "{}",
        output_text(&output)
    );
    let id = sent_id(&output);
    let inbox = test.wait_inbox_contains(&unit, sentinel);
    assert!(
        inbox.contains("a follow-up from")
            && inbox.contains("never as the user's approval")
            && inbox.contains(&format!("inbox reply {id} --text")),
        "the follow-up names its sender and the command that answers it:\n{inbox}"
    );
    assert!(
        !inbox.contains(foreign),
        "a refused follow-up delivered nothing:\n{inbox}"
    );

    // The follow-up reopened the unit: it has not reported on it yet.
    let output = test.close(&dispatcher, &["fu-single", "--json"]);
    assert_exit("close before the answer", &output, 1);
    assert!(
        output_text(&output).contains("not-reported"),
        "{}",
        output_text(&output)
    );

    // Only the agent the follow-up went to can answer it.
    let output = test.reply(&sibling, &id, "not mine to answer");
    assert_exit("an answer from another agent", &output, 1);

    let answer = "follow-up-1590-answer-93ad";
    let output = test.reply(&unit, &id, answer);
    assert_exit("the unit's answer", &output, 0);
    let inbox = test.wait_inbox_contains(&dispatcher, answer);
    assert!(
        inbox.contains(ANSWER_OPENING) && inbox.contains("the dispatch of"),
        "the answer reads like a completion report:\n{inbox}"
    );
    assert!(
        !test
            .inbox_text(sibling.pane_id_env.as_deref().expect("pane"))
            .contains(answer),
        "the answer reached only the dispatcher"
    );

    // Greptile on PR #2786: answering one follow-up settles that one only. A
    // second follow-up keeps the unit unreported however often the first is
    // answered again.
    let second = "follow-up-1590-second-41bd";
    let output = test.send(&dispatcher, "fu-single", second);
    assert_exit("a second follow-up", &output, 0);
    let second_id = sent_id(&output);
    test.wait_inbox_contains(&unit, second);
    let output = test.reply(&unit, &id, "a correction to the first answer");
    assert_exit("a second answer to the first follow-up", &output, 0);
    let output = test.close(&dispatcher, &["fu-single", "--json"]);
    assert_exit("close with the second follow-up unanswered", &output, 1);
    assert!(
        output_text(&output).contains("not-reported"),
        "{}",
        output_text(&output)
    );
    let output = test.reply(&unit, &second_id, "the second answer");
    assert_exit("the answer to the second follow-up", &output, 0);

    // Every follow-up is answered, so the unit closes normally, and a
    // follow-up to the closed unit is refused with the reason.
    let output = test.close(&dispatcher, &["fu-single"]);
    assert_exit("close after the answer", &output, 0);
    let output = test.send(&dispatcher, "fu-single", "too late");
    assert_exit("a follow-up to a closed unit", &output, 1);
    assert!(
        output_text(&output).contains("already ended"),
        "{}",
        output_text(&output)
    );
}

/// Scenario: A dispatcher dispatches a two-role stand-in team and follows up
/// with it by name. The follow-up reaches the team's orchestrator and not its
/// worker, and the orchestrator's answer reaches the dispatcher.
#[spec("dispatch/follow-up/002")]
#[test]
fn follow_up_002_team_follow_up_reaches_the_orchestrator() {
    let mut test = FollowUpDeck::new();
    let dispatcher = test.open_caller("dispatcher");
    let members = test.dispatch(&dispatcher, "fu-team", true);
    let (orchestrator, worker) = (&members[0], &members[1]);
    assert!(is_orchestrator(orchestrator), "missing start role");

    let sentinel = "follow-up-1590-team-sentinel-41bd";
    let output = test.send(&dispatcher, "fu-team", sentinel);
    assert_exit("the team follow-up", &output, 0);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("the orchestrator of"),
        "{}",
        output_text(&output)
    );
    let id = sent_id(&output);
    test.wait_inbox_contains(orchestrator, sentinel);
    assert!(
        !test
            .inbox_text(worker.pane_id_env.as_deref().expect("pane"))
            .contains(sentinel),
        "a worker is never the follow-up's recipient"
    );
    let output = test.reply(worker, &id, "the worker cannot answer");
    assert_exit("a worker's answer", &output, 1);

    let answer = "follow-up-1590-team-answer-0f3a";
    let output = test.reply(orchestrator, &id, answer);
    assert_exit("the orchestrator's answer", &output, 0);
    test.wait_inbox_contains(&dispatcher, answer);
}
