//! PRD #2662 M9g: `dispatch` on a deck in a cluster.
//!
//! Such a deck has no folders and no worktrees: a unit starts from a
//! repository, by the way every start from one goes ([`repository_runs`]).
//! The deck reads the repository, a person has to have approved what it would
//! run, and the unit's agents then clone it at that commit, each in a sandbox
//! of its own. From there on the unit is like any other
//! ([`crate::spawn::spawn_dispatched_unit`]), without a worktree to remove.
//!
//! [`repository_runs`]: super::repository_runs

use std::path::{Path, PathBuf};

use super::repository::{RepositoryAnswer, RepositorySource, ResolvedRepository, holds_credential};
use super::repository_runs::{self as runs, Ask, Asker, What};
use super::settings::SizeSettings;
use super::sizes::{self, AgentSize, GivenBy};
use super::team_branches::{of_unit, run_key};
use crate::dispatch::{self, DispatchContext, DispatchResult, LaunchChoice, SPAWNED_OPENING};
use crate::event::{AgentType, DispatchShape, ListTargetsResponse, ListedOrchestration};
use crate::orchestrator_context::Attendance;
use crate::spawn::{SpawnRequest, SpawnShapeOverride, SpawnTarget};
use crate::untrusted_text::visible;

const VERB: &str = "dispatch";

const NO_FOLDERS: &str = "this deck runs its agents in Substrate and has no folders to start in. \
     Instead of `--dir`, name a repository: `dispatch <name> --repo <url>`. Nothing was started.";

const NEEDS_A_REPOSITORY: &str = "this deck starts work from a repository: add `--repo <url>`. \
     Nothing was started.";

/// The longest name a unit has.
const MAX_NAME_CHARS: usize = 80;

/// Never the name, which may be a token.
const NOT_A_NAME: &str = "the name of a dispatch is at most 80 letters (a-z, A-Z), digits, \
     spaces, `-`, `_` and `.`, and it must not look like a token or a key. Nothing was started.";

/// Whether a unit can be called `name`: it becomes part of a branch's name,
/// and the deck writes it into its log, its files and its own messages.
pub(crate) fn is_a_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.');
    name.len() <= MAX_NAME_CHARS && name.chars().all(plain) && !holds_credential(name)
}

/// The deck cuts a longer report, and what it was cut from stays in the
/// unit's sandbox.
const REPORT_LENGTH: &str = "Keep your final report under 4,000 characters: the deck cuts a longer \
     one, and whoever gets it cannot read a file in your sandbox. Push anything longer to the \
     repository and say where it is.";

/// What a dispatch says of its unit's place and size.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place<'a> {
    pub dir: Option<&'a str>,
    pub repository: Option<&'a RepositorySource>,
    pub size: Option<&'a SizeSettings>,
}

/// Why `from` names nothing a unit can start from on a deck in a cluster.
fn repository_of<'a>(from: &Place<'a>) -> Result<&'a RepositorySource, String> {
    match (from.dir, from.repository) {
        (Some(_), _) => Err(NO_FOLDERS.into()),
        (None, None) => Err(NEEDS_A_REPOSITORY.into()),
        (None, Some(source)) => Ok(source),
    }
}

/// Start unit `name` on a deck in a cluster.
pub(crate) async fn start(
    ctx: &DispatchContext,
    name: &str,
    task: &str,
    shape: Option<&DispatchShape>,
    launch: LaunchChoice<'_>,
    from: Place<'_>,
) -> DispatchResult {
    let started = start_unit(ctx, name, task, shape, launch, from).await;
    let (success, message, unit_id) = match started {
        Ok((message, unit_id)) => (true, message, unit_id),
        Err(why) => (false, format!("dispatch: {why}"), None),
    };
    // It can name a role of the project file.
    let message = crate::inbox_hub::defuse_markers(&message);
    DispatchResult {
        worktree_dir: PathBuf::new(),
        success,
        message,
        unit_id,
    }
}

async fn start_unit(
    ctx: &DispatchContext,
    name: &str,
    task: &str,
    shape: Option<&DispatchShape>,
    launch: LaunchChoice<'_>,
    from: Place<'_>,
) -> Result<(String, Option<String>), String> {
    let registry = &ctx.registry;
    if !is_a_name(name) {
        return Err(NOT_A_NAME.into());
    }
    if super::removal::is_removing() {
        return Err(super::removal::BEING_REMOVED.into());
    }
    let source = repository_of(&from)?;
    // Before the repository is read.
    let nothing = |why: String| format!("{why}. Nothing was started.");
    let size = from.size.map(sizes::checked).transpose().map_err(nothing)?;
    let chosen = dispatch::resolve_chosen_launch(launch).map_err(nothing)?;
    let shape = dispatch::shape_for_chosen_launch(chosen.is_some(), shape).map_err(nothing)?;

    // A single unit runs as its dispatcher does. A path in that command names
    // a file of the dispatcher's own clone.
    let own = ctx
        .caller
        .as_ref()
        .and_then(|caller| registry.configured_launch_of(&caller.agent_id))
        .filter(|own| !dispatch::names_a_relative_path(&own.command));
    let single = dispatch::resolve_single_unit_launch(
        chosen.as_ref(),
        own.as_ref(),
        ctx.default_command.as_deref(),
    );
    let agent = single
        .inherited
        .as_ref()
        .and_then(|launch| launch.agent_type.clone())
        .or_else(|| AgentType::from_command(Some(&single.command)));
    let alone = || What::Agent(single.command.clone(), agent.clone());

    let (what, found) = match &shape {
        Some(DispatchShape::SingleAgent) => (alone(), None),
        Some(DispatchShape::Orchestration { name: Some(name) }) => {
            (What::Team(Some(name.clone())), None)
        }
        shape => {
            // The team the repository's project file has as its default, and
            // one agent when it has none and the dispatch did not ask for one.
            let found = runs::offers(registry, source).await?;
            let teams = &found.starts;
            let default = teams.iter().find(|s| s.default).or(teams.first());
            match (default.and_then(|team| team.orchestration.clone()), shape) {
                (Some(name), _) => (What::Team(Some(name)), Some(found)),
                (None, None) => (alone(), None),
                (None, Some(_)) => {
                    return Err(
                        "the repository has no team to start: use --single. Nothing was \
                                started."
                            .into(),
                    );
                }
            }
        }
    };
    what.check(Some(task), true)?;
    let found = match found {
        Some(found) => found,
        None => runs::resolve(registry, source, &what).await?,
    };
    let team = match &what {
        What::Team(name) => name.clone(),
        What::Agent(..) => None,
    };
    let shown = found
        .starts
        .iter()
        .find(|start| start.orchestration == team)
        .ok_or("the repository has no such team. Nothing was started.")?
        .clone();

    let told = [task.trim(), REPORT_LENGTH].map(str::trim);
    let told: Vec<&str> = told.into_iter().filter(|part| !part.is_empty()).collect();
    let ask = Ask {
        source: source.clone(),
        commit: found.commit.clone(),
        digest: shown.digest.clone(),
        what,
        task: Some(told.join("\n\n")),
        branches: None,
        attended: Attendance::Unattended,
        size: size.clone(),
        approve: None,
        agent: Some(Asker {
            verb: VERB,
            caller: ctx.caller.as_ref().map(|caller| {
                crate::trust_requests::RefusedCaller::new(&caller.pane_id, &caller.agent_id, VERB)
            }),
        }),
    };
    let RepositoryAnswer::Prepared(run) = runs::prepare(registry, ask).await? else {
        return Err("a person has to approve it first. Nothing was started.".into());
    };
    let project = Path::new(&run.project_dir);
    let (target, prompt, branch) = match &team {
        Some(team) => {
            let config = crate::spawn::load_config_for_dir(project);
            let target = crate::spawn::decide_target_with_override(
                config.as_ref(),
                project,
                None,
                Some(&SpawnShapeOverride::Orchestration(Some(team.clone()))),
            )
            .map_err(|e| nothing(e.to_string()))?;
            let (context, base) = runs::first_message(registry, project)?;
            (target, context, base)
        }
        None => {
            let branch = of_unit(&dispatch::sanitize_name(name), &run_key(&run.prepared))
                .map_err(nothing)?;
            let target = SpawnTarget::SingleAgent {
                command: Some(single.command.clone()),
                inherited: single.inherited.clone(),
            };
            let report = dispatch::dispatch_report_path(name, &dispatch::next_report_nonce());
            let steps = format!(
                "## Git\n\nYou work in your own clone of the repository, in a sandbox that is \
                 deleted when this work is closed: what is not pushed is lost then, and reaches \
                 nobody before. Unless your task names another branch, commit your work on a new \
                 branch `{branch}`, push it with `git push -u origin {branch}` before you \
                 report, and say in the report which branch it is on."
            );
            let prompt = dispatch::dispatch_prompt(&told.join("\n\n"), &target, &report, None);
            (target, format!("{prompt}\n\n{steps}"), branch)
        }
    };

    // Its work, a child of its dispatcher's, as on a machine.
    let work = registry.work();
    let work_id = work.mint_launch().and_then(|minted| {
        work.dispatch_held(
            minted,
            ctx.caller_work.as_ref(),
            ctx.caller.as_ref().map(|caller| caller.agent_id.as_str()),
            Some(name),
            &branch,
            project,
        )
    });
    let req = SpawnRequest {
        task_name: format!("dispatch-{name}"),
        working_dir: run.project_dir.clone(),
        command: Some(single.command.clone()),
        prompt,
        resolved_target: Some(target),
        // The run holds it, composed ([`runs::first_message`]).
        compose_orchestrator_context: None,
        repository: team.is_none().then(|| RepositorySource {
            prepared: Some(run.prepared.clone()),
            ..source.clone()
        }),
        seed_reason: Some(crate::dispatch_return::dispatch_reason(name)),
        work_id: work_id.clone(),
    };
    let notifier = crate::scheduler::StderrNotifier;
    let (events, state) = (Some(&ctx.event_tx), ctx.state.as_ref());
    let spawned = match &ctx.caller {
        Some(caller) => {
            let origin = crate::dispatched_units::UnitOrigin {
                name: name.to_string(),
                worktree: PathBuf::new(),
                branch: branch.clone(),
                clone_dir: PathBuf::from(&found.url),
                dispatcher: crate::dispatched_units::Dispatcher {
                    pane_id: caller.pane_id.clone(),
                    agent_id: caller.agent_id.clone(),
                },
                existing_dir: true,
            };
            let caller = caller.clone();
            crate::spawn::spawn_dispatched_unit(
                req, registry, &notifier, events, false, state, origin, caller,
            )
            .await
        }
        None => crate::spawn::spawn(req, registry, &notifier, events, false, state).await,
    };
    if let Some(id) = &work_id {
        match &spawned {
            Ok(_) if ctx.caller.is_some() => work.launch_succeeded(id),
            Ok(_) => work.launched_without_unit(id),
            Err(_) => work.launch_failed(id, Some(crate::work_journal::CloseHow::UnitEnded)),
        }
    }
    let handle = spawned.map_err(|e| format!("spawn failed: {e}"))?;
    // The orchestrator, or the one agent.
    let first = shown.roles.iter().find(|r| r.start).or(shown.roles.first());
    let mut its = first.map(|role| role.size.clone()).unwrap_or_default();
    if let Some(size) = &size {
        its.over(size, GivenBy::Starter);
    }
    let first_agent = first.map(|role| role.agent.as_str()).unwrap_or_default();
    let message = said(Said {
        name,
        found: &found,
        team: team.as_deref(),
        branch: &branch,
        size: &its,
        news: &run.news,
        agent: first_agent,
    });
    Ok((message, handle.unit_id))
}

struct Said<'a> {
    name: &'a str,
    found: &'a ResolvedRepository,
    team: Option<&'a str>,
    branch: &'a str,
    size: &'a AgentSize,
    news: &'a [String],
    agent: &'a str,
}

/// What the dispatcher is answered about a unit that started.
fn said(of: Said<'_>) -> String {
    let what = match of.team {
        Some(team) => format!("orchestration {}", crate::state::quote_untrusted_role(team)),
        None => "agent".to_string(),
    };
    let from = place(of.found);
    let mut said = format!("{SPAWNED_OPENING} {what} for '{}' from {from}.", of.name);
    said.push_str(&match of.team {
        Some(_) => format!(
            " Its orchestrator brings the work together on the branch {}, and has {}.",
            of.branch,
            of.size.words()
        ),
        None => format!(
            " It was told to push its work to the branch {}, and has {}.",
            of.branch,
            of.size.words()
        ),
    });
    said.push_str(" Closing it deletes its sandboxes with everything in them that was not pushed.");
    if !of.news.is_empty() {
        let news = of.news.join("; ");
        said.push_str(&format!(" Changed since its last start: {news}."));
    }
    if let Some(waits) = takes_no_task_alone(of.agent) {
        said.push_str(&format!(" {waits}"));
    }
    said
}

/// Until every agent's hooks are in the sandbox's image (M7 of PRD #2662),
/// the deck rings only Claude Code there.
fn takes_no_task_alone(agent: &str) -> Option<String> {
    if agent == AgentType::ClaudeCode.to_string() {
        return None;
    }
    let bin = crate::platform::paths::binary_name();
    Some(format!(
        "Only Claude Code takes its task by itself in this deck's sandboxes so far: ask the user \
         to have this agent run `{bin} inbox fetch` in its pane."
    ))
}

fn place(found: &ResolvedRepository) -> String {
    let short = found.commit.get(..7).unwrap_or(&found.commit);
    match &found.branch {
        Some(branch) => format!("{} at {short} of {}", visible(&found.url), visible(branch)),
        None => format!("{} at {short}", visible(&found.url)),
    }
}

/// What `dispatch --list-targets` is answered at once on a deck in a cluster,
/// and whether the repository is read for the rest ([`targets`]).
pub(crate) fn listing(from: &Place<'_>) -> (ListTargetsResponse, bool) {
    let (rendered, error) = match repository_of(from) {
        Ok(_) => {
            let said = "The deck reads the repository, which can take a few minutes. What it can \
                        start arrives as a message in your inbox; wait for that.\n";
            (said.to_string(), None)
        }
        Err(why) => {
            let why = why.replace(" Nothing was started.", "");
            (format!("{why}\n"), Some(why))
        }
    };
    let reads = error.is_none();
    let answer = ListTargetsResponse {
        rendered,
        orchestrations: Vec::new(),
        error,
    };
    (answer, reads)
}

/// Read `source` and tell the agent `caller_agent` in `pane` what a dispatch
/// can start from it.
pub(crate) async fn targets(
    registry: &std::sync::Arc<crate::agent_pty::AgentPtyRegistry>,
    source: &RepositorySource,
    (pane, caller_agent): (&str, &str),
) {
    let (subject, text) = match runs::offers(registry, source).await {
        Ok(found) => ("dispatch targets", offered(&found)),
        Err(why) => (
            "dispatch targets could not be read",
            format!("The deck could not list what it can start: {why}"),
        ),
    };
    let mut content = crate::inbox::Content::from_deck("dispatch-targets", subject, text);
    // Its names are the project file's.
    content.body_trust = crate::inbox::BodyTrust::Untrusted;
    let to = crate::inbox::Recipient::bound(pane, caller_agent);
    if let Err(error) = crate::inbox_hub::post_to_live(registry, to, content) {
        tracing::warn!(pane, %error, "a listing of dispatch targets was not posted");
    }
}

fn offered(found: &ResolvedRepository) -> String {
    let teams: Vec<ListedOrchestration> = found
        .starts
        .iter()
        .filter_map(|start| {
            Some(ListedOrchestration {
                name: start.orchestration.clone()?,
                roles: start.roles.len(),
                default: start.default,
            })
        })
        .collect();
    format!(
        "From {}:\n\n{}",
        place(found),
        dispatch::render_available_targets(&teams)
    )
}
