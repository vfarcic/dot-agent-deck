//! PRD #2662 M9f: starting a team, or one agent, from a repository.
//!
//! A start has three parts. [`resolve`] reads the repository and answers what
//! would run, what decides its permissions and whether the deck trusts that.
//! [`prepare`] works the same out again from the same commit, refuses it when
//! it is not what the client showed, and keeps it on the deck's volume as a
//! run. Each agent of the run is then started like any other, naming the run,
//! and [`admit`] is asked at the one place every start on a cluster deck
//! passes: the launch has to be the run's, and the run trusted at that
//! moment, so a run prepared before its trust was taken back starts nothing.
//!
//! A run is a folder: what was approved, and the project file at the run's
//! commit. A team's agents have that folder as their orchestration's
//! directory, so what reads the project file for a delegate, a new instance
//! or a restarted daemon reads the pinned one, on whatever commit the branch
//! is by then.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::bootstrap::{self, For, Known};
use super::cluster_state::SavedAgent;
use super::repository::{
    ANSWERED, ApprovedStart, Launch, NOT_AGAIN, PreparedRepositoryStart, RepositoryAnswer,
    RepositoryRole, RepositorySource, RepositoryStart, RepositoryTrust, ResolvedRepository,
    StartAgain, Started, guarded, holds_credential,
};
use super::repository_trust::{
    self as trust, Permissions, TeamSetup, Verdict, WaitingStart, shown,
};
use super::settings::SizeSettings;
use super::sizes::{self, AgentSize, Given, GivenBy};
use super::team_branches::{self, Team, TeamBranches, WorkerBranches, run_key};
use crate::agent_link::frame::NewBranches;
use crate::agent_pty::{AgentPtyRegistry, SpawnOptions, TabMembership};
use crate::dispatched_units::UnitKind;
use crate::event::AgentType;
use crate::orchestrator_context::{Attendance, compose_orchestrator_context};
use crate::project_config::{
    BranchPatterns, CONFIG_FILE_NAME, OrchestrationConfig, OrchestrationRoleConfig, ProjectConfig,
};
use crate::trust_requests::RefusedCaller;

/// The runs' folder, in the deck's state directory.
const FOLDER: &str = "repository-runs";
/// What was approved, in a run's own folder. Hidden, as the clone's folder
/// beside it, which is named after the repository, never is.
const FILE: &str = ".run.json";
/// The workers that joined a team after its start, each with the branch it
/// has, beside it.
const JOINED: &str = ".joined.json";
/// How long a run nothing was started from is kept.
const UNUSED_FOR: Duration = Duration::from_secs(60 * 60);

const NO_STATE: &str = "this deck has no volume to keep its starts on. Nothing was started.";

/// Why a start that names a repository and no run is refused.
const PREPARE_FIRST: &str = "a start from a repository is prepared first, so the deck can check \
     what its agents may do there. Nothing was started.";

const UNKNOWN_RUN: &str = "that start is not one this deck prepared, or it was prepared too long \
     ago: start it from its repository again. Nothing was started.";

const NOT_WHAT_WAS_SHOWN: &str = "the repository, or what its agents may do, is not what was \
     shown: look at it again before you start it. Nothing was started.";

const READ_AGAIN: &str = "the deck no longer remembers that commit of the repository: resolve the \
     repository again. Nothing was started.";

const UNSAFE_NAME: &str = "the repository's project file has a team or a role whose name is too \
     long, or holds hidden characters or what looks like a credential: rename it. Nothing was \
     started.";

const TOO_LONG: &str = "the team's name, the command or the task is too long. Nothing was started.";

/// Never the value.
const CREDENTIAL_IN_A_COMMAND: &str = "a command in it looks like it holds a credential (a token \
     or a key), which the deck does not keep for a person to approve: add it to the credentials \
     the deck is installed with instead. Nothing was started.";

/// Never the value.
const CREDENTIAL_IN_A_START: &str = "its name or its task looks like it holds a credential (a \
     token or a key), which the deck does not keep: leave it out, and add it to the credentials \
     the deck is installed with if its agents need it. Nothing was started.";

/// The longest name of a team or a role.
const MAX_NAME_BYTES: usize = 200;
const MAX_COMMAND_BYTES: usize = 8 * 1024;
const MAX_TASK_BYTES: usize = 64 * 1024;

const NOT_THE_RUNS: &str = "this start is not the one that was approved for the repository: its \
     agent, command or credentials differ. Start it from its repository again. Nothing was \
     started.";

/// Before what a coordinator is told again ([`told_again`]).
const TOLD_AGAIN: &str = "Your context was just compacted or cleared, and this restores your \
     role. Resume coordinating any work under way from where it stands, delegating its next step \
     to the agents listed here; do not implement, review or audit the work yourself. If you have \
     not been given any work yet, acknowledge your role and wait for instructions.";

/// One prepared start.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Run {
    /// The repository's canonical URL, which its trust is kept under.
    url: String,
    source: RepositorySource,
    commit: String,
    started: Started,
    permissions: Permissions,
    /// The orchestrator's first message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<String>,
    /// How its branches are named; absent for a single agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branches: Option<BranchPatterns>,
    /// The size it was given, for each of its agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    given: Option<Given>,
    /// The team's task, as it was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task: Option<String>,
    /// Whether an agent asked for it, and not a person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    by_agent: bool,
}

/// What a client asks [`prepare`] for.
pub(crate) struct Ask {
    pub source: RepositorySource,
    pub commit: String,
    pub digest: String,
    pub what: What,
    /// The team's task.
    pub task: Option<String>,
    /// How the team's branches are named this time, in place of what its
    /// project file says.
    pub branches: Option<BranchPatterns>,
    /// Whether a person watches the team's orchestrator.
    pub attended: Attendance,
    /// The size and image of each agent's sandbox, over what else names one.
    pub size: Option<SizeSettings>,
    /// A person approves what they were shown at this revision
    /// ([`RepositoryStart::revision`]).
    pub approve: Option<u64>,
    /// The agent that asks, when one does.
    pub agent: Option<Asker>,
}

/// An agent whose start waits for a person.
pub(crate) struct Asker {
    /// What it ran, as the approval's review names it.
    pub verb: &'static str,
    /// Who is told the answer; absent for an agent of another deck.
    pub caller: Option<RefusedCaller>,
}

/// What is started from a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum What {
    /// The team of this name; any of the project's, to [`resolve`].
    Team(Option<String>),
    /// One agent, with this command, and its type when that does not say it.
    Agent(String, Option<AgentType>),
}

impl What {
    pub(crate) fn of(
        command: Option<String>,
        agent: Option<AgentType>,
        orchestration: Option<String>,
    ) -> Self {
        match command {
            Some(command) => What::Agent(command, agent),
            None => What::Team(orchestration),
        }
    }

    /// Refuse what is too long, before any work, and what holds a credential,
    /// before it is kept. `called` is what it is to be called.
    pub(crate) fn check(&self, task: Option<&str>, called: Option<&str>) -> Result<(), String> {
        let (name, command) = match self {
            What::Team(name) => (name.as_deref(), None),
            What::Agent(command, _) => (None, Some(command.as_str())),
        };
        let long = |text: Option<&str>, most| text.is_some_and(|text| text.len() > most);
        if long(name, MAX_NAME_BYTES)
            || long(command, MAX_COMMAND_BYTES)
            || long(task, MAX_TASK_BYTES)
        {
            return Err(TOO_LONG.into());
        }
        if command.is_some_and(holds_credential) {
            return Err(CREDENTIAL_IN_A_COMMAND.into());
        }
        if [name, task, called]
            .into_iter()
            .flatten()
            .any(holds_credential)
        {
            return Err(CREDENTIAL_IN_A_START.into());
        }
        Ok(())
    }

    fn read_for(&self) -> For {
        match self {
            What::Team(_) => For::Team,
            What::Agent(command, _) => For::Agent(command.clone()),
        }
    }
}

/// What starting `what` from `source` would run, at the branch's newest
/// commit, and whether the deck trusts it.
pub(crate) async fn resolve(
    registry: &Arc<AgentPtyRegistry>,
    source: &RepositorySource,
    what: &What,
) -> Result<ResolvedRepository, String> {
    let dir = state_dir(registry)?;
    if let What::Agent(command, _) = what
        && crate::dispatch::opens_an_interactive_shell(command)
    {
        return Err(super::repository::NOT_FOR_SHELLS.into());
    }
    let known = bootstrap::read(registry, source, what.read_for()).await?;
    let starts = starts(known.config.as_ref(), known.folder.as_deref(), what)?;
    found(registry, &known, starts, &dir)
}

/// The teams of `source`, none for a repository with no project file.
pub(crate) async fn offers(
    registry: &Arc<AgentPtyRegistry>,
    source: &RepositorySource,
) -> Result<ResolvedRepository, String> {
    let dir = state_dir(registry)?;
    let known = bootstrap::read(registry, source, For::Team).await?;
    let teams = match &known.config {
        None => Vec::new(),
        config => starts(config.as_ref(), known.folder.as_deref(), &What::Team(None))?,
    };
    found(registry, &known, teams, &dir)
}

fn found(
    registry: &AgentPtyRegistry,
    known: &Known,
    starts: Vec<Start>,
    dir: &Path,
) -> Result<ResolvedRepository, String> {
    let mut found = ResolvedRepository {
        url: known.url.clone(),
        branch: known.contents.branch.clone(),
        commit: known.contents.commit.clone(),
        starts: Vec::new(),
    };
    let size = AgentSize::of_the_deck(registry);
    for start in starts {
        let permissions = start.permissions(registry, known);
        let waiting = start.waiting(
            &size,
            &found.url,
            found.branch.as_ref(),
            &found.commit,
            permissions,
        );
        found.starts.push(as_it_stands(dir, &waiting)?);
    }
    Ok(found)
}

/// What a person is shown of `start`, with what the deck trusts now.
fn as_it_stands(dir: &Path, start: &WaitingStart) -> Result<RepositoryStart, String> {
    let (verdict, revision) = trust::reviewed(dir, &start.url, &start.started, &start.permissions)?;
    Ok(RepositoryStart {
        trust: match verdict {
            Verdict::Trusted { news } => RepositoryTrust::Trusted { news },
            Verdict::New => RepositoryTrust::New,
            Verdict::Changed(changes) => RepositoryTrust::Changed { changes },
        },
        revision,
        ..start.shown.clone()
    })
}

fn alone(dir: &Path, start: &WaitingStart) -> Result<ResolvedRepository, String> {
    Ok(ResolvedRepository {
        url: start.url.clone(),
        branch: start.branch.clone(),
        commit: start.commit.clone(),
        starts: vec![as_it_stands(dir, start)?],
    })
}

/// The start that waits as request `id` with `digest`, as it was asked for,
/// whatever its branch holds by now; with `approve`, once a person who was
/// shown it at that revision approved it. It is trusted in the answer when
/// that counted, and to be reviewed again when it did not. Blocking.
pub(crate) fn review_waiting(
    registry: &AgentPtyRegistry,
    id: u64,
    digest: &str,
    approve: Option<u64>,
) -> Result<ResolvedRepository, String> {
    let dir = state_dir(registry)?;
    let approved = approve.is_some();
    crate::trust_requests::with_waiting(&dir, id, digest, approved, |start| {
        if let Some(revision) = approve {
            let now = &start.permissions;
            trust::approve(&dir, &start.url, &start.started, now, revision)?;
        }
        alone(&dir, start)
    })
    .ok_or(ANSWERED)?
}

/// Keep the start `ask` names as a run, once it is what the client showed
/// and the deck trusts it: already, or because a person approves it now. A
/// person whose start is not trusted is answered with it as it stands, and an
/// agent's is refused and waits for one.
pub(crate) async fn prepare(
    registry: &Arc<AgentPtyRegistry>,
    ask: Ask,
) -> Result<RepositoryAnswer, String> {
    let registry = Arc::clone(registry);
    tokio::task::spawn_blocking(move || prepare_blocking(&registry, ask))
        .await
        .map_err(|e| e.to_string())?
}

fn prepare_blocking(
    registry: &Arc<AgentPtyRegistry>,
    ask: Ask,
) -> Result<RepositoryAnswer, String> {
    let dir = state_dir(registry)?;
    let checkout = ask.source.checkout()?;
    let url = ask.source.canonical().ok_or(UNKNOWN_RUN)?;
    let known = bootstrap::recall(&url, &ask.commit, &checkout.subdir, &ask.what.read_for())
        .ok_or(READ_AGAIN)?;
    let start = starts(known.config.as_ref(), known.folder.as_deref(), &ask.what)?
        .pop()
        .ok_or("the repository has no team to start")?;
    let given = ask.size.map(|size| {
        let by = match ask.agent {
            Some(_) => GivenBy::Starter,
            None => GivenBy::Person,
        };
        let size = sizes::checked(&size).map_err(|why| format!("{why}. Nothing was started."))?;
        Ok::<_, String>(Given { size, by })
    });
    let given = given.transpose()?;
    if let Some(given) = given.as_ref().filter(|_| ask.agent.is_some())
        && let Some(why) = not_an_agents_image(registry, &url, &given.size)
    {
        return Err(format!("{why} Nothing was started."));
    }
    let permissions = start.permissions(registry, &known);
    let branch = known.contents.branch.as_ref();
    let size = AgentSize::of_the_deck(registry);
    let mut waiting = start.waiting(&size, &url, branch, &ask.commit, permissions);
    if waiting.shown.digest != ask.digest {
        return Err(NOT_WHAT_WAS_SHOWN.into());
    }
    // Before anything is approved.
    let branches = start.team.as_ref().map(|team| {
        let patterns = ask.branches.unwrap_or_else(|| team.branches.clone());
        usable(team_branches::preview(&team.into(), &patterns)).map(|_| patterns)
    });
    let branches = branches.transpose()?;
    waiting.shown.branches = branches.clone();
    waiting.shown.give(given.as_ref());
    let (started, now) = (&waiting.started, &waiting.permissions);
    let verdict = match ask.approve {
        Some(revision) => trust::approve(&dir, &url, started, now, revision)?,
        None => trust::verdict(&dir, &url, started, now)?,
    };
    let Verdict::Trusted { news } = verdict else {
        return match ask.agent {
            Some(agent) => Err(ask_a_person(&verdict, waiting, &agent)),
            None => Ok(RepositoryAnswer::Asks(alone(&dir, &waiting)?)),
        };
    };
    // PRD #2662 M9h: what only an agent was told stays news for the person
    // who reviews the start next.
    if ask.agent.is_none() {
        trust::note_told(&dir, &url, started, now)?;
    }
    let name = waiting.called();
    crate::trust_requests::settle_repositories(
        &dir,
        ask.approve.map(|_| (url.as_str(), name.as_str())),
        ask.agent.as_ref().and_then(|agent| agent.caller.as_ref()),
    );
    prune(registry);
    let id = crate::prep_token::random_hex128();
    let context = start
        .team
        .as_ref()
        .zip(branches.as_ref())
        .map(|(team, patterns)| {
            let branches = usable(team_branches::of_run(&team.into(), patterns, &run_key(&id)))?;
            let task = ask.task.as_deref().map(str::trim).filter(|t| !t.is_empty());
            Ok::<_, String>(compose_orchestrator_context(
                team,
                task,
                ask.attended,
                None,
                Some(&branches),
            ))
        });
    let project = dir.join(FOLDER).join(&id).join(&checkout.name);
    let run = Run {
        url,
        source: RepositorySource {
            branch: known.contents.branch.clone(),
            subdirectory: checkout.subdir.clone(),
            prepared: None,
            ..ask.source
        },
        commit: ask.commit,
        started: waiting.started,
        permissions: waiting.permissions,
        context: context.transpose()?,
        branches,
        given,
        task: ask.task.filter(|task| !task.trim().is_empty()),
        by_agent: ask.agent.is_some(),
    };
    keep(&dir, &project, &run, known.contents.config.as_deref()).map_err(|e| {
        format!("the deck could not keep the start on its volume: {e}. Nothing was started.")
    })?;
    Ok(RepositoryAnswer::Prepared(PreparedRepositoryStart {
        prepared: id,
        project_dir: project.to_string_lossy().into_owned(),
        news,
    }))
}

/// Write `run` and its project file, read only from here on.
fn keep(dir: &Path, project: &Path, run: &Run, config: Option<&str>) -> std::io::Result<()> {
    use crate::platform::fsperm::ensure_owner_only_dir;
    let own = project.parent().unwrap_or(project);
    for folder in [&dir.join(FOLDER), own, project] {
        std::fs::create_dir_all(folder)?;
        ensure_owner_only_dir(folder)?;
    }
    if let Some(config) = config {
        let at = project.join(CONFIG_FILE_NAME);
        super::cluster_state::write_owner_only(project, &at, config.as_bytes())?;
    }
    // Last: a folder without it is no run.
    let bytes = serde_json::to_vec_pretty(run)?;
    super::cluster_state::write_owner_only(own, &own.join(FILE), &bytes)
}

/// Why a start nobody approved waits.
fn waits(url: &str, verdict: &Verdict) -> String {
    let why = match verdict {
        Verdict::Changed(changes) => format!(
            "what decides what its agents may do changed since a person approved it: {}",
            changes.join("; ")
        ),
        _ => "no person has approved it on this deck".to_string(),
    };
    format!(
        "the deck does not start anything from {url} yet: {why}. A person has to start it once, \
         from the TUI or the desktop app. Nothing was started."
    )
}

/// Why `start` is refused to `agent`, once a person was asked to approve it,
/// with what comes next.
fn ask_a_person(verdict: &Verdict, start: WaitingStart, agent: &Asker) -> String {
    use crate::project_trust::{DECLINED_IN_DECK, REQUESTED_IN_DECK, REQUESTED_WILL_TELL};
    use crate::trust_requests::Raised;
    let why = waits(&start.url, verdict);
    let mut roles = start.permissions.roles.values();
    if roles.any(|role| holds_credential(&role.command)) {
        return format!("{why} It was not asked for: {CREDENTIAL_IN_A_COMMAND}");
    }
    match crate::trust_requests::raise_repository(start, agent.verb, agent.caller.as_ref()) {
        Some((Raised::Pending, true)) => {
            format!("{why} {REQUESTED_IN_DECK} {REQUESTED_WILL_TELL}")
        }
        Some((Raised::Pending, false)) => format!("{why} {REQUESTED_IN_DECK}"),
        Some((Raised::Declined, _)) => format!("{why} Do not retry it: {DECLINED_IN_DECK}."),
        Some((Raised::Full, _)) | None => why,
    }
}

/// Why `run`, whose folder is `project` when it is a team's, may start nothing
/// now; `None` when it may. A new start needs a person's approval of exactly
/// what it may do. A team that runs, which is when its orchestrator does, goes
/// on as it was approved, with further roles too, until the trust in its
/// repository is taken back. Blocking.
fn refused(
    registry: &AgentPtyRegistry,
    dir: &Path,
    run: &Run,
    project: Option<&Path>,
) -> Result<Option<Verdict>, String> {
    let runs = project.is_some_and(|project| registry.orchestrator_runs_in(project));
    if runs && trust::approved(dir, &run.url, &run.started)? {
        return Ok(None);
    }
    let verdict = trust::verdict(dir, &run.url, &run.started, &run.permissions)?;
    Ok(Some(verdict).filter(|verdict| !matches!(verdict, Verdict::Trusted { .. })))
}

/// Why nothing may be started for the team whose run's folder is `project`,
/// which `agent` asked for; a person is asked then. `None` when it may
/// ([`refused`]), and for any folder that is not a run's: the approvals of a deck on a
/// machine are checked elsewhere. Blocking.
pub(crate) fn team_waits(
    registry: &AgentPtyRegistry,
    project: &Path,
    agent: &Asker,
) -> Option<String> {
    if !is_run(registry, project) {
        return None;
    }
    let dir = state_dir(registry).ok()?;
    // One that cannot be read is refused at its start, with the reason.
    let run = load(&dir, run_of(project)?).ok()?;
    let verdict = refused(registry, &dir, &run, Some(project)).ok()??;
    let config = crate::project_config::load_project_config(project).ok()?;
    let Launch::Team(name) = &run.started.launch else {
        return None;
    };
    let what = What::Team(Some(name.clone()));
    let folder = run.started.folder.as_deref();
    let start = starts(config.as_ref(), folder, &what).ok()?.pop()?;
    // The run's own commit and permissions, which are what it starts with.
    let branch = run.source.branch.as_ref();
    let size = AgentSize::of_the_deck(registry);
    let mut waiting = start.waiting(&size, &run.url, branch, &run.commit, run.permissions);
    waiting.shown.give(run.given.as_ref());
    Some(ask_a_person(&verdict, waiting, agent))
}

/// How many images a refusal lists.
const MAX_IMAGES: usize = 10;

/// Why an agent may not name the image in `size` for a sandbox that works on
/// the repository at `url`; `None` when it may, or names none. The cluster's
/// nodes fetch an image from outside what an agent's own network reaches, so
/// an agent uses only one that a person put in force: the deck's, or one that
/// a person approved with this repository. What the project file says now is
/// no such image, since an agent can push that file. Blocking.
pub(crate) fn not_an_agents_image(
    registry: &AgentPtyRegistry,
    url: &str,
    size: &SizeSettings,
) -> Option<String> {
    let named = size.image.as_deref()?.trim();
    let approved = state_dir(registry).and_then(|dir| trust::approved_images(&dir, url));
    let approved = match approved {
        Ok(approved) => approved,
        Err(why) => return Some(format!("{why}.")),
    };
    let deck = AgentSize::of_the_deck(registry).image.map(|i| i.value);
    let mut may: Vec<String> = deck.into_iter().collect();
    for image in approved {
        if !may.contains(&image) {
            may.push(image);
        }
    }
    if may.iter().any(|image| image == named) {
        return None;
    }
    let more = may.len().saturating_sub(MAX_IMAGES);
    let mut listed: Vec<String> = may
        .iter()
        .take(MAX_IMAGES)
        .map(|image| format!("`{}`", shown(image)))
        .collect();
    if more > 0 {
        listed.push(format!("and {more} more"));
    }
    Some(format!(
        "an agent may name only an image that a person already chose, which here is {}. Leave \
         `--image` out, or ask the user to set another image for the deck or to approve one in \
         the repository's project file.",
        listed.join(", ")
    ))
}

/// [`not_an_agents_image`], for a worker of the team whose run's folder is
/// `project`. Blocking.
pub(crate) fn not_a_workers_image(
    registry: &AgentPtyRegistry,
    project: &Path,
    size: &SizeSettings,
) -> Option<String> {
    size.image.as_ref()?;
    let run = state_dir(registry).and_then(|dir| load(&dir, run_of(project).ok_or(UNKNOWN_RUN)?));
    match run {
        Ok(run) => not_an_agents_image(registry, &run.url, size),
        Err(why) => Some(why),
    }
}

/// Take back the trust in the repository at `url`. What runs goes on; nothing
/// more is started from it until a person starts it again.
pub(crate) fn revoke(registry: &Arc<AgentPtyRegistry>, url: &str) -> Result<bool, String> {
    let source = RepositorySource {
        url: url.to_string(),
        ..Default::default()
    };
    // The checkout says why a URL is refused, without repeating it.
    source.checkout()?;
    let url = source.canonical().ok_or(UNKNOWN_RUN)?;
    trust::revoke(&state_dir(registry)?, &url)
}

/// One thing a repository can start.
struct Start {
    started: Started,
    team: Option<OrchestrationConfig>,
    roles: Vec<OrchestrationRoleConfig>,
    setup: TeamSetup,
}

/// What of a repository whose project file is `config` is `what`, started in
/// `folder`: each team with roles, or the one named, or the one agent.
fn starts(
    config: Option<&ProjectConfig>,
    folder: Option<&str>,
    what: &What,
) -> Result<Vec<Start>, String> {
    let started = |launch| Started {
        launch,
        folder: folder.map(str::to_string),
    };
    let named = match what {
        What::Agent(command, agent) => {
            let declared = crate::agent_registry::ALL
                .iter()
                .find(|spec| Some(&spec.agent_type) == agent.as_ref())
                .and_then(|spec| spec.detect_basenames.first());
            let role = OrchestrationRoleConfig {
                name: String::new(),
                command: command.clone(),
                agent: declared.map(|name| name.to_string()),
                start: false,
                description: None,
                prompt_template: None,
                clear: false,
                size: None,
            };
            let kind = role.resolved_agent_type().map(|a| a.to_string());
            return Ok(vec![Start {
                started: started(Launch::Agent(kind.unwrap_or_default())),
                team: None,
                roles: vec![role],
                setup: TeamSetup::default(),
            }]);
        }
        What::Team(named) => named,
    };
    let config = config.ok_or_else(|| {
        format!("the repository has no {CONFIG_FILE_NAME} at its top, so it has no team to start")
    })?;
    let mut found: Vec<Start> = Vec::new();
    for team in config.orchestrations.iter().filter(|o| !o.roles.is_empty()) {
        if named.as_ref().is_some_and(|name| *name != team.name) {
            continue;
        }
        // Clients name the team and its roles back to the deck, so what they
        // are shown has to be the name.
        let mut names = team.roles.iter().map(|role| &role.name).chain([&team.name]);
        let safe = |name: &String| {
            name.len() <= MAX_NAME_BYTES
                && guarded(name) == *name
                && crate::untrusted_text::visible(name) == *name
        };
        if !names.all(safe) {
            return Err(UNSAFE_NAME.into());
        }
        for role in &team.roles {
            let description = role.description.as_deref().unwrap_or_default();
            for (what, text) in [
                ("command", role.command.as_str()),
                ("description", description),
            ] {
                if text.len() > MAX_COMMAND_BYTES {
                    return Err(format!(
                        "the {what} of role {} in the repository's project file is longer than \
                         {MAX_COMMAND_BYTES} bytes: shorten it. Nothing was started.",
                        role.name
                    ));
                }
            }
            if let Some((what, why)) = role.size.as_ref().and_then(sizes::refused) {
                return Err(format!(
                    "the {what} of role {} in the repository's project file is not one: {why}. \
                     Nothing was started.",
                    role.name
                ));
            }
        }
        let started = started(Launch::Team(team.name.clone()));
        if found.iter().any(|one| one.started == started) {
            return Err(format!(
                "the repository's project file has two teams called {:?}, so the deck cannot tell \
                 which one to start",
                team.name
            ));
        }
        usable(team_branches::preview(&team.into(), &team.branches))
            .map_err(|why| format!("team {}: {why}", crate::untrusted_text::visible(&team.name)))?;
        found.push(Start {
            started,
            team: Some(team.clone()),
            roles: team.roles.clone(),
            setup: TeamSetup {
                on_demand: team.on_demand,
                worker_response_timeout_minutes: Some(config.worker_response_timeout_minutes),
                branches: Some(team.branches.clone()),
            },
        });
    }
    if let (Some(name), true) = (named, found.is_empty()) {
        return Err(format!("the repository has no team called {}", shown(name)));
    }
    Ok(found)
}

/// `branches`, or why a team cannot have them, as a start is refused.
fn usable(branches: Result<TeamBranches, String>) -> Result<TeamBranches, String> {
    branches.map_err(|why| format!("{why}. Nothing was started."))
}

impl Start {
    fn permissions(&self, registry: &AgentPtyRegistry, known: &Known) -> Permissions {
        Permissions::of(
            &known.contents,
            &self.roles,
            self.setup.clone(),
            known.folder.as_deref(),
            &registry.credentials(),
        )
    }

    /// This start of the repository at `url`, at `commit`, whose roles may do
    /// `permissions`, on a deck whose default size is `size`.
    fn waiting(
        &self,
        size: &AgentSize,
        url: &str,
        branch: Option<&String>,
        commit: &str,
        permissions: Permissions,
    ) -> WaitingStart {
        let team = self.team.as_ref();
        let start = team.map(|team| team.live_orchestrator_seat([]));
        let roles = self
            .roles
            .iter()
            .enumerate()
            .map(|(at, role)| {
                let may = permissions
                    .roles
                    .get(&role.name)
                    .cloned()
                    .unwrap_or_default();
                RepositoryRole {
                    name: role.name.clone(),
                    start: start == Some(at),
                    agent: may.agent,
                    command: shown(&may.command),
                    description: role.description.as_deref().map(shown),
                    credentials: may.credentials,
                    files: may.files.keys().map(|path| shown(path)).collect(),
                    any_change: may.tree.map(|_| format!("its {}", trust::ANY_CHANGE)),
                    size: role_size(size, role),
                    project_image: may.image,
                }
            })
            .collect();
        WaitingStart {
            url: url.to_string(),
            branch: branch.cloned(),
            commit: commit.to_string(),
            shown: RepositoryStart {
                orchestration: team.map(|team| team.name.clone()),
                folder: self.started.folder.clone(),
                default: team.is_some_and(|team| team.default),
                on_demand: team.is_some_and(|team| team.on_demand),
                branches: team.map(|team| team.branches.clone()),
                digest: trust::digest(url, commit, &self.started, &permissions),
                roles,
                ..RepositoryStart::default()
            },
            started: self.started.clone(),
            permissions,
        }
    }
}

/// The size and image of `role` as its project file has them, over the deck's.
fn role_size(deck: &AgentSize, role: &OrchestrationRoleConfig) -> AgentSize {
    let mut size = deck.clone();
    // Checked when the file was read ([`starts`]).
    if let Some(Ok(own)) = role.size.as_ref().map(sizes::checked) {
        size.over(&own, GivenBy::Project);
    }
    size
}

fn state_dir(registry: &AgentPtyRegistry) -> Result<PathBuf, String> {
    registry
        .cluster_state()
        .map(|state| state.dir().to_path_buf())
        .ok_or_else(|| NO_STATE.to_string())
}

/// The id of the run whose project folder `project` is.
fn run_of(project: &Path) -> Option<&str> {
    let own = project.parent()?;
    let of_runs = own.parent()?.file_name()? == FOLDER;
    let id = own.file_name()?.to_str()?;
    (of_runs && is_id(id)).then_some(id)
}

/// Whether `project` is the folder of a run of this deck, a cluster deck.
/// What a team there may do is decided by its repository's trust, at each
/// start ([`admit`]), and not by the approvals a deck on a machine keeps for
/// its own folders.
pub(crate) fn is_run(registry: &AgentPtyRegistry, project: &Path) -> bool {
    registry.deck_kind().is_cluster()
        && state_dir(registry).is_ok_and(|dir| is_run_in(&dir, project))
}

fn is_run_in(state: &Path, project: &Path) -> bool {
    run_of(project)
        .is_some_and(|id| project.parent() == Some(state.join(FOLDER).join(id).as_path()))
}

fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn load(dir: &Path, id: &str) -> Result<Run, String> {
    if !is_id(id) {
        return Err(UNKNOWN_RUN.into());
    }
    let own = dir.join(FOLDER).join(id);
    let bytes =
        super::cluster_state::read_trusted(&own.join(FILE)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => UNKNOWN_RUN.to_string(),
            _ => format!("the deck cannot read the start it prepared ({e}). Nothing was started."),
        })?;
    serde_json::from_slice(&bytes).map_err(|_| UNKNOWN_RUN.to_string())
}

/// What a start of the prepared run `id` runs, for a client that names only
/// the run and the role.
pub(crate) struct Prepared {
    pub role: OrchestrationRoleConfig,
    /// The orchestrator's first message.
    pub context: Option<String>,
}

/// The role `membership` names of the team run `id`, as its pinned project
/// file has it. `None` for a run of a single agent, whose start says all.
pub(crate) fn role(
    registry: &AgentPtyRegistry,
    id: &str,
    membership: Option<&TabMembership>,
) -> Result<Option<Prepared>, String> {
    let run = load(&state_dir(registry)?, id)?;
    let Launch::Team(_) = run.started.launch else {
        return Ok(None);
    };
    let (_, role) = seat(registry, &run, id, membership)?;
    let context = is_start(membership).then(|| run.context.clone()).flatten();
    Ok(Some(Prepared { role, context }))
}

/// The orchestrator's first message in the team run whose folder is
/// `project`, and the branch its work comes together on.
pub(crate) fn first_message(
    registry: &AgentPtyRegistry,
    project: &Path,
) -> Result<(String, String), String> {
    let (run, team, patterns, key) = branches_in(registry, project).ok_or(UNKNOWN_RUN)?;
    let branches = usable(team_branches::of_run(&(&team).into(), &patterns, &key))?;
    Ok((run.context.ok_or(UNKNOWN_RUN)?, branches.base))
}

/// What the coordinator in `pane` of a team started from a repository is told
/// again after its conversation was compacted or cleared: its first message,
/// which is its role and its task, as the deck keeps it with the run. `None`
/// for any other agent.
pub(crate) fn told_again(registry: &AgentPtyRegistry, pane: &str) -> Option<String> {
    let mut records = registry.agent_records().into_iter();
    let record = records.find(|r| r.pane_id_env.as_deref() == Some(pane))?;
    let membership = record.tab_membership.filter(|m| is_start(Some(m)))?;
    let TabMembership::Orchestration {
        orchestration_cwd: Some(project),
        ..
    } = membership
    else {
        return None;
    };
    let project = Path::new(&project);
    if !is_run(registry, project) {
        return None;
    }
    let context = load(&state_dir(registry).ok()?, run_of(project)?)
        .ok()?
        .context?;
    Some(format!("{TOLD_AGAIN}\n\n{context}"))
}

fn is_start(membership: Option<&TabMembership>) -> bool {
    matches!(
        membership,
        Some(TabMembership::Orchestration {
            is_start_role: true,
            ..
        })
    )
}

/// The seat in the team of run `id` that `membership` takes: the role's name
/// in its project file, which an instance's own differs from, and the role.
fn seat(
    registry: &AgentPtyRegistry,
    run: &Run,
    id: &str,
    membership: Option<&TabMembership>,
) -> Result<(String, OrchestrationRoleConfig), String> {
    let (
        Launch::Team(team),
        Some(TabMembership::Orchestration {
            name,
            role_index,
            is_start_role,
            orchestration_cwd: Some(project),
            ..
        }),
    ) = (&run.started.launch, membership)
    else {
        return Err(NOT_THE_RUNS.into());
    };
    let project = Path::new(project);
    let ours = state_dir(registry)?.join(FOLDER).join(id);
    if name != team || project.parent() != Some(ours.as_path()) {
        return Err(NOT_THE_RUNS.into());
    }
    let team = team_in(project, team).ok_or(UNKNOWN_RUN)?;
    let role = team.roles.get(*role_index).ok_or(NOT_THE_RUNS)?;
    if *is_start_role != (*role_index == team.live_orchestrator_seat([])) {
        return Err(NOT_THE_RUNS.into());
    }
    Ok((role.name.clone(), role.clone()))
}

/// The team called `name` in the run's folder `project`, as pinned there.
fn team_in(project: &Path, name: &str) -> Option<OrchestrationConfig> {
    let config = crate::project_config::load_project_config(project).ok()??;
    let mut teams = config.orchestrations.into_iter();
    teams.find(|team| team.name == name && !team.roles.is_empty())
}

/// The team whose run's folder is `project`, how its branches are named and
/// what names its run in them. `None` for any other folder.
fn branches_in(
    registry: &AgentPtyRegistry,
    project: &Path,
) -> Option<(Run, OrchestrationConfig, BranchPatterns, String)> {
    if !is_run(registry, project) {
        return None;
    }
    let id = run_of(project)?;
    let run = load(&state_dir(registry).ok()?, id).ok()?;
    let (Launch::Team(name), Some(patterns)) = (&run.started.launch, run.branches.clone()) else {
        return None;
    };
    let team = team_in(project, name)?;
    Some((run, team, patterns, run_key(id)))
}

/// The branches of the task `worker` is given, or reports, in the team whose
/// run's folder is `project`; `None` for a team that has none of the deck's.
/// Blocking.
pub(crate) fn worker_branches(
    registry: &AgentPtyRegistry,
    project: &Path,
    worker: &str,
) -> Option<WorkerBranches> {
    let (_, team, patterns, key) = branches_in(registry, project)?;
    let joined = joined(project.parent()?).ok()?;
    team_branches::of_worker(&(&team).into(), &patterns, joined, worker, &key).ok()
}

/// Held while a run's [`JOINED`] is read and written.
static JOINING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What [`JOINED`] holds for the run whose own folder is `run`.
fn joined(run: &Path) -> Result<Vec<(String, String)>, String> {
    let why = match super::cluster_state::read_trusted(&run.join(JOINED)) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(joined) => return Ok(joined),
            Err(e) => e.to_string(),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => e.to_string(),
    };
    Err(format!(
        "the deck cannot read the branches of this run ({why})"
    ))
}

/// What closing `panes` leaves in the repository, when they are the whole of
/// a team that has branches there, or the one agent of a
/// dispatch. Blocking.
pub(crate) fn left_branches(
    registry: &AgentPtyRegistry,
    panes: &[String],
) -> Option<super::repository::LeftBranches> {
    // One dispatched agent, which was told to push to a branch of its own.
    if let [pane] = panes {
        let units = registry.dispatched_units();
        let mut units = units.live();
        let unit = units.find(|unit| match &unit.kind {
            UnitKind::Single { pane_id, .. } => pane_id == pane,
            UnitKind::Orchestration { .. } => false,
        });
        if let Some(unit) = unit {
            return Some(super::repository::LeftBranches {
                url: unit.place(),
                branches: vec![unit.branch.clone()],
            });
        }
    }
    // Also one that ended, or never started: its branches may be there.
    // Any of the team says which run it is, since the others may be closed.
    let (project, team) = panes.iter().find_map(|pane| {
        let record = registry.agent_record_any(&registry.agent_id_for_pane_any(pane)?)?;
        match record.tab_membership? {
            TabMembership::Orchestration {
                orchestration_cwd: Some(project),
                orchestration_id: team,
                ..
            } => Some((project, team)),
            _ => None,
        }
    })?;
    // While another of the team runs on, it uses them.
    let runs_on = registry.agent_records().into_iter().any(|record| {
        let of_the_team = matches!(&record.tab_membership, Some(TabMembership::Orchestration {
            orchestration_id, ..
        }) if *orchestration_id == team);
        let closes = |pane: &String| panes.contains(pane);
        of_the_team && !record.pane_id_env.as_ref().is_some_and(closes)
    });
    if runs_on {
        return None;
    }
    let project = Path::new(&project);
    let (run, team, patterns, key) = branches_in(registry, project)?;
    let team = Team::from(&team);
    let mut branches = team_branches::of_run(&team, &patterns, &key)
        .ok()?
        .claimed(team.on_demand);
    let joined = joined(project.parent()?)
        .inspect_err(|why| tracing::warn!(why, "a close cannot name its team's branches"))
        .ok()?;
    branches.extend(joined.into_iter().map(|(_, branch)| branch));
    Some(super::repository::LeftBranches {
        url: run.url,
        branches,
    })
}

/// The branches `membership`'s agent has its host create before it starts:
/// the orchestrator all those of the run `id`, and a worker that joined it its
/// own, which no other worker of the run has.
fn new_branches(
    dir: &Path,
    run: &Run,
    id: &str,
    membership: Option<&TabMembership>,
) -> Result<Option<NewBranches>, String> {
    let (
        Launch::Team(name),
        Some(patterns),
        Some(TabMembership::Orchestration {
            role_name,
            is_start_role,
            orchestration_cwd: Some(project),
            ..
        }),
    ) = (&run.started.launch, &run.branches, membership)
    else {
        return Ok(None);
    };
    let config = team_in(Path::new(project), name).ok_or(UNKNOWN_RUN)?;
    let (team, key) = (Team::from(&config), run_key(id));
    let claimed = usable(team_branches::of_run(&team, patterns, &key))?.claimed(team.on_demand);
    if *is_start_role {
        return Ok(Some(NewBranches {
            run: key,
            names: claimed,
            from: None,
        }));
    }
    let at = dir.join(FOLDER).join(id);
    let _joining = JOINING.lock().unwrap_or_else(|e| e.into_inner());
    let asked = joined(&at).and_then(|mut joined| {
        let WorkerBranches { base, own } =
            team_branches::of_worker(&team, patterns, joined.clone(), role_name, &key)?;
        if claimed.contains(&own) {
            return Ok(None);
        }
        // Kept before its host asks for it, so no other worker gets it.
        let has = (role_name.clone(), own.clone());
        if !joined.contains(&has) {
            joined.push(has);
            let bytes = serde_json::to_vec(&joined).map_err(|e| e.to_string())?;
            super::cluster_state::write_owner_only(&at, &at.join(JOINED), &bytes)
                .map_err(|e| format!("the deck cannot keep the branches of this run ({e})"))?;
        }
        Ok(Some(NewBranches {
            run: key,
            names: vec![own],
            from: Some(base),
        }))
    });
    asked.map_err(|why| format!("{why}. Nothing was started."))
}

/// Whether the deck may start `opts`, which names a run or is an agent of a
/// team that has one: it is the launch that was approved, and the run's
/// repository is trusted now, or its team runs already ([`refused`]). The launch then clones the run's commit, with
/// nothing of the client's in its environment but its pane's id, and carries
/// what it was approved as and the size of its sandbox. Blocking.
pub(crate) fn admit(
    registry: &AgentPtyRegistry,
    opts: &mut SpawnOptions<'_>,
) -> Result<Option<(ApprovedStart, AgentSize)>, String> {
    let team = match &opts.tab_membership {
        Some(TabMembership::Orchestration {
            orchestration_cwd: Some(project),
            ..
        }) => run_of(Path::new(project)).map(str::to_string),
        _ => None,
    };
    let named = opts.repository.as_ref().map(|from| from.prepared.clone());
    let shell = opts
        .command
        .is_none_or(crate::dispatch::opens_an_interactive_shell);
    let id = match (named, team) {
        // No preparation helps a shell.
        (Some(None), _) if shell => return Err(super::repository::NOT_FOR_SHELLS.into()),
        (Some(None), _) => return Err(PREPARE_FIRST.into()),
        (Some(Some(id)), _) | (None, Some(id)) => id,
        // No repository at all: the start's own check says so.
        (None, None) => return Ok(None),
    };
    let title = match &opts.tab_membership {
        Some(TabMembership::Orchestration { display_title, .. }) => display_title.as_deref(),
        _ => None,
    };
    let mut called = [opts.display_name, title].into_iter().flatten();
    if called.any(holds_credential) {
        return Err(CREDENTIAL_IN_A_START.into());
    }
    let dir = state_dir(registry)?;
    let run = load(&dir, &id)?;
    let deck = AgentSize::of_the_deck(registry);
    let (name, mut size) = match (&run.started.launch, &opts.tab_membership) {
        (Launch::Agent(_), None) => (String::new(), deck),
        (_, membership) => {
            let (name, role) = seat(registry, &run, &id, membership.as_ref())?;
            (name, role_size(&deck, &role))
        }
    };
    // The one closest to the start is last.
    let by_person = |given: &&Given| given.by == GivenBy::Person;
    let given = run.given.as_ref();
    if let Some(given) = given.filter(|given| !by_person(given)) {
        size.over(&given.size, given.by);
    }
    if let Some(named) = opts.size.take() {
        size.over(&named, GivenBy::Orchestrator);
    }
    if let Some(given) = given.filter(by_person) {
        size.over(&given.size, given.by);
    }
    // It was checked when the agent named it; what a person approved may have
    // changed since.
    let by_agent = [GivenBy::Starter, GivenBy::Orchestrator];
    if let Some(image) = size.image.as_ref().filter(|i| by_agent.contains(&i.by)) {
        let named = SizeSettings {
            image: Some(image.value.clone()),
            ..SizeSettings::default()
        };
        if let Some(why) = not_an_agents_image(registry, &run.url, &named) {
            return Err(format!("{why} Nothing was started."));
        }
    }
    let approved = run.permissions.roles.get(&name).ok_or(NOT_THE_RUNS)?;
    let command = opts.command.unwrap_or_default();
    // An agent type that was not declared is the command's own.
    let agent = opts
        .agent_type
        .clone()
        .or_else(|| AgentType::from_command(opts.command));
    let credentials = trust::credentials_of(agent.as_ref(), &registry.credentials());
    let kind = agent.as_ref().map(|a| a.to_string()).unwrap_or_default();
    if approved.command != command || approved.agent != kind || approved.credentials != credentials
    {
        return Err(NOT_THE_RUNS.into());
    }
    let project = match &opts.tab_membership {
        Some(TabMembership::Orchestration {
            orchestration_cwd, ..
        }) => orchestration_cwd.as_deref().map(Path::new),
        _ => None,
    };
    if let Some(verdict) = refused(registry, &dir, &run, project)? {
        return Err(waits(&run.url, &verdict));
    }
    opts.cwd = None;
    let new_branches = new_branches(&dir, &run, &id, opts.tab_membership.as_ref())?;
    opts.repository = Some(RepositorySource {
        commit: Some(run.commit),
        prepared: Some(id),
        new_branches,
        ..run.source
    });
    // The shell a command runs in and the variables it reads could change
    // what it does; the deck adds its own after this.
    opts.env
        .retain(|(name, _)| name == crate::agent_pty::DOT_AGENT_DECK_PANE_ID);
    let approved = ApprovedStart {
        url: run.url,
        started: run.started,
        agent,
        credentials,
    };
    Ok(Some((approved, size)))
}

/// Whether the agent that was approved as `start` may be run again in the
/// sandbox it has: a person's approval of it is still there, for this version
/// of it or another, and the deck signs it in with what was approved. A new
/// sandbox is [`admit`]'s. Blocking.
pub(crate) fn may_run_again(
    registry: &AgentPtyRegistry,
    start: &ApprovedStart,
) -> Result<(), String> {
    if trust::approved(&state_dir(registry)?, &start.url, &start.started)? {
        let now = trust::credentials_of(start.agent.as_ref(), &registry.credentials());
        return match now == start.credentials {
            true => Ok(()),
            false => Err(NOT_THE_RUNS.into()),
        };
    }
    Err(format!(
        "the approval of {} was taken back, so the deck runs nothing more from it, and what runs \
         now was left alone. A person has to start it from the New agent form once.",
        start.url
    ))
}

/// The run `saved` was started from.
fn run_id(saved: &SavedAgent) -> Option<String> {
    match &saved.tab_membership {
        Some(TabMembership::Orchestration {
            orchestration_cwd, ..
        }) => run_of(Path::new(orchestration_cwd.as_ref()?)).map(str::to_string),
        _ => saved.run.clone(),
    }
}

/// The run of `saved`, when a person may start it again: a person started it,
/// and it is no worker. Blocking.
fn again(dir: &Path, saved: &SavedAgent) -> Option<Run> {
    let id = run_id(saved)?;
    let run = load(dir, &id).ok()?;
    let leads = match &saved.tab_membership {
        Some(TabMembership::Orchestration { is_start_role, .. }) => *is_start_role,
        _ => true,
    };
    (leads && !run.by_agent).then_some(run)
}

/// Whether the clients offer to start `saved` again: its start failed, or
/// (`ran`) it was stopped at its memory limit. Then no team is: its workers
/// can hold work that closing them would delete. Blocking.
pub(crate) fn can_start_again(dir: &Path, saved: &SavedAgent, ran: bool) -> bool {
    let team = matches!(
        saved.tab_membership,
        Some(TabMembership::Orchestration { .. })
    );
    !(ran && team) && again(dir, saved).is_some()
}

/// What agent `id`, which a person may start again, was given; with twice
/// the memory it had when it was stopped for using more. Blocking.
pub(crate) fn start_of(registry: &AgentPtyRegistry, id: &str) -> Result<StartAgain, String> {
    let dir = state_dir(registry)?;
    let view = registry.placement_view_of(id).unwrap_or_default();
    let failed = view.start_again;
    let agents = registry.cluster_state().map(|state| state.agents());
    let mut agents = agents.unwrap_or_default().into_iter();
    let saved = agents.find(|agent| agent.agent_id == id && failed);
    let saved = saved.ok_or(NOT_AGAIN)?;
    let run = again(&dir, &saved).ok_or(NOT_AGAIN)?;
    let team = match &run.started.launch {
        Launch::Team(name) => Some(name.clone()),
        Launch::Agent(_) => None,
    };
    let project = match &saved.tab_membership {
        Some(TabMembership::Orchestration {
            orchestration_cwd, ..
        }) => orchestration_cwd.clone(),
        _ => None,
    };
    let own = team
        .as_deref()
        .zip(project)
        .and_then(|(name, project)| team_in(Path::new(&project), name))
        .map(|team| team.branches);
    let name = match &saved.tab_membership {
        Some(TabMembership::Orchestration { display_title, .. }) => display_title.clone(),
        _ => saved.display_name.clone(),
    };
    let mut size = run
        .given
        .filter(|given| given.by == GivenBy::Person)
        .map(|given| given.size);
    let had = view.size.memory.filter(|_| view.out_of_memory);
    if let Some(had) = &had {
        let larger = super::sizes::twice(&had.value);
        size.get_or_insert_default().memory = larger.or_else(|| Some(had.value.clone()));
    }
    Ok(StartAgain {
        repository: run.source,
        command: team.is_none().then(|| saved.command.clone()).flatten(),
        orchestration: team,
        dispatcher: saved.authoring_kind == Some(crate::authoring_seeds::AuthoringKind::Dispatcher),
        name,
        task: run.task,
        branches: run.branches.filter(|named| Some(named) != own.as_ref()),
        size,
        stopped_at: had.map(|had| had.value),
    })
}

/// Delete the run `closed` was started from, unless one of `others`, the
/// agents the deck still has, was started from it too. Blocking.
pub(super) fn agent_gone<'a>(
    dir: &Path,
    closed: &SavedAgent,
    mut others: impl Iterator<Item = &'a SavedAgent>,
) {
    let Some(id) = run_id(closed).filter(|id| is_id(id)) else {
        return;
    };
    if !others.any(|agent| run_id(agent).as_ref() == Some(&id)) {
        delete(&dir.join(FOLDER).join(id));
    }
}

fn delete(run: &Path) {
    match std::fs::remove_dir_all(run) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(error = %e, "an unused start from a repository could not be deleted");
        }
        _ => {}
    }
}

/// Delete the runs nothing on the deck needs: one is kept while an agent
/// started from it is, and any for [`UNUSED_FOR`] after it was prepared.
pub(crate) fn prune(registry: &AgentPtyRegistry) {
    let Some(state) = registry.cluster_state() else {
        return;
    };
    let used: BTreeSet<String> = state.agents().iter().filter_map(run_id).collect();
    let old = |path: &Path| {
        let made = std::fs::symlink_metadata(path).and_then(|m| m.modified());
        made.is_ok_and(|made| made.elapsed().is_ok_and(|age| age >= UNUSED_FOR))
    };
    for entry in std::fs::read_dir(state.dir().join(FOLDER))
        .into_iter()
        .flatten()
        .flatten()
    {
        let id = entry.file_name().to_string_lossy().into_owned();
        if is_id(&id) && !used.contains(&id) && old(&entry.path()) {
            delete(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::cluster_state::ClusterState;
    use super::*;
    use crate::agent_link::frame::RepositoryContents;
    use spec::spec;

    const CONFIG: &str = r#"
        [[orchestrations]]
        name = "feature"
        on_demand = true
        [[orchestrations.roles]]
        name = "lead"
        command = "claude"
        start = true
        [[orchestrations.roles]]
        name = "coder"
        command = "codex"
        prompt_template = "Write the code."
        [[orchestrations]]
        name = "docs"
        default = true
        [[orchestrations.roles]]
        name = "writer"
        command = "pi"
        start = true
    "#;

    fn deck() -> (tempfile::TempDir, Arc<AgentPtyRegistry>) {
        let dir = crate::test_temp::tempdir().unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        registry.set_cluster_state(ClusterState::open(&dir.path().join("state")).unwrap());
        (dir, registry)
    }

    fn source(name: &str) -> RepositorySource {
        RepositorySource {
            url: format!("git@github.com:acme/{name}.git"),
            ..Default::default()
        }
    }

    /// The deck read repository `name` at commit `commit`, whose project file
    /// is `config` and which holds `files`.
    fn read(name: &str, commit: char, what: &What, config: &str, files: &[(&str, &str)]) -> Known {
        let known = || Known {
            url: format!("https://github.com/acme/{name}"),
            folder: None,
            read_for: what.read_for(),
            contents: RepositoryContents {
                branch: Some("main".into()),
                commit: commit.to_string().repeat(40),
                config: Some(config.into()),
                tree: String::new(),
                files: files
                    .iter()
                    .map(|(path, holds)| (path.to_string(), holds.to_string()))
                    .collect(),
            },
            config: Some(
                crate::project_config::parse_project_config(config, Path::new(name)).unwrap(),
            ),
        };
        bootstrap::remember(known());
        known()
    }

    fn view(registry: &AgentPtyRegistry, known: &Known, what: &What) -> RepositoryStart {
        let start = &starts(known.config.as_ref(), known.folder.as_deref(), what).unwrap()[0];
        let of = &known.contents;
        let permissions = start.permissions(registry, known);
        let size = AgentSize::default();
        let waiting = start.waiting(
            &size,
            &known.url,
            of.branch.as_ref(),
            &of.commit,
            permissions,
        );
        as_it_stands(&state_dir(registry).unwrap(), &waiting).unwrap()
    }

    /// Prepare what `ask` names, which the deck trusts by then.
    fn prepared(deck: &Arc<AgentPtyRegistry>, ask: Ask) -> PreparedRepositoryStart {
        match prepare_blocking(deck, ask).unwrap() {
            RepositoryAnswer::Prepared(run) => run,
            RepositoryAnswer::Asks(now) => panic!("it asks: {now:?}"),
        }
    }

    /// An agent of this deck that ran `pane spawn`.
    fn planner() -> Option<Asker> {
        Some(Asker {
            verb: "pane spawn",
            caller: Some(RefusedCaller::new("planner", "agent-1", "pane spawn")),
        })
    }

    fn ask(name: &str, known: &Known, what: &What, shown: &RepositoryStart, approved: bool) -> Ask {
        Ask {
            source: source(name),
            commit: known.contents.commit.clone(),
            digest: shown.digest.clone(),
            what: what.clone(),
            task: Some("Fix the build.".into()),
            branches: None,
            attended: Attendance::Attended,
            size: None,
            approve: approved.then_some(shown.revision),
            agent: None,
        }
    }

    fn seat_of(run: &PreparedRepositoryStart, at: usize, role: &str) -> TabMembership {
        TabMembership::Orchestration {
            name: "feature".into(),
            role_index: at,
            role_name: role.into(),
            is_start_role: at == 0,
            orchestration_cwd: Some(run.project_dir.clone()),
            display_title: None,
            orchestration_id: Some("o-1".into()),
        }
    }

    /// Ask for the start of `command` with `seat`, naming `prepared`; the
    /// repository it would be given.
    fn start(
        registry: &AgentPtyRegistry,
        command: &str,
        seat: Option<TabMembership>,
        from: Option<RepositorySource>,
    ) -> Result<Option<RepositorySource>, String> {
        let mut opts = SpawnOptions {
            command: Some(command),
            cwd: Some("/somewhere"),
            repository: from,
            size: None,
            display_name: None,
            rows: 24,
            cols: 80,
            env: Vec::new(),
            tab_membership: seat,
            agent_type: None,
            origin: None,
            work_id: None,
            pane_kind: None,
            authoring_kind: None,
        };
        admit(registry, &mut opts)?.expect("it is approved");
        assert_eq!(opts.cwd, None);
        Ok(opts.repository)
    }

    fn naming(name: &str, run: &PreparedRepositoryStart) -> Option<RepositorySource> {
        Some(RepositorySource {
            prepared: Some(run.prepared.clone()),
            ..source(name)
        })
    }

    /// The team of `run` runs: its orchestrator does.
    fn runs(deck: &AgentPtyRegistry, run: &PreparedRepositoryStart) {
        let id = deck.insert_idle_member_for_test(&run.prepared, "o-1", true);
        deck.set_test_member_orchestration_cwd(&id, run.project_dir.clone());
    }

    fn known_commit(commit: char) -> Option<String> {
        Some(commit.to_string().repeat(40))
    }

    fn feature() -> What {
        What::Team(Some("feature".into()))
    }

    /// Scenario: A team's repository is new to the deck. An agent's start of it is refused and says that a person has to start it once; so is one whose digest is not the one shown. A person approves it: the start is kept, and from then on the same team is prepared with nobody asked, until the trust is taken back. Then a person who presses Start in a review from before that starts nothing, whether the review called it approved or asked: the deck answers with the team as new, and an approval of that counts.
    #[spec("substrate/trust/006")]
    #[test]
    fn trust_006_a_team_waits_until_a_person_starts_it_once() {
        let (_dir, deck) = deck();
        let known = read("once", 'a', &feature(), CONFIG, &[(".mcp.json", "1")]);
        let shown = view(&deck, &known, &feature());
        assert_eq!(shown.trust, RepositoryTrust::New);
        assert_eq!(shown.orchestration.as_deref(), Some("feature"));
        assert!(shown.on_demand && !shown.default);
        assert_eq!(shown.roles[0].files, [".mcp.json"]);
        assert!(shown.roles[0].start && !shown.roles[1].start);

        let mut agents = ask("once", &known, &feature(), &shown, false);
        agents.agent = Some(Asker {
            verb: "pane spawn",
            caller: None,
        });
        let refused = prepare_blocking(&deck, agents).unwrap_err();
        assert!(refused.contains("A person has to start it once"));
        let mut another = ask("once", &known, &feature(), &shown, true);
        another.digest = "another".into();
        let refused = prepare_blocking(&deck, another).unwrap_err();
        assert_eq!(refused, NOT_WHAT_WAS_SHOWN);
        assert_eq!(view(&deck, &known, &feature()).trust, RepositoryTrust::New);

        prepared(&deck, ask("once", &known, &feature(), &shown, true));
        let trusted = view(&deck, &known, &feature());
        prepared(&deck, ask("once", &known, &feature(), &trusted, false));
        assert!(revoke(&deck, "https://github.com/Acme/Once").unwrap());
        assert!(!revoke(&deck, "https://github.com/acme/once").unwrap());
        for (from_before, approved) in [(&trusted, false), (&trusted, true), (&shown, true)] {
            let stale = ask("once", &known, &feature(), from_before, approved);
            let Ok(RepositoryAnswer::Asks(now)) = prepare_blocking(&deck, stale) else {
                panic!("started from a review made before the revoke");
            };
            assert_eq!(now.starts, [view(&deck, &known, &feature())]);
            assert_eq!(now.starts[0].trust, RepositoryTrust::New);
        }
        let now = view(&deck, &known, &feature());
        prepared(&deck, ask("once", &known, &feature(), &now, true));
    }

    /// Scenario: An agent asks a deck in a cluster to start a team no person approved. The refusal says that its approval was requested and that the agent will be told, and the deck lists the start once however often it is tried. A person starts the team: it is listed no more, and the agent that waited is told.
    #[spec("substrate/trust/015")]
    #[test]
    fn trust_015_an_agents_start_waits_for_a_person_who_is_asked_once() {
        use crate::trust_requests::{self, Answer, Posted};
        let (dir, deck) = deck();
        let told = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&told);
        trust_requests::install(
            tokio::sync::broadcast::channel(8).0,
            Some(Arc::new(move |notice| {
                sink.lock()
                    .unwrap()
                    .push((notice.pane_id.clone(), notice.answer));
                Posted::Delivered
            })),
            Some(dir.path().join("state")),
        );
        let known = read("asked", 'a', &feature(), CONFIG, &[]);
        let shown = view(&deck, &known, &feature());
        for _ in 0..2 {
            let mut ask = ask("asked", &known, &feature(), &shown, false);
            ask.agent = planner();
            let refused = prepare_blocking(&deck, ask).unwrap_err();
            assert!(refused.contains("requested in the deck"), "{refused}");
            assert!(refused.contains("You will get"), "{refused}");
        }
        let listed = trust_requests::list().unwrap().requests;
        assert_eq!(listed.len(), 1);
        assert!(listed[0].from_repository);
        assert_eq!(listed[0].orchestration, "team feature");
        assert_eq!(listed[0].project, "https://github.com/acme/asked");
        assert!(told.lock().unwrap().is_empty());

        prepared(&deck, ask("asked", &known, &feature(), &shown, true));
        assert!(trust_requests::list().unwrap().requests.is_empty());
        assert_eq!(
            *told.lock().unwrap(),
            [("planner".to_string(), Answer::Approved)]
        );
    }

    /// Scenario: An agent asks for a team with 1 CPU, and before a person answered asks for it again with 4 CPU. One start waits, and what a person reads says 4 CPU. Once it is approved, another size starts with nobody asked.
    #[spec("substrate/trust/015")]
    #[test]
    fn trust_015_a_person_reads_the_size_that_was_asked_for_last() {
        use crate::trust_requests;
        let (dir, deck) = deck();
        let channel = tokio::sync::broadcast::channel(8).0;
        trust_requests::install(channel, None, Some(dir.path().join("state")));
        let known = read("again", 'a', &feature(), CONFIG, &[]);
        let shown = view(&deck, &known, &feature());
        let with = |cpu: &str| {
            let mut ask = ask("again", &known, &feature(), &shown, false);
            ask.agent = planner();
            ask.size = Some(SizeSettings {
                cpu: Some(cpu.into()),
                ..SizeSettings::default()
            });
            prepare_blocking(&deck, ask)
        };
        for cpu in ["1", "4"] {
            with(cpu).unwrap_err();
            let listed = trust_requests::list().unwrap().requests;
            assert_eq!(listed.len(), 1);
            let read = review_waiting(&deck, listed[0].id, &shown.digest, None).unwrap();
            let size = &read.starts[0].roles[0].size;
            assert_eq!(size.cpu.as_ref().unwrap().value, cpu);
        }
        let id = trust_requests::list().unwrap().requests[0].id;
        review_waiting(&deck, id, &shown.digest, Some(shown.revision)).unwrap();
        assert!(with("8").is_ok());
        assert!(trust_requests::list().unwrap().requests.is_empty());
    }

    /// Scenario: An agent's team waits, and its branch moves on. Opening the approval shows the commit the agent asked for, not the branch's newest. An answer that names another digest is refused. A revoke while the review is open makes its approval stale: it is shown again and waits on. Approved as it stands, the agent is told and nothing waits; answered once more it is refused, and nothing is approved by that.
    #[spec("substrate/trust/015")]
    #[test]
    fn trust_015_an_answer_is_for_the_version_that_was_asked_about() {
        use crate::trust_requests;
        let (dir, deck) = deck();
        let channel = tokio::sync::broadcast::channel(8).0;
        trust_requests::install(channel, None, Some(dir.path().join("state")));
        let known = read("version", 'a', &feature(), CONFIG, &[(".mcp.json", "1")]);
        let shown = view(&deck, &known, &feature());
        let mut asks = ask("version", &known, &feature(), &shown, false);
        asks.agent = planner();
        prepare_blocking(&deck, asks).unwrap_err();
        read("version", 'b', &feature(), CONFIG, &[(".mcp.json", "2")]);

        let id = trust_requests::list().unwrap().requests[0].id;
        let review = |approve| review_waiting(&deck, id, &shown.digest, approve);
        let open = review(None).unwrap();
        assert_eq!(open.commit, "a".repeat(40));
        assert_eq!(open.starts, std::slice::from_ref(&shown));
        let another = review_waiting(&deck, id, "another", Some(shown.revision));
        assert_eq!(another.unwrap_err(), ANSWERED);

        revoke(&deck, "https://github.com/acme/version").unwrap();
        let now = review(Some(shown.revision)).unwrap();
        assert_eq!(now.starts[0].trust, RepositoryTrust::New);
        assert_eq!(trust_requests::list().unwrap().requests.len(), 1);

        let now = review(Some(now.starts[0].revision)).unwrap();
        assert!(matches!(
            now.starts[0].trust,
            RepositoryTrust::Trusted { .. }
        ));
        assert!(trust_requests::list().unwrap().requests.is_empty());
        revoke(&deck, "https://github.com/acme/version").unwrap();
        let revision = view(&deck, &known, &feature()).revision;
        assert_eq!(review(Some(revision)).unwrap_err(), ANSWERED);
        assert_eq!(view(&deck, &known, &feature()).trust, RepositoryTrust::New);
    }

    /// Scenario: A start is asked for with what looks like a token in its command, its task or a name. Whoever asks, it is refused in words that do not repeat it, and so is an agent's request for a team whose role's command in the repository holds one, and nothing waits. A pattern for its branches that holds one is refused too, though no role uses it, and one in the field that names a prepared start is not kept. Neither client nor agent may send more than the deck keeps.
    #[spec("substrate/trust/015")]
    #[test]
    fn trust_015_a_credential_is_not_kept_whoever_gives_it() {
        use crate::trust_requests;
        let (dir, deck) = deck();
        let channel = tokio::sync::broadcast::channel(8).0;
        trust_requests::install(channel, None, Some(dir.path().join("state")));
        let token = format!("ghp_{}", "a".repeat(36));
        let own = What::Agent(format!("claude --name {token}"), None);
        let task = format!("Push with {token}.");
        for (what, task) in [
            (own, None),
            (What::Team(Some(token.clone())), None),
            (feature(), Some(task.as_str())),
        ] {
            let refused = what.check(task, None).unwrap_err();
            assert!(refused.contains("holds a credential"), "{refused}");
            assert!(!refused.contains(&token), "{refused}");
        }

        let refused = feature().check(None, Some(&token)).unwrap_err();
        assert!(!refused.contains(&token), "{refused}");
        assert_eq!(feature().check(Some("Go."), Some("widgets")), Ok(()));

        let config = CONFIG.replace("\"codex\"", &format!("\"codex --name {token}\""));
        let known = read("holds", 'a', &feature(), &config, &[]);
        let shown = view(&deck, &known, &feature());
        let mut asks = ask("holds", &known, &feature(), &shown, false);
        asks.agent = planner();
        let refused = prepare_blocking(&deck, asks).unwrap_err();
        assert!(refused.contains(CREDENTIAL_IN_A_COMMAND), "{refused}");
        assert!(!refused.contains(&token), "{refused}");
        assert!(trust_requests::list().unwrap().requests.is_empty());
        assert_eq!(view(&deck, &known, &feature()).trust, RepositoryTrust::New);

        // Its orchestrator alone, so that no role uses the pattern `role`.
        let alone = CONFIG.split("[[orchestrations.roles]]").take(2);
        let alone = alone.collect::<Vec<_>>().join("[[orchestrations.roles]]");
        let known = read("alone", 'a', &feature(), &alone, &[]);
        let shown = view(&deck, &known, &feature());
        assert_eq!(shown.roles.len(), 1);
        let mut asks = ask("alone", &known, &feature(), &shown, true);
        asks.branches = Some(BranchPatterns {
            role: format!("{token}/{{run}}/{{role}}"),
            ..BranchPatterns::default()
        });
        let refused = prepare_blocking(&deck, asks).unwrap_err();
        assert!(refused.contains("holds a credential"), "{refused}");
        assert!(!refused.contains(&token), "{refused}");
        let mut asks = ask("alone", &known, &feature(), &shown, true);
        asks.source.prepared = Some(token.clone());
        let run = prepared(&deck, asks);
        let kept = dir.path().join("state").join(FOLDER).join(&run.prepared);
        let kept = std::fs::read_to_string(kept.join(FILE)).unwrap();
        assert!(!kept.contains(&token), "{kept}");

        for (what, task) in [
            (What::Agent("x".repeat(MAX_COMMAND_BYTES + 1), None), None),
            (What::Team(Some("x".repeat(MAX_NAME_BYTES + 1))), None),
            (feature(), Some("x".repeat(MAX_TASK_BYTES + 1))),
        ] {
            assert_eq!(what.check(task.as_deref(), None).unwrap_err(), TOO_LONG);
        }
    }

    /// Scenario: A team was approved and prepared at one commit. Its lead, its coder and an on-demand second coder are each started from that commit, with no folder of the deck's. A start with another command, another role's seat, no preparation or an unknown one is refused, and the orchestrator is told its role and its task.
    #[spec("substrate/trust/007")]
    #[test]
    fn trust_007_a_prepared_team_starts_what_was_approved_at_its_commit() {
        let (_dir, deck) = deck();
        let known = read("pinned", 'a', &feature(), CONFIG, &[]);
        let shown = view(&deck, &known, &feature());
        let run = prepared(&deck, ask("pinned", &known, &feature(), &shown, true));
        let project = Path::new(&run.project_dir);
        assert_eq!(project.file_name().unwrap(), "pinned");

        let from = |command: &str, seat: TabMembership, named: bool| {
            let from = named.then(|| naming("pinned", &run)).flatten();
            start(&deck, command, Some(seat), from)
        };
        for (command, seat, named) in [
            ("claude", seat_of(&run, 0, "lead"), true),
            ("codex", seat_of(&run, 1, "coder"), true),
            // What a delegate starts names no repository.
            ("codex", seat_of(&run, 1, "coder-2"), false),
        ] {
            let source = from(command, seat, named).unwrap().unwrap();
            assert_eq!(source.commit, Some("a".repeat(40)));
            assert_eq!(source.branch.as_deref(), Some("main"));
        }
        for (command, seat) in [
            ("codex --yolo", seat_of(&run, 1, "coder")),
            ("codex", seat_of(&run, 0, "lead")),
            ("codex", seat_of(&run, 7, "coder")),
        ] {
            assert_eq!(from(command, seat, true).unwrap_err(), NOT_THE_RUNS);
        }
        let unprepared = start(&deck, "claude", None, Some(source("pinned")));
        assert_eq!(unprepared.unwrap_err(), PREPARE_FIRST);
        let mut unknown = naming("pinned", &run).unwrap();
        for id in ["../../etc", &"0".repeat(32)] {
            unknown.prepared = Some(id.to_string());
            let refused = start(&deck, "claude", None, Some(unknown.clone()));
            assert_eq!(refused.unwrap_err(), UNKNOWN_RUN);
        }

        let lead = role(&deck, &run.prepared, Some(&seat_of(&run, 0, "lead")));
        let lead = lead.unwrap().unwrap();
        assert_eq!(lead.role.command, "claude");
        assert!(lead.context.unwrap().contains("Fix the build."));
        let coder = role(&deck, &run.prepared, Some(&seat_of(&run, 1, "coder")));
        assert!(coder.unwrap().unwrap().context.is_none());
    }

    /// Scenario: A project file gives one role a memory. A team of it is started by an agent that names 4Gi, by a person who names 1 CPU, and by a person who names nothing, and its orchestrator asks 32Gi for a worker. Each sandbox gets the number of whoever is closest to its start: the person before the orchestrator, then the agent that started the team, then the project file.
    #[spec("substrate/sizes/003")]
    #[test]
    // Only admitted, never run. linkage-check:allow-unpinned-emitter
    fn sizes_003_the_closest_to_the_start_names_the_size() {
        use GivenBy::*;
        let (_dir, deck) = deck();
        let config = CONFIG.replace(
            "command = \"codex\"",
            "command = \"codex\"\nsize = { cpu = 2, memory = \"16Gi\" }",
        );
        let known = read("sized", 'a', &feature(), &config, &[]);
        let shown = view(&deck, &known, &feature());
        let amount = |value: &str, by| {
            Some(sizes::Amount {
                value: value.into(),
                by,
            })
        };
        assert_eq!(shown.roles[0].size, AgentSize::default());
        assert_eq!(shown.roles[1].size.memory, amount("16Gi", Project));
        prepared(&deck, ask("sized", &known, &feature(), &shown, true));

        let numbers = |cpu: Option<&str>, memory: Option<&str>| {
            Some(SizeSettings {
                cpu: cpu.map(Into::into),
                memory: memory.map(Into::into),
                image: None,
            })
        };
        let run = |size, agent| {
            let mut ask = ask("sized", &known, &feature(), &shown, false);
            (ask.size, ask.agent) = (size, agent);
            prepared(&deck, ask)
        };
        let of = |run: &PreparedRepositoryStart, delegated| {
            let mut opts = SpawnOptions {
                command: Some("codex"),
                tab_membership: Some(seat_of(run, 1, "coder")),
                size: delegated,
                ..SpawnOptions::default()
            };
            let size = admit(&deck, &mut opts).unwrap().unwrap().1;
            (size.cpu.unwrap(), size.memory.unwrap())
        };
        let is = |value: &str, by| amount(value, by).unwrap();

        let plain = run(None, None);
        assert_eq!(of(&plain, None), (is("2", Project), is("16Gi", Project)));
        assert_eq!(
            of(&plain, numbers(None, Some("32Gi"))),
            (is("2", Project), is("32Gi", Orchestrator))
        );
        let dispatched = run(numbers(None, Some("4Gi")), planner());
        assert_eq!(of(&dispatched, None).1, is("4Gi", Starter));
        assert_eq!(
            of(&dispatched, numbers(None, Some("32Gi"))).1,
            is("32Gi", Orchestrator)
        );
        let persons = run(numbers(Some("1"), None), None);
        assert_eq!(
            of(&persons, numbers(Some("8"), Some("32Gi"))),
            (is("1", Person), is("32Gi", Orchestrator))
        );

        let mut bad = ask("sized", &known, &feature(), &shown, false);
        bad.size = numbers(Some("0"), None);
        let refused = prepare_blocking(&deck, bad).unwrap_err();
        assert_eq!(
            refused,
            "CPU: it is not more than zero. Nothing was started."
        );
        let config = config.replace("16Gi", "plenty");
        let known = read("sized", 'b', &feature(), &config, &[]);
        let refused = starts(known.config.as_ref(), None, &feature())
            .err()
            .unwrap();
        assert!(refused.contains("the size of role coder"), "{refused}");
        assert!(!refused.contains("plenty"), "{refused}");
    }

    /// Scenario: A trusted team's project file gives a role another size. The team starts with nobody asked, and the start says that the size changed.
    #[spec("substrate/sizes/003")]
    #[test]
    fn sizes_003_a_changed_size_is_news_and_does_not_ask() {
        let (_dir, deck) = deck();
        let known = read("resized", 'a', &feature(), CONFIG, &[]);
        let shown = view(&deck, &known, &feature());
        prepared(&deck, ask("resized", &known, &feature(), &shown, true));
        let config = CONFIG.replace(
            "command = \"codex\"",
            "command = \"codex\"\nsize = { cpu = 1.5 }",
        );
        let known = read("resized", 'b', &feature(), &config, &[]);
        let shown = view(&deck, &known, &feature());
        let news = vec!["role coder's size changed".to_string()];
        assert_eq!(shown.trust, RepositoryTrust::Trusted { news });
    }

    /// An agent of `run`, in `seat`, whose start failed.
    fn failed(id: &str, run: &PreparedRepositoryStart, seat: Option<TabMembership>) -> SavedAgent {
        let run_of_agent = seat.is_none().then(|| run.prepared.clone());
        serde_json::from_value(serde_json::json!({
            "agent_id": id, "capability": "cap", "rows": 24, "cols": 80, "env": [],
            "command": "claude", "tab_membership": seat, "run": run_of_agent,
            "host": {"kind": "actor", "name": format!("d1-p{id}-c")},
            "session_key": id.repeat(64), "generation": 1, "started": false,
            "failed": {"why": "no room"},
        }))
        .unwrap()
    }

    /// Scenario: A person starts a team and one agent, and an agent starts the team too; none of them starts. The person's two can be started again, and the agent's, and the person's team's coder, cannot.
    #[spec("substrate/start/024")]
    #[test]
    fn start_024_only_a_persons_start_is_made_again() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let dir = tmp.path().join("state");
        let deck = crate::agent_pty::cluster_registry_for_test(tmp.path());
        deck.set_cluster_state(ClusterState::open(&dir).unwrap());
        let known = read("again", 'a', &feature(), TEAM, &[]);
        let shown = view(&deck, &known, &feature());
        let team = prepared(&deck, ask("again", &known, &feature(), &shown, true));
        let mut by_agent = ask("again", &known, &feature(), &shown, false);
        by_agent.agent = planner();
        let by_agent = prepared(&deck, by_agent);
        let one = What::Agent("claude".into(), None);
        let known = read("again", 'a', &one, "", &[]);
        let shown = view(&deck, &known, &one);
        let one = prepared(&deck, ask("again", &known, &one, &shown, true));

        let lead = |run| failed("1", run, Some(seat_of(run, 0, "lead")));
        assert!(can_start_again(&dir, &lead(&team), false));
        assert!(can_start_again(&dir, &failed("2", &one, None), false));
        assert!(!can_start_again(&dir, &lead(&by_agent), false));
        let coder = failed("3", &team, Some(seat_of(&team, 1, "coder")));
        assert!(!can_start_again(&dir, &coder, false));
    }

    /// Scenario: A person starts a team and one agent, and an agent starts one, too. All of them ran, and were stopped at their memory limit. The person's one agent can be started again; the agent's cannot, and neither can the team, whose workers may hold work.
    #[spec("substrate/memory/007")]
    #[test]
    fn memory_007_one_agent_of_a_persons_is_started_again_after_it_ran() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let dir = tmp.path().join("state");
        let deck = crate::agent_pty::cluster_registry_for_test(tmp.path());
        deck.set_cluster_state(ClusterState::open(&dir).unwrap());
        let known = read("ran", 'a', &feature(), TEAM, &[]);
        let shown = view(&deck, &known, &feature());
        let team = prepared(&deck, ask("ran", &known, &feature(), &shown, true));
        let one = What::Agent("claude".into(), None);
        let known = read("ran", 'a', &one, "", &[]);
        let shown = view(&deck, &known, &one);
        let by_person = prepared(&deck, ask("ran", &known, &one, &shown, true));
        let mut by_agent = ask("ran", &known, &one, &shown, false);
        by_agent.agent = planner();
        let by_agent = prepared(&deck, by_agent);
        let ran = |id, run, seat| {
            let mut agent = failed(id, run, seat);
            (agent.started, agent.failed) = (true, None);
            agent
        };
        assert!(can_start_again(&dir, &ran("1", &by_person, None), true));
        assert!(!can_start_again(&dir, &ran("2", &by_agent, None), true));
        let lead = ran("3", &team, Some(seat_of(&team, 0, "lead")));
        assert!(!can_start_again(&dir, &lead, true));
    }

    /// Scenario: A person starts a team, and it does not start. Its coder is closed and what was prepared for the team stays, as its orchestrator is still there; with the orchestrator closed it is gone at once, however new it is. Another start that nothing was started from yet stays.
    #[spec("substrate/start/028")]
    #[test]
    fn start_028_what_was_prepared_goes_with_its_last_agent() {
        let (tmp, deck) = deck();
        let runs = tmp.path().join("state").join(FOLDER);
        let known = read("goes", 'a', &feature(), TEAM, &[]);
        let shown = view(&deck, &known, &feature());
        let team = prepared(&deck, ask("goes", &known, &feature(), &shown, true));
        let trusted = view(&deck, &known, &feature());
        let unused = prepared(&deck, ask("goes", &known, &feature(), &trusted, false));
        let state = deck.cluster_state().unwrap();
        let mut lead = failed("1", &team, Some(seat_of(&team, 0, "lead")));
        lead.failed.as_mut().unwrap().host_gone = true;
        let coder = failed("2", &team, Some(seat_of(&team, 1, "coder")));
        for agent in [&lead, &coder] {
            state.save(agent.clone()).unwrap();
        }
        state.close(&coder.session_key).unwrap();
        state.ended(&coder.session_key, &Ok(()));
        assert!(runs.join(&team.prepared).exists(), "its lead is there");
        state.close(&lead.session_key).unwrap();
        assert!(!runs.join(&team.prepared).exists());
        assert!(runs.join(&unused.prepared).exists());
    }

    /// Scenario: A team did not start, and a person starts it again. The deck stops after the new start was prepared, again after the old team's coder was closed, and once more after its orchestrator was. Until the orchestrator is closed the team can still be started again, its run kept however old it is; then the old run goes, and the new one is there to start from.
    #[spec("substrate/start/025")]
    #[test]
    fn start_025_a_deck_that_stops_while_a_team_is_replaced_still_offers_it() {
        let (tmp, deck) = deck();
        let dir = tmp.path().join("state");
        let known = read("stops", 'a', &feature(), TEAM, &[]);
        let shown = view(&deck, &known, &feature());
        let old = prepared(&deck, ask("stops", &known, &feature(), &shown, true));
        let lead = failed("1", &old, Some(seat_of(&old, 0, "lead")));
        let coder = failed("2", &old, Some(seat_of(&old, 1, "coder")));
        let state = deck.cluster_state().unwrap();
        state.save(lead.clone()).unwrap();
        state.save(coder.clone()).unwrap();
        let runs = dir.join(FOLDER);
        let old_run = std::fs::File::open(runs.join(&old.prepared)).unwrap();
        let long_ago = std::time::SystemTime::now() - 2 * UNUSED_FOR;
        old_run.set_modified(long_ago).unwrap();
        drop(state);
        drop(deck);
        let restarted = || {
            let deck = Arc::new(AgentPtyRegistry::new());
            deck.set_cluster_state(ClusterState::open(&dir).unwrap());
            prune(&deck);
            deck
        };
        let offered = |deck: &AgentPtyRegistry| {
            let agents = deck.cluster_state().unwrap().agents();
            let offered = agents
                .iter()
                .filter(|saved| can_start_again(&dir, saved, false));
            offered.map(|a| a.agent_id.clone()).collect::<Vec<_>>()
        };

        let deck = restarted();
        assert_eq!(offered(&deck), ["1"]);
        let trusted = view(&deck, &known, &feature());
        let new = prepared(&deck, ask("stops", &known, &feature(), &trusted, false));
        drop(deck);
        for closed in [&coder, &lead] {
            let deck = restarted();
            assert_eq!(offered(&deck), ["1"], "before {} goes", closed.agent_id);
            let state = deck.cluster_state().unwrap();
            state.forget(&closed.session_key).unwrap();
        }
        let deck = restarted();
        assert_eq!(offered(&deck), Vec::<String>::new());
        assert!(!runs.join(&old.prepared).exists());
        let lead = start(&deck, "claude", Some(seat_of(&new, 0, "lead")), None);
        assert!(lead.unwrap().is_some());
    }

    /// Scenario: The size a trusted team asks for its coder changes, and an agent starts the team: the agent is told. A person who reviews the team afterwards is still shown the change, and once they start it themselves the next review shows none.
    #[spec("substrate/trust/020")]
    #[test]
    fn trust_020_a_change_an_agent_was_told_stays_news_for_a_person() {
        let (_dir, deck) = deck();
        let known = read("told", 'a', &feature(), CONFIG, &[]);
        let shown = view(&deck, &known, &feature());
        prepared(&deck, ask("told", &known, &feature(), &shown, true));
        let config = CONFIG.replace(
            "command = \"codex\"",
            "command = \"codex\"\nsize = { cpu = 1.5 }",
        );
        let known = read("told", 'b', &feature(), &config, &[]);
        let shown = view(&deck, &known, &feature());
        let news = vec!["role coder's size changed".to_string()];
        let mut by_agent = ask("told", &known, &feature(), &shown, false);
        by_agent.agent = planner();
        assert_eq!(prepared(&deck, by_agent).news, news);
        let shown = view(&deck, &known, &feature());
        assert_eq!(shown.trust, RepositoryTrust::Trusted { news: news.clone() });
        let by_person = ask("told", &known, &feature(), &shown, false);
        assert_eq!(prepared(&deck, by_person).news, news);
        let shown = view(&deck, &known, &feature());
        assert_eq!(shown.trust, RepositoryTrust::Trusted { news: Vec::new() });
    }

    /// Scenario: A deck whose agents get 1 CPU and 2Gi starts a team's coder, whose project file asks for 3 CPU. The sandbox is asked for with 3 CPU and the deck's memory.
    #[spec("substrate/sizes/003")]
    #[test]
    // The launch is built, never started. linkage-check:allow-unpinned-emitter
    fn sizes_003_the_sandbox_is_asked_for_with_the_agents_size() {
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = crate::agent_pty::cluster_registry_for_test(dir.path());
        deck.set_cluster_state(ClusterState::open(&dir.path().join("state")).unwrap());
        let settings = "[size]\ncpu = \"1\"\nmemory = \"2Gi\"\n";
        std::fs::write(deck.deck_network().settings_path(), settings).unwrap();
        let config = CONFIG.replace(
            "command = \"codex\"",
            "command = \"codex\"\nsize = { cpu = 3 }",
        );
        let known = read("placed", 'a', &feature(), &config, &[]);
        let shown = view(&deck, &known, &feature());
        let run = prepared(&deck, ask("placed", &known, &feature(), &shown, true));
        let mut opts = SpawnOptions {
            command: Some("codex"),
            tab_membership: Some(seat_of(&run, 1, "coder")),
            ..SpawnOptions::default()
        };
        let launch = crate::substrate::launch::build(&deck, &mut opts).unwrap();
        let asked = SizeSettings {
            cpu: Some("3".into()),
            memory: Some("2Gi".into()),
            image: None,
        };
        let transport = format!("{:?}", launch.transport_for_test());
        assert!(transport.contains(&format!("{asked:?}")), "{transport}");
    }

    fn image(name: &str) -> String {
        format!(
            "registry.example.com/{name}@sha256:{}",
            "1a2b3c4d".repeat(8)
        )
    }

    fn an_image(name: &str) -> Option<SizeSettings> {
        Some(SizeSettings {
            image: Some(image(name)),
            ..SizeSettings::default()
        })
    }

    /// [`CONFIG`], whose coder runs the image `name`.
    fn coder_runs(name: &str) -> String {
        let image = format!("command = \"codex\"\nimage = \"{}\"", image(name));
        CONFIG.replace("command = \"codex\"", &image)
    }

    /// Scenario: A person approved a team whose project file names no image. The file then names one for the coder: the deck asks again and says that the coder's image changed, an agent cannot start the team, and the review names the image and that the project file gave it. Approved, it starts; with another image it asks once more. An approval kept before there were images still counts for a team without one.
    #[spec("substrate/trust/021")]
    #[test]
    fn trust_021_a_changed_image_asks_again() {
        use crate::substrate::{repository::ResolvedRepository, repository_review};
        let (dir, deck) = deck();
        let known = read("imaged", 'a', &feature(), CONFIG, &[]);
        let shown = view(&deck, &known, &feature());
        prepared(&deck, ask("imaged", &known, &feature(), &shown, true));
        let kept = std::fs::read_to_string(dir.path().join("state").join("repository-trust.json"))
            .unwrap();
        assert!(!kept.contains("image\""), "nothing new is kept: {kept}");
        let shown = view(&deck, &known, &feature());
        assert!(matches!(shown.trust, RepositoryTrust::Trusted { .. }));

        for (commit, name) in [('b', "tools"), ('c', "other")] {
            let known = read("imaged", commit, &feature(), &coder_runs(name), &[]);
            let shown = view(&deck, &known, &feature());
            let changes = vec!["role coder's image changed".to_string()];
            assert_eq!(shown.trust, RepositoryTrust::Changed { changes });
            let mut by_agent = ask("imaged", &known, &feature(), &shown, false);
            by_agent.agent = planner();
            let refused = prepare_blocking(&deck, by_agent).unwrap_err();
            assert!(refused.contains("role coder's image changed"), "{refused}");

            let of = ResolvedRepository {
                url: known.url.clone(),
                branch: None,
                commit: known.contents.commit.clone(),
                starts: Vec::new(),
            };
            let coder = &repository_review::review(&of, &shown).roles[1];
            let said = coder.facts.iter().find(|fact| fact.label == "Image");
            let full = format!("{} (from the project file)", image(name));
            assert_eq!(said.unwrap().value, full);
            prepared(&deck, ask("imaged", &known, &feature(), &shown, true));
        }

        let bad = CONFIG.replace(
            "command = \"codex\"",
            "command = \"codex\"\nimage = \"a:1\"",
        );
        let known = read("imaged", 'd', &feature(), &bad, &[]);
        let refused = starts(known.config.as_ref(), None, &feature())
            .err()
            .unwrap();
        assert!(refused.contains("the image of role coder"), "{refused}");
        assert!(refused.contains("not pinned by digest"), "{refused}");
    }

    /// The review a person reads of `shown`, each role's facts by label.
    fn facts(shown: &RepositoryStart, role: usize, label: &str) -> Option<String> {
        use crate::substrate::{repository::ResolvedRepository, repository_review};
        let of = ResolvedRepository {
            url: "https://github.com/acme/widgets".into(),
            branch: None,
            commit: "a".repeat(40),
            starts: Vec::new(),
        };
        let role = repository_review::review(&of, shown).roles.remove(role);
        let mut facts = role.facts.into_iter();
        facts
            .find(|fact| fact.label == label)
            .map(|fact| fact.value)
    }

    /// Scenario: A project file names an image for a team's coder, and a person starts the team with another for this start. The review shows both in full: the image the coder runs, given for this start, and the one the project file names, which the approval grants and an agent may name from then on. Without another image, or with the same one, it shows one.
    #[spec("substrate/trust/022")]
    #[test]
    fn trust_022_the_review_shows_an_approved_image_this_start_does_not_run() {
        const OTHER: &str = "Image in the project file";
        let (_dir, deck) = deck();
        let known = read("both", 'a', &feature(), &coder_runs("tools"), &[]);
        let given = |name: &str| Given {
            size: an_image(name).unwrap(),
            by: GivenBy::Person,
        };
        let mut shown = view(&deck, &known, &feature());
        assert_eq!(facts(&shown, 1, OTHER), None);
        shown.give(Some(&given("tools")));
        assert_eq!(facts(&shown, 1, OTHER), None);
        shown.give(Some(&given("mine")));
        let runs = format!("{} (given for this start)", image("mine"));
        assert_eq!(facts(&shown, 1, "Image"), Some(runs));
        let named = format!(
            "{} (not run by this start, but approved with it: agents may use it)",
            image("tools")
        );
        assert_eq!(facts(&shown, 1, OTHER), Some(named));
        assert_eq!(facts(&shown, 0, OTHER), None, "the lead has none");

        let mut ask = ask("both", &known, &feature(), &shown, true);
        ask.size = an_image("mine");
        prepared(&deck, ask);
        let granted = trust::approved_images(&state_dir(&deck).unwrap(), &known.url).unwrap();
        assert_eq!(granted.into_iter().collect::<Vec<_>>(), [image("tools")]);
    }

    /// Scenario: A deck has an image, and a person approved a team that names one for its coder and others for two more roles. An agent, an orchestrator and a person name an image for the coder. It gets the one of whoever is closest to its start: the person, then the orchestrator, then the agent that started the team, then the project file, then the deck. What an orchestrator names for one worker does not stay with the team.
    #[spec("substrate/sizes/014")]
    #[test]
    // Only admitted, never run. linkage-check:allow-unpinned-emitter
    fn sizes_014_the_closest_to_the_start_names_the_image() {
        use GivenBy::*;
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = crate::agent_pty::cluster_registry_for_test(dir.path());
        deck.set_cluster_state(ClusterState::open(&dir.path().join("state")).unwrap());
        let settings = format!("image = \"{}\"\n", image("deck"));
        std::fs::write(deck.deck_network().settings_path(), settings).unwrap();
        let more = ["starter", "asked"].map(|name| {
            format!(
                "[[orchestrations.roles]]\nname = \"{name}\"\ncommand = \"pi\"\nimage = \"{}\"\n",
                image(name)
            )
        });
        let docs = "        [[orchestrations]]\n        name = \"docs\"";
        let config = coder_runs("tools").replace(docs, &format!("{}{docs}", more.concat()));
        let known = read("order", 'a', &feature(), &config, &[]);
        let shown = view(&deck, &known, &feature());
        prepared(&deck, ask("order", &known, &feature(), &shown, true));

        let run = |name: Option<&str>, agent| {
            let mut ask = ask("order", &known, &feature(), &shown, false);
            (ask.size, ask.agent) = (name.and_then(an_image), agent);
            prepared(&deck, ask)
        };
        let of = |run: &PreparedRepositoryStart, (at, role, command), asked: Option<&str>| {
            let mut opts = SpawnOptions {
                command: Some(command),
                tab_membership: Some(seat_of(run, at, role)),
                size: asked.and_then(an_image),
                ..SpawnOptions::default()
            };
            let size = admit(&deck, &mut opts).unwrap().unwrap().1;
            let one = size.image.unwrap();
            (one.value, one.by)
        };
        let (lead, coder) = ((0, "lead", "claude"), (1, "coder", "codex"));
        let is = |name: &str, by| (image(name), by);

        let plain = run(None, None);
        assert_eq!(of(&plain, lead, None), is("deck", Deck));
        assert_eq!(of(&plain, coder, None), is("tools", Project));
        assert_eq!(of(&plain, coder, Some("asked")), is("asked", Orchestrator));
        let dispatched = run(Some("starter"), planner());
        assert_eq!(of(&dispatched, lead, None), is("starter", Starter));
        assert_eq!(of(&dispatched, coder, None), is("starter", Starter));
        assert_eq!(
            of(&dispatched, coder, Some("asked")),
            is("asked", Orchestrator)
        );
        assert_eq!(of(&dispatched, coder, None), is("starter", Starter));
        let persons = run(Some("mine"), None);
        assert_eq!(of(&persons, coder, None), is("mine", Person));
        assert_eq!(of(&persons, coder, Some("asked")), is("mine", Person));
    }

    /// Scenario: An agent prepares one more agent with an image that a person approved with a team of the repository. Before it starts, the person approves the team with another image in place of that one: the start is refused with the images an agent may name now. The same image named by a person starts, and so does the coder of the team that runs, whose own image it is; an orchestrator may not name it for that coder any more.
    #[spec("substrate/dispatch/011")]
    #[test]
    // Only admitted, never run. linkage-check:allow-unpinned-emitter
    fn dispatch_011_an_agents_image_is_checked_again_when_it_starts() {
        let (_dir, deck) = deck();
        let alone = What::Agent("claude".into(), None);
        let known = read("later", 'a', &feature(), &coder_runs("tools"), &[]);
        let shown = view(&deck, &known, &feature());
        let team = prepared(&deck, ask("later", &known, &feature(), &shown, true));
        let one = read("later", 'a', &alone, &coder_runs("tools"), &[]);
        let seen = view(&deck, &one, &alone);
        prepared(&deck, ask("later", &one, &alone, &seen, true));
        let with_tools = |agent| {
            let mut ask = ask("later", &one, &alone, &seen, false);
            (ask.size, ask.agent) = (an_image("tools"), agent);
            prepared(&deck, ask)
        };
        let (by_agent, by_person) = (with_tools(planner()), with_tools(None));
        let one = |run| start(&deck, "claude", None, naming("later", run));
        assert!(one(&by_agent).is_ok());

        let known = read("later", 'b', &feature(), &coder_runs("other"), &[]);
        let shown = view(&deck, &known, &feature());
        prepared(&deck, ask("later", &known, &feature(), &shown, true));
        let why = one(&by_agent).unwrap_err();
        assert!(why.contains("an agent may name only an image"), "{why}");
        assert!(why.contains(&image("other")), "{why}");
        assert!(why.ends_with("Nothing was started."), "{why}");
        assert!(one(&by_person).is_ok());

        runs(&deck, &team);
        let coder = |size| {
            let mut opts = SpawnOptions {
                command: Some("codex"),
                tab_membership: Some(seat_of(&team, 1, "coder")),
                size,
                ..SpawnOptions::default()
            };
            admit(&deck, &mut opts).map(|started| started.unwrap().1.image.unwrap().value)
        };
        assert_eq!(coder(None), Ok(image("tools")));
        assert_eq!(coder(an_image("other")), Ok(image("other")));
        assert!(coder(an_image("tools")).is_err());
    }

    /// Scenario: What the deck kept of a prepared start is edited by hand, so that the image a person gave it is only a tag. The start is refused, naming that image and what is wrong with it; the deck's own image is not run in its place.
    #[spec("substrate/start/041")]
    #[test]
    // The launch is built, never started. linkage-check:allow-unpinned-emitter
    fn start_041_a_kept_image_that_is_none_is_not_replaced() {
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = crate::agent_pty::cluster_registry_for_test(dir.path());
        deck.set_cluster_state(ClusterState::open(&dir.path().join("state")).unwrap());
        let alone = What::Agent("claude".into(), None);
        let known = read("kept", 'a', &alone, "", &[]);
        let shown = view(&deck, &known, &alone);
        let mut ask = ask("kept", &known, &alone, &shown, true);
        ask.size = an_image("mine");
        let run = prepared(&deck, ask);
        let kept = dir.path().join("state").join(FOLDER);
        let kept = kept.join(&run.prepared).join(FILE);
        let text = std::fs::read_to_string(&kept).unwrap();
        let tag = "registry.example.com/mine:1";
        std::fs::write(&kept, text.replace(&image("mine"), tag)).unwrap();
        let mut opts = SpawnOptions {
            command: Some("claude"),
            repository: naming("kept", &run),
            ..SpawnOptions::default()
        };
        let Err(why) = crate::substrate::launch::build(&deck, &mut opts) else {
            panic!("another image was taken");
        };
        for part in [tag, "not pinned by digest", "Nothing was started."] {
            assert!(why.contains(part), "{part}: {why}");
        }
    }

    /// Scenario: A deck has an image, and a person approved a team whose coder has another. An agent starts one more agent there with an image of its own, and is refused with the two it may name; so is one that names the image a changed project file has, which nobody approved. The deck's and the approved one are taken, and so is any image a person types. A repository nobody approved offers an agent the deck's image alone.
    #[spec("substrate/dispatch/009")]
    #[test]
    // The launch is built, never started. linkage-check:allow-unpinned-emitter
    fn dispatch_009_an_agent_names_only_an_image_a_person_chose() {
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = crate::agent_pty::cluster_registry_for_test(dir.path());
        deck.set_cluster_state(ClusterState::open(&dir.path().join("state")).unwrap());
        let settings = format!("image = \"{}\"\n", image("deck"));
        std::fs::write(deck.deck_network().settings_path(), settings).unwrap();
        let known = read("named", 'a', &feature(), &coder_runs("tools"), &[]);
        let shown = view(&deck, &known, &feature());
        prepared(&deck, ask("named", &known, &feature(), &shown, true));
        // An agent can push this one.
        let pushed = read("named", 'b', &feature(), &coder_runs("pushed"), &[]);

        let alone = What::Agent("claude".into(), None);
        let of = |known: &Known| {
            let (known, commit) = (known.contents.clone(), known.contents.commit.clone());
            let first = commit.chars().next().unwrap();
            let known = read(
                "named",
                first,
                &alone,
                known.config.as_deref().unwrap(),
                &[],
            );
            let shown = view(&deck, &known, &alone);
            (known, shown)
        };
        let (one, seen) = of(&known);
        prepared(&deck, ask("named", &one, &alone, &seen, true));
        let with = |known: &Known, shown: &RepositoryStart, name: &str, agent| {
            let mut ask = ask("named", known, &alone, shown, false);
            (ask.size, ask.agent) = (an_image(name), agent);
            prepare_blocking(&deck, ask)
        };
        let (moved, now) = of(&pushed);
        for (known, shown, name) in [(&one, &seen, "mine"), (&moved, &now, "pushed")] {
            let why = with(known, shown, name, planner()).unwrap_err();
            for may in ["deck", "tools"] {
                assert!(why.contains(&format!("`{}`", image(may))), "{why}");
            }
            assert!(!why.contains(&image(name)), "{why}");
            assert!(why.ends_with("Nothing was started."), "{why}");
        }
        for (name, agent) in [("deck", planner()), ("tools", planner()), ("mine", None)] {
            let RepositoryAnswer::Prepared(run) = with(&one, &seen, name, agent).unwrap() else {
                panic!("it asks");
            };
            let mut opts = SpawnOptions {
                command: Some("claude"),
                repository: naming("named", &run),
                ..SpawnOptions::default()
            };
            let launch = crate::substrate::launch::build(&deck, &mut opts).unwrap();
            let transport = format!("{:?}", launch.transport_for_test());
            assert!(transport.contains(&image(name)), "{transport}");
        }
        let elsewhere = "https://github.com/acme/elsewhere";
        let named = an_image("tools").unwrap();
        let why = not_an_agents_image(&deck, elsewhere, &named).unwrap();
        assert!(
            why.contains(&image("deck")) && !why.contains(&image("tools")),
            "{why}"
        );
        assert_eq!(
            not_an_agents_image(&deck, elsewhere, &SizeSettings::default()),
            None
        );
        // A coder of the team runs its role's image, whatever the deck's is.
        let run = prepared(&deck, ask("named", &known, &feature(), &shown, false));
        let mut opts = SpawnOptions {
            command: Some("codex"),
            tab_membership: Some(seat_of(&run, 1, "coder")),
            ..SpawnOptions::default()
        };
        let launch = crate::substrate::launch::build(&deck, &mut opts).unwrap();
        let transport = format!("{:?}", launch.transport_for_test());
        assert!(transport.contains(&image("tools")), "{transport}");
        assert_eq!(
            not_a_workers_image(&deck, Path::new(&run.project_dir), &named),
            None
        );
        let mine = an_image("mine").unwrap();
        assert!(not_a_workers_image(&deck, Path::new(&run.project_dir), &mine).is_some());
    }

    const TEAM: &str = r#"
        [[orchestrations]]
        name = "feature"
        [orchestrations.branches]
        base = "ours/{run}/main"
        [[orchestrations.roles]]
        name = "lead"
        command = "claude"
        start = true
        [[orchestrations.roles]]
        name = "coder"
        command = "codex"
    "#;

    /// Scenario: A pattern the deck cannot use refuses a team's start before anything is approved; a person then starts it as its project file names its branches, and once more with other names. The lead's host creates the base branch and each worker's, a declared worker's nothing, and one that joined, or that was started on demand, its own from the base. The lead's first message and a worker's task name them.
    #[spec("substrate/branches/003")]
    #[test]
    fn branches_003_each_agent_gets_the_branches_of_its_run() {
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = crate::agent_pty::cluster_registry_for_test(dir.path());
        deck.set_cluster_state(ClusterState::open(&dir.path().join("state")).unwrap());
        let known = read("branches", 'a', &feature(), TEAM, &[]);
        let shown = view(&deck, &known, &feature());
        assert_eq!(shown.branches.as_ref().unwrap().base, "ours/{run}/main");

        let mut bad = ask("branches", &known, &feature(), &shown, true);
        bad.branches = Some(BranchPatterns {
            base: "main".into(),
            ..BranchPatterns::default()
        });
        let refused = prepare_blocking(&deck, bad).unwrap_err();
        assert!(refused.contains("needs {run}"), "{refused}");
        assert_eq!(view(&deck, &known, &feature()).trust, RepositoryTrust::New);

        let run = prepared(&deck, ask("branches", &known, &feature(), &shown, true));
        let new = |run: &PreparedRepositoryStart, command: &str, at, role: &str| {
            let seat = Some(seat_of(run, at, role));
            let source = start(&deck, command, seat, None).unwrap().unwrap();
            source.new_branches
        };
        let key = run_key(&run.prepared);
        let name = |rest: &str| format!("deck/feature/{}/{rest}", &key[..8]);
        let base = format!("ours/{}/main", &key[..8]);
        let lead = new(&run, "claude", 0, "lead").unwrap();
        assert_eq!(lead.names, [base.clone(), name("coder")]);
        assert_eq!((lead.run, lead.from), (key.clone(), None));
        assert_eq!(new(&run, "codex", 1, "coder"), None);
        let joined = new(&run, "codex", 1, "coder-2").unwrap();
        assert_eq!(joined.names, [name("coder-2")]);
        assert_eq!(joined.from.as_ref(), Some(&base));

        let told = role(&deck, &run.prepared, Some(&seat_of(&run, 0, "lead")));
        let told = told.unwrap().unwrap().context.unwrap();
        assert!(told.contains(&base) && told.contains(&name("coder")));
        assert!(!told.contains(&run.prepared), "{told}");
        let project = Path::new(&run.project_dir);
        let coder = worker_branches(&deck, project, "coder").unwrap();
        assert_eq!((coder.base, coder.own), (base.clone(), name("coder")));
        assert_eq!(
            worker_branches(&deck, Path::new("/somewhere"), "coder"),
            None
        );

        let trusted = view(&deck, &known, &feature());
        let mut other = ask("branches", &known, &feature(), &trusted, false);
        other.branches = Some(BranchPatterns {
            base: "mine-{run}".into(),
            role: "mine-{run}-{role}".into(),
        });
        let other = prepared(&deck, other);
        let lead = new(&other, "claude", 0, "lead").unwrap();
        assert!(lead.names[0].starts_with("mine-") && lead.names[1].ends_with("-coder"));

        let known = read("demand", 'a', &feature(), CONFIG, &[]);
        let shown = view(&deck, &known, &feature());
        let run = prepared(&deck, ask("demand", &known, &feature(), &shown, true));
        assert_eq!(new(&run, "claude", 0, "lead").unwrap().names.len(), 1);
        let first = new(&run, "codex", 1, "coder-1").unwrap();
        assert!(first.names[0].ends_with("/coder-1") && first.from.is_some());
    }

    /// Scenario: While a team runs, a role is added to its project file, and a person approves the new version. The new role is refused in the running team, whose own roles still start as they were approved. A new start of the team has the role, with a branch of its own.
    #[spec("substrate/branches/003")]
    #[test]
    fn branches_003_a_role_added_to_the_file_is_the_next_starts() {
        let (_dir, deck) = deck();
        let known = read("grows", 'a', &feature(), TEAM, &[]);
        let shown = view(&deck, &known, &feature());
        let old = prepared(&deck, ask("grows", &known, &feature(), &shown, true));
        let lead = |run| {
            let from = start(&deck, "claude", Some(seat_of(run, 0, "lead")), None)?;
            Ok::<_, String>(from.unwrap().new_branches.unwrap().names)
        };
        let tester = |names: &[String]| names.iter().any(|name| name.ends_with("/tester"));
        assert!(!tester(&lead(&old).unwrap()));

        let (before, after) = TEAM.split_once("name = \"coder\"").unwrap();
        let role = "name = \"tester\"\ncommand = \"codex\"\n[[orchestrations.roles]]\n";
        let grown = format!("{before}{role}name = \"coder\"{after}");
        let known = read("grows", 'b', &feature(), &grown, &[]);
        let shown = view(&deck, &known, &feature());
        let new = prepared(&deck, ask("grows", &known, &feature(), &shown, true));

        let last = |run: &PreparedRepositoryStart| {
            let file = Path::new(&run.project_dir);
            team_in(file, "feature").unwrap().roles.len()
        };
        assert_eq!(last(&new), last(&old) + 1);
        let refused = start(
            &deck,
            "codex",
            Some(seat_of(&old, last(&old), "tester")),
            None,
        );
        assert_eq!(refused, Err(NOT_THE_RUNS.into()));
        let waits = lead(&old).unwrap_err();
        assert!(waits.contains("role tester is gone"), "{waits}");
        assert!(tester(&lead(&new).unwrap()));
        runs(&deck, &old);
        let coder = Some(seat_of(&old, last(&old) - 1, "coder"));
        let coder = start(&deck, "codex", coder, None).unwrap().unwrap();
        assert_eq!(coder.commit, known_commit('a'));
    }

    /// Scenario: Two workers join a running team under names that give one branch: the first gets it, the second is refused and the refusal names both, and the first gets its own again when it comes back.
    #[spec("substrate/branches/003")]
    #[test]
    fn branches_003_two_workers_never_share_a_branch() {
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = crate::agent_pty::cluster_registry_for_test(dir.path());
        deck.set_cluster_state(ClusterState::open(&dir.path().join("state")).unwrap());
        let known = read("shared", 'a', &feature(), CONFIG, &[]);
        let shown = view(&deck, &known, &feature());
        let run = prepared(&deck, ask("shared", &known, &feature(), &shown, true));
        let joins = |role: &str| start(&deck, "codex", Some(seat_of(&run, 1, role)), None);
        let own = |role: &str| joins(role).unwrap().unwrap().new_branches.unwrap().names;
        let first = own("coder 2");
        let refused = joins("coder-2").unwrap_err();
        assert!(
            refused.contains("role coder 2 and role coder-2"),
            "{refused}"
        );
        assert_eq!(own("coder 2"), first);
    }

    /// Scenario: A team's orchestrator is closed. The question names the branches of its run, the base first, and that of a worker that joined later once, however often it started. Closing a worker names none, and neither does closing the orchestrator while a worker runs on.
    #[spec("substrate/branches/003")]
    #[test]
    fn branches_003_the_close_names_the_branches_of_the_run() {
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = crate::agent_pty::cluster_registry_for_test(dir.path());
        deck.set_cluster_state(ClusterState::open(&dir.path().join("state")).unwrap());
        let known = read("closes", 'a', &feature(), TEAM, &[]);
        let shown = view(&deck, &known, &feature());
        let run = prepared(&deck, ask("closes", &known, &feature(), &shown, true));
        let asked = |command: &str, at, role: &str| {
            let started = start(&deck, command, Some(seat_of(&run, at, role)), None);
            started.unwrap().unwrap().new_branches.unwrap().names
        };
        let id = deck.insert_idle_member_for_test("lead", "o-1", true);
        deck.set_test_member_orchestration_cwd(&id, run.project_dir.clone());
        let left = || left_branches(&deck, &["lead".into()]).unwrap();

        let mut names = asked("claude", 0, "lead");
        assert_eq!(left().url, "https://github.com/acme/closes");
        assert_eq!(left().branches, names);
        names.extend(asked("codex", 1, "late"));
        asked("codex", 1, "late");
        assert_eq!(left().branches, names);
        let note = left().note();
        assert!(note.contains("may still be in"), "{note}");
        assert!(note.contains(&format!("from {} first", names[0])), "{note}");

        let coder = deck.insert_idle_member_for_test("coder", "o-1", false);
        deck.set_test_member_orchestration_cwd(&coder, run.project_dir.clone());
        assert_eq!(left_branches(&deck, &["coder".into()]), None);
        // The coder goes on using them.
        assert_eq!(left_branches(&deck, &["lead".into()]), None);
        let whole = left_branches(&deck, &["lead".into(), "coder".into()]);
        assert_eq!(whole.unwrap().branches, names);

        // The lead was closed before, so the coder is the last of the team.
        deck.close_agent(&id).unwrap();
        let last = left_branches(&deck, &["coder".into()]);
        assert_eq!(last.unwrap().branches, names);
    }

    /// Scenario: The lead of a team prepared from a repository lost its conversation. The deck tells it its role and its task again, from what it keeps with the run; the coder is told nothing, and neither is a lead whose folder is not a run's.
    #[spec("substrate/trust/007")]
    #[test]
    fn trust_007_a_lead_that_lost_its_conversation_is_told_its_task_again() {
        let dir = crate::test_temp::tempdir().unwrap();
        let deck = crate::agent_pty::cluster_registry_for_test(dir.path());
        deck.set_cluster_state(ClusterState::open(&dir.path().join("state")).unwrap());
        let known = read("again", 'a', &feature(), CONFIG, &[]);
        let shown = view(&deck, &known, &feature());
        let run = prepared(&deck, ask("again", &known, &feature(), &shown, true));
        for (pane, lead, folder) in [
            ("lead", true, run.project_dir.as_str()),
            ("coder", false, run.project_dir.as_str()),
            ("elsewhere", true, "/somewhere"),
        ] {
            let id = deck.insert_idle_member_for_test(pane, "o-1", lead);
            deck.set_test_member_orchestration_cwd(&id, folder.to_string());
        }
        let told = told_again(&deck, "lead").unwrap();
        assert!(
            told.starts_with(TOLD_AGAIN) && told.contains("Fix the build."),
            "{told}"
        );
        assert_eq!(told_again(&deck, "coder"), None);
        assert_eq!(told_again(&deck, "elsewhere"), None);
    }

    /// Scenario: A team runs from an approved commit when a person starts it again from a newer one whose MCP servers were cut down, which the deck asks about. The older run starts no agent while its team does not run, as a new start of that version would ask. Once its orchestrator runs, a further role starts from the older commit, and a planner is not told to wait. Its agents may run again in the sandboxes they have too. With the trust taken back, neither run starts anything more, and none of those agents runs again.
    #[spec("substrate/trust/007")]
    #[test]
    fn trust_007_a_run_starts_nothing_once_its_approval_is_gone() {
        use crate::substrate::cluster_deck::{DeckKind, fixture};
        let (dir, _) = deck();
        let kind = DeckKind::Cluster(fixture::without_files());
        let deck = Arc::new(AgentPtyRegistry::for_deck(kind));
        deck.set_cluster_state(ClusterState::open(&dir.path().join("own")).unwrap());
        let run_at = |commit: char, mcp: &str| {
            let known = read("moved", commit, &feature(), CONFIG, &[(".mcp.json", mcp)]);
            let shown = view(&deck, &known, &feature());
            let run = prepared(&deck, ask("moved", &known, &feature(), &shown, true));
            (shown.trust, run)
        };
        let more = |run: &PreparedRepositoryStart| {
            start(&deck, "codex", Some(seat_of(run, 1, "coder-3")), None)
        };
        let (_, older) = run_at('a', "two servers");
        assert!(more(&older).is_ok());
        let (trust, newer) = run_at('b', "one server");
        assert!(
            matches!(trust, RepositoryTrust::Changed { .. }),
            "{trust:?}"
        );
        assert!(more(&older).unwrap_err().contains("changed since"));
        assert!(more(&newer).is_ok());
        let waits = |run: &PreparedRepositoryStart| {
            team_waits(&deck, Path::new(&run.project_dir), &planner().unwrap())
        };
        assert!(waits(&older).unwrap().contains("changed since"));
        runs(&deck, &older);
        let joined = more(&older).unwrap().unwrap();
        assert_eq!(joined.commit, known_commit('a'));
        assert_eq!(waits(&older), None);
        // The older run's agents run again in the sandboxes they have.
        let team = ApprovedStart {
            url: "https://github.com/acme/moved".into(),
            started: Started::team("feature", None),
            agent: None,
            credentials: Vec::new(),
        };
        assert_eq!(may_run_again(&deck, &team), Ok(()));
        revoke(&deck, "https://github.com/acme/moved").unwrap();
        for run in [&older, &newer] {
            assert!(more(run).unwrap_err().contains("no person has approved"));
        }
        assert!(waits(&older).unwrap().contains("no person has approved"));
        let why = may_run_again(&deck, &team).unwrap_err();
        assert!(why.contains("from the New agent form once"), "{why}");
    }

    /// Scenario: A client starts a prepared agent and sends, beside its pane's id, a shell of its own, a variable that holds what looks like one of the deck's placeholders, a git setting and a setting of the agent's. Only the pane's id is left: the shell and the rest of the environment are the deck's to give.
    #[spec("substrate/trust/007")]
    #[test]
    fn trust_007_a_start_takes_no_environment_from_its_client() {
        let (_dir, deck) = deck();
        let what = What::Agent("opencode".into(), None);
        let known = read("env", 'a', &what, CONFIG, &[]);
        let shown = view(&deck, &known, &what);
        let run = prepared(&deck, ask("env", &known, &what, &shown, true));
        let pane = ("DOT_AGENT_DECK_PANE_ID".to_string(), "p".to_string());
        let mut opts = SpawnOptions {
            command: Some("opencode"),
            repository: naming("env", &run),
            env: crate::test_isolation::pin_unreachable_endpoints(
                [
                    ("SHELL", "/deck/work/env/sh"),
                    ("OPENCODE_CONFIG", "dad-custom-placeholder-policy.json"),
                    ("GH_TOKEN", "dad-placeholder-x"),
                    ("GIT_CONFIG_COUNT", "1"),
                    ("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION", "false"),
                ]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .to_vec(),
            ),
            ..SpawnOptions::default()
        };
        opts.env.push(pane.clone());
        admit(&deck, &mut opts).unwrap();
        assert_eq!(opts.env, [pane]);
    }

    /// Scenario: A folder of a machine's is laid out like one of a cluster deck's runs, its marker file included. The machine deck still asks for the project's own approval before it starts anything there.
    #[spec("substrate/trust/007")]
    #[test]
    fn trust_007_a_machine_decks_folder_is_never_a_run() {
        let dir = crate::test_temp::tempdir().unwrap();
        let own = dir.path().join(FOLDER).join("1".repeat(32));
        let project = own.join("widgets");
        std::fs::create_dir_all(&project).unwrap();
        crate::substrate::cluster_state::write_owner_only(&own, &own.join(FILE), b"").unwrap();
        std::fs::write(project.join(CONFIG_FILE_NAME), CONFIG).unwrap();
        let configs = crate::state::ProjectConfigs::load_blocking([project.to_str().unwrap()]);
        let asks = |deck: &AgentPtyRegistry| {
            let asked = configs.trust_check(deck, project.to_str().unwrap(), "feature");
            asked.is_some()
        };
        let machine = AgentPtyRegistry::new();
        assert!(asks(&machine));
        // In the state directory itself: only a cluster deck's is one.
        let state = ClusterState::open(dir.path()).unwrap();
        machine.set_cluster_state(Arc::clone(&state));
        assert!(asks(&machine));
        assert!(is_run_in(dir.path(), &project));
        assert!(!is_run_in(&dir.path().join("state"), &project));
        assert!(!is_run_in(dir.path(), &own));
    }

    /// Scenario: A repository's project file holds a colour code in a role's description and what looks like a token in its command, and one of its files has a line break in its name. What the deck answers shows the codes written out and says where a credential was hidden; what it would run is the command as it stands. A team whose own name is unsafe is refused.
    #[spec("substrate/trust/007")]
    #[test]
    fn trust_007_what_a_repository_says_is_cleaned_before_it_is_shown() {
        let (_dir, deck) = deck();
        let token = format!("ghp_{}", "a".repeat(36));
        let config = format!(
            "[[orchestrations]]\nname = \"feature\"\n[[orchestrations.roles]]\nname = \"lead\"\n\
             start = true\ncommand = \"claude --name {token}\"\ndescription = \"\\u001b[31mred {token}\"\n"
        );
        let file = ".claude/agents/a\nb.md";
        let known = read("words", 'a', &feature(), &config, &[(file, "x")]);
        let shown = view(&deck, &known, &feature());
        let said = serde_json::to_string(&shown).unwrap();
        assert!(!said.contains(&token), "{said}");
        assert_eq!(
            shown.roles[0].command,
            format!("claude --name {}", crate::substrate::repository::HIDDEN)
        );
        let description = shown.roles[0].description.as_deref().unwrap();
        assert!(description.starts_with("\\u{1b}[31mred "), "{description}");
        assert_eq!(shown.roles[0].files, [".claude/agents/a\\nb.md"]);

        let glued = trust::shown(&format!("\u{1b}[31m{token}"));
        assert_eq!(glued, crate::substrate::repository::HIDDEN);

        let run = prepared(&deck, ask("words", &known, &feature(), &shown, true));
        let lead = role(&deck, &run.prepared, Some(&seat_of(&run, 0, "lead"))).unwrap();
        assert_eq!(lead.unwrap().role.command, format!("claude --name {token}"));

        for name in [token.as_str(), "a\\u202eb", "https://alice:s3cret@a.b/c"] {
            let config = config.replace("\"feature\"", &format!("\"{name}\""));
            let known = read("words", 'b', &What::Team(None), &config, &[]);
            let why = starts(known.config.as_ref(), None, &What::Team(None))
                .err()
                .expect("refused");
            assert!(why.contains("rename it"), "{why}");
            assert!(!why.contains(&token) && !why.contains("s3cret"), "{why}");
        }
    }

    /// Scenario: One agent is started from a repository, with no team. It is approved as one role: the same agent starts again with nobody asked, another command asks, and a team's seat is no way to start it.
    #[spec("substrate/trust/007")]
    #[test]
    fn trust_007_a_single_agent_is_one_role() {
        let (_dir, deck) = deck();
        let what = What::Agent("claude".into(), None);
        let known = read(
            "solo",
            'a',
            &what,
            CONFIG,
            &[(".claude/settings.json", "1")],
        );
        let shown = view(&deck, &known, &what);
        assert_eq!(shown.orchestration, None);
        assert_eq!(shown.roles[0].files, [".claude/settings.json"]);
        let run = prepared(&deck, ask("solo", &known, &what, &shown, true));
        let from = naming("solo", &run);
        assert!(start(&deck, "claude", None, from.clone()).is_ok());
        let seat = Some(seat_of(&run, 0, "lead"));
        for (command, seat) in [("claude --continue", None), ("claude", seat)] {
            assert_eq!(
                start(&deck, command, seat, from.clone()).unwrap_err(),
                NOT_THE_RUNS
            );
        }

        // A type the command does not say is part of what is approved.
        let wrapped = What::Agent("./start.sh".into(), Some(AgentType::Pi));
        let pi = view(&deck, &read("solo", 'a', &wrapped, CONFIG, &[]), &wrapped);
        assert_eq!(pi.trust, RepositoryTrust::New);
        assert_eq!(pi.roles[0].agent, AgentType::Pi.to_string());

        let other = What::Agent("claude --settings x.json".into(), None);
        let known = read("solo", 'a', &other, CONFIG, &[]);
        let trust = view(&deck, &known, &other).trust;
        assert!(
            matches!(trust, RepositoryTrust::Changed { .. }),
            "{trust:?}"
        );
    }

    /// Scenario: A repository's project file gives a role a command, then a description, one byte longer than the deck takes from a client. Each is refused, naming the role; at the limit it is taken.
    #[spec("substrate/trust/007")]
    #[test]
    fn trust_007_a_role_with_too_long_a_text_is_refused() {
        for what in ["command", "description"] {
            let config = |bytes: usize| {
                let mut text = [
                    ("command", "claude".to_string()),
                    ("description", "Leads".into()),
                ];
                for (name, value) in &mut text {
                    if *name == what {
                        *value = "x".repeat(bytes);
                    }
                }
                let [(_, command), (_, description)] = text;
                format!(
                    "[[orchestrations]]\nname = \"feature\"\n[[orchestrations.roles]]\n\
                     name = \"lead\"\ncommand = \"{command}\"\ndescription = \"{description}\"\n"
                )
            };
            let of = |bytes| {
                let known = read("long", 'a', &feature(), &config(bytes), &[]);
                starts(known.config.as_ref(), None, &feature()).map(|found| found.len())
            };
            let why = of(MAX_COMMAND_BYTES + 1).unwrap_err();
            assert!(why.contains(&format!("the {what} of role lead ")), "{why}");
            assert_eq!(of(MAX_COMMAND_BYTES), Ok(1));
        }
    }

    /// Scenario: A repository's project file cannot be started from: it has two teams of one name, or no team of the name asked for. Either is refused with its reason.
    #[spec("substrate/trust/007")]
    #[test]
    fn trust_007_a_team_that_cannot_be_told_apart_is_refused() {
        let one = "[[orchestrations]]\nname = \"feature\"\n\
                   [[orchestrations.roles]]\nname = \"lead\"\ncommand = \"claude\"\n";
        for (config, says) in [
            (format!("{one}{one}"), "two teams"),
            (one.replace("feature", "docs"), "no team called"),
        ] {
            let known = read("odd", 'a', &feature(), &config, &[]);
            let refused = starts(known.config.as_ref(), None, &feature()).err();
            let why = refused.unwrap_or_else(|| panic!("started from:\n{config}"));
            assert!(why.contains(says), "{why}");
        }
    }
}
