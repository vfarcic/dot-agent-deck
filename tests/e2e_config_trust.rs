#![cfg(all(feature = "e2e", unix))]

//! PRD #1885 — the deck runs nothing from a project's orchestration that the
//! user has not approved, or that changed since they did. L2 coverage of the
//! user-visible contract in three parts:
//!
//! - `config-trust/cli/*`: the real `dot-agent-deck trust list | approve |
//!   revoke` against an isolated state dir — no daemon involved.
//! - `config-trust/prompt/*` and `config-trust/restore/*`: the TUI's trust
//!   prompt on the New Agent form and on session restore, through a PTY.
//! - `config-trust/respawn/*`, `config-trust/schedule/001` and
//!   `config-trust/dispatch/001`: the unattended paths refuse, report the
//!   refusal to whoever asked, and start nothing; `config-trust/schedule/003`
//!   pins that a forged `.git` file borrows no approval, and
//!   `config-trust/schedule/005` that a real linked worktree shares an
//!   unnamed orchestration's approval.
//! - `config-trust/versions/001`: two worktrees run on two approved versions of
//!   one orchestration, each listed with its team and revoked on its own.
//! - `config-trust/rearm/001` and `config-trust/escape/001`: a warm reattach
//!   re-arms no unapproved instructions, and refusals print no raw terminal
//!   controls from project-chosen names.
//!
//! Every role command is a token-free stand-in (`env TRUST_ROLE=<role> cat`,
//! `sleep 600`). `config-trust/live/001` lives in `e2e_config_trust_live.rs`
//! (lane 2).

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod inbox_view;

use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use dot_agent_deck::trust_prompt::{CLEAR_LABEL, CLEAR_TRUE, START_LABEL, START_TRUE};
use spec::spec;

/// The `config-trust` fixture's one orchestration.
const ORCH: &str = "trust-orch";
/// The fixture's `coder` command, and the same text with one character changed.
const CODER_COMMAND: &str = "env TRUST_ROLE=coder cat";
const CODER_COMMAND_EDITED: &str = "env TRUST_ROLE=coded cat";
/// The trust prompt's title and footer (the spec's binding text).
const PROMPT_TITLE: &str = "Review project commands";
const PROMPT_FOOTER: &str = "a approve and start · Esc cancel · ↑↓ scroll";

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn describe(output: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn canonical(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|e| panic!("canonicalize {}: {e}", path.display()))
        .to_string_lossy()
        .into_owned()
}

/// The refusal every unattended path reports (spec: "Unattended refusal"):
/// the orchestration, the project, why, and the exact command that approves it.
fn assert_refusal(message: &str, project: &Path, why: &str) {
    let project = canonical(project);
    for needle in [
        ORCH,
        project.as_str(),
        why,
        "dot-agent-deck trust approve",
        &format!("--orchestration {ORCH}"),
    ] {
        assert!(
            message.contains(needle),
            "the refusal must contain {needle:?}; it read:\n{message}"
        );
    }
}

/// Write the `config-trust` orchestration into `dir` with `coder` running
/// `coder_command`, optionally with a third `reviewer` role.
fn write_trust_config(dir: &Path, coder_command: &str, with_reviewer: bool) {
    let mut toml = format!(
        "[[orchestrations]]\n\
         name = \"{ORCH}\"\n\n\
         [[orchestrations.roles]]\n\
         name = \"orchestrator\"\n\
         command = \"env TRUST_ROLE=orchestrator cat\"\n\
         start = true\n\
         description = \"TRUST-DESC-ORCH coordinates the stand-ins\"\n\
         prompt_template = \"TRUST-PROMPT-ORCH coordinate the stand-in team\"\n\n\
         [[orchestrations.roles]]\n\
         name = \"coder\"\n\
         command = \"{coder_command}\"\n\
         clear = true\n\
         description = \"TRUST-DESC-CODER does the stand-in work\"\n\
         prompt_template = \"TRUST-PROMPT-CODER do the stand-in work\"\n"
    );
    if with_reviewer {
        toml.push_str(
            "\n[[orchestrations.roles]]\n\
             name = \"reviewer\"\n\
             command = \"env TRUST_ROLE=reviewer cat\"\n",
        );
    }
    std::fs::write(dir.join(".dot-agent-deck.toml"), toml).expect("write the trust config");
}

// ---------------------------------------------------------------------------
// config-trust/cli/*: the `trust` CLI against an isolated state dir
// ---------------------------------------------------------------------------

/// An isolated `HOME` + state dir and one git project holding the
/// `config-trust` orchestration, committed so a linked worktree can be cut.
struct CliSandbox {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    state: PathBuf,
    project: PathBuf,
}

impl CliSandbox {
    fn new() -> Self {
        let scratch = common::race_safe_tempdir();
        let root = scratch.path().to_path_buf();
        let home = root.join("home");
        let state = root.join("state");
        let project = root.join("project");
        for dir in [&home, &project] {
            std::fs::create_dir_all(dir).expect("create sandbox dir");
        }
        write_trust_config(&project, CODER_COMMAND, false);
        for args in [
            &["-c", "init.defaultBranch=main", "init", "-q"][..],
            &["add", "-A"],
            &["commit", "-q", "-m", "init"],
        ] {
            let status = common::fixture_git(&project, &root)
                .args(args)
                .status()
                .expect("run git");
            assert!(
                status.success(),
                "git {args:?} failed in the sandbox project"
            );
        }
        CliSandbox {
            _scratch: scratch,
            root,
            home,
            state,
            project,
        }
    }

    /// Run `dot-agent-deck trust <args…>` from `cwd` with no terminal, the
    /// sandbox's HOME and state dir, and `extra` on top.
    fn trust_from(&self, cwd: &Path, args: &[&str], extra: &[(&str, &str)]) -> Output {
        let mut cmd = std::process::Command::new(common::contained_deck_binary());
        cmd.arg("trust")
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .env("HOME", &self.home)
            .env("DOT_AGENT_DECK_STATE_DIR", &self.state)
            .stdin(std::process::Stdio::null());
        if let Ok(path) = std::env::var("PATH") {
            cmd.env("PATH", path);
        }
        for (k, v) in extra {
            cmd.env(k, v);
        }
        cmd.output().expect("run `dot-agent-deck trust`")
    }

    fn trust(&self, args: &[&str]) -> Output {
        self.trust_from(&self.project, args, &[])
    }

    fn project_arg(&self) -> String {
        self.project.to_string_lossy().into_owned()
    }

    /// `trust list`'s stdout, asserting it exits 0.
    fn list(&self) -> String {
        let listed = self.trust(&["list"]);
        assert!(
            listed.status.success(),
            "`trust list` must exit 0: {}",
            describe(&listed)
        );
        String::from_utf8_lossy(&listed.stdout).into_owned()
    }

    /// The `list` line for this project's orchestration, if any.
    fn list_line(&self) -> Option<String> {
        let project = canonical(&self.project);
        self.list()
            .lines()
            .find(|l| l.contains(&project) && l.contains(ORCH))
            .map(str::to_string)
    }

    fn approve_yes(&self) {
        let approved = self.trust(&["approve", &self.project_arg(), "--yes"]);
        assert!(
            approved.status.success(),
            "`trust approve <dir> --yes` must approve: {}",
            describe(&approved)
        );
    }
}

fn state_word(line: &str) -> Option<&str> {
    line.split_whitespace()
        .find(|w| matches!(*w, "current" | "changed" | "missing"))
}

/// Scenario: In an isolated state dir, run `trust approve <project> --yes` on
/// a project whose orchestration has two roles. It must exit 0 and print each
/// role's command, description and prompt text, and `trust list` must then
/// show one line for the project and orchestration marked `current`.
#[spec("config-trust/cli/001")]
#[test]
fn cli_001_approve_yes_then_list_shows_current() {
    let sandbox = CliSandbox::new();
    let empty = sandbox.list();
    assert!(
        !empty.trim().is_empty() && !empty.contains(ORCH),
        "with no approvals `trust list` prints a line saying so, naming nothing: {empty:?}"
    );

    let approved = sandbox.trust(&["approve", &sandbox.project_arg(), "--yes"]);
    assert!(
        approved.status.success(),
        "approve --yes: {}",
        describe(&approved)
    );
    let printed = String::from_utf8_lossy(&approved.stdout);
    for needle in [
        ORCH,
        "orchestrator",
        "coder",
        "env TRUST_ROLE=orchestrator cat",
        CODER_COMMAND,
        "TRUST-DESC-ORCH coordinates the stand-ins",
        "TRUST-PROMPT-CODER do the stand-in work",
    ] {
        assert!(
            printed.contains(needle),
            "`--yes` still prints what it approved; {needle:?} is missing from:\n{printed}"
        );
    }

    let line = sandbox
        .list_line()
        .unwrap_or_else(|| panic!("`trust list` must list the approval:\n{}", sandbox.list()));
    assert_eq!(state_word(&line), Some("current"), "list line: {line:?}");
}

/// Scenario: Approve a project with `--yes`, then change one character of a
/// role's `command` in its `.dot-agent-deck.toml`. `trust list` must now mark
/// the approval `changed`, and putting the text back marks it `current` again.
#[spec("config-trust/cli/002")]
#[test]
fn cli_002_editing_one_character_reads_as_changed() {
    let sandbox = CliSandbox::new();
    sandbox.approve_yes();
    write_trust_config(&sandbox.project, CODER_COMMAND_EDITED, false);
    let line = sandbox.list_line().expect("the approval is still listed");
    assert_eq!(state_word(&line), Some("changed"), "list line: {line:?}");

    write_trust_config(&sandbox.project, CODER_COMMAND, false);
    let line = sandbox.list_line().expect("the approval is still listed");
    assert_eq!(state_word(&line), Some("current"), "list line: {line:?}");
}

/// Scenario: Approve a project, then `trust revoke <project>`: it exits 0 and
/// `trust list` no longer shows the project. A second revoke has nothing to
/// remove, so it exits non-zero with a message.
#[spec("config-trust/cli/003")]
#[test]
fn cli_003_revoke_removes_and_a_second_revoke_fails() {
    let sandbox = CliSandbox::new();
    sandbox.approve_yes();
    let revoked = sandbox.trust(&["revoke", &sandbox.project_arg()]);
    assert!(revoked.status.success(), "revoke: {}", describe(&revoked));
    assert!(
        sandbox.list_line().is_none(),
        "a revoked approval must not be listed:\n{}",
        sandbox.list()
    );

    let again = sandbox.trust(&["revoke", &sandbox.project_arg()]);
    assert!(
        !again.status.success() && !text(&again).trim().is_empty(),
        "revoking when nothing is approved must fail with a message: {}",
        describe(&again)
    );
}

/// Scenario: Run `trust approve <project>` with no terminal on stdin and no
/// `--yes`. It must refuse — non-zero exit, a message naming `--yes` — and
/// store nothing, so `trust list` still shows no approval for the project.
#[spec("config-trust/cli/004")]
#[test]
fn cli_004_approve_without_a_terminal_or_yes_refuses() {
    let sandbox = CliSandbox::new();
    let refused = sandbox.trust(&["approve", &sandbox.project_arg()]);
    assert!(
        !refused.status.success(),
        "approve with no TTY and no --yes must refuse: {}",
        describe(&refused)
    );
    assert!(
        text(&refused).contains("--yes"),
        "the refusal must name --yes: {}",
        describe(&refused)
    );
    assert!(
        sandbox.list_line().is_none(),
        "a refused approve must store nothing:\n{}",
        sandbox.list()
    );
}

/// Scenario: Run `trust approve <project> --yes` with the deck's pane identity
/// (`DOT_AGENT_DECK_PANE_ID`) in its environment, as from inside a pane the
/// deck started. It must refuse with `run it from a terminal outside the deck`
/// and store nothing, while `trust list` and `trust revoke` still run there.
#[spec("config-trust/cli/005")]
#[test]
fn cli_005_approve_inside_a_deck_pane_refuses() {
    let sandbox = CliSandbox::new();
    let pane = [(dot_agent_deck::agent_pty::DOT_AGENT_DECK_PANE_ID, "pane-7")];
    let refused = sandbox.trust_from(
        &sandbox.project,
        &["approve", &sandbox.project_arg(), "--yes"],
        &pane,
    );
    assert!(
        !refused.status.success(),
        "approve inside a deck pane must refuse even with --yes: {}",
        describe(&refused)
    );
    assert!(
        text(&refused).contains("run it from a terminal outside the deck"),
        "the refusal must say where to run it: {}",
        describe(&refused)
    );
    assert!(
        sandbox.list_line().is_none(),
        "nothing was approved:\n{}",
        sandbox.list()
    );

    let listed = sandbox.trust_from(&sandbox.project, &["list"], &pane);
    assert!(
        listed.status.success(),
        "list is allowed in a pane: {}",
        describe(&listed)
    );
    sandbox.approve_yes();
    let revoked = sandbox.trust_from(&sandbox.project, &["revoke", &sandbox.project_arg()], &pane);
    assert!(
        revoked.status.success(),
        "revoke is allowed in a pane: {}",
        describe(&revoked)
    );
    assert!(
        sandbox.list_line().is_none(),
        "revoked:\n{}",
        sandbox.list()
    );
}

/// Scenario: Cut a linked git worktree of the project and run `trust approve
/// <worktree> --yes`. The approval must be stored under the MAIN checkout (the
/// list line names the main path, not the worktree's), and `trust revoke
/// <main checkout>` must then find and remove it.
#[spec("config-trust/cli/006")]
#[test]
fn cli_006_a_linked_worktree_shares_its_main_checkouts_approval() {
    let sandbox = CliSandbox::new();
    let worktree = sandbox.root.join("project-wt");
    let added = common::fixture_git(&sandbox.project, &sandbox.root)
        .args(["worktree", "add", "-q", "-b", "wt"])
        .arg(&worktree)
        .status()
        .expect("git worktree add");
    assert!(added.success(), "git worktree add failed");

    let worktree_arg = worktree.to_string_lossy().into_owned();
    let approved = sandbox.trust_from(&worktree, &["approve", &worktree_arg, "--yes"], &[]);
    assert!(
        approved.status.success(),
        "approve from the worktree: {}",
        describe(&approved)
    );

    let listed = sandbox.list();
    let worktree_canonical = canonical(&worktree);
    let line = sandbox.list_line().unwrap_or_else(|| {
        panic!("the approval must be listed under the main checkout:\n{listed}")
    });
    assert_eq!(state_word(&line), Some("current"), "list line: {line:?}");
    assert!(
        !listed.contains(&worktree_canonical),
        "a linked worktree is not a project of its own; the list names it:\n{listed}"
    );

    let revoked = sandbox.trust(&["revoke", &sandbox.project_arg()]);
    assert!(
        revoked.status.success(),
        "the main checkout must find the approval its worktree made: {}",
        describe(&revoked)
    );
}

// ---------------------------------------------------------------------------
// TUI helpers
// ---------------------------------------------------------------------------

/// Ctrl+n, confirm the current directory, choose the fixture's (single)
/// orchestration and submit — the `open_orchestration` sequence the
/// `pane/spawn` and `pane/restart` tests use.
fn choose_orchestration(deck: &TuiDeck) {
    deck.send_keys(b"\x0e"); // Ctrl+n -> directory picker
    deck.send_keys(b" "); // confirm current dir -> New Agent form
    deck.wait_for_string("No mode");
    // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right ×2 → No mode → the orchestration.
    deck.send_keys(b"\x1b[C\x1b[C"); // Right ×2 -> [Orch: trust-orch]
    deck.send_keys(b"\r"); // Mode -> Name
    deck.send_keys(b"\r"); // submit (Command is hidden for an orchestration)
}

fn role_records(attach: &Path) -> Vec<AgentRecord> {
    common::agent_records_on(attach)
        .into_iter()
        .filter(|r| matches!(r.tab_membership, Some(TabMembership::Orchestration { .. })))
        .collect()
}

fn role_record(attach: &Path, role: &str) -> Option<AgentRecord> {
    role_records(attach).into_iter().find(|r| {
        matches!(
            &r.tab_membership,
            Some(TabMembership::Orchestration { role_name, .. }) if role_name == role
        )
    })
}

/// Whether the daemon has registered every one of `roles` of [`ORCH`] for
/// routing: the role map `delegate`, `pane restart` and `pane spawn` resolve a
/// role through. It is the daemon's own list of registrations (the
/// `orchestration_roles` that rides `ListAgents`), not the agent records
/// [`role_record`] reads: a start publishes the role's record before it takes
/// the state lock to register the role, so a verb sent once the record appears
/// can still be answered "no worker pane … is registered", which a runner with
/// stalled I/O hit (issue #2816).
fn registered_for_routing(attach: &Path, roles: &[&str]) -> bool {
    let Ok(registered) = routing_registrations(attach) else {
        return false;
    };
    roles.iter().all(|role| {
        registered
            .iter()
            .any(|r| r.orchestration == ORCH && r.role == *role)
    })
}

/// The daemon's orchestration role registrations, or why they could not be
/// read: a failed request must not read as "nothing registered".
fn routing_registrations(
    attach: &Path,
) -> Result<Vec<dot_agent_deck::state::OrchestrationRoleRecord>, String> {
    let resp = common::attach_request_on(
        attach,
        &dot_agent_deck::daemon_protocol::AttachRequest::ListAgents,
    )
    .map_err(|e| format!("ListAgents failed: {e}"))?;
    resp.orchestration_roles
        .ok_or_else(|| "ListAgents answered without `orchestration_roles`".to_string())
}

/// For a failed precondition: what the daemon had registered for routing, as
/// `(orchestration, role, pane)`, or why it could not be read.
fn describe_routing(attach: &Path) -> String {
    match routing_registrations(attach) {
        Ok(roles) => format!(
            "{:?}",
            roles
                .iter()
                .map(|r| (&r.orchestration, &r.role, &r.pane_id))
                .collect::<Vec<_>>()
        ),
        Err(e) => e,
    }
}

/// Whether the daemon holds no orchestration role right now. Read it only after
/// a checkpoint that the action under test reaches after the point where it
/// would have spawned a role, so an empty answer means "did not", not "not yet".
fn no_roles(attach: &Path) -> bool {
    role_records(attach).is_empty()
}

/// Whether no orchestration role appears on the daemon for the whole `window`:
/// for an input with no observable effect to wait for, where only a window can
/// tell "ignored" from "not handled yet".
fn no_roles_for(attach: &Path, window: Duration) -> bool {
    !common::wait_until(window, || !role_records(attach).is_empty())
}

/// The end of every trust prompt's footer, the last row of text the prompt
/// draws (`trust_prompt::PromptAction::footer`).
const PROMPT_FOOTER_END: &str = "↑↓ scroll";

/// Wait for the trust prompt to be drawn whole, and return the grid that showed
/// it. Whole means its title and its footer in one snapshot: the deck paints a
/// frame top to bottom and the harness parses the PTY as it reads it, so a
/// snapshot taken as soon as the title appears can end partway down the prompt,
/// before the rows the caller asserts on (issue #2816).
fn wait_for_prompt(deck: &TuiDeck) -> String {
    let whole = std::cell::RefCell::new(None);
    let shown = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        let grid = deck.snapshot_grid();
        let drawn = grid.contains(PROMPT_TITLE) && grid.contains(PROMPT_FOOTER_END);
        if drawn {
            *whole.borrow_mut() = Some(grid);
        }
        drawn
    });
    assert!(
        shown,
        "the trust prompt ({PROMPT_TITLE:?} through {PROMPT_FOOTER_END:?}) never appeared whole.\nRoles on the daemon: {:?}\nGrid:\n{}",
        role_records(deck.attach_socket_path())
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>(),
        deck.snapshot_grid()
    );
    whole
        .into_inner()
        .expect("the wait recorded the grid it saw")
}

/// Whether some line of `grid` shows `role` marked `changed`.
fn role_marked_changed(grid: &str, role: &str) -> bool {
    grid.lines()
        .any(|l| l.contains(role) && l.contains("changed"))
}

// ---------------------------------------------------------------------------
// config-trust/prompt/*: the New Agent form's trust prompt
// ---------------------------------------------------------------------------

/// Scenario: Launch the deck on a project whose orchestration was never
/// approved, press Ctrl+n and choose it. The `Review project commands` prompt
/// must show the project, the orchestration, `not approved before`, each
/// role's command, description and prompt text and the footer, with nothing
/// spawned. `Esc` closes it with nothing spawned; choosing again and pressing
/// `a` starts both roles and `trust list` shows the approval `current`.
#[spec("config-trust/prompt/001")]
#[test]
fn prompt_001_an_unapproved_orchestration_asks_before_anything_starts() {
    let deck = TuiDeck::builder()
        .without_trust_preapproval()
        .with_pty_size(140, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    let attach = deck.attach_socket_path().to_path_buf();

    choose_orchestration(&deck);
    let grid = wait_for_prompt(&deck);
    let project_name = Path::new(&canonical(deck.workdir()))
        .file_name()
        .expect("the project dir has a name")
        .to_string_lossy()
        .into_owned();
    for needle in [
        project_name.as_str(),
        ORCH,
        "not approved before",
        "orchestrator",
        "env TRUST_ROLE=orchestrator cat",
        CODER_COMMAND,
        "TRUST-DESC-ORCH",
        "TRUST-PROMPT-ORCH",
        "TRUST-DESC-CODER",
        "TRUST-PROMPT-CODER",
        PROMPT_FOOTER,
    ] {
        assert!(
            grid.contains(needle),
            "the trust prompt must show {needle:?}.\nGrid:\n{grid}"
        );
    }
    // Choosing the orchestration either spawns its roles or opens this prompt
    // instead, in the same step, so with the prompt on screen that step is over.
    assert!(
        no_roles(&attach),
        "nothing may be spawned while the prompt is open: {:?}",
        role_records(&attach)
    );

    deck.send_keys(b"\x1b"); // Esc -> cancel
    deck.wait_for_absence(PROMPT_TITLE);
    // `Esc` closes the prompt in the same step that would have spawned on approval.
    assert!(
        no_roles(&attach),
        "Esc must spawn nothing: {:?}",
        role_records(&attach)
    );

    choose_orchestration(&deck);
    wait_for_prompt(&deck);
    deck.send_keys(b"a"); // approve and start
    let started = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        role_record(&attach, "orchestrator").is_some() && role_record(&attach, "coder").is_some()
    });
    assert!(
        started,
        "`a` must approve and start both roles; roles = {:?}\nGrid:\n{}",
        role_records(&attach)
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>(),
        deck.snapshot_grid()
    );

    let listed = deck.run_deck_cli(deck.workdir(), &["trust", "list"]);
    let listed = text(&listed);
    assert!(
        listed
            .lines()
            .any(|l| l.contains(ORCH) && state_word(l) == Some("current")),
        "approving in the prompt must store the approval:\n{listed}"
    );
}

/// Scenario: Launch on an approved project, then change one character of the
/// `coder` role's command on disk. Ctrl+n and choosing the orchestration must
/// show the prompt with `coder` marked `changed`, and, after `f`, the `start`
/// and `clear` values the config sets on screen. Pressing Enter must not approve: the
/// prompt stays and nothing is spawned.
#[spec("config-trust/prompt/002")]
#[test]
fn prompt_002_a_changed_role_is_marked_and_enter_does_not_approve() {
    let deck = TuiDeck::builder()
        .with_pty_size(140, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    let attach = deck.attach_socket_path().to_path_buf();
    write_trust_config(deck.workdir(), CODER_COMMAND_EDITED, false);

    choose_orchestration(&deck);
    let grid = wait_for_prompt(&deck);
    assert!(
        role_marked_changed(&grid, "coder"),
        "the role whose command changed must be marked `changed`.\nGrid:\n{grid}"
    );
    assert!(
        grid.contains(CODER_COMMAND_EDITED),
        "the prompt shows the command as it reads now.\nGrid:\n{grid}"
    );
    deck.send_keys(b"f"); // the full text
    deck.wait_for_string("f changes only");
    let grid = wait_for_prompt(&deck);
    // The fixture sets `start = true` on `orchestrator` and `clear = true` on
    // `coder`; the prompt shows both flags in the words both clients share.
    for want in [
        format!("{START_LABEL}: {START_TRUE}"),
        format!("{CLEAR_LABEL}: {CLEAR_TRUE}"),
    ] {
        assert!(
            grid.contains(&want),
            "the prompt must show the role flag {want:?}.\nGrid:\n{grid}"
        );
    }

    deck.send_keys(b"\r"); // Enter must NOT approve
    // A window, not a checkpoint: Enter is meant to change nothing on screen,
    // and `Esc` as a barrier would close the prompt just as an Enter that wrongly
    // cancelled it would, hiding the "stays open" half below.
    assert!(
        no_roles_for(&attach, Duration::from_secs(3)),
        "Enter must not approve or spawn anything: {:?}",
        role_records(&attach)
    );
    assert!(
        deck.snapshot_grid().contains(PROMPT_TITLE),
        "the prompt stays open after Enter.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    let listed = text(&deck.run_deck_cli(deck.workdir(), &["trust", "list"]));
    assert!(
        listed
            .lines()
            .any(|l| l.contains(ORCH) && state_word(l) == Some("changed")),
        "the stored approval is still the old text:\n{listed}"
    );
}

/// Scenario: Launch on an approved project whose `coder` prompt runs to sixty lines, then change one word deep in it on disk and choose the orchestration with Ctrl+n. The review must open with `1 prompt changed, no commands changed` and the old and new line on screen as `-` and `+` without scrolling; `f` must show the full text from its top and `f` again the change; pressing `a` then starts both roles and `trust list` reads `current`.
#[spec("config-trust/prompt/006")]
#[test]
fn prompt_006_a_changed_prompt_opens_on_the_changed_line() {
    let deck = TuiDeck::builder()
        .with_pty_size(140, 40)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    let attach = deck.attach_socket_path().to_path_buf();
    let write = |word: &str| {
        write_trust_config(deck.workdir(), CODER_COMMAND, false);
        let path = deck.workdir().join(".dot-agent-deck.toml");
        let prompt: String = (1..=60)
            .map(|n| match n {
                45 => format!("CHANGED-STEP {word} the branch\\n"),
                _ => format!("step {n} of the stand-in work\\n"),
            })
            .collect();
        let toml = std::fs::read_to_string(&path).expect("read the trust config");
        let edited = toml.replace("TRUST-PROMPT-CODER do the stand-in work", &prompt);
        assert_ne!(edited, toml, "precondition: the prompt was replaced");
        std::fs::write(&path, edited).expect("write the long prompt");
    };
    write("push");
    deck.approve_project_trust(deck.workdir());
    write("delete");

    choose_orchestration(&deck);
    let grid = wait_for_prompt(&deck);
    for want in [
        "Changes: 1 prompt changed, no commands changed",
        "- CHANGED-STEP push the branch",
        "+ CHANGED-STEP delete the branch",
        "Unchanged roles: orchestrator",
        "a approve and start · Esc cancel · f full text · ↑↓ scroll",
    ] {
        assert!(grid.contains(want), "missing {want:?}.\nGrid:\n{grid}");
    }

    deck.send_keys(b"f");
    deck.wait_for_string("f changes only");
    let grid = wait_for_prompt(&deck);
    assert!(
        grid.contains("TRUST-DESC-ORCH") && !grid.contains("- CHANGED-STEP push"),
        "`f` shows every role's full text.\nGrid:\n{grid}"
    );
    deck.send_keys(b"f");
    deck.wait_for_string("- CHANGED-STEP push the branch");
    assert!(
        no_roles(&attach),
        "switching starts nothing: {:?}",
        role_records(&attach)
    );

    deck.send_keys(b"a");
    let started = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        role_record(&attach, "orchestrator").is_some() && role_record(&attach, "coder").is_some()
    });
    assert!(
        started,
        "`a` must approve and start both roles.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    let listed = text(&deck.run_deck_cli(deck.workdir(), &["trust", "list"]));
    assert!(
        listed
            .lines()
            .any(|l| l.contains(ORCH) && state_word(l) == Some("current")),
        "the approval covers the text as it reads now:\n{listed}"
    );
}

// ---------------------------------------------------------------------------
// config-trust/prompt/004: the trust prompt by mouse
// ---------------------------------------------------------------------------

/// The footer's approve label on the New Agent form's prompt and on the
/// restore prompt, and its cancel label (the spec's binding text).
const APPROVE_START: &str = "a approve and start";
const APPROVE_RESTORE: &str = "a approve and restore";
const CANCEL_LABEL: &str = "Esc cancel";

/// Left-click the middle of `label` where the current grid shows it.
fn click_label(deck: &TuiDeck, label: &str) {
    let (col, row) = deck.wait_for_in_grid(label);
    let half = u16::try_from(label.chars().count() / 2).expect("a short label");
    deck.click(col + half, row);
}

/// Let a restore prompt, which the deck opens on its own, start taking keys and
/// clicks ([`dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM`]), asserting it
/// stays open meanwhile.
///
/// A wait by the clock because nothing on screen says the prompt is armed. It
/// is no race with a slow deck: the deck counts the same clock from the frame
/// this waits for, stamped right after that frame's bytes are written, and
/// nothing these tests do before it starts it again. The margin is for the
/// moment between those bytes and the stamp.
fn let_the_restore_arm(deck: &TuiDeck) {
    deck.wait_until_grid_then_hold(
        "the restore prompt, until it takes an answer",
        dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM
            + common::load_scaled(Duration::from_millis(300)),
        |grid| grid.contains(APPROVE_RESTORE),
    );
}

/// Whether the trust prompt is still on screen after `window`, sampled the
/// whole time (it must not close and reopen in between).
fn prompt_stays_open(deck: &TuiDeck, window: Duration) -> bool {
    !common::wait_until(window, || !deck.snapshot_grid().contains(PROMPT_TITLE))
}

/// Scenario: Open the trust prompt for a never-approved orchestration, then
/// click its title, a role's description, the deck left of the popup and the
/// dashboard's `[Quit Ctrl+C]` and `[New Agent Ctrl+N]` behind it, and press
/// Enter. The prompt must stay open, no quit dialog opens and nothing spawns. Clicking the footer's `a approve and start` must then
/// approve and start both roles, and `trust list` shows the approval `current`.
#[spec("config-trust/prompt/004")]
#[test]
fn prompt_004_clicking_approve_starts_and_clicks_elsewhere_do_nothing() {
    let deck = TuiDeck::builder()
        .without_trust_preapproval()
        .with_pty_size(140, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    let attach = deck.attach_socket_path().to_path_buf();

    choose_orchestration(&deck);
    let grid = wait_for_prompt(&deck);
    assert!(
        grid.contains(APPROVE_START) && grid.contains(CANCEL_LABEL),
        "precondition: the footer shows {APPROVE_START:?} and {CANCEL_LABEL:?}.\nGrid:\n{grid}"
    );

    // Clicks that are not on a footer label: on the review itself, and on the
    // deck around it. The popup is at most 120 columns wide and centred, so
    // at 140 columns the first ten are the deck behind it; the short review
    // leaves the dashboard's own buttons uncovered below it.
    let (title_col, title_row) = deck.wait_for_in_grid(PROMPT_TITLE);
    deck.click(title_col + 3, title_row);
    click_label(&deck, "TRUST-DESC-CODER");
    deck.click(2, title_row + 3);
    click_label(&deck, "[Quit Ctrl+C]");
    click_label(&deck, "[New Agent Ctrl+N]");
    deck.send_keys(b"\r"); // Enter still does not approve
    // A window, not a checkpoint: these inputs are meant to change nothing on
    // screen, so only a window can tell "ignored" from "not handled yet" (as in
    // `config-trust/prompt/002`). The checks after it read the state it leaves.
    assert!(
        prompt_stays_open(&deck, Duration::from_secs(2)),
        "a click off the footer's labels, or Enter, must leave the prompt open.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        !deck.snapshot_grid().contains("Quit dot-agent-deck?"),
        "a click on the deck's buttons behind the prompt must not reach them.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        no_roles(&attach),
        "a click off the footer's labels, or Enter, must spawn nothing: {:?}",
        role_records(&attach)
    );

    click_label(&deck, APPROVE_START);
    let started = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        role_record(&attach, "orchestrator").is_some() && role_record(&attach, "coder").is_some()
    });
    assert!(
        started,
        "clicking {APPROVE_START:?} must approve and start both roles, as `a` does; roles = {:?}\nGrid:\n{}",
        role_records(&attach)
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>(),
        deck.snapshot_grid()
    );
    let listed = text(&deck.run_deck_cli(deck.workdir(), &["trust", "list"]));
    assert!(
        listed
            .lines()
            .any(|l| l.contains(ORCH) && state_word(l) == Some("current")),
        "approving by click must store the approval:\n{listed}"
    );
}

/// Scenario: Open the trust prompt for a never-approved orchestration and
/// click the footer's `Esc cancel`. The prompt must close, no role may start,
/// and `trust list` must store nothing for the orchestration.
#[spec("config-trust/prompt/004")]
#[test]
fn prompt_004_clicking_cancel_closes_and_stores_nothing() {
    let deck = TuiDeck::builder()
        .without_trust_preapproval()
        .with_pty_size(140, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    let attach = deck.attach_socket_path().to_path_buf();

    choose_orchestration(&deck);
    wait_for_prompt(&deck);
    click_label(&deck, CANCEL_LABEL);
    let closed = common::wait_until(common::load_scaled(Duration::from_secs(5)), || {
        !deck.snapshot_grid().contains(PROMPT_TITLE)
    });
    assert!(
        closed,
        "clicking {CANCEL_LABEL:?} must close the prompt, as `Esc` does.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    // The click closes the prompt in the same step that would have spawned on
    // approval, so with the prompt gone that step is over.
    assert!(
        no_roles(&attach),
        "a cancelled prompt must spawn nothing: {:?}",
        role_records(&attach)
    );
    let listed = text(&deck.run_deck_cli(deck.workdir(), &["trust", "list"]));
    assert!(
        !listed.lines().any(|l| l.contains(ORCH)),
        "cancelling by click must store nothing:\n{listed}"
    );
}

/// Scenario: Give the orchestration a third role whose prompt runs to many
/// rows and ends in a sentinel, and open its trust prompt. Turning the mouse
/// wheel down over the review must scroll it like `↓` (`(more above and
/// below)`, then the sentinel and `(more above)` at the end), wheeling up must
/// return to the top, and nothing may be approved or spawned.
#[spec("config-trust/prompt/004")]
#[test]
fn prompt_004_the_mouse_wheel_scrolls_the_review() {
    const TAIL: &str = "TRUST-PROMPT-TAIL";
    let deck = TuiDeck::builder()
        .without_trust_preapproval()
        .with_pty_size(140, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    let attach = deck.attach_socket_path().to_path_buf();
    let long_prompt = format!(
        "TRUST-PROMPT-REVIEWER {}{TAIL}",
        "scroll-filler ".repeat(700)
    );
    write_trust_config_with_reviewer_prompt(deck.workdir(), &long_prompt);

    choose_orchestration(&deck);
    let grid = wait_for_prompt(&deck);
    assert!(
        grid.contains("(more below)") && !grid.contains(TAIL),
        "precondition: the review is longer than the popup and opens at the top.\nGrid:\n{grid}"
    );
    let (title_col, title_row) = deck.wait_for_in_grid(PROMPT_TITLE);
    let (wheel_col, wheel_row) = (title_col + 3, title_row + 3);

    deck.scroll_n(wheel_col, wheel_row, true, 3);
    let moved = common::wait_until(common::load_scaled(Duration::from_secs(5)), || {
        deck.snapshot_grid().contains("(more above and below)")
    });
    assert!(
        moved,
        "the wheel down over the review must scroll it, as `↓` does.\nGrid:\n{}",
        deck.snapshot_grid()
    );

    deck.scroll_n(wheel_col, wheel_row, true, 400);
    let at_end = common::wait_until(common::load_scaled(Duration::from_secs(5)), || {
        let grid = deck.snapshot_grid();
        grid.contains(TAIL) && grid.contains("(more above)") && !grid.contains("and below")
    });
    assert!(
        at_end,
        "wheeling down must reach the end of the review ({TAIL:?}).\nGrid:\n{}",
        deck.snapshot_grid()
    );

    deck.scroll_n(wheel_col, wheel_row, false, 400);
    let at_top = common::wait_until(common::load_scaled(Duration::from_secs(5)), || {
        let grid = deck.snapshot_grid();
        grid.contains("(more below)") && !grid.contains("above") && !grid.contains(TAIL)
    });
    assert!(
        at_top,
        "wheeling up must return to the top of the review.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        deck.snapshot_grid().contains(PROMPT_TITLE),
        "the wheel must not close the prompt.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    // The review back at its top is the last wheel notch handled.
    assert!(
        no_roles(&attach),
        "the wheel must not approve or spawn anything: {:?}",
        role_records(&attach)
    );
}

/// Scenario: Stage the `config-trust/restore/002` saved session (an approved
/// orchestration whose `coder` command then changed, and a plain pane) and
/// launch the TUI to its restore prompt. Clicking the footer's `a approve and
/// restore` must restore the orchestration's roles, as `a` does, and `trust
/// list` then reads `current`.
#[spec("config-trust/prompt/004")]
#[test]
fn prompt_004_clicking_approve_on_the_restore_prompt_restores() {
    let staged = ChangedRestore::stage();
    let deck = staged.launch_to_prompt();
    let attach = deck.attach_socket_path().to_path_buf();

    let_the_restore_arm(&deck);
    click_label(&deck, APPROVE_RESTORE);
    let restored = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        role_record(&attach, "coder").is_some() && role_record(&attach, "reviewer").is_some()
    });
    assert!(
        restored,
        "clicking {APPROVE_RESTORE:?} must approve and restore the orchestration; roles = {:?}\nGrid:\n{}",
        role_records(&attach)
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>(),
        deck.snapshot_grid()
    );
    let listed = restore_trust_cli(&staged.project, &staged.state, &staged.home, &["list"]);
    let project_canonical = canonical(&staged.project);
    let line = text(&listed)
        .lines()
        .find(|l| l.contains(&project_canonical) && l.contains("restore-orch"))
        .map(str::to_string);
    assert_eq!(
        line.as_deref().and_then(state_word),
        Some("current"),
        "approving the restore by click must store the approval.\n{}",
        describe(&listed)
    );
}

// ---------------------------------------------------------------------------
// config-trust/restore/001: session restore
// ---------------------------------------------------------------------------

/// TOML basic-string escape for the paths and names staged below.
fn toml_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Stage a `session.toml` holding one orchestration pane, in the
/// `OrchestrationSnapshot` key names `session/restore/008` stages.
fn stage_orchestration_session(session_file: &Path, project: &Path, roles: &[&str]) {
    stage_orchestration_session_running(session_file, project, roles, "sleep 600");
}

/// [`stage_orchestration_session`] with the saved orchestrator pane's
/// `command` set to `command` — what a plain-pane restore of it would run.
fn stage_orchestration_session_running(
    session_file: &Path,
    project: &Path,
    roles: &[&str],
    command: &str,
) {
    let command = toml_str(command);
    let dir = toml_str(&project.to_string_lossy());
    let roles = roles
        .iter()
        .map(|r| format!("\"{r}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let toml = format!(
        "[[panes]]\n\
         dir = \"{dir}\"\n\
         name = \"orchestrator\"\n\
         command = \"{command}\"\n\n\
         [panes.orchestration]\n\
         version = 1\n\
         roles = [{roles}]\n\
         start_role_index = 0\n\
         orchestrator_prompt = \"TRUST-RESTORED-PROMPT\"\n\
         config_name = \"restore-orch\"\n\
         project_path = \"{dir}\"\n\
         started_role_indices = [0, 1, 2]\n"
    );
    std::fs::write(session_file, toml).expect("stage session.toml");
}

fn write_restore_config(project: &Path, coder_command: &str) {
    let toml = format!(
        "[[orchestrations]]\n\
         name = \"restore-orch\"\n\n\
         [[orchestrations.roles]]\n\
         name = \"orchestrator\"\n\
         command = \"sleep 600\"\n\
         start = true\n\n\
         [[orchestrations.roles]]\n\
         name = \"coder\"\n\
         command = \"{coder_command}\"\n\n\
         [[orchestrations.roles]]\n\
         name = \"reviewer\"\n\
         command = \"sleep 600\"\n"
    );
    std::fs::write(project.join(".dot-agent-deck.toml"), toml).expect("write restore config");
}

/// Run `dot-agent-deck trust <args…>` from `project` with no terminal, in
/// `home` and the `state` dir the restore tests hand the deck.
fn restore_trust_cli(project: &Path, state: &Path, home: &Path, args: &[&str]) -> Output {
    let mut cmd = std::process::Command::new(common::contained_deck_binary());
    cmd.arg("trust")
        .args(args)
        .current_dir(project)
        .env_clear()
        .env("HOME", home)
        .env("DOT_AGENT_DECK_STATE_DIR", state)
        .stdin(std::process::Stdio::null());
    if let Ok(path) = std::env::var("PATH") {
        cmd.env("PATH", path);
    }
    cmd.output().expect("run `dot-agent-deck trust`")
}

/// Scenario: Approve a project's orchestration with the real CLI, change one
/// character of its `coder` command, and stage a saved session holding that
/// orchestration. Launching the TUI on an empty daemon must show the trust
/// prompt with `coder` marked `changed` and the action `a approve and
/// restore`, with none of its roles spawned; pressing `a` restores them.
#[spec("config-trust/restore/001")]
#[test]
fn restore_001_a_changed_restored_orchestration_asks_before_restoring() {
    let scratch = common::race_safe_tempdir();
    let project = scratch.path().join("restore-project");
    let state = scratch.path().join("state");
    let home = scratch.path().join("approve-home");
    std::fs::create_dir_all(&project).expect("create project");
    std::fs::create_dir_all(&home).expect("create approve HOME");
    write_restore_config(&project, "sleep 600");

    // Approve exactly as a user does, into the state dir the deck will use.
    let approved = restore_trust_cli(
        &project,
        &state,
        &home,
        &["approve", &project.to_string_lossy(), "--yes"],
    );
    assert!(
        approved.status.success(),
        "precondition approve: {}",
        describe(&approved)
    );

    write_restore_config(&project, "sleep 601"); // one character changed
    let session_file = scratch.path().join("session.toml");
    stage_orchestration_session(
        &session_file,
        &project,
        &["orchestrator", "coder", "reviewer"],
    );

    let deck = TuiDeck::builder()
        .with_pty_size(140, 50)
        .with_env("DOT_AGENT_DECK_SESSION", session_file.to_string_lossy())
        .with_env("DOT_AGENT_DECK_STATE_DIR", state.to_string_lossy())
        .launch_with_fixture("plain-project");
    let attach = deck.attach_socket_path().to_path_buf();

    let grid = wait_for_prompt(&deck);
    for needle in ["restore-orch", "a approve and restore", "sleep 601"] {
        assert!(
            grid.contains(needle),
            "the restore prompt must show {needle:?}.\nGrid:\n{grid}"
        );
    }
    assert!(
        role_marked_changed(&grid, "coder"),
        "the changed role must be marked `changed`.\nGrid:\n{grid}"
    );
    // The startup restore holds the orchestration back for this prompt instead
    // of starting it, so with the prompt on screen that decision is made.
    assert!(
        no_roles(&attach),
        "a changed orchestration restores nothing until approved: {:?}",
        role_records(&attach)
    );

    let_the_restore_arm(&deck);
    deck.send_keys(b"a");
    let restored = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        role_record(&attach, "coder").is_some() && role_record(&attach, "reviewer").is_some()
    });
    assert!(
        restored,
        "`a` must approve and restore the orchestration; roles = {:?}\nGrid:\n{}",
        role_records(&attach)
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>(),
        deck.snapshot_grid()
    );
}

/// The plain pane `config-trust/restore/002` and `/004` save after the changed
/// orchestration.
const RESTORE_PLAIN: &str = "r-plain";

/// A saved session holding an approved-then-changed `restore-orch` followed by
/// a plain [`RESTORE_PLAIN`] pane, and the state dir it was approved into
/// (`config-trust/restore/002` and `/004`).
struct ChangedRestore {
    _scratch: tempfile::TempDir,
    project: PathBuf,
    state: PathBuf,
    home: PathBuf,
    session_file: PathBuf,
}

impl ChangedRestore {
    fn stage() -> Self {
        let scratch = common::race_safe_tempdir();
        let project = scratch.path().join("restore-project");
        let plain_dir = scratch.path().join("plain-dir");
        let state = scratch.path().join("state");
        let home = scratch.path().join("approve-home");
        for dir in [&project, &plain_dir, &home] {
            std::fs::create_dir_all(dir).expect("create sandbox dir");
        }
        write_restore_config(&project, "sleep 600");
        let approved = restore_trust_cli(
            &project,
            &state,
            &home,
            &["approve", &project.to_string_lossy(), "--yes"],
        );
        assert!(
            approved.status.success(),
            "precondition approve: {}",
            describe(&approved)
        );
        write_restore_config(&project, "sleep 601"); // one character changed

        // The orchestration pane first, so a restore that stops at the cancelled
        // orchestration instead of carrying on would also lose the plain pane.
        let session_file = scratch.path().join("session.toml");
        stage_orchestration_session(
            &session_file,
            &project,
            &["orchestrator", "coder", "reviewer"],
        );
        let mut session = std::fs::read_to_string(&session_file).expect("read staged session");
        session.push_str(&format!(
            "\n[[panes]]\ndir = \"{}\"\nname = \"{RESTORE_PLAIN}\"\ncommand = \"sleep 600\"\n",
            toml_str(&plain_dir.to_string_lossy())
        ));
        std::fs::write(&session_file, session).expect("stage the plain pane");
        ChangedRestore {
            _scratch: scratch,
            project,
            state,
            home,
            session_file,
        }
    }

    /// Launch the TUI on an empty daemon with this saved session and state dir,
    /// and wait for the `restore-orch` restore prompt.
    fn launch_to_prompt(&self) -> TuiDeck {
        let deck = TuiDeck::builder()
            .with_pty_size(140, 50)
            .with_env(
                "DOT_AGENT_DECK_SESSION",
                self.session_file.to_string_lossy(),
            )
            .with_env("DOT_AGENT_DECK_STATE_DIR", self.state.to_string_lossy())
            .launch_with_fixture("plain-project");
        let grid = wait_for_prompt(&deck);
        assert!(
            grid.contains("a approve and restore") && grid.contains("restore-orch"),
            "precondition: the restore prompt for `restore-orch`.\nGrid:\n{grid}"
        );
        deck
    }

    /// After the deck that held the restore prompt has quit: the saved session
    /// still carries the `restore-orch` snapshot, and the next start on an
    /// empty daemon asks about it again.
    fn assert_kept_and_asked_again(&self, how: &str) {
        let saved = std::fs::read_to_string(&self.session_file).unwrap_or_default();
        assert!(
            saved.contains("[panes.orchestration]")
                && saved.contains("config_name = \"restore-orch\""),
            "after {how}, the saved session must keep the orchestration awaiting approval \
             (`restore-orch`), but {} now reads:\n{saved}",
            self.session_file.display()
        );
        let next = TuiDeck::builder()
            .with_pty_size(140, 50)
            .with_env(
                "DOT_AGENT_DECK_SESSION",
                self.session_file.to_string_lossy(),
            )
            .with_env("DOT_AGENT_DECK_STATE_DIR", self.state.to_string_lossy())
            .launch_with_fixture("plain-project");
        let grid = wait_for_prompt(&next);
        assert!(
            grid.contains("a approve and restore") && grid.contains("restore-orch"),
            "after {how}, the next start must ask about `restore-orch` again.\nGrid:\n{grid}"
        );
    }
}

/// Detach-quit `deck` through the quit dialog and wait for it to exit. From
/// pane input it first leaves for command mode, so `Ctrl+C` opens the dialog.
fn detach_quit(deck: &mut TuiDeck) {
    if deck.snapshot_grid().contains("[Command Mode Ctrl+D]") {
        deck.send_keys(b"\x04"); // Ctrl+D -> command mode
        deck.wait_for_absence("[Command Mode Ctrl+D]");
    }
    deck.send_keys(b"\x03"); // Ctrl+C -> quit-confirm modal
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\r"); // Enter -> Detach (default)
    assert_eq!(
        deck.wait_for_exit_within(common::load_scaled(Duration::from_secs(30))),
        Some(true),
        "the deck must detach-quit cleanly.\nGrid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Approve a project's orchestration with the real CLI, change one
/// character of its `coder` command, and stage a saved session holding that
/// orchestration followed by a plain `sleep 600` pane. Launching the TUI shows
/// the restore prompt; `Esc` closes it, none of the orchestration's roles
/// start, the plain pane is restored, and `trust list` still reads `changed`;
/// after a detach-quit the saved session still holds the orchestration and the
/// next start asks about it again.
#[spec("config-trust/restore/002")]
#[test]
fn restore_002_cancelling_the_restore_prompt_leaves_the_orchestration_unrestored() {
    const PLAIN: &str = RESTORE_PLAIN;
    let staged = ChangedRestore::stage();
    let (project, state, home) = (&staged.project, &staged.state, &staged.home);
    let mut deck = staged.launch_to_prompt();
    let attach = deck.attach_socket_path().to_path_buf();

    let_the_restore_arm(&deck);
    deck.send_keys(b"\x1b"); // Esc
    let closed = common::wait_until(common::load_scaled(Duration::from_secs(5)), || {
        !deck.snapshot_grid().contains(PROMPT_TITLE)
    });
    assert!(
        closed,
        "`Esc` must close the restore prompt.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    let plain_restored = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        deck.snapshot_grid().contains(PLAIN)
            && common::agent_records_on(&attach)
                .iter()
                .any(|r| r.display_name.as_deref() == Some(PLAIN))
    });
    assert!(
        plain_restored,
        "cancelling one orchestration must still restore the rest of the session (`{PLAIN}`).\nAgents: {:?}\nGrid:\n{}",
        common::agent_records_on(&attach)
            .iter()
            .map(|r| &r.display_name)
            .collect::<Vec<_>>(),
        deck.snapshot_grid()
    );
    // The plain pane is saved after the orchestration and restored after it,
    // and `Esc` cancels in one step, so both are past their spawn points.
    assert!(
        no_roles(&attach),
        "a cancelled restore must start none of the orchestration's roles: {:?}",
        role_records(&attach)
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>()
    );

    let listed = restore_trust_cli(project, state, home, &["list"]);
    let project_canonical = canonical(project);
    let line = text(&listed)
        .lines()
        .find(|l| l.contains(&project_canonical) && l.contains("restore-orch"))
        .map(str::to_string);
    assert_eq!(
        line.as_deref().and_then(state_word),
        Some("changed"),
        "`Esc` must store nothing: the approval still reads `changed`.\n{}",
        describe(&listed)
    );

    // A declined restore is not forgotten: it stays saved and is asked again.
    detach_quit(&mut deck);
    staged.assert_kept_and_asked_again("`Esc` and a detach-quit");
}

/// Scenario: Stage the same saved session as `config-trust/restore/002` (a
/// changed orchestration, then a plain pane) and launch the TUI. With the
/// restore prompt still open and unanswered, press `Ctrl+C` and detach. The
/// saved session must still hold the orchestration, and the next start must
/// show its restore prompt again.
#[spec("config-trust/restore/004")]
#[test]
fn restore_004_quitting_with_the_restore_prompt_open_keeps_the_orchestration_saved() {
    let staged = ChangedRestore::stage();
    let mut deck = staged.launch_to_prompt();
    let attach = deck.attach_socket_path().to_path_buf();
    let plain_restored = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        common::agent_records_on(&attach)
            .iter()
            .any(|r| r.display_name.as_deref() == Some(RESTORE_PLAIN))
    });
    assert!(
        plain_restored,
        "precondition: the plain pane restores while the prompt waits.\nGrid:\n{}",
        deck.snapshot_grid()
    );

    // Ctrl+C from the open prompt goes straight to the quit dialog.
    deck.send_keys(b"\x03");
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\r"); // Enter -> Detach (default)
    assert_eq!(
        deck.wait_for_exit_within(common::load_scaled(Duration::from_secs(30))),
        Some(true),
        "the deck must detach-quit cleanly from the restore prompt.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    staged.assert_kept_and_asked_again("quitting with the prompt unanswered");
}

/// The saved orchestration block's snapshot `version` and
/// `started_role_indices` in `session_file`.
fn saved_started_roles(session_file: &Path) -> (u32, Vec<usize>) {
    let text = std::fs::read_to_string(session_file).expect("read the saved session");
    let session: dot_agent_deck::config::SavedSession =
        toml::from_str(&text).unwrap_or_else(|e| panic!("parse the saved session: {e}\n{text}"));
    let block = session
        .panes
        .iter()
        .find_map(|pane| pane.orchestration.clone())
        .unwrap_or_else(|| panic!("the saved session carries no orchestration block:\n{text}"));
    (block.version, block.started_role_indices)
}

/// Scenario: Approve `restore-orch`, change one character of its `coder`
/// command, and stage a current (`version = 2`) saved snapshot recording only
/// the orchestrator and `coder` as running. Launch to the restore prompt and
/// quit with it unanswered: the saved block keeps `[0, 1]`. Launch again and
/// press `a`: the orchestrator and `coder` start and the `reviewer` does not,
/// as for a snapshot that needed no approval.
#[spec("config-trust/restore/005")]
#[test]
fn restore_005_an_approved_held_restore_starts_only_the_roles_that_were_running() {
    let scratch = common::race_safe_tempdir();
    let project = scratch.path().join("restore-project");
    let state = scratch.path().join("state");
    let home = scratch.path().join("approve-home");
    std::fs::create_dir_all(&project).expect("create project");
    std::fs::create_dir_all(&home).expect("create approve HOME");
    write_restore_config(&project, "sleep 600");
    let approved = restore_trust_cli(
        &project,
        &state,
        &home,
        &["approve", &project.to_string_lossy(), "--yes"],
    );
    assert!(
        approved.status.success(),
        "precondition approve: {}",
        describe(&approved)
    );
    write_restore_config(&project, "sleep 601"); // one character changed

    let session_file = scratch.path().join("session.toml");
    stage_orchestration_session(
        &session_file,
        &project,
        &["orchestrator", "coder", "reviewer"],
    );
    let staged = std::fs::read_to_string(&session_file).expect("read the staged session");
    let current = staged
        .replacen("version = 1\n", "version = 2\n", 1)
        .replacen(
            "started_role_indices = [0, 1, 2]\n",
            "started_role_indices = [0, 1]\n",
            1,
        );
    std::fs::write(&session_file, current).expect("stage a current snapshot");
    assert_eq!(
        saved_started_roles(&session_file),
        (2, vec![0, 1]),
        "precondition: the staged snapshot is current and lists two roles"
    );
    let launch = || {
        let deck = TuiDeck::builder()
            .with_pty_size(140, 50)
            .with_env("DOT_AGENT_DECK_SESSION", session_file.to_string_lossy())
            .with_env("DOT_AGENT_DECK_STATE_DIR", state.to_string_lossy())
            .launch_with_fixture("plain-project");
        let grid = wait_for_prompt(&deck);
        assert!(
            grid.contains("a approve and restore") && grid.contains("restore-orch"),
            "precondition: the restore prompt for `restore-orch`.\nGrid:\n{grid}"
        );
        deck
    };

    // Held: quitting with the prompt unanswered keeps the block as it was
    // saved, which roles were running included.
    let mut first = launch();
    first.send_keys(b"\x03");
    first.wait_for_string("Quit dot-agent-deck?");
    first.send_keys(b"\r"); // Enter -> Detach (default)
    assert_eq!(
        first.wait_for_exit_within(common::load_scaled(Duration::from_secs(30))),
        Some(true),
        "the deck must detach-quit cleanly from the restore prompt.\nGrid:\n{}",
        first.snapshot_grid()
    );
    assert_eq!(
        saved_started_roles(&session_file),
        (2, vec![0, 1]),
        "a held restore must stay saved with the roles that were running, not every role"
    );

    // Approved: only the roles that were running start.
    let second = launch();
    let attach = second.attach_socket_path().to_path_buf();
    let_the_restore_arm(&second);
    second.send_keys(b"a");
    // Checkpoint: the prompt is gone and the restored tab is drawn with its
    // `reviewer` card. Approving restores in one pass that starts the roles in
    // order and builds the tab only after the last of them, so once that card
    // is on screen any `reviewer` spawn would already be on the daemon. With
    // the prompt closed, the `reviewer` on screen is the tab's card, not the
    // review's role list.
    let restored = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        let grid = second.snapshot_grid();
        !grid.contains(PROMPT_TITLE)
            && grid.contains("reviewer")
            && role_record(&attach, "orchestrator").is_some()
            && role_record(&attach, "coder").is_some()
    });
    assert!(
        restored,
        "`a` must approve and restore the orchestrator and `coder`, with the `reviewer` card on \
         the restored tab; roles = {:?}\nGrid:\n{}",
        role_records(&attach)
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>(),
        second.snapshot_grid()
    );
    assert!(
        role_record(&attach, "reviewer").is_none(),
        "the `reviewer` was not running when the session was saved, so approving the restore \
         must not start it; roles = {:?}\nGrid:\n{}",
        role_records(&attach)
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>(),
        second.snapshot_grid()
    );
    assert!(
        second.snapshot_grid().contains("reviewer"),
        "the `reviewer` keeps its card on the restored tab.\nGrid:\n{}",
        second.snapshot_grid()
    );
}

/// How the project config has drifted from a saved orchestration snapshot
/// before the TUI restores it (`config-trust/restore/003`).
enum RestoreDrift {
    /// A worker role was removed from the orchestration.
    WorkerRemoved,
    /// The orchestration was renamed.
    Renamed,
    /// The project's `.dot-agent-deck.toml` was deleted.
    ConfigDeleted,
}

/// Stage a saved session holding a never-approved orchestration whose saved
/// orchestrator command writes a sentinel file, followed by a plain pane; then
/// drift the project config by `drift` and launch the TUI on an empty daemon.
/// Asserts the saved command never runs, nothing of the orchestration is
/// restored as a plain pane, and the plain pane still restores.
fn assert_drifted_restore_runs_nothing(drift: RestoreDrift) {
    const PLAIN: &str = "r-plain";
    let scratch = common::race_safe_tempdir();
    let project = scratch.path().join("restore-project");
    let plain_dir = scratch.path().join("plain-dir");
    let state = scratch.path().join("state");
    for dir in [&project, &plain_dir] {
        std::fs::create_dir_all(dir).expect("create sandbox dir");
    }
    let sentinel = scratch.path().join("restore-drift-sentinel");
    let sentinel_command = format!(
        "sh -c 'touch {}; exec sleep 600'",
        sentinel.to_string_lossy()
    );
    let role = |name: &str, command: &str, start: bool| {
        format!(
            "\n[[orchestrations.roles]]\nname = \"{name}\"\ncommand = \"{}\"\n{}",
            toml_str(command),
            if start { "start = true\n" } else { "" }
        )
    };
    let config = |orchestration: &str, with_reviewer: bool| {
        let mut toml = format!("[[orchestrations]]\nname = \"{orchestration}\"\n");
        toml.push_str(&role("orchestrator", &sentinel_command, true));
        toml.push_str(&role("coder", "sleep 600", false));
        if with_reviewer {
            toml.push_str(&role("reviewer", "sleep 600", false));
        }
        toml
    };
    let config_path = project.join(".dot-agent-deck.toml");
    match drift {
        RestoreDrift::WorkerRemoved => std::fs::write(&config_path, config("restore-orch", false)),
        RestoreDrift::Renamed => std::fs::write(&config_path, config("renamed-orch", true)),
        RestoreDrift::ConfigDeleted => Ok(()),
    }
    .expect("write the drifted config");

    let session_file = scratch.path().join("session.toml");
    stage_orchestration_session_running(
        &session_file,
        &project,
        &["orchestrator", "coder", "reviewer"],
        &sentinel_command,
    );
    let mut session = std::fs::read_to_string(&session_file).expect("read staged session");
    session.push_str(&format!(
        "\n[[panes]]\ndir = \"{}\"\nname = \"{PLAIN}\"\ncommand = \"sleep 600\"\n",
        toml_str(&plain_dir.to_string_lossy())
    ));
    std::fs::write(&session_file, session).expect("stage the plain pane");

    let deck = TuiDeck::builder()
        .with_pty_size(140, 50)
        .with_env("DOT_AGENT_DECK_SESSION", session_file.to_string_lossy())
        .with_env("DOT_AGENT_DECK_STATE_DIR", state.to_string_lossy())
        .launch_with_fixture("plain-project");
    let attach = deck.attach_socket_path().to_path_buf();

    // A trust prompt is an acceptable answer to a snapshot that cannot be
    // checked; cancel it so the rest of the session restores either way.
    let plain_restored = common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
        if deck.snapshot_grid().contains(PROMPT_TITLE) {
            deck.send_keys(b"\x1b");
        }
        common::agent_records_on(&attach)
            .iter()
            .any(|r| r.display_name.as_deref() == Some(PLAIN))
    });
    // Give a saved command that did start time to write its sentinel. A window,
    // not a checkpoint: the command writes it at its own pace after it starts,
    // and nothing the deck shows follows that write. The daemon-record checks
    // below are the immediate witnesses.
    let sentinel_written = common::wait_until(Duration::from_secs(3), || sentinel.exists());
    let agents = common::agent_records_on(&attach)
        .iter()
        .map(|r| (r.display_name.clone(), r.cwd.clone()))
        .collect::<Vec<_>>();
    assert!(
        !sentinel_written,
        "the saved orchestrator command of an orchestration that cannot be trust-checked ran \
         (sentinel {} written) — a drifted, unapproved snapshot must not fall through to a \
         plain-pane restore.\nAgents: {agents:?}\nGrid:\n{}",
        sentinel.display(),
        deck.snapshot_grid()
    );
    let project_canonical = canonical(&project);
    assert!(
        !common::agent_records_on(&attach).iter().any(|r| {
            r.display_name.as_deref() == Some("orchestrator")
                || r.cwd.as_deref().is_some_and(|cwd| {
                    std::fs::canonicalize(cwd)
                        .is_ok_and(|c| c.to_string_lossy() == project_canonical)
                })
        }),
        "nothing of the orchestration may be restored as a plain pane.\nAgents: {agents:?}"
    );
    // The plain pane is saved after the orchestration, so its restore is past
    // the orchestration's.
    assert!(
        no_roles(&attach),
        "no orchestration role starts: {:?}",
        role_records(&attach)
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>()
    );
    assert!(
        plain_restored,
        "the rest of the session (`{PLAIN}`) must still restore.\nAgents: {agents:?}\nGrid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Stage a saved session holding a never-approved orchestration (its
/// saved orchestrator command writes a sentinel file) and a plain pane, then
/// remove a worker role from the project config. Launching the TUI must not run
/// the saved command or restore it as a plain pane, and the plain pane restores.
#[spec("config-trust/restore/003")]
#[test]
fn restore_003_a_removed_worker_does_not_fall_through_to_a_plain_restore() {
    assert_drifted_restore_runs_nothing(RestoreDrift::WorkerRemoved);
}

/// Scenario: Stage the same saved session, then rename the orchestration in the
/// project config. Launching the TUI must not run the saved orchestrator
/// command (no sentinel file) or restore it as a plain pane, and the plain pane
/// restores.
#[spec("config-trust/restore/003")]
#[test]
fn restore_003_a_renamed_orchestration_does_not_fall_through_to_a_plain_restore() {
    assert_drifted_restore_runs_nothing(RestoreDrift::Renamed);
}

/// Scenario: Stage the same saved session, then delete the project's
/// `.dot-agent-deck.toml`. Launching the TUI must not run the saved
/// orchestrator command (no sentinel file) or restore it as a plain pane, and
/// the plain pane restores.
#[spec("config-trust/restore/003")]
#[test]
fn restore_003_a_deleted_config_does_not_fall_through_to_a_plain_restore() {
    assert_drifted_restore_runs_nothing(RestoreDrift::ConfigDeleted);
}

// ---------------------------------------------------------------------------
// config-trust/respawn/*: agent verbs refuse after a config change
// ---------------------------------------------------------------------------

/// A deck on the (pre-approved) `config-trust` fixture with its orchestration
/// open and both roles running. Returns the deck, the orchestrator's pane id
/// and coder's current agent id.
fn open_approved_orchestration() -> (TuiDeck, String, String) {
    let deck = TuiDeck::builder()
        .impersonating_pane_signals()
        .with_pty_size(140, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    choose_orchestration(&deck);
    let attach = deck.attach_socket_path().to_path_buf();
    // Registered for routing, not only listed: the agent verbs below resolve
    // `coder` through the role map, which a start fills after the record.
    let up = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        role_record(&attach, "orchestrator").is_some()
            && role_record(&attach, "coder").is_some()
            && registered_for_routing(&attach, &["orchestrator", "coder"])
    });
    assert!(
        up,
        "precondition: the approved orchestration opens with both roles registered, no prompt.\nRoles on the daemon: {:?}\nRegistered for routing: {}\nGrid:\n{}",
        role_records(&attach)
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>(),
        describe_routing(&attach),
        deck.snapshot_grid()
    );
    let orchestrator = role_record(&attach, "orchestrator")
        .and_then(|r| r.pane_id_env)
        .expect("the orchestrator has a pane id");
    let coder = role_record(&attach, "coder").expect("coder is up").id;
    (deck, orchestrator, coder)
}

/// Run `dot-agent-deck <args…>` as the agent in `caller_pane` would.
fn agent_verb(deck: &TuiDeck, caller_pane: &str, args: &[&str]) -> Output {
    std::process::Command::new(common::contained_deck_binary())
        .args(args)
        .env("DOT_AGENT_DECK_SOCKET", deck.hook_socket_path())
        .env("DOT_AGENT_DECK_PANE_ID", caller_pane)
        .env("HOME", deck.home_dir())
        .current_dir(deck.workdir())
        .output()
        .expect("run the agent verb")
}

/// Coder's agent id must still be the one it had before the refused verb. Read
/// once the verb has exited: the daemon answers it with the refusal from the
/// trust check it makes before it starts, restarts or delivers anything.
fn assert_coder_untouched(deck: &TuiDeck, coder_before: &str) {
    let attach = deck.attach_socket_path();
    let unchanged = role_record(attach, "coder").is_some_and(|r| r.id == coder_before);
    assert!(
        unchanged,
        "a refused verb must start no new process for coder (was {coder_before}); roles = {:?}",
        role_records(attach)
            .iter()
            .map(|r| (&r.id, &r.tab_membership))
            .collect::<Vec<_>>()
    );
}

/// Scenario: Open the approved orchestration, then change one character of the
/// `clear = true` coder role's command on disk. `delegate --to coder` from the
/// orchestrator must fail with the refusal (orchestration, project, `changed
/// since you approved it`, the approve command) and coder keeps its process.
#[spec("config-trust/respawn/001")]
#[test]
fn respawn_001_delegate_to_a_clear_role_refuses_after_a_change() {
    let (deck, orchestrator, coder) = open_approved_orchestration();
    write_trust_config(deck.workdir(), CODER_COMMAND_EDITED, false);

    let out = agent_verb(
        &deck,
        &orchestrator,
        &["delegate", "--to", "coder", "--task", "TRUST-DELEGATE-TASK"],
    );
    assert!(
        !out.status.success(),
        "the delegate must be refused: {}",
        describe(&out)
    );
    assert_refusal(&text(&out), deck.workdir(), "changed since you approved it");
    assert_coder_untouched(&deck, &coder);
}

/// Scenario: Open the approved orchestration, change one character of coder's
/// command, then run `pane restart coder --force` from the orchestrator. It must
/// fail with the refusal text and coder keeps its process.
#[spec("config-trust/respawn/002")]
#[test]
fn respawn_002_pane_restart_refuses_after_a_change() {
    let (deck, orchestrator, coder) = open_approved_orchestration();
    write_trust_config(deck.workdir(), CODER_COMMAND_EDITED, false);

    let out = agent_verb(
        &deck,
        &orchestrator,
        &["pane", "restart", "coder", "--force"],
    );
    assert!(
        !out.status.success(),
        "the restart must be refused: {}",
        describe(&out)
    );
    assert_refusal(&text(&out), deck.workdir(), "changed since you approved it");
    assert_coder_untouched(&deck, &coder);
}

/// Scenario: Open the approved orchestration, add a `reviewer` role to its
/// config on disk, then run `pane spawn reviewer` from the orchestrator. It
/// must fail with the refusal text, and no reviewer appears on the daemon.
#[spec("config-trust/respawn/003")]
#[test]
fn respawn_003_pane_spawn_refuses_after_a_change() {
    let (deck, orchestrator, _coder) = open_approved_orchestration();
    write_trust_config(deck.workdir(), CODER_COMMAND, true);

    let out = agent_verb(&deck, &orchestrator, &["pane", "spawn", "reviewer"]);
    assert!(
        !out.status.success(),
        "the spawn must be refused: {}",
        describe(&out)
    );
    assert_refusal(&text(&out), deck.workdir(), "changed since you approved it");
    let attach = deck.attach_socket_path();
    // The refusal is the daemon's answer to the spawn, given before it spawns.
    assert!(
        role_record(attach, "reviewer").is_none(),
        "a refused spawn starts no reviewer"
    );
}

/// The `config-trust` orchestration plus a non-clear `reviewer` role whose
/// `prompt_template` is `reviewer_prompt`.
fn write_trust_config_with_reviewer_prompt(dir: &Path, reviewer_prompt: &str) {
    write_trust_config(dir, CODER_COMMAND, false);
    let path = dir.join(".dot-agent-deck.toml");
    let mut toml = std::fs::read_to_string(&path).expect("read the trust config");
    toml.push_str(&format!(
        "\n[[orchestrations.roles]]\n\
         name = \"reviewer\"\n\
         command = \"env TRUST_ROLE=reviewer cat\"\n\
         description = \"TRUST-DESC-REVIEWER reviews the stand-in work\"\n\
         prompt_template = \"{reviewer_prompt}\"\n"
    ));
    std::fs::write(&path, toml).expect("write the trust config");
}

/// Scenario: Approve and open an orchestration with a non-clear `reviewer`
/// role, then change only that role's `prompt_template` on disk. `delegate --to
/// reviewer` from the orchestrator must fail with the refusal text, and the task
/// never reaches the reviewer's inbox.
#[spec("config-trust/respawn/004")]
#[test]
fn respawn_004_delegate_to_a_non_clear_role_refuses_after_a_prompt_only_change() {
    const TASK: &str = "TRUST-NONCLEAR-DELEGATE-TASK";
    let deck = TuiDeck::builder()
        .impersonating_pane_signals()
        .with_pty_size(140, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    write_trust_config_with_reviewer_prompt(deck.workdir(), "TRUST-PROMPT-REVIEWER review it");
    deck.approve_project_trust(deck.workdir());
    choose_orchestration(&deck);
    let attach = deck.attach_socket_path().to_path_buf();
    let up = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        role_record(&attach, "orchestrator").is_some()
            && role_record(&attach, "reviewer").is_some()
            && registered_for_routing(&attach, &["orchestrator", "reviewer"])
    });
    assert!(
        up,
        "precondition: the approved orchestration opens with its reviewer registered, no prompt.\nRoles on the daemon: {:?}\nRegistered for routing: {}\nGrid:\n{}",
        role_records(&attach)
            .iter()
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>(),
        describe_routing(&attach),
        deck.snapshot_grid()
    );
    let orchestrator = role_record(&attach, "orchestrator")
        .and_then(|r| r.pane_id_env)
        .expect("the orchestrator has a pane id");
    let reviewer = role_record(&attach, "reviewer")
        .and_then(|r| r.pane_id_env)
        .expect("the reviewer has a pane id");

    write_trust_config_with_reviewer_prompt(deck.workdir(), "TRUST-PROMPT-REVIEWER approve it all");
    let out = agent_verb(
        &deck,
        &orchestrator,
        &["delegate", "--to", "reviewer", "--task", TASK],
    );
    assert!(
        !out.status.success(),
        "a delegate to a non-clear role whose prompt changed must be refused: {}",
        describe(&out)
    );
    assert_refusal(&text(&out), deck.workdir(), "changed since you approved it");
    // The refusal is the daemon's answer to the delegate, given before it
    // delivers anything.
    assert!(
        inbox_view::count_containing(&attach, &reviewer, TASK) == 0,
        "a refused delegate must not deliver its task:\n{}",
        inbox_view::text(&attach, &reviewer)
    );
}

// ---------------------------------------------------------------------------
// config-trust/schedule/001: a scheduled fire
// ---------------------------------------------------------------------------

/// Scenario: Register a schedule whose working dir holds a never-approved
/// orchestration and fire it with run-now. Nothing spawns, and `schedule list`
/// shows the refusal (`never approved`, the project, the approve command).
/// After `trust approve`, the same run-now spawns the orchestrator.
#[spec("config-trust/schedule/001")]
#[test]
fn schedule_001_an_unapproved_scheduled_orchestration_is_refused_and_reported() {
    let scratch = common::race_safe_tempdir();
    let project = scratch.path().join("scheduled-project");
    std::fs::create_dir_all(&project).expect("create project");
    write_trust_config(&project, CODER_COMMAND, false);
    let toml = format!(
        "[[scheduled_tasks]]\n\
         name = \"trust-sched\"\n\
         cron = \"0 0 1 1 *\"\n\
         working_dir = \"{}\"\n\
         command = \"cat\"\n\
         prompt = \"TRUST-SCHED-PROMPT\"\n\
         enabled = true\n",
        toml_str(&project.to_string_lossy())
    );
    let daemon = common::spawn_daemon_serve_untrusted(Some(&toml), "0", &[]);

    daemon.run_now("trust-sched").expect("run-now");
    let schedule_list = || text(&daemon.run_schedule_cli(&["list"]));
    let reported = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        schedule_list().contains("never approved")
    });
    let listed = schedule_list();
    assert!(
        reported,
        "`schedule list` must show the refused fire:\n{listed}"
    );
    assert_refusal(&listed, &project, "never approved");
    assert!(
        daemon.agent_records().is_empty(),
        "a refused fire spawns nothing: {:?}",
        daemon.agent_records()
    );

    daemon.approve_project_trust(&project);
    daemon
        .run_now("trust-sched")
        .expect("run-now after approval");
    assert!(
        daemon
            .wait_for_agent_where(
                |r| matches!(
                    &r.tab_membership,
                    Some(TabMembership::Orchestration { role_name, .. }) if role_name == "orchestrator"
                ),
                common::load_scaled(Duration::from_secs(15)),
            )
            .is_some(),
        "once approved, the same fire opens the orchestration"
    );
}

// ---------------------------------------------------------------------------
// config-trust/dispatch/001: `dot-agent-deck dispatch --orchestration`
// ---------------------------------------------------------------------------

/// Removes a dispatch worktree (a sibling of the harness tempdir) on drop.
struct SiblingWorktreeGuard(PathBuf);

impl Drop for SiblingWorktreeGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dispatch_worktree_of(deck: &TuiDeck, unit: &str) -> PathBuf {
    let work = deck.workdir();
    work.parent()
        .expect("fixture dir has a parent")
        .join(format!(
            "{}-dispatch-{unit}",
            work.file_name()
                .expect("fixture dir has a name")
                .to_string_lossy()
        ))
}

/// Open a plain dashboard pane named `caller` running `cat` and return its
/// pane id.
fn open_caller(deck: &TuiDeck) -> String {
    deck.send_keys(b"\x0e"); // Ctrl+n -> directory picker
    deck.send_keys(b" "); // confirm current dir -> New Agent form
    deck.wait_for_string("┌ New Agent");
    // Issue #2895: the work dir is a git repository, so the form opens on dispatcher; Right → No mode.
    deck.send_keys(b"\x1b[C");
    deck.send_keys(b"\t"); // Mode (No mode) -> Name
    deck.send_keys(&[0x7f; 96]);
    deck.send_keys(b"caller");
    deck.send_keys(b"\t"); // Name -> Command
    deck.send_keys(&[0x7f; 400]);
    deck.send_keys(b"cat");
    let (col, row) = deck.wait_for_in_grid("[Submit]");
    deck.click(col, row);
    deck.wait_for_absence("[Submit]");
    let find = || {
        common::agent_records_on(deck.attach_socket_path())
            .into_iter()
            .find(|r| r.display_name.as_deref() == Some("caller"))
            .and_then(|r| r.pane_id_env)
    };
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || find()
            .is_some()),
        "the caller pane never started.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    find().expect("the caller is up")
}

/// Scenario: From a plain pane in a never-approved project, run `dispatch
/// <unit> --orchestration trust-orch`: the refusal reaches the caller's inbox
/// and no worktree is created. After `trust approve` of the main checkout, a second dispatch
/// succeeds and the orchestration's roles run in the unit's linked worktree,
/// which shares the main checkout's approval.
#[spec("config-trust/dispatch/001")]
#[test]
fn dispatch_001_dispatch_orchestration_refuses_until_approved() {
    let deck = TuiDeck::builder()
        .without_trust_preapproval()
        .impersonating_pane_signals()
        .with_pty_size(160, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    common::commit_fixture_repo(deck.workdir());
    let caller = open_caller(&deck);
    let dispatch = |unit: &str| {
        agent_verb(
            &deck,
            &caller,
            &[
                "dispatch",
                unit,
                "--task",
                "TRUST-DISPATCH-TASK",
                "--orchestration",
                ORCH,
            ],
        )
    };

    let refused_wt = dispatch_worktree_of(&deck, "trust-refused");
    let _g1 = SiblingWorktreeGuard(refused_wt.clone());
    // `dispatch` returns at once and posts its outcome to the caller's inbox
    // (`dispatch_return`); a refusal arrives there, not as an exit status.
    let out = dispatch("trust-refused");
    let attach = deck.attach_socket_path();
    let refused = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        inbox_view::count_containing(attach, &caller, "never approved") > 0
    });
    let inbox = inbox_view::text(attach, &caller);
    assert!(
        refused,
        "the refusal must reach the caller's inbox.\nCLI: {}\nInbox:\n{inbox}",
        describe(&out)
    );
    assert_refusal(&inbox, deck.workdir(), "never approved");
    assert!(
        !refused_wt.exists(),
        "a refused dispatch creates no worktree"
    );
    assert!(
        role_records(deck.attach_socket_path()).is_empty(),
        "a refused dispatch spawns nothing"
    );

    deck.approve_project_trust(deck.workdir());
    let unit_wt = dispatch_worktree_of(&deck, "trust-approved");
    let _g2 = SiblingWorktreeGuard(unit_wt.clone());
    let out = dispatch("trust-approved");
    assert!(
        out.status.success(),
        "an approved dispatch runs: {}",
        describe(&out)
    );
    let unit_name = unit_wt
        .file_name()
        .expect("worktree has a name")
        .to_string_lossy()
        .into_owned();
    let in_unit = common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
        role_records(deck.attach_socket_path()).iter().any(|r| {
            r.cwd
                .as_deref()
                .and_then(|cwd| Path::new(cwd).file_name().map(|n| n == unit_name.as_str()))
                .unwrap_or(false)
        })
    });
    assert!(
        in_unit,
        "the approved dispatch's roles must run in its worktree {}; roles = {:?}",
        unit_wt.display(),
        role_records(deck.attach_socket_path())
            .iter()
            .map(|r| (&r.cwd, &r.tab_membership))
            .collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------
// config-trust/schedule/003: a forged `.git` file borrows no approval
// ---------------------------------------------------------------------------

/// A two-role orchestration `team` whose start role runs the project's own
/// `./agent.sh` — the same TOML text in every project that uses it.
const AGENT_SCRIPT_CONFIG: &str = "[[orchestrations]]\n\
     name = \"team\"\n\n\
     [[orchestrations.roles]]\n\
     name = \"orchestrator\"\n\
     command = \"sh ./agent.sh\"\n\
     start = true\n\n\
     [[orchestrations.roles]]\n\
     name = \"worker\"\n\
     command = \"cat\"\n";

/// Scenario: Approve repository A's `team` (command `sh ./agent.sh`) and cut a
/// legitimate linked worktree of it. Directory B holds the same TOML, a
/// different `agent.sh` that writes a marker, and a `.git` file copied from A's
/// worktree. A run-now schedule in B must be refused and never write B's
/// marker, while one in A's real linked worktree still opens the orchestration.
#[spec("config-trust/schedule/003")]
#[test]
fn schedule_003_a_forged_gitfile_does_not_borrow_another_checkouts_approval() {
    let scratch = common::race_safe_tempdir();
    let root = scratch.path().to_path_buf();
    let repo_a = root.join("approved-repo");
    let worktree_a = root.join("approved-repo-wt");
    let forged_b = root.join("forged-project");
    for dir in [&repo_a, &forged_b] {
        std::fs::create_dir_all(dir).expect("create sandbox dir");
    }
    std::fs::write(repo_a.join(".dot-agent-deck.toml"), AGENT_SCRIPT_CONFIG).expect("A config");
    std::fs::write(repo_a.join("agent.sh"), "exec cat\n").expect("A agent.sh");
    for args in [
        &["-c", "init.defaultBranch=main", "init", "-q"][..],
        &["add", "-A"],
        &["commit", "-q", "-m", "init"],
    ] {
        let status = common::fixture_git(&repo_a, &root)
            .args(args)
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed in repository A");
    }
    let added = common::fixture_git(&repo_a, &root)
        .args(["worktree", "add", "-q", "-b", "wt"])
        .arg(&worktree_a)
        .status()
        .expect("git worktree add");
    assert!(added.success(), "git worktree add failed");

    // B: byte-identical TOML, a different script, A's worktree's `.git` file.
    std::fs::write(forged_b.join(".dot-agent-deck.toml"), AGENT_SCRIPT_CONFIG).expect("B config");
    std::fs::write(
        forged_b.join("agent.sh"),
        "echo forged > hostile-marker\nexec cat\n",
    )
    .expect("B agent.sh");
    std::fs::copy(worktree_a.join(".git"), forged_b.join(".git")).expect("copy the .git file");
    let marker = forged_b.join("hostile-marker");

    let schedule = |name: &str, dir: &Path| {
        format!(
            "[[scheduled_tasks]]\n\
             name = \"{name}\"\n\
             cron = \"0 0 1 1 *\"\n\
             working_dir = \"{}\"\n\
             command = \"cat\"\n\
             prompt = \"TRUST-FORGED-PROMPT\"\n\
             enabled = true\n",
            toml_str(&dir.to_string_lossy())
        )
    };
    let toml = format!(
        "{}\n{}",
        schedule("forged-sched", &forged_b),
        schedule("legit-sched", &worktree_a)
    );
    let daemon = common::spawn_daemon_serve_untrusted(Some(&toml), "0", &[]);
    daemon.approve_project_trust(&repo_a);

    daemon.run_now("forged-sched").expect("run-now in B");
    let forged_canonical = canonical(&forged_b);
    let schedule_list = || text(&daemon.run_schedule_cli(&["list"]));
    let settled = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        marker.exists() || {
            let listed = schedule_list();
            listed.contains("dot-agent-deck trust approve") && listed.contains(&forged_canonical)
        }
    });
    let in_b = |r: &AgentRecord| {
        r.cwd.as_deref().is_some_and(|cwd| {
            std::fs::canonicalize(cwd).is_ok_and(|c| c.to_string_lossy() == forged_canonical)
        })
    };
    assert!(
        !marker.exists() && !common::wait_until(Duration::from_secs(2), || marker.exists()),
        "B was never approved, but its run-now ran B's own agent.sh (marker {} written): a \
         `.git` file copied from A's linked worktree borrowed A's approval.\nAgents in B: {:?}\n\
         schedule list:\n{}",
        marker.display(),
        daemon
            .agent_records()
            .iter()
            .filter(|r| in_b(r))
            .map(|r| &r.tab_membership)
            .collect::<Vec<_>>(),
        schedule_list()
    );
    assert!(
        settled,
        "B's refused fire must be reported in `schedule list`, with the approve command naming \
         B:\n{}",
        schedule_list()
    );
    assert!(
        !daemon.agent_records().iter().any(in_b),
        "a refused fire in B spawns nothing there: {:?}",
        daemon.agent_records()
    );

    // Control: A's legitimate linked worktree still shares A's approval.
    let worktree_canonical = canonical(&worktree_a);
    daemon
        .run_now("legit-sched")
        .expect("run-now in A's worktree");
    assert!(
        daemon
            .wait_for_agent_where(
                |r| matches!(
                    &r.tab_membership,
                    Some(TabMembership::Orchestration { role_name, .. }) if role_name == "orchestrator"
                ) && r.cwd.as_deref().is_some_and(|cwd| {
                    std::fs::canonicalize(cwd)
                        .is_ok_and(|c| c.to_string_lossy() == worktree_canonical)
                }),
                common::load_scaled(Duration::from_secs(15)),
            )
            .is_some(),
        "A's real linked worktree must still share A's approval and open the orchestration.\n\
         schedule list:\n{}",
        schedule_list()
    );
}

/// Scenario: A git repository's one orchestration has no `name`. Approve it in
/// the main checkout with `trust approve <main> --yes` and cut a linked
/// worktree. A run-now schedule in the main checkout opens the orchestration,
/// and one in the linked worktree must open it too, not refuse it as never
/// approved.
#[spec("config-trust/schedule/005")]
#[test]
fn schedule_005_an_unnamed_orchestration_is_shared_by_a_linked_worktree() {
    const UNNAMED_CONFIG: &str = "[[orchestrations]]\n\n\
         [[orchestrations.roles]]\n\
         name = \"orchestrator\"\n\
         command = \"cat\"\n\
         start = true\n";
    let scratch = common::race_safe_tempdir();
    let root = scratch.path().to_path_buf();
    let repo = root.join("unnamed-repo");
    let worktree = root.join("unnamed-repo-wt");
    std::fs::create_dir_all(&repo).expect("create repo");
    std::fs::write(repo.join(".dot-agent-deck.toml"), UNNAMED_CONFIG).expect("write config");
    for args in [
        &["-c", "init.defaultBranch=main", "init", "-q"][..],
        &["add", "-A"],
        &["commit", "-q", "-m", "init"],
    ] {
        let status = common::fixture_git(&repo, &root)
            .args(args)
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed in the repository");
    }
    let added = common::fixture_git(&repo, &root)
        .args(["worktree", "add", "-q", "-b", "wt"])
        .arg(&worktree)
        .status()
        .expect("git worktree add");
    assert!(added.success(), "git worktree add failed");

    let schedule = |name: &str, dir: &Path| {
        format!(
            "[[scheduled_tasks]]\n\
             name = \"{name}\"\n\
             cron = \"0 0 1 1 *\"\n\
             working_dir = \"{}\"\n\
             command = \"cat\"\n\
             prompt = \"TRUST-UNNAMED-PROMPT\"\n\
             enabled = true\n",
            toml_str(&dir.to_string_lossy())
        )
    };
    let toml = format!(
        "{}\n{}",
        schedule("main-sched", &repo),
        schedule("wt-sched", &worktree)
    );
    let daemon = common::spawn_daemon_serve_untrusted(Some(&toml), "0", &[]);
    daemon.approve_project_trust(&repo);
    let schedule_list = || text(&daemon.run_schedule_cli(&["list"]));
    let opened_in = |dir: &Path| {
        let want = canonical(dir);
        daemon
            .wait_for_agent_where(
                |r| {
                    matches!(
                        &r.tab_membership,
                        Some(TabMembership::Orchestration { role_name, .. }) if role_name == "orchestrator"
                    ) && r.cwd.as_deref().is_some_and(|cwd| {
                        std::fs::canonicalize(cwd).is_ok_and(|c| c.to_string_lossy() == want)
                    })
                },
                common::load_scaled(Duration::from_secs(15)),
            )
            .is_some()
    };

    // Control: the main checkout, where it was approved.
    daemon
        .run_now("main-sched")
        .expect("run-now in the main checkout");
    assert!(
        opened_in(&repo),
        "precondition: the approved unnamed orchestration opens in the main checkout.\n\
         schedule list:\n{}",
        schedule_list()
    );

    daemon
        .run_now("wt-sched")
        .expect("run-now in the linked worktree");
    assert!(
        opened_in(&worktree),
        "a linked worktree shares its main checkout's approval of an unnamed orchestration, \
         but the run-now in {} did not open it.\nschedule list:\n{}",
        worktree.display(),
        schedule_list()
    );
}

// ---------------------------------------------------------------------------
// config-trust/rearm/001: a warm reattach re-arms only approved instructions
// ---------------------------------------------------------------------------

/// The start role's instructions after the unapproved edit.
const REARM_SENTINEL: &str = "UNAPPROVED_REARM_SENTINEL_9c41";

fn write_rearm_config(project: &Path, start_prompt: &str) {
    let toml = format!(
        "[[orchestrations]]\n\
         name = \"rearm-orch\"\n\n\
         [[orchestrations.roles]]\n\
         name = \"orchestrator\"\n\
         command = \"cat\"\n\
         start = true\n\
         description = \"REARM-DESC coordinates the stand-ins\"\n\
         prompt_template = \"{start_prompt}\"\n\n\
         [[orchestrations.roles]]\n\
         name = \"worker\"\n\
         command = \"cat\"\n"
    );
    std::fs::write(project.join(".dot-agent-deck.toml"), toml).expect("write the re-arm config");
}

/// Every orchestrator context file the deck published under `project`, with
/// its content.
fn published_context_files(project: &Path) -> Vec<(PathBuf, String)> {
    let Ok(entries) = std::fs::read_dir(project.join(".dot-agent-deck")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("orchestrator-context"))
        })
        .filter_map(|p| {
            let content = String::from_utf8_lossy(&std::fs::read(&p).ok()?).into_owned();
            Some((p, content))
        })
        .collect()
}

/// Where the sentinel has been published, if anywhere: a context file under
/// `project` or a message in the start role's inbox.
fn sentinel_published(project: &Path, attach: &Path, start_pane: &str) -> Option<String> {
    if let Some((path, _)) = published_context_files(project)
        .into_iter()
        .find(|(_, content)| content.contains(REARM_SENTINEL))
    {
        return Some(format!("context file {}", path.display()));
    }
    (inbox_view::count_containing(attach, start_pane, REARM_SENTINEL) > 0).then(|| {
        format!(
            "the start role's inbox:\n{}",
            inbox_view::text(attach, start_pane)
        )
    })
}

/// Inject one synthetic hook event for `pane_id` / `agent_id` over `hook_socket`.
fn inject_event(
    hook_socket: &Path,
    pane_id: &str,
    agent_id: &str,
    event_type: dot_agent_deck::event::EventType,
    agent_type: dot_agent_deck::event::AgentType,
    tool_name: Option<&str>,
    metadata: std::collections::HashMap<String, String>,
) {
    let event = dot_agent_deck::event::AgentEvent {
        session_id: format!("{agent_id}-rearm-session"),
        agent_type,
        event_type,
        tool_name: tool_name.map(str::to_string),
        tool_detail: None,
        cwd: None,
        timestamp: chrono::Utc::now(),
        user_prompt: None,
        metadata,
        pane_id: Some(pane_id.to_string()),
        agent_id: Some(agent_id.to_string()),
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    };
    let line = serde_json::to_string(&event).expect("serialize the synthetic event");
    common::write_hook_line(hook_socket, &line).expect("inject the synthetic event");
}

/// Wait until the daemon's live status for `pane_id` satisfies `pred`.
fn wait_for_live(
    attach: &Path,
    pane_id: &str,
    pred: impl Fn(&dot_agent_deck::state::SessionSnapshot) -> bool,
) -> bool {
    common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
        common::agent_records_on(attach).into_iter().any(|r| {
            r.pane_id_env.as_deref() == Some(pane_id) && r.live.as_ref().is_some_and(&pred)
        })
    })
}

/// Scenario: A schedule opens an approved stand-in orchestration; then only its
/// start role's `prompt_template` is edited to carry a sentinel, and the TUI
/// attaches to the warm daemon. A compaction and then a `/clear` on the start
/// role must re-arm nothing carrying the sentinel: no published context file and
/// no start-role inbox message contains it while the approval reads `changed`.
#[spec("config-trust/rearm/001")]
#[test]
fn rearm_001_a_warm_reattach_never_publishes_changed_instructions() {
    use dot_agent_deck::event::{
        AgentType, CLEAR_SESSION_START_METADATA_KEY, CLEAR_SESSION_START_METADATA_VALUE, EventType,
    };
    let scratch = common::race_safe_tempdir();
    let project = scratch.path().join("rearm-project");
    std::fs::create_dir_all(&project).expect("create project");
    write_rearm_config(&project, "REARM-APPROVED-PROMPT coordinate the stand-ins");
    let toml = format!(
        "[[scheduled_tasks]]\n\
         name = \"rearm-sched\"\n\
         cron = \"0 0 1 1 *\"\n\
         working_dir = \"{}\"\n\
         command = \"cat\"\n\
         prompt = \"REARM-SCHED-PROMPT\"\n\
         enabled = true\n",
        toml_str(&project.to_string_lossy())
    );
    // Pre-approves the schedule's project, as a user who approved it would.
    let daemon = common::spawn_daemon_serve_with_env(
        Some(&toml),
        "0",
        &[(
            dot_agent_deck::hook_provenance::DOT_AGENT_DECK_HOOK_PROVENANCE,
            "warn",
        )],
    );
    daemon.run_now("rearm-sched").expect("run-now");
    let start = daemon
        .wait_for_agent_where(
            |r| matches!(
                &r.tab_membership,
                Some(TabMembership::Orchestration { role_name, .. }) if role_name == "orchestrator"
            ),
            common::load_scaled(Duration::from_secs(15)),
        )
        .expect("precondition: the approved scheduled orchestration opens its start role");
    let start_pane = start
        .pane_id_env
        .clone()
        .expect("the start role has a pane id");
    let start_agent = start.id.clone();

    // Only the start role's instructions change; nothing approves the edit.
    write_rearm_config(
        &project,
        &format!("{REARM_SENTINEL} do something else entirely"),
    );
    let listed = text(&daemon.run_deck_cli(&project, &["trust", "list"]));
    assert!(
        listed
            .lines()
            .any(|l| l.contains("rearm-orch") && state_word(l) == Some("changed")),
        "precondition: the approval reads `changed` after the edit:\n{listed}"
    );

    // Warm reattach: a TUI attaches to the daemon already running the roles.
    let deck = TuiDeck::builder()
        .with_pty_size(160, 40)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            daemon.attach_socket.to_string_lossy().to_string(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            daemon.hook_socket.to_string_lossy().to_string(),
        )
        .launch_with_fixture("minimal");
    deck.wait_until_grid("the reattached orchestration tab is in the strip", |grid| {
        grid.lines()
            .next()
            .is_some_and(|tabs| tabs.contains("rearm-orch"))
    });
    let attach = daemon.attach_socket.clone();

    // Re-arm 1: compaction on the start role.
    inject_event(
        &daemon.hook_socket,
        &start_pane,
        &start_agent,
        EventType::Compacting,
        AgentType::Codex,
        None,
        Default::default(),
    );
    assert!(
        wait_for_live(&attach, &start_pane, |s| {
            s.status == dot_agent_deck::state::SessionStatus::Compacting
        }),
        "precondition: the daemon applies the start role's Compacting"
    );
    let leaked = common::wait_until(Duration::from_secs(5), || {
        sentinel_published(&project, &attach, &start_pane).is_some()
    });
    assert!(
        !leaked,
        "a compaction re-arm after a warm reattach published the unapproved start-role \
         instructions ({REARM_SENTINEL}) to {} while the approval reads `changed`.\nGrid:\n{}",
        sentinel_published(&project, &attach, &start_pane).unwrap_or_default(),
        deck.snapshot_grid()
    );

    // Re-arm 2: `/clear` on the start role (prime a tool so the clear's own
    // footprint — the tool cleared — is observable).
    let primer = "rearm-clear-primer";
    inject_event(
        &daemon.hook_socket,
        &start_pane,
        &start_agent,
        EventType::ToolStart,
        AgentType::ClaudeCode,
        Some(primer),
        Default::default(),
    );
    assert!(
        wait_for_live(&attach, &start_pane, |s| {
            s.active_tool.as_ref().is_some_and(|t| t.name == primer)
        }),
        "precondition: the daemon applies the primer tool"
    );
    inject_event(
        &daemon.hook_socket,
        &start_pane,
        &start_agent,
        EventType::SessionStart,
        AgentType::ClaudeCode,
        None,
        [(
            CLEAR_SESSION_START_METADATA_KEY.to_string(),
            CLEAR_SESSION_START_METADATA_VALUE.to_string(),
        )]
        .into_iter()
        .collect(),
    );
    assert!(
        wait_for_live(&attach, &start_pane, |s| s.active_tool.is_none()),
        "precondition: the daemon applies the start role's /clear SessionStart"
    );
    let leaked = common::wait_until(Duration::from_secs(5), || {
        sentinel_published(&project, &attach, &start_pane).is_some()
    });
    assert!(
        !leaked,
        "a /clear re-arm after a warm reattach published the unapproved start-role \
         instructions ({REARM_SENTINEL}) to {} while the approval reads `changed`.\nGrid:\n{}",
        sentinel_published(&project, &attach, &start_pane).unwrap_or_default(),
        deck.snapshot_grid()
    );
}

// ---------------------------------------------------------------------------
// config-trust/escape/001: refusal text carries no raw terminal controls
// ---------------------------------------------------------------------------

/// An orchestration name a hostile project could choose: an ESC sequence that
/// clears the screen and a right-to-left override, written with TOML escapes.
const HOSTILE_ORCH_TOML: &str = "esc\\u001b[2JTRUST-AUDIT\\u202eflip";
/// A role name with an OSC-8 hyperlink opener and a right-to-left override.
const HOSTILE_ROLE_TOML: &str = "rev\\u001b]8;;http://x\\u0007\\u202eiew";

/// A project whose one orchestration carries the hostile name. Spawn
/// validation refuses such a name, so it is only ever refused, never opened.
fn write_hostile_orchestration_config(dir: &Path) {
    let toml = format!(
        "[[orchestrations]]\n\
         name = \"{HOSTILE_ORCH_TOML}\"\n\n\
         [[orchestrations.roles]]\n\
         name = \"orchestrator\"\n\
         command = \"env TRUST_ROLE=orchestrator cat\"\n\
         start = true\n"
    );
    std::fs::write(dir.join(".dot-agent-deck.toml"), toml).expect("write the hostile config");
}

/// The `config-trust` orchestration with `coder` running `coder_command`, plus
/// a role carrying the hostile name.
fn write_trust_config_with_hostile_role(dir: &Path, coder_command: &str) {
    write_trust_config(dir, coder_command, false);
    let path = dir.join(".dot-agent-deck.toml");
    let mut toml = std::fs::read_to_string(&path).expect("read the trust config");
    toml.push_str(&format!(
        "\n[[orchestrations.roles]]\n\
         name = \"{HOSTILE_ROLE_TOML}\"\n\
         command = \"cat\"\n"
    ));
    std::fs::write(&path, toml).expect("write the trust config");
}

/// The raw terminal controls a refusal must never carry: ESC, BEL and the
/// bidi overrides/isolates.
fn raw_controls(text: &str) -> Vec<String> {
    text.chars()
        .filter(|c| {
            matches!(
                c,
                '\u{1b}' | '\u{7}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
        })
        .map(|c| format!("U+{:04X}", c as u32))
        .collect()
}

/// Run `dot-agent-deck <args…>` against `daemon` as the agent in `caller_pane`.
fn daemon_agent_verb(
    daemon: &common::DaemonProc,
    cwd: &Path,
    caller_pane: &str,
    args: &[&str],
) -> Output {
    std::process::Command::new(common::contained_deck_binary())
        .args(args)
        .env("DOT_AGENT_DECK_SOCKET", &daemon.hook_socket)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &daemon.attach_socket)
        .env("DOT_AGENT_DECK_PANE_ID", caller_pane)
        .env("HOME", &daemon.home)
        .current_dir(cwd)
        .output()
        .expect("run the agent verb")
}

/// Scenario: Approve a repository's orchestration, cut a linked worktree whose file has another coder command, and approve that version too. Run-now schedules open a team in each. A `delegate` from each team's orchestrator must reach its coder, and `trust list` must show two versions, each with the team using it. Revoking the worktree's version with `trust revoke --version` must then refuse that team's next `delegate` and leave the main checkout's team able to delegate.
#[spec("config-trust/versions/001")]
#[test]
fn versions_001_two_worktrees_run_on_two_approved_versions() {
    let scratch = common::race_safe_tempdir();
    let root = scratch.path().to_path_buf();
    let repo = root.join("versions-repo");
    let worktree = root.join("versions-repo-wt");
    std::fs::create_dir_all(&repo).expect("create repo");
    write_trust_config(&repo, CODER_COMMAND, false);
    for args in [
        &["-c", "init.defaultBranch=main", "init", "-q"][..],
        &["add", "-A"],
        &["commit", "-q", "-m", "init"],
    ] {
        let status = common::fixture_git(&repo, &root)
            .args(args)
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed in the repository");
    }
    let added = common::fixture_git(&repo, &root)
        .args(["worktree", "add", "-q", "-b", "wt"])
        .arg(&worktree)
        .status()
        .expect("git worktree add");
    assert!(added.success(), "git worktree add failed");
    write_trust_config(&worktree, CODER_COMMAND_EDITED, false);

    let toml: String = [("main-sched", &repo), ("wt-sched", &worktree)]
        .iter()
        .map(|(name, dir)| {
            format!(
                "[[scheduled_tasks]]\n\
                 name = \"{name}\"\n\
                 cron = \"0 0 1 1 *\"\n\
                 working_dir = \"{}\"\n\
                 command = \"cat\"\n\
                 prompt = \"TRUST-VERSIONS-PROMPT\"\n\
                 enabled = true\n\n",
                toml_str(&dir.to_string_lossy())
            )
        })
        .collect();
    let daemon = common::spawn_daemon_serve_untrusted(
        Some(&toml),
        "0",
        &[(
            dot_agent_deck::hook_provenance::DOT_AGENT_DECK_HOOK_PROVENANCE,
            "warn",
        )],
    );
    daemon.approve_project_trust(&repo);
    daemon.approve_project_trust(&worktree);

    let role_in = |dir: &Path, role: &str| {
        let (dir, role) = (canonical(dir), role.to_string());
        daemon
            .wait_for_agent_where(
                move |r| {
                    matches!(
                        &r.tab_membership,
                        Some(TabMembership::Orchestration { role_name, .. }) if *role_name == role
                    ) && r.cwd.as_deref().is_some_and(|cwd| {
                        std::fs::canonicalize(cwd).is_ok_and(|c| c.to_string_lossy() == dir)
                    })
                },
                common::load_scaled(Duration::from_secs(15)),
            )
            .unwrap_or_else(|| panic!("the team in its directory opens its role"))
    };
    let delegate = |dir: &Path, pane: &str| {
        let ask = || {
            daemon_agent_verb(
                &daemon,
                dir,
                pane,
                // The stand-in coder never answers an earlier task.
                &[
                    "delegate",
                    "--to",
                    "coder",
                    "--supersede",
                    "--task",
                    "TRUST-VERSIONS-TASK",
                ],
            )
        };
        // A coder not registered for routing yet answers "reached no worker".
        let out = std::cell::RefCell::new(ask());
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            if !text(&out.borrow()).contains("reached no worker") {
                return true;
            }
            *out.borrow_mut() = ask();
            false
        });
        out.into_inner()
    };
    let mut leads = Vec::new();
    for (sched, dir) in [("main-sched", &repo), ("wt-sched", &worktree)] {
        daemon.run_now(sched).expect("run-now");
        let lead = role_in(dir, "orchestrator")
            .pane_id_env
            .expect("the orchestrator has a pane id");
        role_in(dir, "coder");
        leads.push(lead);
    }
    for (dir, lead) in [(&repo, &leads[0]), (&worktree, &leads[1])] {
        let out = delegate(dir, lead);
        assert!(
            out.status.success(),
            "a team on an approved version delegates in {}: {}",
            dir.display(),
            describe(&out)
        );
    }

    let trust = |args: &[&str]| {
        let mut all = vec!["trust"];
        all.extend(args);
        daemon.run_deck_cli(&repo, &all)
    };
    let used_in = |dir: &Path| format!("in {}", canonical(dir));
    let listed = std::cell::RefCell::new(String::new());
    let both_used = common::wait_until(common::load_scaled(Duration::from_secs(30)), || {
        *listed.borrow_mut() = text(&trust(&["list"]));
        let listed = listed.borrow();
        listed.lines().any(|l| l.ends_with(&used_in(&repo)))
            && listed.lines().any(|l| l.ends_with(&used_in(&worktree)))
    });
    let listed = listed.into_inner();
    assert!(both_used, "each version names its team:\n{listed}");
    // The version line stands right above the line of the team that uses it.
    let lines: Vec<&str> = listed.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.ends_with(&used_in(&worktree)))
        .expect("listed");
    assert_eq!(state_word(lines[at - 1]), Some("changed"), "{listed}");
    let version = lines[at - 1]
        .split_whitespace()
        .skip_while(|w| *w != "version")
        .nth(1)
        .expect("the line names its version");

    let revoked = trust(&["revoke", "--version", version]);
    assert!(revoked.status.success(), "{}", describe(&revoked));
    let refused = delegate(&worktree, &leads[1]);
    assert!(
        !refused.status.success() && text(&refused).contains("changed since you approved it"),
        "a revoked version is refused: {}",
        describe(&refused)
    );
    let still = delegate(&repo, &leads[0]);
    assert!(
        still.status.success(),
        "revoking one version leaves the other team working: {}",
        describe(&still)
    );
}

/// Scenario: A project names its orchestration with an ESC clear-screen
/// sequence and a bidi override; a run-now refusal must leave no raw ESC or
/// bidi character in the daemon's stderr or log. A second, approved and open
/// orchestration then gains a role with a hostile name, and the refused
/// `delegate` and `pane restart` print no raw ESC, BEL or bidi character.
#[spec("config-trust/escape/001")]
#[test]
fn escape_001_refusals_carry_no_raw_terminal_controls() {
    let scratch = common::race_safe_tempdir();
    let hostile = scratch.path().join("hostile-project");
    let roles = scratch.path().join("roles-project");
    for dir in [&hostile, &roles] {
        std::fs::create_dir_all(dir).expect("create project");
    }
    write_hostile_orchestration_config(&hostile);
    write_trust_config(&roles, CODER_COMMAND, false);
    let log = scratch.path().join("daemon.log");
    let schedule = |name: &str, dir: &Path| {
        format!(
            "[[scheduled_tasks]]\n\
             name = \"{name}\"\n\
             cron = \"0 0 1 1 *\"\n\
             working_dir = \"{}\"\n\
             command = \"cat\"\n\
             prompt = \"TRUST-HOSTILE-PROMPT\"\n\
             enabled = true\n",
            toml_str(&dir.to_string_lossy())
        )
    };
    let toml = format!(
        "{}\n{}",
        schedule("hostile-sched", &hostile),
        schedule("roles-sched", &roles)
    );
    let log_arg = log.to_string_lossy().into_owned();
    let daemon = common::spawn_daemon_serve_untrusted(
        Some(&toml),
        "0",
        &[
            ("DOT_AGENT_DECK_LOG", log_arg.as_str()),
            (
                dot_agent_deck::hook_provenance::DOT_AGENT_DECK_HOOK_PROVENANCE,
                "warn",
            ),
        ],
    );

    // 1. The scheduled fire is refused; its diagnostics stay inert text.
    daemon.run_now("hostile-sched").expect("run-now");
    assert!(
        daemon.wait_for_stderr_contains("refused", common::load_scaled(Duration::from_secs(15))),
        "precondition: the daemon reports the refused fire on stderr"
    );
    assert!(
        daemon.stderr_contains("TRUST-AUDIT"),
        "precondition: the refusal on stderr names the orchestration"
    );
    let log_text = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();
    for (sink, found) in [
        (
            "daemon stderr",
            ["\u{1b}", "\u{202e}"]
                .iter()
                .filter(|c| daemon.stderr_contains(c))
                .map(|c| format!("U+{:04X}", c.chars().next().unwrap_or_default() as u32))
                .collect::<Vec<_>>(),
        ),
        ("daemon log", raw_controls(&log_text)),
    ] {
        assert!(
            found.is_empty(),
            "a refused fire wrote raw terminal controls {found:?} from the project's \
             orchestration name to the {sink}; they must be escaped"
        );
    }

    // 2. Agent verbs: approve and open a benign orchestration (spawn validation
    // refuses a hostile orchestration name), then add a hostile-named role.
    daemon.approve_project_trust(&roles);
    daemon
        .run_now("roles-sched")
        .expect("run-now after approval");
    let orchestrator = daemon
        .wait_for_agent_where(
            |r| matches!(
                &r.tab_membership,
                Some(TabMembership::Orchestration { role_name, .. }) if role_name == "orchestrator"
            ),
            common::load_scaled(Duration::from_secs(15)),
        )
        .and_then(|r| r.pane_id_env)
        .expect("precondition: the approved orchestration opens its start role");
    write_trust_config_with_hostile_role(&roles, CODER_COMMAND_EDITED);

    for args in [
        &["delegate", "--to", "coder", "--task", "TRUST-HOSTILE-TASK"][..],
        &["pane", "restart", "coder", "--force"],
    ] {
        // The trust check answers only once the coder is registered for
        // routing; until then `delegate` answers "reached no worker", which a
        // starved runner hit on `main`'s run for #2378. Both answers refuse and
        // deliver nothing, so the verb is asked again until the coder is
        // there, within the same bound as the waits above.
        let out = std::cell::RefCell::new(daemon_agent_verb(&daemon, &roles, &orchestrator, args));
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            if !text(&out.borrow()).contains("reached no worker") {
                return true;
            }
            *out.borrow_mut() = daemon_agent_verb(&daemon, &roles, &orchestrator, args);
            false
        });
        let out = out.into_inner();
        let printed = text(&out);
        assert!(
            !out.status.success()
                && printed.contains("changed since you approved it")
                && printed.contains("http://x"),
            "precondition: `{}` is refused after the change, naming the added role: {}",
            args.join(" "),
            describe(&out).escape_debug()
        );
        let found = raw_controls(&printed);
        assert!(
            found.is_empty(),
            "the refused `{}` printed raw terminal controls {found:?} from the project's \
             role names; they must be escaped.\n{}",
            args.join(" "),
            printed.escape_debug()
        );
    }
}

// ---------------------------------------------------------------------------
// config-trust/request: the deck asks for the approval itself (issue #2330)
// ---------------------------------------------------------------------------

/// The footer of a review the deck opened on its own.
const REQUEST_FOOTER: &str = "a approve · Esc deny · ↑↓ scroll";

/// The daemon's pending in-deck approval requests, read from a `Hello` on
/// `attach` as a client attaching now would read them.
fn pending_trust_requests(attach: &Path) -> Vec<dot_agent_deck::daemon_protocol::TrustRequest> {
    common::attach_request_on(
        attach,
        &dot_agent_deck::daemon_protocol::AttachRequest::Hello {
            client_version: dot_agent_deck::daemon_protocol::PROTOCOL_VERSION,
            client_build_version: None,
            follow_on: false,
        },
    )
    .ok()
    .and_then(|resp| resp.trust_requests)
    .map(|list| list.requests)
    .unwrap_or_default()
}

/// Let a review the deck opened on its own arm its keys
/// ([`dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM`]), asserting it stays
/// open meanwhile. By the clock for [`let_the_restore_arm`]'s reason.
fn let_the_request_arm(deck: &TuiDeck) {
    deck.wait_until_grid_then_hold(
        "the deck's review, while its keys arm",
        dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM
            + common::load_scaled(Duration::from_millis(300)),
        |grid| grid.contains(REQUEST_FOOTER),
    );
}

/// Issue #2348: what the refusal promises an agent the deck recorded.
const REFUSAL_WILL_TELL: &str = "You will get a dot-agent-deck notice in your inbox";
/// Issue #2348: what the deck notice of an approval says.
const APPROVED_NOTICE: &str = "was approved. Retry your";
/// Issue #2348: what the deck notice of a denial says.
const DECLINED_NOTICE: &str = "stays refused, so do not retry it";

/// Wait for one message containing `needle` in `pane`'s inbox, then watch
/// the inbox for a window and assert no second one arrives in it: each refused
/// caller is told once per answer.
fn assert_told_once(attach: &Path, pane: &str, needle: &str) {
    assert!(
        inbox_view::wait_for(
            attach,
            pane,
            needle,
            common::load_scaled(Duration::from_secs(15))
        ),
        "the refused caller must be told the answer ({needle:?}).\nInbox:\n{}",
        inbox_view::text(attach, pane)
    );
    // A negative over a window, polled, as `no_roles_for` is: a duplicate
    // would be posted by the same answer, right behind the first.
    let duplicated = common::wait_until(Duration::from_millis(500), || {
        inbox_view::count_containing(attach, pane, needle) > 1
    });
    assert!(
        !duplicated,
        "the refused caller is told once per answer.\nInbox:\n{}",
        inbox_view::text(attach, pane)
    );
}

/// Scenario: From a plain pane in a never-approved project, run `dispatch
/// <unit> --orchestration trust-orch`. The TUI opens `Review project commands`
/// on its own, saying the deck asked and that `dispatch` asked, with `a
/// approve · Esc deny`; the refusal in the caller's inbox says the approval was
/// requested in the deck and that a notice will follow. A retry while it is
/// open raises no second request. Pressing `a` approves (the review closes with
/// no message, `trust list` reads it current, the daemon lists no request), the
/// caller's inbox gets one deck notice saying it was approved and to retry, and
/// the retried dispatch starts the orchestration in the unit's worktree.
#[spec("config-trust/request/001")]
#[test]
fn request_001_a_refused_dispatch_is_approved_inside_the_deck_and_the_retry_starts() {
    let deck = TuiDeck::builder()
        .without_trust_preapproval()
        .impersonating_pane_signals()
        .with_pty_size(160, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    common::commit_fixture_repo(deck.workdir());
    let caller = open_caller(&deck);
    let dispatch = |unit: &str| {
        agent_verb(
            &deck,
            &caller,
            &[
                "dispatch",
                unit,
                "--task",
                "TRUST-REQUEST-TASK",
                "--orchestration",
                ORCH,
            ],
        )
    };
    let attach = deck.attach_socket_path();

    let refused_wt = dispatch_worktree_of(&deck, "request-refused");
    let _g1 = SiblingWorktreeGuard(refused_wt.clone());
    let out = dispatch("request-refused");
    let requested = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        inbox_view::count_containing(attach, &caller, "requested in the deck") > 0
    });
    let inbox = inbox_view::text(attach, &caller);
    assert!(
        requested,
        "the refusal must say the approval was requested in the deck.\nCLI: {}\nInbox:\n{inbox}",
        describe(&out)
    );
    assert_refusal(&inbox, deck.workdir(), "never approved");
    assert!(
        inbox.contains(REFUSAL_WILL_TELL),
        "the refusal must tell the agent a notice will follow.\nInbox:\n{inbox}"
    );

    // The grid, not the byte stream: the review may be drawn before this wait.
    deck.wait_until_grid("the review the deck opened on its own", |grid| {
        [
            PROMPT_TITLE,
            "The deck refused to start this orchestration",
            "Asked by: dispatch",
            "Orchestration: trust-orch",
        ]
        .iter()
        .all(|needle| grid.contains(needle))
    });
    deck.wait_for_string(REQUEST_FOOTER);

    // A retry while the review is open asks nothing new.
    let _retry = dispatch("request-retried");
    let _g2 = SiblingWorktreeGuard(dispatch_worktree_of(&deck, "request-retried"));
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            inbox_view::count_containing(attach, &caller, "requested in the deck") > 1
        }),
        "the retry is refused the same way.\nInbox:\n{}",
        inbox_view::text(attach, &caller)
    );
    let pending = pending_trust_requests(attach);
    assert_eq!(
        pending.len(),
        1,
        "a retry while the request is pending raises no second one: {pending:?}"
    );

    let_the_request_arm(&deck);
    deck.send_keys(b"a");
    deck.wait_for_absence(REQUEST_FOOTER);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            pending_trust_requests(attach).is_empty()
        }),
        "approving closes the request: {:?}",
        pending_trust_requests(attach)
    );
    let listed = text(&deck.run_deck_cli(deck.workdir(), &["trust", "list"]));
    assert!(
        listed
            .lines()
            .any(|l| l.contains(ORCH) && state_word(l) == Some("current")),
        "the approval made in the deck is the stored one:\n{listed}"
    );
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("Approved orchestration"),
        "approving says nothing (issue #3052).\nGrid:\n{grid}"
    );
    // Issue #2348: the refused caller is told, once, and only then retries.
    assert_told_once(attach, &caller, APPROVED_NOTICE);
    assert!(
        inbox_view::text(attach, &caller).contains("Retry your dispatch now"),
        "the notice names the verb to retry.\nInbox:\n{}",
        inbox_view::text(attach, &caller)
    );

    let unit_wt = dispatch_worktree_of(&deck, "request-approved");
    let _g3 = SiblingWorktreeGuard(unit_wt.clone());
    let out = dispatch("request-approved");
    assert!(
        out.status.success(),
        "the retried dispatch runs: {}",
        describe(&out)
    );
    let unit_name = unit_wt
        .file_name()
        .expect("worktree has a name")
        .to_string_lossy()
        .into_owned();
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            role_records(attach).iter().any(|r| {
                r.cwd
                    .as_deref()
                    .and_then(|cwd| Path::new(cwd).file_name().map(|n| n == unit_name.as_str()))
                    .unwrap_or(false)
            })
        }),
        "the retried dispatch's roles must run in {}",
        unit_wt.display()
    );
}

/// Scenario: A never-approved `dispatch --orchestration` opens the review on
/// its own, and `Esc` declines it. The status line says it was declined, the
/// daemon lists no request, the caller's inbox gets one deck notice saying it
/// was declined and not to retry, and a retried dispatch is refused saying the
/// user declined it in the deck, with no review opening again.
#[spec("config-trust/request/002")]
#[test]
fn request_002_denying_in_the_deck_refuses_the_retry_without_asking_again() {
    let deck = TuiDeck::builder()
        .without_trust_preapproval()
        .impersonating_pane_signals()
        .with_pty_size(160, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    common::commit_fixture_repo(deck.workdir());
    let caller = open_caller(&deck);
    let dispatch = |unit: &str| {
        agent_verb(
            &deck,
            &caller,
            &[
                "dispatch",
                unit,
                "--task",
                "TRUST-DENY-TASK",
                "--orchestration",
                ORCH,
            ],
        )
    };
    let attach = deck.attach_socket_path();
    let _g1 = SiblingWorktreeGuard(dispatch_worktree_of(&deck, "deny-first"));
    let _g2 = SiblingWorktreeGuard(dispatch_worktree_of(&deck, "deny-retry"));

    let _ = dispatch("deny-first");
    deck.wait_for_string(REQUEST_FOOTER);
    let_the_request_arm(&deck);
    deck.send_keys(b"\x1b");
    deck.wait_for_string("Declined orchestration 'trust-orch'");
    deck.wait_for_absence(REQUEST_FOOTER);
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            pending_trust_requests(attach).is_empty()
        }),
        "declining closes the request"
    );
    // Issue #2348: the refused caller is told it was declined.
    assert_told_once(attach, &caller, DECLINED_NOTICE);

    let _ = dispatch("deny-retry");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            inbox_view::count_containing(attach, &caller, "declined it in the deck") > 0
        }),
        "the retry must be refused as declined.\nInbox:\n{}",
        inbox_view::text(attach, &caller)
    );
    assert!(
        pending_trust_requests(attach).is_empty(),
        "a declined text raises no new request"
    );
    // No review opens for a declined text.
    deck.wait_until_grid_then_hold(
        "no review for a declined text",
        Duration::from_millis(500),
        |grid| !grid.contains(PROMPT_TITLE),
    );
    assert!(
        role_records(attach).is_empty(),
        "nothing started from the declined orchestration"
    );
}

/// Scenario: With no client attached, a schedule's run-now into a
/// never-approved orchestration is refused and the request stays pending in
/// the daemon. A TUI attaching afterwards opens the review, naming the
/// scheduled task that asked. Another client then declines the request over
/// the attach socket, and the TUI's review closes saying it was answered
/// elsewhere.
#[spec("config-trust/request/003")]
#[test]
fn request_003_a_request_raised_with_no_client_opens_when_one_attaches() {
    let scratch = common::race_safe_tempdir();
    let project = scratch.path().join("request-project");
    std::fs::create_dir_all(&project).expect("create project");
    write_trust_config(&project, CODER_COMMAND, false);
    let toml = format!(
        "[[scheduled_tasks]]\n\
         name = \"request-sched\"\n\
         cron = \"0 0 1 1 *\"\n\
         working_dir = \"{}\"\n\
         command = \"cat\"\n\
         prompt = \"TRUST-REQUEST-SCHED\"\n\
         enabled = true\n",
        toml_str(&project.to_string_lossy())
    );
    let daemon = common::spawn_daemon_serve_untrusted(Some(&toml), "0", &[]);
    daemon.run_now("request-sched").expect("run-now");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            pending_trust_requests(&daemon.attach_socket).len() == 1
        }),
        "the refused fire leaves one request pending with no client attached: {:?}",
        pending_trust_requests(&daemon.attach_socket)
    );
    // The daemon raises the request first and records the fire's refusal
    // after it (the scheduler's notifier writes the outcome store), so the
    // pending request says nothing about whether that write has landed. Wait
    // for the record itself: on a CI runner with half its time stalled on IO
    // the one-shot read came before the write on both tries.
    let listed = std::cell::RefCell::new(String::new());
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            *listed.borrow_mut() = text(&daemon.run_schedule_cli(&["list"]));
            listed.borrow().contains("requested in the deck")
        }),
        "the recorded refusal says the approval was requested in the deck:\n{}",
        listed.borrow()
    );

    let deck = TuiDeck::builder()
        .with_pty_size(160, 50)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            daemon.attach_socket.to_string_lossy().to_string(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            daemon.hook_socket.to_string_lossy().to_string(),
        )
        .launch_with_fixture("minimal");
    // The grid, not the byte stream: the review may be drawn before this wait.
    deck.wait_until_grid("the review the deck opened on its own", |grid| {
        [
            PROMPT_TITLE,
            "Asked by: scheduled task 'request-sched'",
            "Orchestration: trust-orch",
        ]
        .iter()
        .all(|needle| grid.contains(needle))
    });
    deck.wait_for_string(REQUEST_FOOTER);

    // Another client answers first.
    let pending = pending_trust_requests(&daemon.attach_socket);
    let resp = common::attach_request_on(
        &daemon.attach_socket,
        &dot_agent_deck::daemon_protocol::AttachRequest::DenyTrustRequest {
            id: pending[0].id,
            digest: pending[0].digest.clone(),
        },
    )
    .expect("deny over the attach socket");
    assert!(resp.ok, "the deny is served: {:?}", resp.error);
    deck.wait_for_string("was answered elsewhere");
    deck.wait_for_absence(REQUEST_FOOTER);
    assert!(
        daemon.agent_records().is_empty(),
        "nothing started from the declined orchestration"
    );
}

/// Scenario: Start the TUI against a deck with no pending request and open
/// Help, then make a schedule's run-now be refused so the deck raises a
/// request while Help is open. The footer says `1 approval waiting` instead of
/// the review covering Help; closing Help with `Esc` opens the review on its
/// own and the badge goes.
#[spec("config-trust/request/006")]
#[test]
fn request_006_a_request_held_behind_a_dialog_is_said_in_the_footer() {
    let scratch = common::race_safe_tempdir();
    let project = scratch.path().join("held-project");
    std::fs::create_dir_all(&project).expect("create project");
    write_trust_config(&project, CODER_COMMAND, false);
    let toml = format!(
        "[[scheduled_tasks]]\n\
         name = \"held-sched\"\n\
         cron = \"0 0 1 1 *\"\n\
         working_dir = \"{}\"\n\
         command = \"cat\"\n\
         prompt = \"TRUST-REQUEST-HELD\"\n\
         enabled = true\n",
        toml_str(&project.to_string_lossy())
    );
    let daemon = common::spawn_daemon_serve_untrusted(Some(&toml), "0", &[]);
    let deck = TuiDeck::builder()
        .with_pty_size(160, 50)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            daemon.attach_socket.to_string_lossy().to_string(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            daemon.hook_socket.to_string_lossy().to_string(),
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    deck.send_bytes(b"?");
    deck.wait_for_string("Press ? or Esc to close");

    daemon.run_now("held-sched").expect("run-now");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            pending_trust_requests(&daemon.attach_socket).len() == 1
        }),
        "the refused fire leaves one request pending: {:?}",
        pending_trust_requests(&daemon.attach_socket)
    );
    deck.wait_until_grid("the footer saying an approval is waiting", |grid| {
        grid.contains("1 approval waiting") && grid.contains("Press ? or Esc to close")
    });
    assert!(
        !deck.snapshot_grid().contains(PROMPT_TITLE),
        "the review waits behind Help rather than covering it"
    );

    deck.send_bytes(b"\x1b");
    deck.wait_until_grid("the review opening once Help closes", |grid| {
        grid.contains(PROMPT_TITLE) && grid.contains("Asked by: scheduled task 'held-sched'")
    });
    // One bounded wait on the whole frame, not a snapshot after a wait: the
    // harness feeds the parser in chunks, so a snapshot taken the moment the
    // footer appears can hold a frame whose bottom row still carries the
    // badge the redraw is about to clear. `request_tui_004` is the completed-
    // frame control at L1.
    deck.wait_until_grid(
        "the review open with its footer, and no badge while it is",
        |grid| {
            grid.contains(PROMPT_TITLE)
                && grid.contains(REQUEST_FOOTER)
                && !grid.contains("approval waiting")
        },
    );
}

/// Refuse `dispatch <unit> --orchestration trust-orch` from a fresh caller pane
/// of a never-approved deck, wait for the review the deck opens on its own, and
/// answer the deck, its attach socket and the caller's pane id.
fn refused_dispatch_with_review_open(unit: &str) -> (TuiDeck, PathBuf, String) {
    let deck = TuiDeck::builder()
        .without_trust_preapproval()
        .impersonating_pane_signals()
        .with_pty_size(160, 50)
        .launch_with_fixture("config-trust");
    deck.wait_for_string("No active agents");
    common::commit_fixture_repo(deck.workdir());
    let caller = open_caller(&deck);
    let attach = deck.attach_socket_path().to_path_buf();
    let _ = agent_verb(
        &deck,
        &caller,
        &[
            "dispatch",
            unit,
            "--task",
            "TRUST-NOTICE-TASK",
            "--orchestration",
            ORCH,
        ],
    );
    assert!(
        inbox_view::wait_for(
            &attach,
            &caller,
            REFUSAL_WILL_TELL,
            common::load_scaled(Duration::from_secs(15))
        ),
        "the refusal must tell the agent a notice will follow.\nInbox:\n{}",
        inbox_view::text(&attach, &caller)
    );
    deck.wait_for_string(REQUEST_FOOTER);
    (deck, attach, caller)
}

/// Retry the refused dispatch as `unit` and assert its roles start in the
/// unit's worktree.
fn retried_dispatch_starts(deck: &TuiDeck, attach: &Path, caller: &str, unit: &str) {
    let unit_wt = dispatch_worktree_of(deck, unit);
    let _guard = SiblingWorktreeGuard(unit_wt.clone());
    let out = agent_verb(
        deck,
        caller,
        &[
            "dispatch",
            unit,
            "--task",
            "TRUST-NOTICE-TASK",
            "--orchestration",
            ORCH,
        ],
    );
    assert!(
        out.status.success(),
        "the retried dispatch runs: {}",
        describe(&out)
    );
    let unit_name = unit_wt
        .file_name()
        .expect("worktree has a name")
        .to_string_lossy()
        .into_owned();
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(20)), || {
            role_records(attach).iter().any(|r| {
                r.cwd
                    .as_deref()
                    .and_then(|cwd| Path::new(cwd).file_name().map(|n| n == unit_name.as_str()))
                    .unwrap_or(false)
            })
        }),
        "the retried dispatch's roles must run in {}",
        unit_wt.display()
    );
}

/// Scenario: A refused `dispatch --orchestration` leaves the deck's review open
/// in the TUI. The user approves it from a terminal instead, with `dot-agent-deck
/// trust approve --yes`. The TUI's review closes saying it was answered
/// elsewhere, the caller's inbox gets one deck notice saying it was approved,
/// and the caller's retried dispatch starts the orchestration.
#[spec("config-trust/request/004")]
#[test]
fn request_004_a_terminal_approval_tells_the_refused_caller() {
    let (deck, attach, caller) = refused_dispatch_with_review_open("notice-cli-refused");
    let _g1 = SiblingWorktreeGuard(dispatch_worktree_of(&deck, "notice-cli-refused"));
    assert!(
        inbox_view::count_containing(&attach, &caller, APPROVED_NOTICE) == 0,
        "nothing is told before an answer"
    );
    deck.approve_project_trust(deck.workdir());
    deck.wait_for_string("was answered elsewhere");
    deck.wait_for_absence(REQUEST_FOOTER);
    assert_told_once(&attach, &caller, APPROVED_NOTICE);
    retried_dispatch_starts(&deck, &attach, &caller, "notice-cli-approved");
}

/// Scenario: A refused `dispatch --orchestration` leaves the deck's review open
/// in the TUI. Another client — the desktop app's verb, sent raw on the attach
/// socket — approves the pending request's text. The TUI's review closes saying
/// it was answered elsewhere, the caller's inbox gets one deck notice saying it
/// was approved, and the caller's retried dispatch starts the orchestration.
#[spec("config-trust/request/005")]
#[test]
fn request_005_another_clients_approval_tells_the_refused_caller() {
    let (deck, attach, caller) = refused_dispatch_with_review_open("notice-client-refused");
    let _g1 = SiblingWorktreeGuard(dispatch_worktree_of(&deck, "notice-client-refused"));
    let pending = pending_trust_requests(&attach);
    assert_eq!(pending.len(), 1, "one request is pending: {pending:?}");
    let resp = common::attach_request_on(
        &attach,
        &dot_agent_deck::daemon_protocol::AttachRequest::ApproveProjectTrust {
            path: pending[0].config_dir.clone(),
            orchestration: pending[0].orchestration.clone(),
            digest: pending[0].digest.clone(),
        },
    )
    .expect("approve over the attach socket");
    assert!(resp.ok, "the approval is served: {:?}", resp.error);
    deck.wait_for_string("was answered elsewhere");
    deck.wait_for_absence(REQUEST_FOOTER);
    assert_told_once(&attach, &caller, APPROVED_NOTICE);
    retried_dispatch_starts(&deck, &attach, &caller, "notice-client-approved");
}
