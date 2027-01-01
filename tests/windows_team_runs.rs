//! A team's whole run on a native Windows daemon (PRD #2828): one that an agent
//! dispatches into a worktree, and one whose workers are started on demand. The
//! real daemon on its pipes, its CLI run from the panes, and roles that are
//! this test binary run again, with the deck's real hooks. Catalog area
//! `orchestration/windows-team`.
//!
//! Preparing and starting a team is in `tests/windows_teams.rs`, and what the
//! deck types into a pane in `tests/windows_doorbell.rs`.
//!
//! Fast tier, because `build-windows` runs no other: no agent and no
//! credential.
#![cfg(windows)]

#[path = "support/pane_stand_in.rs"]
mod pane_stand_in;
#[path = "../src/test_git.rs"]
mod test_git;
#[path = "support/windows_deck.rs"]
mod windows_deck;
#[path = "support/windows_folders.rs"]
mod windows_folders;

use std::path::{Path, PathBuf};
use std::process::Command;

use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use dot_agent_deck::daemon_client::StartAgentOptions;
use dot_agent_deck::event::AgentType;
use pane_stand_in::{COLS, ROWS};
use serde_json::Value;
use spec::spec;
use windows_deck::*;
use windows_folders::identity;

const TEAM: &str = "loop";

/// Set by [`ROLE`]: the folder the stand-ins write to, each in one named after
/// its agent.
const AGENTS: &str = "DAD_TEST_TEAM_AGENTS";

/// The program every pane of this file runs, beside the installed deck.
const ROLE: &str = "role.cmd";

/// Not a test of its own: the agent in this file's panes.
#[test]
fn stand_in_agent() {
    let Some(agents) = std::env::var_os(AGENTS) else {
        return;
    };
    let id = std::env::var("DOT_AGENT_DECK_AGENT_ID").expect("the deck names its agent");
    let dir = PathBuf::from(agents).join(&id);
    std::fs::create_dir_all(&dir).expect("create the agent's folder");
    publish(&dir, "process", &Process::current().to_string());
    publish(
        &dir,
        "cwd",
        std::env::current_dir()
            .expect("a working folder")
            .to_str()
            .expect("UTF-8"),
    );
    // SAFETY: Windows' environment is safe to change from any thread.
    unsafe {
        std::env::set_var(pane_stand_in::DIR, &dir);
        std::env::set_var(pane_stand_in::SESSION, format!("team-session-{id}"));
    }
    pane_stand_in::be_an_agent();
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

/// An installed deck that finds git, and beside it [`ROLE`].
fn deck() -> Daemon {
    let git = git_program();
    let git = git.parent().expect("git is in a folder").to_path_buf();
    Daemon::start_installed_with(Start::Detached, &[], &[git], |bin| {
        let agents = bin.with_file_name("agents");
        std::fs::create_dir(&agents).expect("create the agents' folder");
        let text = format!(
            "@echo off\r\nset \"{AGENTS}={}\"\r\nset \"{}=claude-code\"\r\nset \"{}={}\"\r\n{}\r\n",
            agents.display(),
            pane_stand_in::AGENT,
            pane_stand_in::DECK,
            bin.join("dot-agent-deck.exe").display(),
            stand_in("stand_in_agent"),
        );
        std::fs::write(bin.join(ROLE), text).expect("write the role's program");
    })
}

/// The command line of [`ROLE`].
fn role_command(daemon: &Daemon) -> String {
    format!("\"{}\"", daemon.program.with_file_name(ROLE).display())
}

/// Make `path` a project with this file's team: a planner who leads a builder.
fn make_project(daemon: &Daemon, path: &Path, on_demand: bool) {
    let command = role_command(daemon);
    std::fs::create_dir(path).expect("create the project");
    std::fs::write(
        path.join(".dot-agent-deck.toml"),
        format!(
            r#"
[[orchestrations]]
name = "{TEAM}"
on_demand = {on_demand}

[[orchestrations.roles]]
name = "planner"
command = '''{command}'''
agent = "claude"
start = true
prompt_template = "Delegate the work."

[[orchestrations.roles]]
name = "builder"
command = '''{command}'''
agent = "claude"
description = "Does the work."
"#
        ),
    )
    .expect("write the config");
}

fn records(daemon: &Daemon) -> Vec<AgentRecord> {
    daemon
        .runtime
        .block_on(daemon.client().list_agents())
        .expect("list the agents")
}

/// The team's role names that run, each with its agent.
fn roles(daemon: &Daemon) -> Vec<(String, String)> {
    let mut roles: Vec<_> = records(daemon)
        .into_iter()
        .filter_map(|record| match record.tab_membership {
            Some(TabMembership::Orchestration { role_name, .. }) => Some((role_name, record.id)),
            _ => None,
        })
        .collect();
    roles.sort();
    roles
}

fn role_names(daemon: &Daemon) -> Vec<String> {
    roles(daemon).into_iter().map(|(name, _)| name).collect()
}

/// A stand-in that runs in a pane.
struct Agent {
    name: String,
    id: String,
    dir: PathBuf,
}

impl Agent {
    fn new(daemon: &Daemon, name: &str, id: String) -> Self {
        let dir = daemon.dir.path().join("agents").join(&id);
        Self {
            name: name.into(),
            id,
            dir,
        }
    }

    /// Give its pane the size it draws for, as an attached client does.
    fn size(&self, daemon: &Daemon) -> Result<(), String> {
        daemon
            .runtime
            .block_on(daemon.client().resize_agent(&self.id, ROWS, COLS))
            .map_err(|e| e.to_string())
    }

    /// The daemon's agent `id`, once it is ready.
    fn ready(daemon: &Daemon, name: &str, id: String) -> Self {
        let agent = Self::new(daemon, name, id);
        written(&agent.dir, "ready");
        agent.size(daemon).expect("size the pane");
        agent
    }

    /// The agent in the team's seat `role`, once it runs and is ready.
    fn in_seat(daemon: &Daemon, role: &str) -> Self {
        let mut id = None;
        let seated = wait_until(WAIT, || {
            id = roles(daemon)
                .into_iter()
                .find_map(|(name, id)| (name == role).then_some(id));
            id.is_some()
        });
        assert!(seated, "no {role} runs: {:?}", records(daemon));
        Self::ready(daemon, role, id.unwrap())
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    /// The folder it runs in.
    fn cwd(&self) -> PathBuf {
        written(&self.dir, "cwd").into()
    }

    /// Have it run the deck with `args`, as an agent does, and answer whether
    /// that went well and how it went.
    fn tries(&self, args: &[&str]) -> (bool, String) {
        let before = self.file("ran").len();
        publish(&self.dir, "run", &serde_json::to_string(args).unwrap());
        assert!(
            wait_until(WAIT * 2, || self.file("ran")[before..].ends_with('\n')),
            "{} never ran {args:?}",
            self.name
        );
        let ran = self.file("ran")[before..].to_string();
        (ran.contains("ExitStatus(ExitStatus(0))"), ran)
    }

    fn run(&self, args: &[&str]) -> String {
        let (well, ran) = self.tries(args);
        assert!(well, "{}: {ran}", self.name);
        ran
    }

    /// Wait until it was handed `text`, which it is once, and answer everything
    /// it was handed so far.
    fn told(&self, text: &str) -> String {
        wait_until(WAIT, || self.file("taken").contains(text));
        let taken = self.file("taken");
        assert_eq!(
            taken.matches(text).count(),
            1,
            "{} was not told {text:?} once: {taken}; its keys: {:?}; its hooks: {}",
            self.name,
            self.file("keys"),
            self.file("hooks")
        );
        taken
    }

    /// Take the task that says `text`, and answer the id to report it with.
    fn takes(&self, text: &str) -> String {
        let taken = self.told(text);
        taken
            .rsplit_once("--task-id ")
            .unwrap_or_else(|| panic!("the task names no id to report with: {taken}"))
            .1
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect()
    }
}

/// Scenario: An agent in a repository dispatches a unit as a team. The deck makes a worktree on a branch of its own and starts the planner and the builder in it, and the planner is pointed at the task. The planner delegates to the builder, whose report comes back to it, and the planner's own report at the end reaches the agent that dispatched the unit.
#[spec("orchestration/windows-team/008")]
#[test]
fn windows_team_008_a_dispatched_team_runs_in_its_worktree_and_reports_back() {
    const TASK: &str = "WINDOWS-DISPATCHED-TEAM-TASK-61ab";
    const PART: &str = "WINDOWS-DISPATCHED-TEAM-PART-c2f7";
    const PART_REPORT: &str = "WINDOWS-DISPATCHED-TEAM-PART-REPORT-90d4";
    const REPORT: &str = "WINDOWS-DISPATCHED-TEAM-REPORT-3e58";
    let daemon = deck();
    let repo = daemon.dir.path().join("Repo Übung");
    make_project(&daemon, &repo, false);
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "-A"],
        &["commit", "-q", "-m", "init"],
    ] {
        git(&repo, args);
    }
    daemon.approve(&repo, TEAM);
    let dispatcher = daemon.start_agent_with(StartAgentOptions {
        command: Some(role_command(&daemon)),
        cwd: Some(repo.to_str().expect("UTF-8").into()),
        display_name: Some("dispatcher".into()),
        rows: ROWS,
        cols: COLS,
        env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "dispatcher-pane".into())],
        agent_type: Some(AgentType::ClaudeCode),
        ..StartAgentOptions::default()
    });
    let dispatcher = Agent::ready(&daemon, "the dispatcher", dispatcher);

    dispatcher.run(&["dispatch", "unit", "--orchestration", TEAM, "--task", TASK]);
    let planner = Agent::in_seat(&daemon, "planner");
    let builder = Agent::in_seat(&daemon, "builder");
    assert_eq!(role_names(&daemon), ["builder", "planner"]);

    let worktree = daemon.dir.path().join("Repo Übung-dispatch-unit");
    for role in [&planner, &builder] {
        let cwd = role.cwd();
        assert_eq!(
            identity(&cwd),
            identity(&worktree),
            "{} runs in {}",
            role.name,
            cwd.display()
        );
    }
    assert_eq!(
        git(&worktree, &["branch", "--show-current"]).trim(),
        "agent/dispatch-unit"
    );
    assert_eq!(git(&repo, &["branch", "--show-current"]).trim(), "main");

    // The task is in the context file the planner is pointed at.
    let contexts: Vec<PathBuf> = std::fs::read_dir(worktree.join(".dot-agent-deck"))
        .expect("the unit's deck folder")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("orchestrator-context-")
        })
        .collect();
    assert_eq!(contexts.len(), 1, "{contexts:?}");
    let context = std::fs::read_to_string(&contexts[0]).expect("read the context");
    assert!(context.contains(TASK), "{context}");
    let name = contexts[0].file_name().unwrap().to_str().unwrap();
    assert!(
        wait_until(WAIT, || planner.file("taken").contains(name)),
        "the planner was not pointed at its task: {:?}; its hooks: {}",
        planner.file("taken"),
        planner.file("hooks")
    );

    planner.run(&["delegate", "--to", "builder", "--task", PART]);
    // Unless its role says `clear = false`, a worker gets a new agent for a
    // task, so the one that has it may not be the one above.
    let mut builder = builder;
    let reached = wait_until(WAIT * 2, || {
        let seated = roles(&daemon)
            .into_iter()
            .find_map(|(name, id)| (name == "builder").then_some(id));
        if let Some(id) = seated.filter(|id| *id != builder.id) {
            builder = Agent::new(&daemon, "builder", id);
            // Refused when it is replaced again already.
            let _ = builder.size(&daemon);
        }
        builder.file("taken").contains(PART)
    });
    assert!(
        reached,
        "the part never reached the builder: {:?}; its hooks: {}",
        roles(&daemon),
        builder.file("hooks")
    );
    assert_eq!(identity(&builder.cwd()), identity(&worktree));
    let id = builder.takes(PART);
    builder.run(&["work-done", "--task-id", &id, "--task", PART_REPORT]);
    planner.told(PART_REPORT);

    planner.run(&["work-done", "--done", "--task", REPORT]);
    dispatcher.told(REPORT);
}

/// Scenario: A team whose workers are started on demand opens with its planner alone. A task for the builder starts `builder-1`, which does it and reports under that name and stays open; the next task starts `builder-2` beside it. The planner closes `builder-1`: its process ends, its name is gone from the list, closing it again is refused, and `builder-2` still reports.
#[spec("orchestration/windows-team/009")]
#[test]
fn windows_team_009_workers_started_on_demand_report_and_are_closed() {
    const FIRST: &str = "WINDOWS-ON-DEMAND-TASK-ONE-4d1c";
    const FIRST_REPORT: &str = "WINDOWS-ON-DEMAND-REPORT-ONE-a96e";
    const SECOND: &str = "WINDOWS-ON-DEMAND-TASK-TWO-7b20";
    const SECOND_REPORT: &str = "WINDOWS-ON-DEMAND-REPORT-TWO-e513";
    let daemon = deck();
    let project = daemon.dir.path().join("Team Übung");
    make_project(&daemon, &project, true);
    daemon.approve(&project, TEAM);
    let prepared = daemon
        .prepare(&project, TEAM, "Have the builder do it.")
        .unwrap_or_else(|why| panic!("the team was not prepared: {why}"));
    assert!(prepared.on_demand, "{prepared:?}");
    let seat = Role {
        team: TEAM,
        index: 0,
        name: "planner",
        pane: "planner-pane",
    };
    let options = StartAgentOptions {
        rows: ROWS,
        cols: COLS,
        ..StartAgentOptions::default()
    };
    daemon
        .start_role(&prepared, seat, options)
        .unwrap_or_else(|why| panic!("the planner was not started: {why}"));
    let planner = Agent::in_seat(&daemon, "planner");
    assert_eq!(role_names(&daemon), ["planner"]);
    let listed = |state: &[(&str, &str)]| {
        let ran = planner.run(&["instance", "list", "--json"]);
        let (_, stdout) = ran.split_once("stdout: ").expect("what it printed");
        // `ran` shows the output as Rust's `Debug` does, a JSON string.
        let stdout = serde_json::Deserializer::from_str(stdout)
            .into_iter::<String>()
            .next()
            .expect("a string")
            .expect("JSON");
        let instances: Value = serde_json::from_str(&stdout).expect("the instances");
        let instances: Vec<(&str, &str)> = instances
            .as_array()
            .expect("a list")
            .iter()
            .map(|one| {
                (
                    one["name"].as_str().unwrap(),
                    one["state"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(instances, state);
    };

    planner.run(&["delegate", "--to", "builder", "--task", FIRST]);
    let first = Agent::in_seat(&daemon, "builder-1");
    assert_eq!(identity(&first.cwd()), identity(&project));
    let id = first.takes(FIRST);
    listed(&[("builder-1", "busy")]);
    first.run(&["work-done", "--task-id", &id, "--task", FIRST_REPORT]);
    let told = planner.told(FIRST_REPORT);
    assert!(
        told.contains("builder-1 stays open until closed"),
        "the report does not say which instance it is from: {told}"
    );
    listed(&[("builder-1", "idle")]);

    planner.run(&["delegate", "--to", "builder", "--task", SECOND]);
    let second = Agent::in_seat(&daemon, "builder-2");
    let id = second.takes(SECOND);
    assert!(!first.file("taken").contains(SECOND), "both got the task");
    assert_eq!(role_names(&daemon), ["builder-1", "builder-2", "planner"]);

    let process: Process = written(&first.dir, "process").parse().expect("a process");
    assert!(process.runs(), "the idle instance has ended");
    planner.run(&["instance", "close", "builder-1"]);
    assert!(
        wait_until(WAIT, || !process.runs()),
        "the closed instance's process still runs"
    );
    assert!(
        wait_until(WAIT, || role_names(&daemon) == ["builder-2", "planner"]),
        "{:?}",
        roles(&daemon)
    );
    let (again, why) = planner.tries(&["instance", "close", "builder-1"]);
    assert!(!again && why.contains("builder-1"), "{why}");
    listed(&[("builder-2", "busy")]);

    second.run(&["work-done", "--task-id", &id, "--task", SECOND_REPORT]);
    planner.told(SECOND_REPORT);
}
