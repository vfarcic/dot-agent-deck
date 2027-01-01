//! PRD #2662 M9f: the branches a team started from a repository works on:
//! what they are called, and the git steps that name them.
//!
//! The agents of such a team share no files, so they hand work over through
//! the repository. The orchestrator works on one branch, the base, and each
//! worker on one of its own; every start has new ones. The project file, or
//! the person for one start, may say how they are named
//! ([`BranchPatterns`]).
//!
//! The deck creates and pushes nothing itself: the agents' hosts create the
//! branches ([`crate::agent_host::repo`]) and the agents push to them, as the
//! texts here tell them.

use sha2::{Digest as _, Sha256};

use super::repository::{holds_credential, is_branch};
use crate::project_config::{BranchPatterns, OrchestrationConfig};
use crate::untrusted_text::visible;

/// A name's longest. Below git's own limit, so a role's name fits.
const MAX_BYTES: usize = 200;

/// What stands for the run while there is none yet: in a review.
const ANY_RUN: &str = "{run}";

/// The branches of one team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamBranches {
    /// The orchestrator's, which the work is merged into.
    pub base: String,
    /// Each worker role's, by the role's name. A team that starts its workers
    /// on demand has one for each worker it starts, and these are the first
    /// ones'.
    pub workers: Vec<(String, String)>,
}

/// The branches of one worker's task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerBranches {
    pub base: String,
    pub own: String,
}

/// What names a run in its branches and in the commit they start with: from
/// its id, which it does not give away.
pub fn run_key(id: &str) -> String {
    let hash = Sha256::digest(id.as_bytes());
    hash.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// `{run}` for the run `key` names.
fn run_name(key: &str) -> &str {
    key.get(..8).unwrap_or(key)
}

/// What of a team its branches are named after.
#[derive(Debug, Clone)]
pub struct Team<'a> {
    pub name: &'a str,
    /// Every role but the orchestrator.
    pub workers: Vec<&'a str>,
    pub on_demand: bool,
}

impl<'a> From<&'a OrchestrationConfig> for Team<'a> {
    fn from(team: &'a OrchestrationConfig) -> Self {
        let orchestrator = team.live_orchestrator_seat([]);
        let roles = team.roles.iter().enumerate();
        Self {
            name: &team.name,
            workers: roles
                .filter(|(at, _)| *at != orchestrator)
                .map(|(_, role)| role.name.as_str())
                .collect(),
            on_demand: team.on_demand,
        }
    }
}

/// The branches of `team` in the run `key` names, or why `patterns` cannot
/// name them.
pub fn of_run(
    team: &Team<'_>,
    patterns: &BranchPatterns,
    key: &str,
) -> Result<TeamBranches, String> {
    named(team, patterns, run_name(key)).and_then(check)
}

/// The branches of `team` as a review shows them, `{run}` still to be drawn,
/// or why `patterns` cannot name them.
pub fn preview(team: &Team<'_>, patterns: &BranchPatterns) -> Result<TeamBranches, String> {
    // Checked as a run's would be.
    of_run(team, patterns, "00000000")?;
    named(team, patterns, ANY_RUN)
}

fn named(team: &Team<'_>, patterns: &BranchPatterns, run: &str) -> Result<TeamBranches, String> {
    // Both as they are written, whether or not a role uses them.
    for (key, pattern) in [("base", &patterns.base), ("role", &patterns.role)] {
        if holds_credential(pattern) {
            return Err(format!(
                "the branch pattern `{key}` looks like it holds a credential (a token or a key)"
            ));
        }
    }
    let worker = |role: &&str| {
        let name = match team.on_demand {
            true => format!("{role}-1"),
            false => role.to_string(),
        };
        let branch = filled(Some(&name), patterns, team.name, run)?;
        Ok((name, branch))
    };
    Ok(TeamBranches {
        base: filled(None, patterns, team.name, run)?,
        workers: team
            .workers
            .iter()
            .map(worker)
            .collect::<Result<_, String>>()?,
    })
}

/// The branch a single dispatched agent called `unit` pushes to, in the run
/// `key` names.
pub fn of_unit(unit: &str, key: &str) -> Result<String, String> {
    /// So that git takes the whole.
    const LONGEST: usize = 48;
    let name = for_git("unit", unit).unwrap_or_else(|_| "unit".to_string());
    let name: String = name.chars().take(LONGEST).collect();
    let own = format!(
        "deck/{}/{}",
        name.trim_end_matches(['.', '-']),
        run_name(key)
    );
    let only = TeamBranches {
        base: own,
        workers: Vec::new(),
    };
    Ok(check(only)?.base)
}

/// The branches of `worker`, which may have joined the team after it started,
/// in the run `key` names. `joined` are the workers that did, each with its
/// branch: no other may have it.
pub fn of_worker(
    team: &Team<'_>,
    patterns: &BranchPatterns,
    joined: Vec<(String, String)>,
    worker: &str,
    key: &str,
) -> Result<WorkerBranches, String> {
    let mut all = named(team, patterns, run_name(key))?;
    let own = filled(Some(worker), patterns, team.name, run_name(key))?;
    all.workers
        .retain(|(name, _)| joined.iter().all(|(joined, _)| joined != name));
    all.workers.extend(joined);
    all.workers.retain(|(name, _)| name != worker);
    all.workers.push((worker.to_string(), own.clone()));
    let base = check(all)?.base;
    Ok(WorkerBranches { base, own })
}

/// The base branch's pattern, or that of the worker `role`, filled in.
fn filled(
    role: Option<&str>,
    patterns: &BranchPatterns,
    team: &str,
    run: &str,
) -> Result<String, String> {
    let (key, pattern) = match role {
        None => ("base", &patterns.base),
        Some(_) => ("role", &patterns.role),
    };
    let shown = || visible(&pattern.chars().take(MAX_BYTES).collect::<String>());
    let needs = |placeholder: &str, why: &str| {
        format!(
            "the branch pattern `{key}` ({}) needs {placeholder}{why}",
            shown()
        )
    };
    if !pattern.contains("{run}") {
        return Err(needs("{run}", ", so that no two starts share a branch"));
    }
    if role.is_some() && !pattern.contains("{role}") {
        return Err(needs(
            "{role}",
            ", so that each worker has a branch of its own",
        ));
    }
    let mut out = String::new();
    let mut rest = pattern.as_str();
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find('}').map_or(rest.len(), |end| end + 1);
        let value = match &rest[..end] {
            "{run}" => run.to_string(),
            "{orchestration}" => for_git("team", team)?,
            "{role}" if role.is_some() => for_git("role", role.unwrap_or_default())?,
            // A `}` with no `{` before it, too.
            _ => {
                let may = match role {
                    Some(_) => "{orchestration}, {run} and {role}",
                    None => "{orchestration} and {run}",
                };
                return Err(format!(
                    "the branch pattern `{key}` ({}) has a placeholder that is not one of {may}",
                    shown()
                ));
            }
        };
        out.push_str(&value);
        rest = &rest[end..];
    }
    out.push_str(rest);
    Ok(out)
}

/// A name's own letters, digits, `.` and `_`, and one `-` for whatever else
/// stands between them.
fn for_git(what: &str, name: &str) -> Result<String, String> {
    let kept = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_');
    let parts: Vec<&str> = name
        .split(|c| !kept(c))
        .map(|part| part.trim_matches('.'))
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(format!(
            "the {what} {} has no letter or digit that a branch name can hold",
            visible(name)
        ));
    }
    Ok(parts.join("-"))
}

/// `branches`, unless one is not a name git takes or two cannot be in one
/// repository.
fn check(branches: TeamBranches) -> Result<TeamBranches, String> {
    let TeamBranches { base, workers } = &branches;
    let mut seen: Vec<(String, &str)> = vec![("the orchestrator".to_string(), base)];
    for (role, branch) in workers {
        seen.push((format!("role {}", visible(role)), branch));
    }
    for (at, (whose, branch)) in seen.iter().enumerate() {
        if holds_credential(branch) {
            // Not whose: a role's name can be what holds it.
            return Err(
                "a branch of the team looks like it holds a credential (a token or a key)".into(),
            );
        }
        // No other character, so no command an agent is given needs quoting.
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/');
        if !branch.chars().all(plain) || !is_branch(branch) || branch.len() > MAX_BYTES {
            return Err(format!(
                "the branch of {whose} ({}) is not a name the deck gives a branch: at most \
                 {MAX_BYTES} letters, digits, `.`, `_`, `-` and `/` that git takes",
                visible(&branch.chars().take(MAX_BYTES).collect::<String>())
            ));
        }
        for (other, taken) in &seen[..at] {
            if branch == taken {
                return Err(format!(
                    "{other} and {whose} would have the same branch, {branch}"
                ));
            }
            for (folder, inside) in [(branch, taken), (taken, branch)] {
                if crate::agent_link::frame::is_in(inside, folder) {
                    return Err(format!(
                        "{other} and {whose} would have the branches {taken} and {branch}, and \
                         git cannot hold {folder} beside one inside it"
                    ));
                }
            }
        }
    }
    Ok(branches)
}

impl TeamBranches {
    /// Those the orchestrator's host creates before the team works. The
    /// workers of an `on_demand` team have none yet.
    pub fn claimed(self, on_demand: bool) -> Vec<String> {
        let workers = self.workers.into_iter().map(|(_, branch)| branch);
        let workers = workers.filter(|_| !on_demand);
        [self.base].into_iter().chain(workers).collect()
    }
}

impl WorkerBranches {
    /// The part of a worker's task that says where its work comes from and
    /// goes to.
    pub fn task_steps(&self) -> String {
        let Self { base, own } = self;
        format!(
            "## Git\n\n\
             Your work goes on the branch `{own}` of this repository. Before you start, run this \
             in your clone:\n\n\
             ```bash\n\
             git status --short\n\
             git fetch origin\n\
             git switch {own} || git switch --no-track -c {own} origin/{base}\n\
             git merge --no-edit origin/{base}\n\
             ```\n\n\
             `origin/{base}` is the orchestrator's branch, with the work this task builds on. What \
             `git status` lists before you start was left in this clone by an earlier task and \
             never handed over: keep it out of your commits. If it stops one of these commands, \
             set it aside with `git stash push -u` and say so in your report. Never delete it: it \
             may be the only copy.\n\n\
             Before you run `work-done`, commit your work and push it:\n\n\
             ```bash\n\
             git push -u origin {own}\n\
             ```\n\n\
             What is not pushed reaches nobody, and is lost if your sandbox is. In a long task, \
             push as you go. Do not push to any other branch."
        )
    }

    /// The end of a worker's report: how the orchestrator takes the work
    /// over.
    pub fn merge_steps(&self) -> String {
        let Self { base, own } = self;
        format!(
            " Its work is on the branch {own} (dot-agent-deck daemon report). To take it over, \
             run `git fetch origin && git merge --no-edit origin/{own} && git push origin {base}` \
             in your clone, on the branch {base}. Once that is pushed, delete the worker's branch: \
             `git push origin --delete {own}`."
        )
    }
}

/// The part of an orchestrator's context that says which branches its team
/// has.
pub fn orchestrator_section(branches: &TeamBranches, on_demand: bool) -> String {
    let TeamBranches { base, workers } = branches;
    let mut list = format!("- yours: `{base}`\n");
    if on_demand {
        if let Some((name, branch)) = workers.first() {
            list.push_str(&format!(
                "- each worker's, named after its instance: `{branch}` for `{name}`\n"
            ));
        }
    } else {
        for (name, branch) in workers {
            list.push_str(&format!("- `{name}`'s: `{branch}`\n"));
        }
    }
    format!(
        "Exchange work through the team's branches in the repository, which are new for this \
         start:\n\n{list}\n\
         Before anything else, run `git fetch origin && git switch {base}` in your clone. A worker \
         starts each task from what is pushed there, so commit and push what it needs \
         (`git push origin {base}`) before you delegate. Every task already tells the worker its \
         branch, and to commit and push before it reports; every report tells you how to merge \
         that branch into yours and delete it. Push nothing to any other branch.\n\n\
         `{base}` belongs to the user, who decides what becomes of it. When the work is done, \
         push it and name it to them.\n\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn team<'a>(name: &'a str, workers: &[&'a str], on_demand: bool) -> Team<'a> {
        Team {
            name,
            workers: workers.to_vec(),
            on_demand,
        }
    }

    fn patterns(base: &str, role: &str) -> BranchPatterns {
        BranchPatterns {
            base: base.into(),
            role: role.into(),
        }
    }

    /// Scenario: A team called "TDD team!" with a coder and a "code review" role runs with the patterns the deck has by itself, then with a person's. Each run has new names for a base branch and one for each worker, after the team, the run and the role, in characters git and a shell take. A team that starts its workers on demand names them after its instances.
    #[spec("substrate/branches/001")]
    #[test]
    fn branches_001_a_run_has_a_base_and_one_for_each_worker() {
        let id = "0123456789abcdef0123456789abcdef";
        let key = run_key(id);
        assert!(!id.contains(&key) && key.len() == 16);
        let run = &key[..8];
        let tdd = team("TDD team!", &["coder", "code review"], false);
        let named = of_run(&tdd, &BranchPatterns::default(), &key).unwrap();
        assert_eq!(named.base, format!("deck/TDD-team/{run}/base"));
        assert_eq!(
            named.workers[1],
            (
                "code review".into(),
                format!("deck/TDD-team/{run}/code-review")
            )
        );
        assert_eq!(named.clone().claimed(false).len(), 3);
        assert_eq!(named.clone().claimed(true).join(" "), named.base);
        let other = of_run(&tdd, &BranchPatterns::default(), &run_key("another")).unwrap();
        assert_ne!(named.base, other.base);

        let own = patterns("team/{run}", "work/{role}-{run}");
        let named = of_run(&tdd, &own, &key).unwrap();
        assert_eq!(named.base, format!("team/{run}"));
        assert_eq!(named.workers[0].1, format!("work/coder-{run}"));

        let shown = preview(&team("build", &["coder"], true), &BranchPatterns::default());
        assert_eq!(
            shown.unwrap(),
            TeamBranches {
                base: "deck/build/{run}/base".into(),
                workers: vec![("coder-1".into(), "deck/build/{run}/coder-1".into())],
            }
        );
    }

    /// Scenario: A person gives patterns the deck cannot use, one after the other. Each is refused in a sentence that names the rule it breaks, and one that looks like a token is refused without being repeated.
    #[spec("substrate/branches/001")]
    #[test]
    fn branches_001_a_pattern_the_deck_cannot_use_names_the_rule() {
        let default = BranchPatterns::default();
        let token = format!("ghp_{}", "a".repeat(36));
        for (base, role, workers, why) in [
            (
                "deck/base",
                "",
                vec!["coder"],
                "`base` (deck/base) needs {run}",
            ),
            (
                "",
                "deck/{role}",
                vec!["coder"],
                "`role` (deck/{role}) needs {run}",
            ),
            ("", "deck/{run}/w", vec!["coder"], "needs {role}"),
            (
                "{run}/{role}",
                "",
                vec!["coder"],
                "not one of {orchestration} and {run}",
            ),
            ("", "{run}/{role}/{user}", vec!["coder"], "{run} and {role}"),
            ("{run}/base}", "", vec!["coder"], "placeholder"),
            ("{run}/{", "", vec!["coder"], "placeholder"),
            ("{run}/a..b", "", vec!["coder"], "that git takes"),
            ("-{run}", "", vec!["coder"], "that git takes"),
            ("{run}.lock", "", vec!["coder"], "that git takes"),
            ("{run}/a b", "", vec!["coder"], "that git takes"),
            ("{run}/$(id)", "", vec!["coder"], "that git takes"),
            ("{run}/\u{1b}[31m", "", vec!["coder"], "\\u{1b}[31m"),
            (
                "",
                "deck/{orchestration}/{run}/base",
                vec!["coder"],
                "needs {role}",
            ),
            ("", "", vec!["base"], "the same branch, deck/build/"),
            (
                "",
                "",
                vec!["a b", "a-b"],
                "role a b and role a-b would have the same branch",
            ),
            (
                "deck/{run}",
                "deck/{run}/{role}",
                vec!["coder"],
                "beside one inside it",
            ),
            ("", "", vec!["!!"], "no letter or digit"),
            (
                &format!("{token}/{{run}}"),
                "",
                vec!["coder"],
                "a credential",
            ),
            ("", "", vec![token.as_str()], "a credential"),
        ] {
            let given = patterns(
                if base.is_empty() { &default.base } else { base },
                if role.is_empty() { &default.role } else { role },
            );
            let refused = preview(&team("build", &workers, false), &given).unwrap_err();
            assert!(refused.contains(why), "{base} {role}: {refused}");
            assert!(!refused.contains("ghp_") && !refused.contains('\u{1b}'));
        }
        let long = patterns(&format!("{{run}}/{}", "x".repeat(MAX_BYTES)), &default.role);
        assert!(preview(&team("build", &["coder"], false), &long).is_err());
    }

    /// Scenario: A worker joins a running team. It gets a branch of its own beside the team's, unless its name would give it another's.
    #[spec("substrate/branches/001")]
    #[test]
    fn branches_001_a_worker_that_joins_has_its_own() {
        let build = team("build", &["coder"], false);
        let default = BranchPatterns::default();
        let key = run_key("run");
        let joined = of_worker(&build, &default, Vec::new(), "coder-2", &key).unwrap();
        assert!(joined.own.ends_with("/coder-2") && joined.base.ends_with("/base"));
        let declared = of_worker(&build, &default, Vec::new(), "coder", &key).unwrap();
        assert!(declared.own.ends_with("/coder"));
        assert!(of_worker(&build, &default, Vec::new(), "base", &key).is_err());
    }
}
