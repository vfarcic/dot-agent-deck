//! Issue #3058: which approved versions the running teams use.
//!
//! An approved version of an orchestration's text counts while a running team
//! uses it and for [`crate::project_trust::UNUSED_APPROVAL_DAYS`] days after
//! the last such team stopped. Only the serving daemon knows its teams, so
//! `daemon serve` runs [`run`], which looks at them every [`LOOK_EVERY`] and
//! records what it saw in the approval store
//! ([`crate::project_trust::ApprovalStore::record_use`]). `trust list` reads
//! the record, so it needs no daemon to answer.
//!
//! The store is written when a team starts, stops or moves to another version,
//! and otherwise every [`STAMP_EVERY_MINUTES`] minutes while teams run.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Weak};
use std::time::Duration;

use crate::agent_pty::{AgentPtyRegistry, AgentRecord, TabMembership};
use crate::project_trust::{self, RunningTeam, TrustStore};

/// How often the daemon looks at its running teams.
pub const LOOK_EVERY: Duration = Duration::from_secs(10);

/// How often the use of a version by a team that keeps running is written.
pub const STAMP_EVERY_MINUTES: i64 = 5;

/// The digests of the versions this daemon's running teams use. Empty in every
/// other process.
static IN_USE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// The digests of the versions this process's running teams use.
pub fn in_use() -> BTreeSet<String> {
    IN_USE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// A running team as the registry describes it: no file is read for it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Team {
    id: String,
    /// The orchestration's name in its config.
    orchestration: String,
    title: String,
    dir: String,
}

/// The teams with at least one running role among `records`.
fn teams_of(records: &[AgentRecord]) -> Vec<Team> {
    let mut teams: BTreeMap<&str, (bool, Team)> = BTreeMap::new();
    for record in records {
        let Some(TabMembership::Orchestration {
            name,
            orchestration_id: Some(id),
            orchestration_cwd,
            display_title,
            is_start_role,
            ..
        }) = &record.tab_membership
        else {
            continue;
        };
        let Some(dir) = orchestration_cwd.as_ref().or(record.cwd.as_ref()) else {
            continue;
        };
        // The start role's word on the directory, when it runs.
        if teams.get(id.as_str()).is_some_and(|(start, _)| *start) {
            continue;
        }
        let team = Team {
            id: id.clone(),
            orchestration: name.clone(),
            title: display_title.clone().unwrap_or_else(|| name.clone()),
            dir: dir.clone(),
        };
        if *is_start_role || !teams.contains_key(id.as_str()) {
            teams.insert(id, (*is_start_role, team));
        }
    }
    teams.into_values().map(|(_, team)| team).collect()
}

/// `team` with the text its config reads now. `projects` remembers each
/// directory's project, which `git` answers. Blocking.
fn read_team(team: Team, projects: &mut HashMap<PathBuf, PathBuf>) -> RunningTeam {
    let given = Path::new(&team.dir);
    let dir = std::fs::canonicalize(given).unwrap_or_else(|_| given.to_path_buf());
    let project = projects.get(&dir).cloned().or_else(|| {
        let project = project_trust::project_identity(&dir).ok()?;
        projects.insert(dir.clone(), project.clone());
        Some(project)
    });
    let reads = project.and_then(|project| {
        let config = project_trust::read_config(given).ok()?;
        let orchestration = config
            .orchestrations
            .iter()
            .find(|o| o.name == team.orchestration)?;
        let name = project_trust::approval_name(&project, given, &orchestration.name);
        Some((project, name, project_trust::role_texts(orchestration)))
    });
    RunningTeam {
        id: team.id,
        name: team.title,
        dir,
        reads,
    }
}

/// Record that `teams` are what runs under the daemon at `deck`. Blocking.
fn record(
    store: &TrustStore,
    deck: &str,
    teams: Vec<Team>,
    projects: &mut HashMap<PathBuf, PathBuf>,
) -> std::io::Result<()> {
    let mut approvals = store.load()?;
    if approvals.approvals.is_empty() {
        set_in_use(BTreeSet::new());
        return Ok(());
    }
    let teams: Vec<RunningTeam> = teams
        .into_iter()
        .map(|team| read_team(team, projects))
        .collect();
    projects.retain(|dir, _| teams.iter().any(|team| team.dir == *dir));
    let before = in_use();
    let now = chrono::Utc::now();
    // Looked at without the lock first: most looks change nothing.
    let (changed, mut used) = approvals.record_use(deck, &teams, now, &before);
    if changed {
        used = store.update(|approvals| {
            let (changed, used) = approvals.record_use(deck, &teams, now, &before);
            (used, changed)
        })?;
    }
    set_in_use(used);
    Ok(())
}

fn set_in_use(used: BTreeSet<String>) {
    *IN_USE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = used;
}

/// `daemon serve`: keep the record of which versions this daemon's teams use,
/// until the registry is gone. `deck` is the daemon's attach endpoint.
pub async fn run(registry: Weak<AgentPtyRegistry>, deck: String) {
    let mut tick = tokio::time::interval(LOOK_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut projects = HashMap::new();
    let mut failing = false;
    loop {
        tick.tick().await;
        let Some(teams) = registry.upgrade().map(|r| teams_of(&r.agent_records())) else {
            return;
        };
        let deck = deck.clone();
        let mut known = std::mem::take(&mut projects);
        let looked = tokio::task::spawn_blocking(move || {
            let recorded = record(&TrustStore::default_location(), &deck, teams, &mut known);
            (recorded, known)
        })
        .await;
        let recorded = match looked {
            Ok((recorded, known)) => {
                projects = known;
                recorded.map_err(|e| e.to_string())
            }
            Err(e) => Err(e.to_string()),
        };
        match recorded {
            Ok(()) => failing = false,
            // Said once per outage, not every look.
            Err(error) if !failing => {
                failing = true;
                tracing::warn!(
                    %error,
                    "which approved orchestration versions the running teams use could not be \
                     recorded"
                );
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_trust::TrustVerdict;

    const TEAM: &str = "[[orchestrations]]\nname = \"team\"\n[[orchestrations.roles]]\n\
                        name = \"lead\"\ncommand = \"claude\"\nstart = true\n";

    fn team(id: &str, dir: &Path) -> Team {
        Team {
            id: id.into(),
            orchestration: "team".into(),
            title: format!("run {id}"),
            dir: dir.to_string_lossy().into_owned(),
        }
    }

    /// The daemon's record end to end on the real store: a team's version is
    /// marked used, stays marked while its file holds an edit nobody approved,
    /// and is let go when the team stops.
    #[test]
    fn a_running_team_is_recorded_against_the_version_it_uses() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let dir = scratch.path().join("project");
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join(".dot-agent-deck.toml");
        std::fs::write(&config, TEAM).unwrap();
        let store = TrustStore::at(scratch.path().join("state"));
        project_trust::approve_all(&store, &dir).unwrap();
        let mut projects = HashMap::new();
        let mut look = |teams: Vec<Team>| {
            record(&store, "deck", teams, &mut projects).unwrap();
            let approvals = store.load().unwrap().approvals;
            assert_eq!(approvals.len(), 1);
            approvals[0]
                .teams
                .iter()
                .map(|t| t.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(look(vec![team("a", &dir)]), ["run a"]);
        assert_eq!(in_use().len(), 1);

        std::fs::write(&config, TEAM.replace("claude", "claude --edited")).unwrap();
        assert_eq!(look(vec![team("a", &dir)]), ["run a"]);
        assert!(matches!(
            project_trust::inspect(&store, &dir, "team")
                .unwrap()
                .verdict,
            TrustVerdict::Changed { .. }
        ));

        assert!(look(Vec::new()).is_empty());
        assert!(in_use().is_empty());
    }

    /// A machine that slept longer than the limit wakes with a stale record of
    /// a team that never stopped: its version still counts.
    #[test]
    fn a_version_this_daemons_team_uses_never_expires_under_it() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let dir = scratch.path().join("project");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".dot-agent-deck.toml"), TEAM).unwrap();
        let store = TrustStore::at(scratch.path().join("state"));
        project_trust::approve_all(&store, &dir).unwrap();
        let mut projects = HashMap::new();
        record(&store, "deck", vec![team("a", &dir)], &mut projects).unwrap();
        store
            .update(|approvals| {
                let long_ago = chrono::Utc::now() - chrono::Duration::days(30);
                approvals.approvals[0].last_used_at = Some(long_ago);
                approvals.approvals[0].teams[0].seen_at = long_ago;
                ((), true)
            })
            .unwrap();
        let verdict = || {
            project_trust::inspect(&store, &dir, "team")
                .unwrap()
                .verdict
        };
        assert_eq!(verdict(), TrustVerdict::Approved);
        record(&store, "deck", vec![team("a", &dir)], &mut projects).unwrap();
        set_in_use(BTreeSet::new());
        assert_eq!(
            verdict(),
            TrustVerdict::Approved,
            "the use was recorded again"
        );
    }
}
