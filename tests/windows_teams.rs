//! Preparing and starting a team on a native Windows daemon, as both clients
//! do (PRD #2828): the real daemon on its pipes, and roles that are this test
//! binary run again, which tell in which folder they run. Catalog area
//! `orchestration/windows-team`.
//!
//! What the checks behind a prepared start refuse one by one is in
//! `tests/prep_binding.rs` and `tests/context_publish.rs`, on every platform.
//! A team whose roles exchange messages is
//! `windows_doorbell_011_a_prepared_team_delegates_and_reports_back`.
//!
//! Fast tier, because `build-windows` runs no other: no agent and no
//! credential.
#![cfg(windows)]

#[path = "support/windows_deck.rs"]
mod windows_deck;
#[path = "support/windows_folders.rs"]
mod windows_folders;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dot_agent_deck::daemon_client::StartAgentOptions;
use dot_agent_deck::event::PreparedOrchestration;
use serde_json::{Value, json};
use spec::spec;
use windows_deck::*;
use windows_folders::{assert_owner_only, identity, is_link, junction, other_writers};

const CONFIG: &str = ".dot-agent-deck.toml";
const CONTEXT_DIR: &str = ".dot-agent-deck";
const TEAM: &str = "loop";
const PLANNER: Role = Role {
    team: TEAM,
    index: 0,
    name: "planner",
    pane: "planner-pane",
};
const BUILDER: Role = Role {
    team: TEAM,
    index: 1,
    name: "builder",
    pane: "builder-pane",
};

/// A folder name with a blank and letters of two scripts.
const AWKWARD: &str = "Jürgens Projekt 日本";

/// In each folder a role could end up in: which one it is.
const LABEL: &str = "which-folder";
const PREPARED: &str = "the prepared one";
const ANOTHER: &str = "another one";

/// Names the file a role reports to; set only for one.
const REPORT: &str = "DAD_TEST_ROLE_REPORT";

/// Not a test of its own: the orchestrator of this file's teams.
#[test]
fn stand_in_planner() {
    be_a_role("planner");
}

/// Not a test of its own: the worker of this file's teams.
#[test]
fn stand_in_builder() {
    be_a_role("builder");
}

/// Report which role runs and in which folder, and end. The folder says itself
/// which one it is, so it does not matter what it is called by now.
fn be_a_role(name: &str) {
    let (Some(dir), Ok(report)) = (stand_in_dir(), std::env::var(REPORT)) else {
        return;
    };
    let folder = std::fs::read_to_string(LABEL).unwrap_or_else(|e| format!("no label: {e}"));
    publish(
        &dir,
        &report,
        &json!({"role": name, "folder": folder, "path": std::env::current_dir().ok()}).to_string(),
    );
}

/// Make `path` a project with this file's team, which says it is `label`.
fn make_project(path: &Path, label: &str) {
    std::fs::create_dir_all(path).expect("create the project");
    std::fs::write(path.join(LABEL), label).expect("label the project");
    std::fs::write(
        path.join(CONFIG),
        format!(
            r#"
[[orchestrations]]
name = "{TEAM}"

[[orchestrations.roles]]
name = "planner"
command = '''{}'''
start = true
prompt_template = "Coordinate the work."

[[orchestrations.roles]]
name = "builder"
command = '''{}'''
description = "Does the work."
"#,
            stand_in("stand_in_planner"),
            stand_in("stand_in_builder"),
        ),
    )
    .expect("write the config");
}

/// Make `path` a folder that differs from the prepared `project` in nothing
/// but being another one: the same config and the same published context.
fn make_double(project: &Path, path: &Path) {
    make_project(path, ANOTHER);
    std::fs::create_dir_all(path.join(CONTEXT_DIR)).expect("create the context folder");
    for entry in std::fs::read_dir(project.join(CONTEXT_DIR)).expect("read the context folder") {
        let entry = entry.expect("an entry");
        std::fs::copy(entry.path(), path.join(CONTEXT_DIR).join(entry.file_name()))
            .expect("copy the context");
    }
}

/// An approved project, and the folder its roles report to.
struct Team<'a> {
    daemon: &'a Daemon,
    project: PathBuf,
    reports: PathBuf,
}

impl<'a> Team<'a> {
    /// A team in `<name>\<AWKWARD>`, so that its parent can be moved too.
    fn new(daemon: &'a Daemon, name: &str) -> Self {
        let project = daemon.dir.path().join(name).join(AWKWARD);
        make_project(&project, PREPARED);
        let reports = daemon.dir.path().join(format!("{name}-reports"));
        std::fs::create_dir(&reports).expect("create the reports' folder");
        daemon.approve(&project, TEAM);
        Self {
            daemon,
            project,
            reports,
        }
    }

    fn prepare(&self, task: &str) -> PreparedOrchestration {
        self.daemon
            .prepare(&self.project, TEAM, task)
            .unwrap_or_else(|why| panic!("the deck does not prepare a team on Windows: {why}"))
    }

    /// Start `role`, to report to the file `report`.
    fn start(
        &self,
        prepared: &PreparedOrchestration,
        role: Role,
        report: &str,
    ) -> Result<String, String> {
        let env = vec![
            (
                STAND_IN_DIR.into(),
                self.reports.to_str().expect("UTF-8").into(),
            ),
            (REPORT.into(), report.into()),
        ];
        self.daemon.start_role(
            prepared,
            role,
            StartAgentOptions {
                env,
                ..StartAgentOptions::default()
            },
        )
    }

    /// What the role that reports to `report` said, once it has.
    fn report(&self, report: &str) -> Value {
        serde_json::from_str(&written(&self.reports, report)).expect("a report")
    }

    fn has_reported(&self, report: &str) -> bool {
        self.reports.join(report).exists()
    }

    /// Close agent `id`, so that nothing of it holds its folder.
    fn close(&self, id: &str) {
        let _ = self
            .daemon
            .runtime
            .block_on(self.daemon.client().stop_agent(id));
    }
}

/// A refusal tells the user what to do.
fn assert_says_prepare_again(why: &str) {
    assert!(
        why.contains("prepare the orchestration again"),
        "a user is not told what to do: {why}"
    );
}

/// Scenario: Prepare a team in a folder whose name has a blank and non-ASCII letters, and start both its roles. Each role runs in that folder with its own command, and the orchestrator's context file holds the task and can be opened by the user alone.
#[spec("orchestration/windows-team/001")]
#[test]
fn windows_team_001_a_prepared_team_starts_in_its_project() {
    let daemon = Daemon::start(Start::Detached);
    let team = Team::new(&daemon, "first");
    let offered = daemon
        .runtime
        .block_on(daemon.client().capabilities())
        .expect("ask what the daemon offers");
    let missing: Vec<_> = [
        "prepare-orchestration",
        "prepare-workflow",
        "start-prepared-agent",
        "prepared-role-command",
        "prepare-deadline",
    ]
    .into_iter()
    .filter(|capability| !offered.supports(capability))
    .collect();
    assert!(missing.is_empty(), "the daemon does not offer {missing:?}");

    let task = "WINDOWS-TEAM-TASK-2f90";
    let prepared = team.prepare(task);
    assert_eq!(identity(Path::new(&prepared.path)), identity(&team.project));
    let roles: Vec<_> = prepared.roles.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(roles, ["planner", "builder"]);
    let context = Path::new(&prepared.context_path);
    assert_eq!(
        identity(context.parent().expect("a folder")),
        identity(&team.project.join(CONTEXT_DIR))
    );
    let text = std::fs::read_to_string(context).expect("read the context");
    assert!(text.contains(task), "{text}");
    assert_owner_only(context);
    assert_owner_only(&team.project.join(CONTEXT_DIR));

    // One preparation starts every role of its team.
    for role in [PLANNER, BUILDER] {
        team.start(&prepared, role, role.name)
            .unwrap_or_else(|why| panic!("{} was not started: {why}", role.name));
        let report = team.report(role.name);
        assert_eq!(report["role"], role.name, "another role's command ran");
        assert_eq!(report["folder"], PREPARED, "{report}");
    }
}

/// Scenario: Try to start a role against a preparation the daemon never made, one it no longer keeps, and one whose project config was edited since. Each is refused with the advice to prepare again, and no role starts.
#[spec("orchestration/windows-team/002")]
#[test]
fn windows_team_002_a_preparation_that_is_gone_starts_nothing() {
    let daemon = Daemon::start(Start::Detached);
    let team = Team::new(&daemon, "first");
    let refused = |prepared: &PreparedOrchestration, report: &str, code: &str| {
        let why = match team.start(prepared, PLANNER, report) {
            Err(why) => why,
            Ok(id) => panic!("{report}: started as {id}"),
        };
        assert!(why.contains(code), "{report}: {why}");
        assert_says_prepare_again(&why);
    };

    let first = team.prepare("the first task");
    let unknown = PreparedOrchestration {
        token: "a-token-nobody-issued".into(),
        ..first.clone()
    };
    refused(&unknown, "unknown", "stale-token");

    // It keeps a bounded number and drops the oldest, as it does one that
    // expired, which takes two minutes (`src/prep_token.rs` tests that clock).
    for _ in 0..dot_agent_deck::prep_token::MAX_LIVE_PREP_TOKENS {
        team.prepare("a later task");
    }
    refused(&first, "dropped", "stale-token");

    let last = team.prepare("the last task");
    let config = team.project.join(CONFIG);
    let edited = std::fs::read_to_string(&config).expect("read the config") + "\n# edited\n";
    std::fs::write(&config, edited).expect("edit the config");
    refused(&last, "edited", "stale-preparation");

    let agents = daemon
        .runtime
        .block_on(daemon.client().list_agents())
        .expect("list the agents");
    assert!(agents.is_empty(), "{agents:?}");
    for report in ["unknown", "dropped", "edited"] {
        assert!(!team.has_reported(report), "{report}: the role ran");
    }
}

/// How a test puts another folder in the prepared one's place.
#[derive(Debug, Clone, Copy)]
enum Swap {
    /// The folder is renamed and another one gets its name.
    Folder,
    /// The folder is renamed and its name becomes a junction to another one.
    Junction,
    /// The same with the folder the project is in.
    Parent,
}

impl Swap {
    /// Put another folder at `project`, or leave everything as it was and
    /// answer `false` when Windows does not let go of the prepared one because
    /// the deck holds it.
    fn make(self, project: &Path) -> bool {
        let moved = match self {
            Swap::Folder | Swap::Junction => project.to_path_buf(),
            Swap::Parent => project.parent().expect("a parent").to_path_buf(),
        };
        let aside = moved.with_extension("aside");
        let another = moved.with_extension("another");
        make_double(
            project,
            &match self {
                Swap::Folder | Swap::Junction => another.clone(),
                Swap::Parent => another.join(AWKWARD),
            },
        );
        if std::fs::rename(&moved, &aside).is_err() {
            return false;
        }
        match self {
            Swap::Folder | Swap::Parent => {
                std::fs::rename(&another, &moved).expect("put another folder there");
            }
            Swap::Junction => junction(&another, &moved),
        }
        let label = std::fs::read_to_string(project.join(LABEL)).expect("read the label");
        assert_eq!(
            label, ANOTHER,
            "the premise: {self:?} put another one there"
        );
        true
    }
}

/// Scenario: After a team is prepared, its project folder is renamed and another folder with the same files takes its name, directly, through a junction, or with its parent folder. No role starts in the other folder: either Windows refuses the rename because the deck holds the folder, or the start is refused with the advice to prepare again.
#[spec("orchestration/windows-team/003")]
#[test]
fn windows_team_003_a_swapped_project_folder_is_never_entered() {
    let daemon = Daemon::start(Start::Detached);
    for swap in [Swap::Folder, Swap::Junction, Swap::Parent] {
        let name = format!("{swap:?}").to_lowercase();
        let team = Team::new(&daemon, &name);
        let prepared = team.prepare("a task");
        let swapped = swap.make(&team.project);
        match team.start(&prepared, PLANNER, "role") {
            Ok(_) => {
                let report = team.report("role");
                assert_eq!(report["folder"], PREPARED, "{swap:?}: {report}");
            }
            Err(why) => {
                assert!(swapped, "{swap:?}: nothing was swapped: {why}");
                assert_says_prepare_again(&why);
                std::thread::sleep(Duration::from_secs(1));
                assert!(!team.has_reported("role"), "{swap:?}: the role ran");
            }
        }
    }
}

/// Scenario: Start a role over and over while its project folder is swapped for another one, each time a little later into the start. The role runs in the prepared folder or not at all, never in the one put in its place after the deck had checked.
#[spec("orchestration/windows-team/004")]
#[test]
fn windows_team_004_a_folder_swapped_during_the_start_is_never_entered() {
    const ROUNDS: u32 = 24;
    let daemon = Daemon::start(Start::Detached);
    let team = Team::new(&daemon, "raced");
    let aside = team.project.with_extension("aside");
    let another = team.project.with_extension("another");
    team.prepare("a task");
    make_double(&team.project, &another);

    // A role that ended may hold its folder for a moment yet, and a swap that
    // fails for that says nothing about the deck.
    let let_go = || {
        let free = wait_until(WAIT, || {
            std::fs::rename(&team.project, &aside).is_ok()
                && std::fs::rename(&aside, &team.project).is_ok()
        });
        assert!(free, "something still holds the project folder");
    };

    // How long a start takes, answer included: the swaps spread over that.
    let mut usual = Duration::ZERO;
    for round in 0..3 {
        // Anew each time: it ends with the last role that was started from it.
        let prepared = team.prepare("a task");
        let began = Instant::now();
        let report = format!("undisturbed-{round}");
        let id = team
            .start(&prepared, PLANNER, &report)
            .unwrap_or_else(|why| panic!("undisturbed, and not started: {why}"));
        usual = usual.max(began.elapsed());
        assert_eq!(team.report(&report)["folder"], PREPARED);
        team.close(&id);
        let_go();
    }

    let (mut started, mut refused, mut held) = (0, 0, 0);
    for round in 0..ROUNDS {
        let prepared = team.prepare("a task");
        let delay = usual * round / ROUNDS;
        let report = format!("raced-{round}");
        let swapping = {
            let (project, aside, another) = (team.project.clone(), aside.clone(), another.clone());
            std::thread::spawn(move || {
                let began = Instant::now();
                // Not a sleep, which Windows rounds up to 15 ms.
                while began.elapsed() < delay {
                    std::hint::spin_loop();
                }
                if std::fs::rename(&project, &aside).is_err() {
                    return false;
                }
                std::fs::rename(&another, &project).expect("put another folder there");
                true
            })
        };
        let answer = team.start(&prepared, PLANNER, &report);
        let swapped = swapping.join().expect("swap the folders");
        match &answer {
            Ok(id) => {
                started += 1;
                let said = team.report(&report);
                assert_eq!(
                    said["folder"], PREPARED,
                    "swapped {delay:?} into a start that takes {usual:?}, after the deck had \
                     checked the folder and before it started the role there: {said}"
                );
                team.close(id);
            }
            Err(why) => {
                refused += 1;
                assert!(swapped, "{delay:?}: refused with nothing swapped: {why}");
            }
        }
        if swapped {
            // The role that ended may hold its folder for a moment yet.
            let back = wait_until(WAIT, || {
                (!team.project.exists() || std::fs::rename(&team.project, &another).is_ok())
                    && std::fs::rename(&aside, &team.project).is_ok()
            });
            assert!(back, "{delay:?}: something still holds the folders");
        } else {
            // By the deck, or by the role that runs in it by now.
            held += 1;
            let_go();
        }
    }
    // A refused role had a round or more to show up after all.
    std::thread::sleep(Duration::from_secs(1));
    let reports = std::fs::read_dir(&team.reports).expect("list the reports");
    assert_eq!(
        reports.count(),
        started + 3,
        "a role whose start was refused ran"
    );
    assert!(
        started > 0 && refused > 0,
        "the swaps did not fall on both sides of the deck's check, so this shows nothing: \
         {started} started, {refused} refused, the folder was held {held} times"
    );
}

/// Scenario: Prepare a team whose `.dot-agent-deck` folder is a junction to a folder elsewhere. The daemon refuses, naming the folder and the link, and writes nothing through it.
#[spec("orchestration/windows-team/005")]
#[test]
fn windows_team_005_nothing_is_published_through_a_junction() {
    let daemon = Daemon::start(Start::Detached);
    // That it can be prepared without the junction, so that the junction is
    // what is refused below.
    Team::new(&daemon, "ordinary").prepare("a task");

    let team = Team::new(&daemon, "linked");
    let elsewhere = daemon.dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).expect("create a folder elsewhere");
    junction(&elsewhere, &team.project.join(CONTEXT_DIR));
    let why = match daemon.prepare(&team.project, TEAM, "a secret task") {
        Err(why) => why,
        Ok(prepared) => panic!("published through the junction: {}", prepared.context_path),
    };
    assert!(
        why.contains(CONTEXT_DIR) && (why.contains("link") || why.contains("junction")),
        "a user cannot tell what is wrong: {why}"
    );
    let written: Vec<_> = std::fs::read_dir(&elsewhere)
        .expect("read the folder elsewhere")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    assert!(written.is_empty(), "written through the link: {written:?}");
    assert!(is_link(&team.project.join(CONTEXT_DIR)), "the link is gone");
}

/// Scenario: After a team is prepared, its context file is replaced by a symbolic link to a file with the same text, or by a junction. Each start is refused with the advice to prepare again and no role runs.
#[spec("orchestration/windows-team/006")]
#[test]
fn windows_team_006_a_context_file_that_became_a_link_is_refused() {
    let daemon = Daemon::start(Start::Detached);
    let team = Team::new(&daemon, "first");
    let elsewhere = daemon.dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).expect("create a folder elsewhere");
    for kind in ["symbolic-link", "junction"] {
        let prepared = team.prepare("a task");
        let context = PathBuf::from(&prepared.context_path);
        let copy = elsewhere.join(kind);
        std::fs::copy(&context, &copy).expect("copy the context");
        std::fs::remove_file(&context).expect("remove the context");
        match kind {
            "junction" => junction(&elsewhere, &context),
            _ => std::os::windows::fs::symlink_file(&copy, &context).unwrap_or_else(|e| {
                panic!("this test needs the right to create symbolic links, which an administrator or Developer Mode has: {e}")
            }),
        }
        let why = match team.start(&prepared, PLANNER, kind) {
            Err(why) => why,
            Ok(id) => panic!("{kind}: started as {id}"),
        };
        assert_says_prepare_again(&why);
        std::thread::sleep(Duration::from_secs(1));
        assert!(!team.has_reported(kind), "{kind}: the role ran");
    }
}

/// Scenario: A project is prepared by the path of a junction that leads to it, in a folder everybody may change. The team is prepared for the real folder, its role starts there, and the context still belongs to the user alone.
#[spec("orchestration/windows-team/007")]
#[test]
fn windows_team_007_a_project_reached_through_a_junction_is_the_real_one() {
    let daemon = Daemon::start(Start::Detached);
    let team = Team::new(&daemon, "real");
    windows_folders::open_to_everyone(&team.project);
    let way_in = daemon.dir.path().join("way in");
    junction(&team.project, &way_in);
    let prepared = daemon
        .prepare(&way_in, TEAM, "a task")
        .unwrap_or_else(|why| panic!("the deck does not prepare a team on Windows: {why}"));
    assert_eq!(identity(Path::new(&prepared.path)), identity(&team.project));
    assert_eq!(
        other_writers(&team.project.join(CONTEXT_DIR)),
        [],
        "others may replace what is published"
    );
    assert_owner_only(Path::new(&prepared.context_path));
    team.start(&prepared, PLANNER, "role")
        .unwrap_or_else(|why| panic!("not started: {why}"));
    assert_eq!(team.report("role")["folder"], PREPARED);
}
