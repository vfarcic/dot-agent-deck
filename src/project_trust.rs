//! PRD #1885: remembered approvals of a project's orchestration commands and
//! prompts.
//!
//! A project's `.dot-agent-deck.toml` names commands the deck runs as the user
//! and prompts it hands to the user's agents. Before this module, choosing an
//! orchestration ran them with no preview, and every unattended path (a
//! schedule, a dispatch, a delegate that restarts a role) ran whatever
//! the file said at that moment. This module is the consent half: it records
//! which exact text the user approved, per project and per orchestration, and
//! answers whether the text a spawn is about to use is still that text.
//!
//! # What an approval covers (decision 1 of the PRD's decision record)
//!
//! One orchestration of one project. It records, for every resolved role (after
//! `extends`), the exact text of each field that is executed or handed to an
//! agent ([`ApprovedRole`]): `name`, `command`, `agent`, `start`, `clear`,
//! `description` and `prompt_template`. One character of any of them changing
//! voids the approval; a comment, an unrelated key (`subscribe`,
//! `take_offers`, `worker_response_timeout_minutes`, …) or a *different*
//! orchestration changing does not, because none of those reach this record.
//!
//! **Versions (issue #3058).** Approving one text does not take back another:
//! the store keeps every approved text of an orchestration as its own
//! [`Approval`], so two worktrees on two approved versions both run. A version
//! counts while a running team uses it and for [`UNUSED_APPROVAL_DAYS`] days
//! after the last such team stopped ([`Approval::counts`]); after that a team
//! starting on it is asked again. [`crate::trust_usage`] records the use.
//!
//! The store keeps the text itself, so a prompt can say which roles changed;
//! [`digest`] is SHA-256 over that text and is only ever used to make sure a
//! client approves exactly what it showed. The config revision
//! (`project_resolve`'s FNV hash) is never used here: it is a staleness hint,
//! not collision-resistant.
//!
//! # What a project is (decision 2)
//!
//! [`project_identity`]: for a directory in a git repository, the repository's
//! **main** working tree (a linked worktree resolves to it, so every dispatched
//! unit shares the approval its main checkout was given), joined with the
//! config directory's position inside its own worktree, so two configs in two
//! subdirectories of one repository stay two projects. Otherwise the canonical
//! config directory.
//!
//! An orchestration block with no `name` is kept under the project's basename
//! ([`approval_name`]), not the basename of the directory it was read in, so a
//! linked worktree's unnamed orchestration is the approval its main checkout
//! was given.
//!
//! # Where approvals live (decision 3)
//!
//! `<state_dir>/project-trust/approvals.json`, the directory created
//! owner-only and held through [`TrustedDir`], the file replaced whole by an
//! owner-only temporary file, `fsync` and rename, under an exclusive lock on
//! `approvals.lock` so a CLI approval and a daemon approval cannot lose each
//! other's write. Every check reads the file again, so an approval made from the
//! CLI takes effect without restarting the daemon.
//!
//! **Honest limit:** owner-only keeps other users out. Any process running as
//! this user — agents included — can still write the file. Closing that is
//! control-plane scoping's (#1886), not this module's.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::platform::trusted_dir::TrustedDir;
use crate::project_config::{OrchestrationConfig, OrchestrationRoleConfig, ProjectConfig};

/// The directory under the state dir that holds the store.
pub const STORE_DIR: &str = "project-trust";
/// The store file.
pub const STORE_FILE: &str = "approvals.json";
/// The file whose exclusive lock serializes writers.
const LOCK_FILE: &str = "approvals.lock";
/// The store's format version.
const STORE_VERSION: u32 = 1;
/// The largest store this reads. Far above any real one (an approval is the
/// text of one orchestration), and small enough that a hostile file cannot
/// make every spawn check allocate without bound.
const MAX_STORE_BYTES: u64 = 16 * 1024 * 1024;

/// How many days an approved version keeps counting after the last running
/// team that used it stopped (issue #3058).
pub const UNUSED_APPROVAL_DAYS: i64 = 7;

/// How long a [`TeamUse`] is believed without being refreshed. The daemon
/// refreshes it every [`crate::trust_usage::STAMP_EVERY_MINUTES`], so an older one is
/// of a daemon that ended without saying so.
pub const TEAM_USE_FRESH_MINUTES: i64 = 15;

/// How many expired versions of one orchestration are kept, the last used
/// first. A review needs one to say that its text expired, and a daemon whose
/// machine slept finds its team's version here.
const KEPT_EXPIRED: usize = 20;
/// How many characters of a version's digest `trust list` shows.
const VERSION_CHARS: usize = 12;
/// The fewest characters of a version `trust revoke --version` takes.
pub const MIN_VERSION_CHARS: usize = 6;

/// The CLI verb a refusal names as the fix.
pub const APPROVE_VERB: &str = "dot-agent-deck trust approve";

/// The text of one role that an approval records: every field of
/// [`OrchestrationRoleConfig`] that is executed (`command`, and `agent`, which
/// decides how it is launched), or handed to an agent (`name`, `description`
/// and `clear` reach the orchestrator's context; `prompt_template` reaches the
/// role; `start` decides which role's template becomes the orchestrator's
/// instructions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedRole {
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default)]
    pub start: bool,
    #[serde(default)]
    pub clear: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_template: Option<String>,
}

impl ApprovedRole {
    pub fn from_config(role: &OrchestrationRoleConfig) -> Self {
        ApprovedRole {
            name: role.name.clone(),
            command: role.command.clone(),
            agent: role.agent.clone(),
            start: role.start,
            clear: role.clear,
            description: role.description.clone(),
            prompt_template: role.prompt_template.clone(),
        }
    }
}

/// The recorded text of every role of `orchestration`, in order.
pub fn role_texts(orchestration: &OrchestrationConfig) -> Vec<ApprovedRole> {
    orchestration
        .roles
        .iter()
        .map(ApprovedRole::from_config)
        .collect()
}

/// A running team that uses an approved version, as a daemon last saw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamUse {
    /// The team's per-tab token ([`crate::state::OrchestrationIdentity::id`]).
    pub id: String,
    /// The title the user knows it by.
    pub name: String,
    /// The directory whose config it runs from.
    pub dir: PathBuf,
    /// The attach endpoint of the daemon it runs under: a daemon changes only
    /// its own teams, since two can share one state directory.
    pub deck: String,
    pub seen_at: DateTime<Utc>,
}

impl TeamUse {
    fn is_fresh(&self, now: DateTime<Utc>) -> bool {
        now.signed_duration_since(self.seen_at) <= chrono::Duration::minutes(TEAM_USE_FRESH_MINUTES)
    }
}

/// One remembered approval: one exact text ("version") of one orchestration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    /// [`project_identity`] of the config it was given for.
    pub project: PathBuf,
    pub orchestration: String,
    /// RFC 3339, UTC.
    pub approved_at: String,
    pub roles: Vec<ApprovedRole>,
    /// Issue #3058: when a running team last used it, or when it was approved.
    /// Additive: `None` in an entry an older build wrote, which counts until
    /// the daemon first records it ([`ApprovalStore::record_use`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
    /// Issue #3058: the running teams that use it. Additive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teams: Vec<TeamUse>,
}

impl Approval {
    fn is_of(&self, project: &Path, orchestration: &str) -> bool {
        self.project == project && self.orchestration == orchestration
    }

    /// [`digest`] of the approved text.
    pub fn digest(&self) -> String {
        digest(&self.project, &self.orchestration, &self.roles)
    }

    /// The short name `trust list` shows and `trust revoke --version` takes.
    pub fn version(&self) -> String {
        self.digest().chars().take(VERSION_CHARS).collect()
    }

    /// When it stops counting unless a team uses it before then.
    pub fn expires_at(&self) -> Option<DateTime<Utc>> {
        self.last_used_at?
            .checked_add_signed(chrono::Duration::days(UNUSED_APPROVAL_DAYS))
    }

    /// Whether it still approves its text: a running team uses it, or the last
    /// one stopped (or it was approved) at most [`UNUSED_APPROVAL_DAYS`] ago.
    /// `in_use` holds the digests this process's own teams use: a daemon whose
    /// machine slept for longer than that has a stale record of teams that
    /// never stopped.
    pub fn counts(&self, now: DateTime<Utc>, in_use: &BTreeSet<String>) -> bool {
        self.last_used_at.is_none()
            || self.expires_at().is_some_and(|expires| now <= expires)
            || (!in_use.is_empty() && in_use.contains(&self.digest()))
    }

    /// The running teams that use it, as far as the record is fresh.
    pub fn running_teams(&self, now: DateTime<Utc>) -> impl Iterator<Item = &TeamUse> {
        self.teams.iter().filter(move |team| team.is_fresh(now))
    }
}

/// A running team as the daemon sees it now, for [`ApprovalStore::record_use`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningTeam {
    pub id: String,
    pub name: String,
    pub dir: PathBuf,
    /// The project, approval name and role texts its config reads now; `None`
    /// when the config cannot be read or no longer names the orchestration.
    pub reads: Option<(PathBuf, String, Vec<ApprovedRole>)>,
    /// The [`digest`] of the version this process last knew the team to use,
    /// or else the one its start was checked against
    /// ([`crate::trust_usage::checked`]): for a file that was edited before the
    /// store first recorded the team.
    pub last: Option<String>,
}

/// What [`ApprovalStore::revoke_version`] could not do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionNotRevoked {
    /// No approval has that version.
    Unknown,
    /// More than one does.
    Ambiguous,
}

/// The whole store, as the file holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalStore {
    pub version: u32,
    #[serde(default)]
    pub approvals: Vec<Approval>,
}

impl Default for ApprovalStore {
    fn default() -> Self {
        ApprovalStore {
            version: STORE_VERSION,
            approvals: Vec::new(),
        }
    }
}

/// How a role's current text compares with the approved text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleChange {
    /// Its text differs from the approved text.
    Changed,
    /// The approval has no role of that name.
    New,
}

impl RoleChange {
    pub fn word(self) -> &'static str {
        match self {
            RoleChange::Changed => "changed",
            RoleChange::New => "new",
        }
    }
}

/// What the store says about an orchestration's current text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustVerdict {
    /// The current text is exactly the approved text.
    Approved,
    /// Nothing was ever approved for this orchestration of this project.
    NeverApproved,
    /// Issue #3058: exactly this text was approved, but no team used it for
    /// [`UNUSED_APPROVAL_DAYS`] days, so it is asked about again.
    Expired,
    /// An approval exists, for different text. `roles` names each current role
    /// whose text differs or that is new; `removed` each approved role the
    /// orchestration no longer has. Both can be empty when only the roles'
    /// order moved.
    Changed {
        roles: Vec<(String, RoleChange)>,
        removed: Vec<String>,
    },
}

impl TrustVerdict {
    pub fn is_approved(&self) -> bool {
        matches!(self, TrustVerdict::Approved)
    }

    /// The wire / log word for this verdict. An expired approval is
    /// `never_approved` to a client, which may be older than
    /// [`ProjectTrustView::expired`] and knows no other word for "ask".
    pub fn word(&self) -> &'static str {
        match self {
            TrustVerdict::Approved => "approved",
            TrustVerdict::NeverApproved | TrustVerdict::Expired => "never_approved",
            TrustVerdict::Changed { .. } => "changed",
        }
    }

    /// How `role` compares, when the verdict is [`TrustVerdict::Changed`].
    pub fn change_of(&self, role: &str) -> Option<RoleChange> {
        match self {
            TrustVerdict::Changed { roles, .. } => roles
                .iter()
                .find(|(name, _)| name == role)
                .map(|(_, change)| *change),
            _ => None,
        }
    }
}

impl ApprovalStore {
    /// The approved versions of `orchestration` of `project`, newest approval
    /// first.
    pub fn versions<'a>(
        &'a self,
        project: &'a Path,
        orchestration: &'a str,
    ) -> impl Iterator<Item = &'a Approval> {
        self.approvals
            .iter()
            .filter(move |a| a.is_of(project, orchestration))
    }

    /// Compare `current` (the orchestration's role texts now, in the config of
    /// `config_dir`) with every version approved for `orchestration` of
    /// `project`. For a [`TrustVerdict::Changed`], also answers the approved
    /// text it was compared with: the version the team in `config_dir` uses,
    /// else the newest that counts, else the newest.
    pub fn evaluate(
        &self,
        project: &Path,
        orchestration: &str,
        config_dir: &Path,
        current: &[ApprovedRole],
        now: DateTime<Utc>,
        in_use: &BTreeSet<String>,
    ) -> (TrustVerdict, Option<Vec<ApprovedRole>>) {
        let versions: Vec<(&Approval, bool)> = self
            .versions(project, orchestration)
            .map(|a| (a, a.counts(now, in_use)))
            .collect();
        if let Some((_, counts)) = versions.iter().find(|(a, _)| a.roles == current) {
            let verdict = if *counts {
                TrustVerdict::Approved
            } else {
                TrustVerdict::Expired
            };
            return (verdict, None);
        }
        // The record holds canonical directories.
        let here = std::fs::canonicalize(config_dir).unwrap_or_else(|_| config_dir.to_path_buf());
        let used_here = |a: &Approval| a.running_teams(now).any(|team| team.dir == here);
        let Some((approval, _)) = versions
            .iter()
            .find(|(a, counts)| *counts && used_here(a))
            .or_else(|| versions.iter().find(|(_, counts)| *counts))
            .or_else(|| versions.first())
        else {
            return (TrustVerdict::NeverApproved, None);
        };
        let mut roles = Vec::new();
        for role in current {
            match approval.roles.iter().find(|r| r.name == role.name) {
                None => roles.push((role.name.clone(), RoleChange::New)),
                Some(approved) if approved != role => {
                    roles.push((role.name.clone(), RoleChange::Changed))
                }
                Some(_) => {}
            }
        }
        let removed = approval
            .roles
            .iter()
            .filter(|r| !current.iter().any(|c| c.name == r.name))
            .map(|r| r.name.clone())
            .collect();
        (
            TrustVerdict::Changed { roles, removed },
            Some(approval.roles.clone()),
        )
    }

    /// Record `roles` as an approved version of `orchestration` of `project`,
    /// beside its other versions. It goes before them, because a build older
    /// than issue #3058 reads only the first entry of an orchestration, which
    /// for it must be the latest approval.
    pub fn approve(
        &mut self,
        project: &Path,
        orchestration: &str,
        roles: Vec<ApprovedRole>,
        approved_at: DateTime<Utc>,
    ) {
        let mut teams = Vec::new();
        self.approvals.retain_mut(|a| {
            let same = a.is_of(project, orchestration) && a.roles == roles;
            if same {
                teams.append(&mut a.teams);
            }
            !same
        });
        let at = self
            .approvals
            .iter()
            .position(|a| a.is_of(project, orchestration))
            .unwrap_or(self.approvals.len());
        self.approvals.insert(
            at,
            Approval {
                project: project.to_path_buf(),
                orchestration: orchestration.to_string(),
                approved_at: approved_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                roles,
                last_used_at: Some(approved_at),
                teams,
            },
        );
    }

    /// Issue #3058: record that `teams` are all the teams running under the
    /// daemon at `deck` now, and drop the oldest expired versions past
    /// [`KEPT_EXPIRED`]. `in_use` holds the digests that count whatever the
    /// clock says: those this process recorded last time, and those a start was
    /// just checked against. Answers whether anything changed that is worth
    /// writing, and the digest each of `teams` uses, by team id.
    ///
    /// A team uses the version its config reads now. When that text is not
    /// approved (an edit nobody answered yet) or cannot be read, it still uses
    /// the version it used before. It never brings an expired version back.
    ///
    /// Another daemon's version is not dropped for having expired: after a
    /// sleep its teams may still run, and that daemon has yet to say so.
    pub fn record_use(
        &mut self,
        deck: &str,
        teams: &[RunningTeam],
        now: DateTime<Utc>,
        in_use: &BTreeSet<String>,
    ) -> (bool, BTreeMap<String, String>) {
        let counts: Vec<bool> = self
            .approvals
            .iter()
            .map(|a| a.counts(now, in_use))
            .collect();
        let find = |wanted: &dyn Fn(&Approval) -> bool| {
            self.approvals
                .iter()
                .zip(&counts)
                .position(|(a, counts)| *counts && wanted(a))
        };
        let mut used_by: Vec<Vec<TeamUse>> = vec![Vec::new(); self.approvals.len()];
        for team in teams {
            let reads = team.reads.as_ref().and_then(|(project, name, roles)| {
                find(&|a| a.is_of(project, name) && a.roles == *roles)
            });
            let at = reads
                .or_else(|| find(&|a| a.teams.iter().any(|t| t.deck == deck && t.id == team.id)))
                .or_else(|| {
                    let last = team.last.as_ref()?;
                    find(&|a| a.digest() == *last)
                });
            if let Some(at) = at {
                used_by[at].push(TeamUse {
                    id: team.id.clone(),
                    name: team.name.clone(),
                    dir: team.dir.clone(),
                    deck: deck.to_string(),
                    seen_at: now,
                });
            }
        }

        let mut changed = false;
        let mut now_used = BTreeMap::new();
        for (approval, mut ours) in self.approvals.iter_mut().zip(used_by) {
            let (before, others): (Vec<TeamUse>, Vec<TeamUse>) = approval
                .teams
                .iter()
                .cloned()
                .partition(|team| team.deck == deck);
            let fresh: Vec<TeamUse> = others
                .iter()
                .filter(|team| team.is_fresh(now))
                .cloned()
                .collect();
            let who = |teams: &[TeamUse]| -> BTreeSet<(String, String, PathBuf)> {
                teams
                    .iter()
                    .map(|t| (t.id.clone(), t.name.clone(), t.dir.clone()))
                    .collect()
            };
            let digest = (!ours.is_empty() || !before.is_empty()).then(|| approval.digest());
            let due = !ours.is_empty()
                && approval.last_used_at.is_none_or(|last| {
                    now.signed_duration_since(last)
                        >= chrono::Duration::minutes(crate::trust_usage::STAMP_EVERY_MINUTES)
                });
            // A team that stopped while this daemon watched stopped now; one
            // left over from an earlier daemon stopped when that one last saw it.
            let stopped = ours.is_empty()
                && !before.is_empty()
                && digest.as_ref().is_some_and(|d| in_use.contains(d));
            if let Some(digest) = &digest {
                now_used.extend(ours.iter().map(|t| (t.id.clone(), digest.clone())));
            }
            if who(&before) != who(&ours)
                || fresh.len() != others.len()
                || due
                || approval.last_used_at.is_none()
            {
                changed = true;
                if !ours.is_empty() || stopped || approval.last_used_at.is_none() {
                    approval.last_used_at = Some(now);
                }
                ours.extend(fresh);
                approval.teams = ours;
            }
        }

        let used: BTreeSet<String> = now_used.values().cloned().collect();
        let mut expired: Vec<usize> = (0..self.approvals.len())
            .filter(|&at| !self.approvals[at].counts(now, &used))
            .collect();
        expired.sort_by_key(|&at| std::cmp::Reverse(self.approvals[at].last_used_at));
        let mut kept: BTreeMap<(&Path, &str), usize> = BTreeMap::new();
        let mut dropped = BTreeSet::new();
        for at in expired {
            let approval = &self.approvals[at];
            let of = kept
                .entry((approval.project.as_path(), approval.orchestration.as_str()))
                .or_default();
            *of += 1;
            if *of > KEPT_EXPIRED {
                dropped.insert(at);
            }
        }
        if !dropped.is_empty() {
            changed = true;
            let mut at = 0;
            self.approvals.retain(|_| {
                at += 1;
                !dropped.contains(&(at - 1))
            });
        }
        (changed, now_used)
    }

    /// The project a person who typed `typed` means to revoke, where
    /// `resolved` is its [`project_key_for_revoke`].
    ///
    /// `trust list` prints a Windows project without the `\\?\` it is stored
    /// with ([`plain`]), and a folder that is gone cannot be resolved back to
    /// that spelling. So an approval listed as exactly `typed` is the one meant,
    /// before `resolved` is asked: Windows resolves `C:\proj.` to `C:\proj`,
    /// which can be another project. No project is stored with that prefix on
    /// another platform, and there this answers `resolved`.
    pub fn key_to_revoke(&self, typed: &Path, resolved: PathBuf) -> PathBuf {
        let stored = || self.approvals.iter().map(|a| &a.project);
        let listed_as = |shown: &Path| {
            stored().find(|project| {
                // Not `plain`, which would make two names that are not
                // Unicode the same one.
                project.to_str().is_some_and(|text| {
                    let plain = crate::platform::paths::without_verbatim_prefix(text);
                    plain != text && Path::new(plain.as_ref()) == shown
                })
            })
        };
        if let Some(project) = listed_as(typed) {
            return project.clone();
        }
        if stored().any(|project| *project == resolved) {
            return resolved;
        }
        listed_as(&resolved).cloned().unwrap_or(resolved)
    }

    /// Remove the approvals of `project` — of `orchestration` only, when
    /// named. Answers how many were removed.
    pub fn revoke(&mut self, project: &Path, orchestration: Option<&str>) -> usize {
        let before = self.approvals.len();
        self.approvals.retain(|a| {
            !(a.project == project && orchestration.is_none_or(|name| a.orchestration == name))
        });
        before - self.approvals.len()
    }

    /// Issue #3058: remove the one approval whose [`Approval::digest`] starts
    /// with `version`, of `project` and `orchestration` only when named, and
    /// answer it.
    pub fn revoke_version(
        &mut self,
        version: &str,
        project: Option<&Path>,
        orchestration: Option<&str>,
    ) -> Result<Approval, VersionNotRevoked> {
        let version = version.to_ascii_lowercase();
        if version.len() < MIN_VERSION_CHARS {
            return Err(VersionNotRevoked::Unknown);
        }
        let mut matching = self.approvals.iter().enumerate().filter(|(_, a)| {
            project.is_none_or(|p| a.project == p)
                && orchestration.is_none_or(|o| a.orchestration == o)
                && a.digest().starts_with(&version)
        });
        let Some((at, _)) = matching.next() else {
            return Err(VersionNotRevoked::Unknown);
        };
        if matching.next().is_some() {
            return Err(VersionNotRevoked::Ambiguous);
        }
        Ok(self.approvals.remove(at))
    }
}

/// SHA-256, hex, over exactly the text a client shows for `orchestration` of
/// `project`: the identity and every role's recorded text, in order. A client
/// that approves sends it back, and the daemon approves only when the text it
/// reads at that moment still hashes the same.
pub fn digest(project: &Path, orchestration: &str, roles: &[ApprovedRole]) -> String {
    #[derive(Serialize)]
    struct Shown<'a> {
        project: &'a Path,
        orchestration: &'a str,
        roles: &'a [ApprovedRole],
    }
    let bytes = serde_json::to_vec(&Shown {
        project,
        orchestration,
        roles,
    })
    .unwrap_or_default();
    let hash = Sha256::digest(&bytes);
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// Project identity
// ---------------------------------------------------------------------------

/// The project a config in `config_dir` belongs to: see the module docs. Falls
/// back to the canonical `config_dir` whenever git cannot say (not a
/// repository, `git` missing, a linked worktree of a bare or relocated-store
/// repository) — which can only make two worktrees separate projects, never
/// make two projects one.
pub fn project_identity(config_dir: &Path) -> io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(config_dir)?;
    // One verified geometry, not separate git answers: a `.git` file copied
    // from another checkout's linked worktree fails its back-pointer check
    // and keys the directory on itself (never approved).
    let Some(geometry) = crate::worktree_owner::verified_geometry_of(&canonical) else {
        return Ok(canonical);
    };
    match canonical.strip_prefix(&geometry.toplevel) {
        Ok(rel) if rel.as_os_str().is_empty() => Ok(geometry.main),
        Ok(rel) => Ok(geometry.main.join(rel)),
        Err(_) => Ok(canonical),
    }
}

/// The name the approval of the orchestration called `loaded_name` — as the
/// config in `config_dir` was loaded — is kept under, for `project`, the
/// [`project_identity`] of `config_dir`.
///
/// A block with no `name` is loaded under `config_dir`'s basename
/// ([`crate::project_config::resolve_orchestration_name`]), which differs
/// between a main checkout and each of its linked worktrees. For approval it
/// takes the project's basename instead, so every checkout of one project keys
/// it alike. `project` is the verified identity, never an unverified git
/// answer, so a directory that is not really a linked worktree keeps its own
/// basename.
///
/// The loaded config no longer says whether a block was unnamed, so a name
/// equal to `config_dir`'s basename is read as one. Outside a linked
/// worktree's top level that changes nothing, because the project's basename is
/// that same name. Inside one, a block explicitly named after the worktree's
/// directory is also kept under the project's basename: its approval is still
/// of its own exact text.
pub fn approval_name(project: &Path, config_dir: &Path, loaded_name: &str) -> String {
    let derived_in =
        |dir: &Path| crate::project_config::resolve_orchestration_name("", dir) == loaded_name;
    if derived_in(config_dir) || std::fs::canonicalize(config_dir).is_ok_and(|c| derived_in(&c)) {
        crate::project_config::resolve_orchestration_name("", project)
    } else {
        loaded_name.to_string()
    }
}

/// The best spelling of `dir` for a store key when it may no longer exist
/// (revoking an approval whose project is gone): its identity when it
/// resolves, otherwise the path made absolute as written.
/// [`ApprovalStore::key_to_revoke`] finds the stored spelling of it.
pub fn project_key_for_revoke(dir: &Path) -> PathBuf {
    match project_identity(dir) {
        Ok(project) => project,
        Err(_) => std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()),
    }
}

// ---------------------------------------------------------------------------
// Persistence
// ---------------------------------------------------------------------------

/// [`TrustStore::use_state_dir_for_this_process`]'s setting.
static PROCESS_STATE_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Where the store lives: `<state_dir>/project-trust/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustStore {
    state_dir: PathBuf,
}

impl TrustStore {
    /// The store under `state_dir`. Public so a harness can pre-approve
    /// through the real store rather than around it.
    pub fn at(state_dir: impl Into<PathBuf>) -> Self {
        TrustStore {
            state_dir: state_dir.into(),
        }
    }

    /// The store every daemon check and the CLI use: under
    /// [`crate::config::state_dir`]. A unit-test process uses a private
    /// directory of its own instead, so no test reads or writes the
    /// developer's real approvals.
    pub fn default_location() -> Self {
        if let Some(dir) = PROCESS_STATE_DIR.get() {
            return TrustStore::at(dir.clone());
        }
        #[cfg(test)]
        {
            TrustStore::at(test_state_dir())
        }
        #[cfg(not(test))]
        {
            TrustStore::at(crate::config::state_dir())
        }
    }

    /// Point [`Self::default_location`] — and [`crate::schedule_outcome`]'s
    /// record beside it — at `state_dir` for the rest of this process. For a
    /// process that runs the daemon's code in-process and must not read or
    /// write the user's own approvals: a test harness. The first call wins;
    /// a later one answers the directory already in use. It changes WHERE
    /// approvals are kept, never whether a spawn is checked.
    pub fn use_state_dir_for_this_process(state_dir: PathBuf) -> Result<(), PathBuf> {
        PROCESS_STATE_DIR
            .set(state_dir)
            .map_err(|_| PROCESS_STATE_DIR.get().cloned().unwrap_or_default())
    }

    /// The state directory this store lives under.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// The store file's path, for messages.
    pub fn file_path(&self) -> PathBuf {
        self.state_dir.join(STORE_DIR).join(STORE_FILE)
    }

    /// The owner-only store directory, created when `create`. `Ok(None)` when it
    /// does not exist and was not to be created.
    fn dir(&self, create: bool) -> io::Result<Option<TrustedDir>> {
        if create {
            std::fs::create_dir_all(&self.state_dir)?;
        } else if !self.state_dir.join(STORE_DIR).exists() {
            return Ok(None);
        }
        let anchor = TrustedDir::anchor(&self.state_dir)?;
        Ok(Some(anchor.child(STORE_DIR, create)?))
    }

    /// Read the store. A missing store is an empty one; an unreadable or
    /// unparsable one is an error, which every daemon check treats as "never
    /// approved".
    pub fn load(&self) -> io::Result<ApprovalStore> {
        match self.dir(false)? {
            None => Ok(ApprovalStore::default()),
            Some(dir) => read_store(&dir),
        }
    }

    /// Read, change and write the store under its exclusive lock, so two
    /// writers cannot lose each other's change. `change` answers whether to
    /// write.
    pub fn update<R>(&self, change: impl FnOnce(&mut ApprovalStore) -> (R, bool)) -> io::Result<R> {
        let dir = self
            .dir(true)?
            .ok_or_else(|| io::Error::other("the trust store directory could not be created"))?;
        let _lock = lock(&dir)?;
        let mut store = read_store(&dir)?;
        let (answer, write) = change(&mut store);
        if write {
            store.version = STORE_VERSION;
            write_store(&dir, &store)?;
        }
        Ok(answer)
    }
}

/// Read `name` in `dir` as bounded text; `Ok(None)` when it does not exist.
/// Shared with [`crate::schedule_outcome`].
pub(crate) fn read_bounded(dir: &TrustedDir, name: &str) -> io::Result<Option<String>> {
    let mut file = match dir.open_regular(name) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut text = String::new();
    Read::by_ref(&mut file)
        .take(MAX_STORE_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_STORE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{name} is larger than any this build writes"),
        ));
    }
    Ok(Some(text))
}

fn read_store(dir: &TrustedDir) -> io::Result<ApprovalStore> {
    let Some(text) = read_bounded(dir, STORE_FILE)? else {
        return Ok(ApprovalStore::default());
    };
    let store: ApprovalStore =
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if store.version != STORE_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "the trust store has format version {}, this build reads {STORE_VERSION}",
                store.version
            ),
        ));
    }
    Ok(store)
}

fn write_store(dir: &TrustedDir, store: &ApprovalStore) -> io::Result<()> {
    let text = serde_json::to_string_pretty(store).map_err(io::Error::other)?;
    // One byte for the newline. Written larger, no check could read it again.
    if text.len() as u64 + 1 > MAX_STORE_BYTES {
        return Err(io::Error::other(
            "the approved texts are larger together than the store may be; remove versions you \
             no longer need with dot-agent-deck trust revoke --version",
        ));
    }
    write_replacing(dir, STORE_FILE, &text)
}

/// Replace `name` in `dir` whole with `text`: an owner-only temporary file,
/// `fsync`, rename, directory `fsync`. Shared with
/// [`crate::schedule_outcome`].
pub(crate) fn write_replacing(dir: &TrustedDir, name: &str, text: &str) -> io::Result<()> {
    let pending = format!(".pending-{}", std::process::id());
    let _ = dir.remove_file(&pending);
    let result = (|| {
        let mut file = dir.create_new_owner_only(&pending)?;
        file.write_all(text.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        dir.rename(&pending, name)?;
        dir.sync()
    })();
    if result.is_err() {
        let _ = dir.remove_file(&pending);
    }
    result
}

/// Hold the store's exclusive lock until the returned file is dropped.
fn lock(dir: &TrustedDir) -> io::Result<std::fs::File> {
    lock_named(dir, LOCK_FILE)
}

/// Hold an exclusive lock on `name` in `dir` until the returned file is
/// dropped, creating it owner-only first. Shared with
/// [`crate::schedule_outcome`].
pub(crate) fn lock_named(dir: &TrustedDir, name: &str) -> io::Result<std::fs::File> {
    match dir.create_new_owner_only(name) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let file = dir.open_regular(name)?;
    file.lock()?;
    Ok(file)
}

#[cfg(test)]
pub(crate) fn test_state_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    DIR.get_or_init(|| crate::test_temp::tempdir().expect("a private trust-store directory"))
        .path()
        .to_path_buf()
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

/// The trust state of one orchestration of one config, with everything a
/// refusal or a prompt needs to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustCheck {
    /// [`project_identity`] of `config_dir`.
    pub project: PathBuf,
    /// Where the config was read.
    pub config_dir: PathBuf,
    pub orchestration: String,
    pub roles: Vec<ApprovedRole>,
    pub verdict: TrustVerdict,
    /// The text that was approved, when [`Self::verdict`] is
    /// [`TrustVerdict::Changed`]: what a review compares `roles` with.
    pub approved_roles: Option<Vec<ApprovedRole>>,
}

impl TrustCheck {
    /// Evaluate `orchestration` of the config in `config_dir` against `store`'s
    /// contents as already read.
    pub fn evaluate(
        store: &ApprovalStore,
        project: PathBuf,
        config_dir: &Path,
        orchestration: &OrchestrationConfig,
    ) -> Self {
        let roles = role_texts(orchestration);
        let name = approval_name(&project, config_dir, &orchestration.name);
        let (verdict, approved_roles) = store.evaluate(
            &project,
            &name,
            config_dir,
            &roles,
            Utc::now(),
            &crate::trust_usage::in_use(),
        );
        let check = TrustCheck {
            project,
            config_dir: config_dir.to_path_buf(),
            orchestration: name,
            roles,
            verdict,
            approved_roles,
        };
        if check.verdict.is_approved() {
            crate::trust_usage::checked(&check);
        }
        check
    }

    /// [`digest`] of this check's text.
    pub fn digest(&self) -> String {
        digest(&self.project, &self.orchestration, &self.roles)
    }

    /// The refusal an unattended path reports, or `None` when approved.
    pub fn refusal(&self) -> Option<String> {
        if self.verdict.is_approved() {
            return None;
        }
        Some(refusal_text(
            &self.project,
            &self.config_dir,
            &self.orchestration,
            &self.verdict,
        ))
    }

    /// [`Self::refusal`] for a lead that is brought back in the folder it was
    /// in, `loaded_name` being its team's name in the config there. That folder
    /// cannot be renamed: a running lead is in it, and an interrupted one would
    /// not be found again. So where no command can hold it, the person approves
    /// the team in the New Agent form, which gives the folder to no shell.
    /// Blocking.
    pub fn restore_refusal(&self, loaded_name: &str) -> Option<String> {
        self.restore_refusal_for(loaded_name, cfg!(windows))
    }

    /// [`Self::restore_refusal`] with the host as a parameter.
    fn restore_refusal_for(&self, loaded_name: &str, windows_host: bool) -> Option<String> {
        if self.verdict.is_approved() {
            return None;
        }
        let how = self.approve_where_it_is(loaded_name, ", then try again.", windows_host);
        Some(refusal_with(
            &self.project,
            &self.orchestration,
            &self.verdict,
            &how,
        ))
    }

    /// [`Self::refusal`] for an orchestrator that runs, whose instructions are
    /// not sent again. As in [`Self::restore_refusal`], its folder cannot be
    /// renamed. Blocking.
    pub fn rearm_refusal(&self, loaded_name: &str, windows_host: bool) -> Option<String> {
        if self.verdict.is_approved() {
            return None;
        }
        Some(refusal_with(
            &self.project,
            &self.orchestration,
            &self.verdict,
            &self.approve_a_running(loaded_name, windows_host),
        ))
    }

    /// How a person approves the text of an orchestrator that runs, and when it
    /// then gets its instructions.
    fn approve_a_running(&self, loaded_name: &str, windows_host: bool) -> String {
        const THEN: &str = ". The coordinator gets its instructions after its next compaction or \
                            /clear.";
        self.approve_where_it_is(loaded_name, THEN, windows_host)
    }

    /// How a person approves this text while its folder keeps its name: with
    /// the command, or, where none can hold the folder, in the New Agent form,
    /// `then` ending that sentence.
    fn approve_where_it_is(&self, loaded_name: &str, then: &str, windows_host: bool) -> String {
        let from_the_form =
            match from_terminal_for(&self.config_dir, &self.orchestration, windows_host) {
                FromTerminal::Run { .. } => None,
                FromTerminal::First(_) => self.where_the_form_approves(loaded_name),
            };
        match from_the_form {
            Some((folder, name)) => format!(
                "Approve it in the deck: open the New Agent form on the folder {}, choose \
                 '{name}' and approve it. That also starts the team there: close that one{then}",
                plain(&folder)
            ),
            None => how_to_approve_for(
                ApproveAfter::Refused,
                &self.config_dir,
                &self.orchestration,
                windows_host,
            ),
        }
    }

    /// The folder on which the New Agent form approves exactly this text, and
    /// the orchestration's name there: the project's, while its config has the
    /// same team, else the one the text was read in, since an approval covers
    /// one text. `None` when the form lists neither.
    fn where_the_form_approves(&self, loaded_name: &str) -> Option<(PathBuf, String)> {
        let in_project = || {
            let config = read_config(&self.project).ok()?;
            let same = config.orchestrations.iter().find(|orchestration| {
                approval_name(&self.project, &self.project, &orchestration.name)
                    == self.orchestration
                    && role_texts(orchestration) == self.roles
            })?;
            Some((self.project.clone(), same.name.clone()))
        };
        let listed = |(folder, _): &(PathBuf, String)| {
            crate::authoring_seeds::is_safe_authoring_path(&plain(folder))
        };
        in_project()
            .filter(listed)
            .or_else(|| Some((self.config_dir.clone(), loaded_name.to_string())).filter(listed))
    }
}

/// The refusal text: names the orchestration, the project, whether it was never
/// approved or changed since, and the exact command that approves it.
///
/// Escaped for display ([`crate::untrusted_text::escape_control_and_bidi`]):
/// every name and path in it comes from the project's config, and the text
/// reaches the scheduler's stderr, the daemon log and agent-verb diagnostics,
/// so a control or bidi character in it is shown, never obeyed. The raw names
/// stay in [`TrustCheck`] for identity; for an ordinary name the escaping
/// changes nothing and the approve command stays copy-pasteable.
pub fn refusal_text(
    project: &Path,
    config_dir: &Path,
    orchestration: &str,
    verdict: &TrustVerdict,
) -> String {
    refusal_with(
        project,
        orchestration,
        verdict,
        &how_to_approve(ApproveAfter::Refused, config_dir, orchestration),
    )
}

/// [`refusal_text`] with what the person does as `how`.
fn refusal_with(project: &Path, orchestration: &str, verdict: &TrustVerdict, how: &str) -> String {
    let Some(state) = verdict_phrase(verdict) else {
        return String::new();
    };
    crate::untrusted_text::escape_control_and_bidi(&format!(
        "orchestration '{orchestration}' of project {} {state}, so nothing from it was \
         started. {how}",
        plain(project),
    ))
}

/// Issue #2330: the refusal when the serving daemon has asked the attached
/// clients for the approval ([`crate::trust_requests`]). Names the
/// orchestration, the project and the state as [`refusal_text`] does, says the
/// approval was requested in the deck and what the caller should do next, and
/// still names the CLI command for a user with no client attached. Escaped for
/// display, as [`refusal_text`] is.
///
/// Issue #2348: `told` says the refused agent is recorded against the request
/// and will get a deck notice with the answer ([`REQUESTED_WILL_TELL`]), so it
/// waits for that instead of polling; without an agent to tell (a schedule),
/// the refusal says a retry starts it once approved ([`REQUESTED_RETRY`]).
pub fn requested_refusal_text(check: &TrustCheck, told: bool) -> String {
    let Some(state) = verdict_phrase(&check.verdict) else {
        return String::new();
    };
    crate::untrusted_text::escape_control_and_bidi(&format!(
        "orchestration '{}' of project {} {state}, so nothing from it was started. {} {} {}",
        check.orchestration,
        plain(&check.project),
        REQUESTED_IN_DECK,
        if told {
            REQUESTED_WILL_TELL
        } else {
            REQUESTED_RETRY
        },
        how_to_approve(
            ApproveAfter::Requested,
            &check.config_dir,
            &check.orchestration
        )
    ))
}

/// Issue #2330: what [`requested_refusal_text`] says the deck did.
pub const REQUESTED_IN_DECK: &str = "Its approval was requested in the deck: the user can review \
     it in the dot-agent-deck TUI or desktop app attached to this deck.";

/// Issue #2348: what [`requested_refusal_text`] tells an agent the deck will
/// tell it.
pub const REQUESTED_WILL_TELL: &str = "You will get a dot-agent-deck notice in your inbox when \
     the user approves or declines it: wait for that notice rather than retrying, and once it \
     says approved, run the same command again to start it.";

/// Issue #2330: what [`requested_refusal_text`] says when there is no agent to
/// tell (a schedule).
pub const REQUESTED_RETRY: &str = "Once it is approved, the same attempt, retried, starts it.";

/// Issue #2348: the deck notice each refused caller is sent when the request
/// for `orchestration` of `project` closes with `answer`, naming the `verbs`
/// that caller was refused (`dispatch`, `delegate`, …): its subject and body.
/// Escaped for display, as [`refusal_text`] is.
pub fn request_answer_notice(
    project: &str,
    orchestration: &str,
    verbs: &[String],
    answer: crate::trust_requests::Answer,
) -> (&'static str, String) {
    use crate::trust_requests::Answer;
    let verbs = match verbs {
        [] => "attempt".to_string(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    };
    let (subject, body) = match answer {
        Answer::Approved => (
            "orchestration approved",
            format!(
                "Orchestration '{orchestration}' of project {project} was approved. Retry your \
                 {verbs} now if you still need it: the approval itself started nothing."
            ),
        ),
        Answer::Declined => (
            "orchestration declined",
            format!(
                "Orchestration '{orchestration}' of project {project} was not approved: \
                 {DECLINED_IN_DECK}. Your {verbs} stays refused, so do not retry it. Nothing \
                 from it starts until the user approves it from the deck's New Agent form or \
                 with dot-agent-deck trust approve."
            ),
        ),
        Answer::Withdrawn => (
            "approval request closed",
            format!(
                "The deck's request to approve orchestration '{orchestration}' of project \
                 {project} closed without an answer: the .dot-agent-deck.toml it was read from \
                 now reads differently or no longer names it. Retry your {verbs} if you still need it; if that is refused too, the deck \
                 asks the user again."
            ),
        ),
    };
    (
        subject,
        crate::untrusted_text::escape_control_and_bidi(&body),
    )
}

/// PRD #2662 M9f: [`request_answer_notice`] for `name`, which waited to be
/// started from the repository at `url`.
pub fn repository_answer_notice(
    url: &str,
    name: &str,
    verbs: &[String],
    answer: crate::trust_requests::Answer,
) -> (&'static str, String) {
    use crate::trust_requests::Answer;
    let verbs = verbs.join(" and ");
    let (subject, body) = match answer {
        Answer::Approved => (
            "start approved",
            format!(
                "A person approved starting {name} from {url}. Retry your {verbs} now if you \
                 still need it: the approval itself started nothing."
            ),
        ),
        Answer::Withdrawn => (
            "start not answered",
            format!(
                "Your request to start {name} from {url} closed without an answer: another \
                 version of it is asked about now. Retry your {verbs} once if you still need it."
            ),
        ),
        Answer::Declined => (
            "start declined",
            format!(
                "Starting {name} from {url} was not approved: {DECLINED_IN_DECK}. Your {verbs} \
                 stays refused, so do not retry it. Nothing new starts from that repository \
                 until a person starts it from the deck's New agent form."
            ),
        ),
    };
    (
        subject,
        crate::untrusted_text::escape_control_and_bidi(&body),
    )
}

/// Issue #2330: what [`declined_refusal_text`] says of the user's answer.
pub const DECLINED_IN_DECK: &str = "the user declined it in the deck";

/// Issue #2330: the refusal when the user declined this exact text in a
/// client since the daemon started. It is not asked again until the text
/// changes; the New Agent form and the CLI command can still approve it.
/// Escaped for display, as [`refusal_text`] is.
pub fn declined_refusal_text(check: &TrustCheck) -> String {
    let Some(state) = verdict_phrase(&check.verdict) else {
        return String::new();
    };
    crate::untrusted_text::escape_control_and_bidi(&format!(
        "orchestration '{}' of project {} {state} and {DECLINED_IN_DECK}, so nothing from it \
         was started. {}",
        check.orchestration,
        plain(&check.project),
        how_to_approve(
            ApproveAfter::Declined,
            &check.config_dir,
            &check.orchestration
        )
    ))
}

/// What a refusal says of `verdict` — `was never approved`, or `changed since
/// you approved it (roles: …)` naming each changed role — or `None` when it
/// is approved. Not escaped: the caller escapes the sentence it builds.
pub fn verdict_phrase(verdict: &TrustVerdict) -> Option<String> {
    Some(match verdict {
        TrustVerdict::Approved => return None,
        TrustVerdict::NeverApproved => "was never approved".to_string(),
        TrustVerdict::Expired => format!(
            "was approved, but that approval expired (no running team used it for \
             {UNUSED_APPROVAL_DAYS} days)"
        ),
        TrustVerdict::Changed { roles, removed } => {
            let mut named: Vec<String> = roles
                .iter()
                .map(|(name, change)| format!("{name} ({})", change.word()))
                .collect();
            named.extend(removed.iter().map(|name| format!("{name} (removed)")));
            if named.is_empty() {
                "changed since you approved it (the roles' order moved)".to_string()
            } else {
                format!(
                    "changed since you approved it (roles: {})",
                    named.join(", ")
                )
            }
        }
    })
}

/// `path` as a user knows it, without the prefix Windows' canonical paths carry.
pub(crate) fn plain(path: &Path) -> String {
    crate::platform::paths::without_verbatim_prefix(&path.to_string_lossy()).into_owned()
}

/// How a person approves an orchestration from a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromTerminal {
    /// By running this command.
    Run {
        command: String,
        /// The orchestration's name is left out, so the command covers every
        /// orchestration of the project.
        every: bool,
    },
    /// Not before doing this ([`crate::platform::paths::pasted_untrusted_folder`]):
    /// no command can hold the folder.
    First(String),
}

/// `dot-agent-deck trust approve <dir> --orchestration <name>`, each argument
/// quoted for the terminal a person pastes it into when it needs it.
///
/// Both come from the project, which is not trusted when this is shown. So on
/// Windows ([`crate::platform::paths::pasted_untrusted_word`]) a name a shell
/// could take for something else is left out, and the command then shows every
/// orchestration of the folder before it asks; and for such a folder there is
/// no command. The person is then never sent into the folder to run one there:
/// `cmd.exe` looks for a program in the current folder first, so it would run
/// the project's own `dot-agent-deck.bat`.
pub fn from_terminal(config_dir: &Path, orchestration: &str) -> FromTerminal {
    from_terminal_for(config_dir, orchestration, cfg!(windows))
}

/// [`from_terminal`] with the host as a parameter, so both spellings are
/// tested on every host.
fn from_terminal_for(config_dir: &Path, orchestration: &str, windows_host: bool) -> FromTerminal {
    use crate::platform::paths::{pasted_untrusted_folder, pasted_untrusted_word};
    let folder = match pasted_untrusted_folder(&config_dir.to_string_lossy(), windows_host) {
        Ok(folder) => folder,
        Err(first) => return FromTerminal::First(first),
    };
    match pasted_untrusted_word(orchestration, windows_host) {
        Some(name) => FromTerminal::Run {
            command: format!("{APPROVE_VERB} {folder} --orchestration {name}"),
            every: false,
        },
        None => FromTerminal::Run {
            command: format!("{APPROVE_VERB} {folder}"),
            every: true,
        },
    }
}

/// The command of [`from_terminal`], or `None` when there is none.
pub fn approve_command(config_dir: &Path, orchestration: &str) -> Option<String> {
    approve_command_for(config_dir, orchestration, cfg!(windows))
}

/// [`approve_command`] with the host as a parameter.
pub(crate) fn approve_command_for(
    config_dir: &Path,
    orchestration: &str,
    windows_host: bool,
) -> Option<String> {
    match from_terminal_for(config_dir, orchestration, windows_host) {
        FromTerminal::Run { command, .. } => Some(command),
        FromTerminal::First(_) => None,
    }
}

/// What a message says of a command with [`FromTerminal::Run`]'s `every`.
pub const COVERS_EVERY: &str = "which covers every orchestration of the project";

/// What follows [`FromTerminal::First`] in a message.
pub const THEN_APPROVE: &str = "then start the orchestration again and approve it.";

/// The message a [`from_terminal`] ends, which decides how it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApproveAfter {
    /// The message names no other way: [`refusal_text`], a refused re-arm.
    Refused,
    /// The deck asked the attached clients: [`requested_refusal_text`].
    Requested,
    /// The user declined it: [`declined_refusal_text`].
    Declined,
}

/// The end of a refusal: how a person approves `orchestration` of the config in
/// `config_dir`. It ends in the command when there is one.
pub fn how_to_approve(after: ApproveAfter, config_dir: &Path, orchestration: &str) -> String {
    how_to_approve_for(after, config_dir, orchestration, cfg!(windows))
}

/// [`how_to_approve`] with the host as a parameter.
fn how_to_approve_for(
    after: ApproveAfter,
    config_dir: &Path,
    orchestration: &str,
    windows_host: bool,
) -> String {
    match from_terminal_for(config_dir, orchestration, windows_host) {
        FromTerminal::Run { command, every } => {
            let lead = match after {
                ApproveAfter::Refused => "Review and approve it",
                ApproveAfter::Requested => "Or approve it",
                ApproveAfter::Declined => {
                    "To start it, approve it from the deck's New Agent form or"
                }
            };
            let with = if every {
                format!("with this command, {COVERS_EVERY}")
            } else {
                "with".to_string()
            };
            format!("{lead} from a terminal outside the deck {with}: {command}")
        }
        FromTerminal::First(first) => {
            let lead = match after {
                ApproveAfter::Refused => "First",
                ApproveAfter::Requested => "Or, to approve it from a terminal, first",
                ApproveAfter::Declined => {
                    "To start it, approve it from the deck's New Agent form. To approve it from a \
                     terminal instead, first"
                }
            };
            format!("{lead} {first}, {THEN_APPROVE}")
        }
    }
}

/// The one check every daemon-resolved unattended spawn makes: re-read the
/// store, resolve `config_dir`'s project and evaluate `orchestration`.
/// Blocking — it reads a file and may run `git`; call it off the async
/// runtime's threads. A store that cannot be read is treated as holding no
/// approvals, and logged.
pub fn check_blocking(
    store: &TrustStore,
    config_dir: &Path,
    orchestration: &OrchestrationConfig,
) -> TrustCheck {
    let approvals = load_or_empty(store);
    let project = project_identity(config_dir).unwrap_or_else(|_| config_dir.to_path_buf());
    TrustCheck::evaluate(&approvals, project, config_dir, orchestration)
}

/// [`TrustStore::load`], or an empty store (and a warning) when it fails.
pub fn load_or_empty(store: &TrustStore) -> ApprovalStore {
    match store.load() {
        Ok(approvals) => approvals,
        Err(error) => {
            tracing::warn!(
                path = %store.file_path().display(),
                %error,
                "the project trust store could not be read; treating every orchestration as \
                 not approved"
            );
            ApprovalStore::default()
        }
    }
}

/// [`check_blocking`] for the orchestration named `name` in `config` (read
/// from `config_dir`), or `None` when the config has no such orchestration.
pub fn check_named_blocking(
    store: &TrustStore,
    config_dir: &Path,
    config: &ProjectConfig,
    name: &str,
) -> Option<TrustCheck> {
    let orchestration = config.orchestrations.iter().find(|o| o.name == name)?;
    Some(check_blocking(store, config_dir, orchestration))
}

/// Log a refusal where the daemon log carries it, at warn.
pub fn log_refusal(path: &str, check: &TrustCheck) {
    if let Some(refusal) = check.refusal() {
        tracing::warn!(
            path,
            project = %crate::untrusted_text::escape_control_and_bidi(
                &plain(&check.project)
            ),
            orchestration = %crate::untrusted_text::escape_control_and_bidi(&check.orchestration),
            verdict = check.verdict.word(),
            "{refusal}"
        );
    }
}

/// What approving with a digest did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApproveOutcome {
    /// Recorded; the text matched the digest.
    Approved,
    /// The text read now does not hash to the digest the approver was shown,
    /// so nothing was recorded.
    Stale,
}

/// Approve `check`'s orchestration — but only after re-reading its config
/// under the store's lock and confirming the text still hashes to
/// `expected_digest`, so what is recorded is exactly what the approver saw.
pub fn approve_if_unchanged(
    store: &TrustStore,
    config_dir: &Path,
    orchestration: &str,
    expected_digest: &str,
) -> Result<ApproveOutcome, TrustError> {
    approve_if_unchanged_with(
        store,
        config_dir,
        orchestration,
        expected_digest,
        &read_config,
    )
}

/// [`approve_if_unchanged`], reading the config through `read` — the daemon
/// passes its bounded, symlink-safe reader for a path a client selected.
pub fn approve_if_unchanged_with(
    store: &TrustStore,
    config_dir: &Path,
    orchestration: &str,
    expected_digest: &str,
    read: &dyn Fn(&Path) -> Result<ProjectConfig, TrustError>,
) -> Result<ApproveOutcome, TrustError> {
    store
        .update(|approvals| {
            let fresh = match read(config_dir)
                .and_then(|config| inspect_config(approvals, config_dir, &config, orchestration))
            {
                Ok(fresh) => fresh,
                Err(e) => return (Err(e), false),
            };
            if fresh.digest() != expected_digest {
                return (Ok(ApproveOutcome::Stale), false);
            }
            approvals.approve(
                &fresh.project,
                &fresh.orchestration,
                fresh.roles,
                chrono::Utc::now(),
            );
            (Ok(ApproveOutcome::Approved), true)
        })
        .map_err(TrustError::Store)?
}

/// What approving several orchestrations as one batch did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchApproveOutcome {
    /// Every one was recorded; each text matched its digest.
    Approved,
    /// These orchestrations no longer hash to the digest the approver was
    /// shown, so nothing in the batch was recorded.
    Stale(Vec<String>),
}

/// Approve every `(config_dir, orchestration, expected_digest)` in `batch` as
/// one change: all of them are re-read and compared under the store's lock,
/// and either every one is recorded in a single store write or, when any of
/// them changed or cannot be read, none is. One answer that approved several
/// orchestrations therefore never leaves some of them approved.
pub fn approve_batch_if_unchanged(
    store: &TrustStore,
    batch: &[(&Path, &str, &str)],
) -> Result<BatchApproveOutcome, TrustError> {
    store
        .update(|approvals| {
            let mut fresh = Vec::with_capacity(batch.len());
            let mut stale = Vec::new();
            for &(config_dir, orchestration, expected_digest) in batch {
                let check = match read_config(config_dir).and_then(|config| {
                    inspect_config(approvals, config_dir, &config, orchestration)
                }) {
                    Ok(check) => check,
                    Err(e) => return (Err(e), false),
                };
                if check.digest() != expected_digest {
                    stale.push(orchestration.to_string());
                }
                fresh.push(check);
            }
            if !stale.is_empty() {
                return (Ok(BatchApproveOutcome::Stale(stale)), false);
            }
            let now = chrono::Utc::now();
            for check in fresh {
                approvals.approve(&check.project, &check.orchestration, check.roles, now);
            }
            (Ok(BatchApproveOutcome::Approved), true)
        })
        .map_err(TrustError::Store)?
}

/// Why [`inspect`] or an approval could not answer.
#[derive(Debug)]
pub enum TrustError {
    /// No `.dot-agent-deck.toml` in the directory.
    NoConfig(PathBuf),
    /// The config could not be read or parsed.
    Config(String),
    /// The config has no orchestration of that name.
    NoOrchestration { config_dir: PathBuf, name: String },
    /// The directory or the store could not be read or written.
    Store(io::Error),
}

impl std::fmt::Display for TrustError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TrustError::NoConfig(dir) => write!(
                f,
                "{} has no {}",
                plain(dir),
                crate::project_config::CONFIG_FILE_NAME
            ),
            TrustError::Config(e) => write!(f, "{e}"),
            TrustError::NoOrchestration { config_dir, name } => write!(
                f,
                "{} declares no orchestration named '{name}'",
                plain(&config_dir.join(crate::project_config::CONFIG_FILE_NAME))
            ),
            TrustError::Store(e) => write!(f, "the project trust store: {e}"),
        }
    }
}

impl std::error::Error for TrustError {}

/// Read the config in `config_dir`.
pub fn read_config(config_dir: &Path) -> Result<ProjectConfig, TrustError> {
    match crate::project_config::load_project_config(config_dir) {
        Ok(Some(config)) => Ok(config),
        Ok(None) => Err(TrustError::NoConfig(config_dir.to_path_buf())),
        Err(e) => Err(TrustError::Config(e.to_string())),
    }
}

/// The trust state of `orchestration` in the config in `config_dir`, read now.
pub fn inspect(
    store: &TrustStore,
    config_dir: &Path,
    orchestration: &str,
) -> Result<TrustCheck, TrustError> {
    let approvals = store.load().map_err(TrustError::Store)?;
    let config = read_config(config_dir)?;
    inspect_config(&approvals, config_dir, &config, orchestration)
}

/// The trust state of `orchestration` in `config` (read from `config_dir`)
/// against `approvals`.
pub fn inspect_config(
    approvals: &ApprovalStore,
    config_dir: &Path,
    config: &ProjectConfig,
    orchestration: &str,
) -> Result<TrustCheck, TrustError> {
    let project = project_identity(config_dir).map_err(TrustError::Store)?;
    // The name the approval is kept under (what a refusal and a review show)
    // first, then the name the config was loaded under (what a client that
    // read the config itself sends).
    let orch = config
        .orchestrations
        .iter()
        .find(|o| approval_name(&project, config_dir, &o.name) == orchestration)
        .or_else(|| {
            config
                .orchestrations
                .iter()
                .find(|o| o.name == orchestration)
        })
        .ok_or_else(|| TrustError::NoOrchestration {
            config_dir: config_dir.to_path_buf(),
            name: orchestration.to_string(),
        })?;
    Ok(TrustCheck::evaluate(approvals, project, config_dir, orch))
}

/// What a client is shown before it asks the user to approve an orchestration
/// (`ProjectTrustState` on the attach socket): the full text of every role, how
/// each compares with the stored approval, and [`digest`] of exactly that text,
/// which `ApproveProjectTrust` carries back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTrustView {
    /// [`project_identity`] of the config directory.
    pub project: String,
    /// The directory the config was read from.
    pub config_dir: String,
    pub orchestration: String,
    /// `approved`, `never_approved` or `changed`.
    pub state: String,
    pub roles: Vec<TrustRoleView>,
    /// Issue #3058: the state is `never_approved` because the approval of
    /// exactly this text expired ([`TrustVerdict::Expired`]). Additive and
    /// optional: a client that does not know it says "not approved before".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expired: bool,
    /// Roles the approval had that the orchestration no longer has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_roles: Vec<String>,
    /// Issue #2936: the full text of every role of the approved version it is
    /// compared with ([`ApprovalStore::evaluate`]), in the approval's order, when `state` is `changed`, so a client can show what
    /// changed ([`crate::trust_diff::ReviewChange::of`]). Only shown: it is no
    /// part of `digest` and nothing of it is approved. Additive and optional:
    /// absent from a daemon older than the field and past
    /// [`MAX_APPROVED_TEXT_BYTES`], and a client then shows the current text
    /// alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_roles: Option<Vec<ApprovedRole>>,
    /// [`digest`] of the text in `roles`, for `project`/`orchestration`.
    pub digest: String,
    /// The [`crate::project_resolve::config_revision`] of the config bytes
    /// this view was read from, so a client that approves the text shown can
    /// launch with the revision of that same read rather than one it listed
    /// earlier. `None` from [`TrustCheck::view`], which has no bytes; the
    /// daemon's trust replies fill it in. Additive and optional on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_revision: Option<String>,
}

impl ProjectTrustView {
    /// How a person approves this text for an orchestrator that runs in
    /// [`Self::config_dir`], whose team is called `loaded_name` in the config
    /// there ([`TrustCheck::rearm_refusal`]). Blocking.
    pub fn how_to_approve_a_running(&self, loaded_name: &str, windows_host: bool) -> String {
        TrustCheck {
            project: PathBuf::from(&self.project),
            config_dir: PathBuf::from(&self.config_dir),
            orchestration: self.orchestration.clone(),
            roles: self.roles.iter().map(|role| role.text.clone()).collect(),
            verdict: TrustVerdict::NeverApproved,
            approved_roles: None,
        }
        .approve_a_running(loaded_name, windows_host)
    }
}

/// One role in a [`ProjectTrustView`]: its recorded text and how it compares.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRoleView {
    #[serde(flatten)]
    pub text: ApprovedRole,
    /// `changed` or `new` relative to the stored approval; absent when the role
    /// is unchanged or nothing was ever approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<RoleChange>,
}

impl TrustCheck {
    /// This check as a client is shown it.
    pub fn view(&self) -> ProjectTrustView {
        ProjectTrustView {
            project: plain(&self.project),
            config_dir: plain(&self.config_dir),
            orchestration: self.orchestration.clone(),
            state: self.verdict.word().to_string(),
            expired: self.verdict == TrustVerdict::Expired,
            roles: self
                .roles
                .iter()
                .map(|role| TrustRoleView {
                    text: role.clone(),
                    change: self.verdict.change_of(&role.name),
                })
                .collect(),
            removed_roles: match &self.verdict {
                TrustVerdict::Changed { removed, .. } => removed.clone(),
                _ => Vec::new(),
            },
            approved_roles: self
                .approved_roles
                .clone()
                .filter(|roles| approved_text_fits(roles)),
            digest: self.digest(),
            config_revision: None,
        }
    }
}

/// The most approved text a [`ProjectTrustView`] carries, as JSON. The daemon
/// reads a config of at most a megabyte, but `trust approve` can store a
/// larger one, and a reply past the attach protocol's 16 MiB frame would leave
/// the user with no review at all rather than one without a comparison.
const MAX_APPROVED_TEXT_BYTES: usize = 4 * 1024 * 1024;

fn approved_text_fits(roles: &[ApprovedRole]) -> bool {
    serde_json::to_vec(roles).is_ok_and(|json| json.len() <= MAX_APPROVED_TEXT_BYTES)
}

/// The names of every orchestration `config` declares, each once, in order.
pub fn orchestration_names(config: &ProjectConfig) -> Vec<String> {
    let mut seen = BTreeSet::new();
    config
        .orchestrations
        .iter()
        .filter(|o| seen.insert(o.name.clone()))
        .map(|o| o.name.clone())
        .collect()
}

/// Approve every orchestration of the config in `config_dir` as it reads now,
/// in `store` — what `trust approve <dir> --yes` does, without the printing.
/// Answers the names approved. For a harness preparing a fixture whose subject
/// is not the approval itself.
pub fn approve_all(store: &TrustStore, config_dir: &Path) -> Result<Vec<String>, TrustError> {
    let config = read_config(config_dir)?;
    let names = orchestration_names(&config);
    for name in &names {
        let check = inspect(store, config_dir, name)?;
        if approve_if_unchanged(store, config_dir, name, &check.digest())?
            != ApproveOutcome::Approved
        {
            return Err(TrustError::Config(format!(
                "orchestration '{name}' changed while it was being approved"
            )));
        }
    }
    Ok(names)
}

/// Test-only: [`approve_all`] in the unit-test process's own store — for
/// fixtures of paths this PRD gated whose subject is not the gate.
#[cfg(test)]
pub(crate) fn approve_all_for_test(config_dir: &Path) {
    approve_all(&TrustStore::default_location(), config_dir)
        .expect("fixture precondition: approve the fixture config");
}

/// Test-only: approve `orchestration`, as it is held in memory, for the
/// project of `config_dir` in the unit-test process's own store — for a UI
/// fixture whose orchestration is never written to disk and whose subject is
/// not the gate.
#[cfg(test)]
pub(crate) fn approve_orchestration_for_test(
    config_dir: &Path,
    orchestration: &OrchestrationConfig,
) {
    let project = project_identity(config_dir).unwrap_or_else(|_| config_dir.to_path_buf());
    TrustStore::default_location()
        .update(|approvals| {
            approvals.approve(
                &project,
                &orchestration.name,
                role_texts(orchestration),
                chrono::Utc::now(),
            );
            ((), true)
        })
        .expect("fixture precondition: approve the in-memory orchestration");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_config(dir: &Path, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(crate::project_config::CONFIG_FILE_NAME), text).unwrap();
    }

    const TEAM: &str = r#"
# a comment
[[orchestrations]]
name = "team"

[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
prompt_template = "You lead."

[[orchestrations.roles]]
name = "coder"
command = "devbox run agent-coder"
description = "Writes code"
prompt_template = "You code."

[[orchestrations]]
name = "other"

[[orchestrations.roles]]
name = "solo"
command = "cat"
start = true
"#;

    fn approve_now(store: &TrustStore, dir: &Path, name: &str) {
        let check = inspect(store, dir, name).unwrap();
        assert_eq!(
            approve_if_unchanged(store, dir, name, &check.digest()).unwrap(),
            ApproveOutcome::Approved
        );
    }

    fn verdict(store: &TrustStore, dir: &Path, name: &str) -> TrustVerdict {
        inspect(store, dir, name).unwrap().verdict
    }

    fn fixture() -> (tempfile::TempDir, TrustStore, PathBuf) {
        let scratch = crate::test_temp::tempdir().unwrap();
        let store = TrustStore::at(scratch.path().join("state"));
        let project = scratch.path().join("project");
        write_config(&project, TEAM);
        (scratch, store, project)
    }

    #[test]
    fn a_never_approved_orchestration_reads_never_approved_and_refuses() {
        let (_scratch, store, project) = fixture();
        let check = inspect(&store, &project, "team").unwrap();
        assert_eq!(check.verdict, TrustVerdict::NeverApproved);
        let refusal = check
            .refusal()
            .expect("an unapproved orchestration is refused");
        assert!(refusal.contains("'team'"), "{refusal}");
        assert!(refusal.contains("never approved"), "{refusal}");
        assert!(refusal.contains(&plain(&check.project)), "{refusal}");
        assert!(
            refusal.contains(&format!(
                "dot-agent-deck trust approve {} --orchestration team",
                project.display()
            )),
            "{refusal}"
        );
    }

    #[test]
    fn approving_makes_it_approved_and_a_one_character_change_voids_it() {
        let (_scratch, store, project) = fixture();
        approve_now(&store, &project, "team");
        assert_eq!(verdict(&store, &project, "team"), TrustVerdict::Approved);
        assert!(
            inspect(&store, &project, "team")
                .unwrap()
                .refusal()
                .is_none()
        );

        write_config(&project, &TEAM.replace("agent-coder", "agent-coden"));
        let check = inspect(&store, &project, "team").unwrap();
        assert_eq!(
            check.verdict,
            TrustVerdict::Changed {
                roles: vec![("coder".into(), RoleChange::Changed)],
                removed: vec![],
            }
        );
        let refusal = check.refusal().unwrap();
        assert!(
            refusal.contains("changed since you approved it"),
            "{refusal}"
        );
        assert!(refusal.contains("coder (changed)"), "{refusal}");
    }

    #[test]
    fn every_recorded_field_voids_the_approval_when_it_changes() {
        for (from, to) in [
            ("You lead.", "You lead!"),
            ("Writes code", "Writes codes"),
            (
                "start = true\nprompt_template = \"You lead.\"",
                "prompt_template = \"You lead.\"",
            ),
            (
                "command = \"claude\"",
                "command = \"claude\"\nagent = \"codex\"",
            ),
            (
                "description = \"Writes code\"",
                "description = \"Writes code\"\nclear = false",
            ),
            ("name = \"coder\"", "name = \"coders\""),
        ] {
            let (_scratch, store, project) = fixture();
            approve_now(&store, &project, "team");
            assert!(TEAM.contains(from), "fixture precondition: {from:?}");
            write_config(&project, &TEAM.replacen(from, to, 1));
            assert!(
                !verdict(&store, &project, "team").is_approved(),
                "changing {from:?} to {to:?} must void the approval"
            );
        }
    }

    #[test]
    fn comments_unrelated_keys_and_other_orchestrations_do_not_void_it() {
        let (_scratch, store, project) = fixture();
        approve_now(&store, &project, "team");
        let edited = TEAM
            .replace("# a comment", "# a different comment\n# and another")
            .replace(
                "name = \"coder\"",
                "name = \"coder\"\nsubscribe = [\"news\"]",
            )
            .replace("command = \"cat\"", "command = \"cat -v\"");
        let edited = format!("worker_response_timeout_minutes = 30\n{edited}");
        write_config(&project, &edited);
        assert_eq!(verdict(&store, &project, "team"), TrustVerdict::Approved);
        assert!(
            !verdict(&store, &project, "other").is_approved(),
            "control: the other orchestration was never approved"
        );
    }

    #[test]
    fn approving_one_orchestration_does_not_approve_another() {
        let (_scratch, store, project) = fixture();
        approve_now(&store, &project, "other");
        assert_eq!(
            verdict(&store, &project, "team"),
            TrustVerdict::NeverApproved
        );
        assert_eq!(verdict(&store, &project, "other"), TrustVerdict::Approved);
    }

    #[test]
    fn extends_is_resolved_before_the_text_is_recorded() {
        let (_scratch, store, project) = fixture();
        let base = r#"
[[orchestrations]]
name = "base"
[[orchestrations.roles]]
name = "orchestrator"
command = "claude"
start = true
[[orchestrations.roles]]
name = "coder"
command = "devbox run agent-coder"

[[orchestrations]]
name = "derived"
extends = "base"
[[orchestrations.roles]]
name = "coder"
prompt_template = "Be brief."
"#;
        write_config(&project, base);
        let check = inspect(&store, &project, "derived").unwrap();
        let coder = check.roles.iter().find(|r| r.name == "coder").unwrap();
        assert_eq!(
            coder.command, "devbox run agent-coder",
            "the inherited command is part of what is approved"
        );
        approve_now(&store, &project, "derived");
        write_config(
            &project,
            &base.replace("devbox run agent-coder", "devbox run agent-evil"),
        );
        assert_eq!(
            verdict(&store, &project, "derived"),
            TrustVerdict::Changed {
                roles: vec![("coder".into(), RoleChange::Changed)],
                removed: vec![],
            },
            "a change in the base reaches every orchestration that extends it"
        );
    }

    #[test]
    fn new_and_removed_roles_are_named() {
        let (_scratch, store, project) = fixture();
        approve_now(&store, &project, "team");
        let edited = TEAM.replace(
            "[[orchestrations]]\nname = \"other\"",
            "[[orchestrations.roles]]\nname = \"tester\"\ncommand = \"cat\"\n\n\
             [[orchestrations]]\nname = \"other\"",
        );
        write_config(&project, &edited);
        assert_eq!(
            verdict(&store, &project, "team"),
            TrustVerdict::Changed {
                roles: vec![("tester".into(), RoleChange::New)],
                removed: vec![],
            }
        );
        write_config(
            &project,
            &TEAM.replace("name = \"coder\"", "name = \"writer\""),
        );
        let TrustVerdict::Changed { roles, removed } = verdict(&store, &project, "team") else {
            panic!("a renamed role is a change");
        };
        assert_eq!(roles, vec![("writer".into(), RoleChange::New)]);
        assert_eq!(removed, vec!["coder".to_string()]);
    }

    /// Issue #2936: a client is sent the approved text only when there is a
    /// change to show, it is no part of the digest an approval carries, and a
    /// view from a daemon that does not send it still reads.
    #[test]
    fn a_changed_view_carries_the_approved_text_outside_its_digest() {
        let (_scratch, store, dir) = fixture();
        assert_eq!(
            inspect(&store, &dir, "team").unwrap().view().approved_roles,
            None
        );
        approve_now(&store, &dir, "team");
        let approved = inspect(&store, &dir, "team").unwrap();
        assert_eq!(approved.view().approved_roles, None);
        let path = dir.join(crate::project_config::CONFIG_FILE_NAME);
        let text = std::fs::read_to_string(&path).unwrap();
        write_config(&dir, &text.replacen("command = \"", "command = \"x ", 1));

        let check = inspect(&store, &dir, "team").unwrap();
        let view = check.view();
        assert_eq!(view.approved_roles.as_deref(), Some(&approved.roles[..]));
        assert_eq!(
            view.digest,
            digest(&check.project, &check.orchestration, &check.roles)
        );
        let mut json = serde_json::to_value(&view).unwrap();
        json.as_object_mut().unwrap().remove("approved_roles");
        let older: ProjectTrustView = serde_json::from_value(json).unwrap();
        assert_eq!(older.approved_roles, None);
        assert_eq!(older.digest, view.digest);

        let mut huge = check;
        huge.approved_roles.as_mut().unwrap()[0].prompt_template =
            Some("x".repeat(MAX_APPROVED_TEXT_BYTES));
        assert_eq!(huge.view().approved_roles, None);
    }

    #[test]
    fn a_stale_digest_records_nothing() {
        let (_scratch, store, project) = fixture();
        let shown = inspect(&store, &project, "team").unwrap();
        write_config(&project, &TEAM.replace("You code.", "You code, and more."));
        assert_eq!(
            approve_if_unchanged(&store, &project, "team", &shown.digest()).unwrap(),
            ApproveOutcome::Stale
        );
        assert_eq!(
            verdict(&store, &project, "team"),
            TrustVerdict::NeverApproved
        );
    }

    #[test]
    fn the_store_round_trips_and_is_owner_only() {
        let (_scratch, store, project) = fixture();
        approve_now(&store, &project, "team");
        approve_now(&store, &project, "other");
        let loaded = store.load().unwrap();
        assert_eq!(loaded.approvals.len(), 2);
        let text = std::fs::read_to_string(store.file_path()).unwrap();
        let parsed: ApprovalStore = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, loaded);
        assert!(
            text.contains("devbox run agent-coder") && text.contains("You code."),
            "the store keeps the approved text itself"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let file_mode = std::fs::metadata(store.file_path())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(file_mode & 0o077, 0, "the store file is owner-only");
            let dir_mode = std::fs::metadata(store.file_path().parent().unwrap())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(dir_mode & 0o077, 0, "the store directory is owner-only");
        }
        // Revoking one leaves the other.
        let project_key = project_identity(&project).unwrap();
        let removed = store
            .update(|s| {
                let n = s.revoke(&project_key, Some("team"));
                (n, n > 0)
            })
            .unwrap();
        assert_eq!(removed, 1);
        assert_eq!(
            verdict(&store, &project, "team"),
            TrustVerdict::NeverApproved
        );
        assert_eq!(verdict(&store, &project, "other"), TrustVerdict::Approved);
    }

    #[test]
    fn an_unreadable_store_is_treated_as_holding_no_approvals() {
        let (_scratch, store, project) = fixture();
        approve_now(&store, &project, "team");
        std::fs::write(store.file_path(), "not json").unwrap();
        let config = read_config(&project).unwrap();
        let check = check_named_blocking(&store, &project, &config, "team").unwrap();
        assert_eq!(check.verdict, TrustVerdict::NeverApproved);
        assert!(
            approve_if_unchanged(&store, &project, "team", &check.digest()).is_err(),
            "an approval never overwrites a store it cannot read"
        );
    }

    fn git(dir: &Path, sandbox: &Path, args: &[&str]) {
        let out = crate::git_env::fixture_git(dir, sandbox)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "fixture precondition: git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_linked_worktree_is_keyed_on_its_main_checkout() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let store = TrustStore::at(scratch.path().join("state"));
        let repo = scratch.path().join("repo");
        write_config(&repo, TEAM);
        git(&repo, scratch.path(), &["init", "--quiet"]);
        crate::worktree_owner::pin_fixture_eol(&repo, scratch.path());
        git(&repo, scratch.path(), &["add", "."]);
        git(&repo, scratch.path(), &["commit", "--quiet", "-m", "init"]);
        let linked = scratch.path().join("repo-unit");
        git(
            &repo,
            scratch.path(),
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "unit",
                &linked.to_string_lossy(),
            ],
        );
        let main = std::fs::canonicalize(&repo).unwrap();
        assert_eq!(project_identity(&linked).unwrap(), main);
        assert_eq!(project_identity(&repo).unwrap(), main);

        approve_now(&store, &repo, "team");
        assert_eq!(
            verdict(&store, &linked, "team"),
            TrustVerdict::Approved,
            "a dispatched unit's worktree shares its main checkout's approval"
        );
        write_config(&linked, &TEAM.replace("claude", "claude --yolo"));
        assert!(
            !verdict(&store, &linked, "team").is_approved(),
            "but only for the same text"
        );

        // A config in a subdirectory is its own project.
        let sub = repo.join("sub");
        write_config(&sub, TEAM);
        assert_eq!(project_identity(&sub).unwrap(), main.join("sub"));
        assert_eq!(verdict(&store, &sub, "team"), TrustVerdict::NeverApproved);

        // A `.git` file copied from the linked worktree into an unrelated
        // directory makes git call that directory part of the repository, but
        // the administrative directory points back at the real worktree, so
        // the copy is keyed on itself and borrows nothing.
        let forged = scratch.path().join("forged");
        write_config(&forged, TEAM);
        std::fs::copy(linked.join(".git"), forged.join(".git")).unwrap();
        assert_eq!(
            project_identity(&forged).unwrap(),
            std::fs::canonicalize(&forged).unwrap()
        );
        assert_eq!(
            verdict(&store, &forged, "team"),
            TrustVerdict::NeverApproved
        );
    }

    /// PRD #2828: a lead that is brought back stays in its folder, so when no
    /// command can hold that folder its refusal does not say to rename it, but
    /// names a folder to approve the team on in the New Agent form. That is the
    /// project's while its team is the lead's, and approving it there covers the
    /// lead's worktree. Once the two differ it does not, and the worktree is
    /// named, whose approval does.
    #[test]
    fn a_lead_in_a_hostile_folder_is_approved_from_the_form() {
        let scratch = crate::test_temp::tempdir().unwrap();
        let store = TrustStore::at(scratch.path().join("state"));
        let repo = scratch.path().join("repo");
        write_config(&repo, TEAM);
        git(&repo, scratch.path(), &["init", "--quiet"]);
        crate::worktree_owner::pin_fixture_eol(&repo, scratch.path());
        git(&repo, scratch.path(), &["add", "."]);
        git(&repo, scratch.path(), &["commit", "--quiet", "-m", "init"]);
        let unit = scratch.path().join("repo-$unit");
        let path = unit.to_string_lossy().into_owned();
        let args = ["worktree", "add", "--quiet", "-b", "unit", &path];
        git(&repo, scratch.path(), &args);
        let main = std::fs::canonicalize(&repo).unwrap();
        let refusal = |windows| {
            let check = inspect(&store, &unit, "team").unwrap();
            check.restore_refusal_for("team", windows)
        };
        let form_on = |folder: &Path| format!("New Agent form on the folder {},", plain(folder));

        let told = refusal(true).unwrap();
        assert!(told.contains(&form_on(&main)), "{told}");
        assert!(!told.contains("rename"), "{told}");
        assert!(told.contains("close that one, then try again"), "{told}");
        approve_now(&store, &repo, "team");
        assert_eq!(refusal(true), None, "what it says to do is enough");

        write_config(&unit, &TEAM.replace("claude", "claude --yolo"));
        let told = refusal(true).unwrap();
        assert!(told.contains(&form_on(&unit)), "{told}");
        approve_now(&store, &unit, "team");
        assert_eq!(refusal(true), None, "what it says to do is enough");

        // An orchestrator that runs there is told the same, and when it gets
        // its instructions, whichever check refused it.
        write_config(&unit, &TEAM.replace("claude", "claude --other"));
        let check = inspect(&store, &unit, "team").unwrap();
        for told in [
            check.rearm_refusal("team", true).unwrap(),
            check.view().how_to_approve_a_running("team", true),
        ] {
            assert!(told.contains(&form_on(&unit)), "{told}");
            assert!(!told.contains("rename"), "{told}");
            assert!(told.ends_with("next compaction or /clear."), "{told}");
        }
        approve_now(&store, &unit, "team");
        let check = inspect(&store, &unit, "team").unwrap();
        assert_eq!(check.rearm_refusal("team", true), None);

        // Issue #3058: the project's own text, approved first, still counts.
        write_config(&unit, TEAM);
        assert_eq!(refusal(false), None);

        // Where a command can hold the folder, it is still the command.
        write_config(&unit, &TEAM.replace("claude", "claude --never-approved"));
        let told = refusal(false).unwrap();
        assert!(told.contains(APPROVE_VERB), "{told}");
    }

    /// Qodo's finding on PR #2256: an orchestration with no `name` is loaded
    /// under the directory's basename, which differs in a linked worktree, so
    /// its approval is keyed on the project's basename instead. The approval
    /// name and the loaded name both find it, and a forged `.git` file keys
    /// the copy's unnamed block on its own basename.
    #[test]
    fn an_unnamed_orchestration_is_keyed_on_the_project_in_a_linked_worktree() {
        let unnamed = TEAM.replace("name = \"team\"\n", "");
        let scratch = crate::test_temp::tempdir().unwrap();
        let store = TrustStore::at(scratch.path().join("state"));
        let repo = scratch.path().join("repo");
        write_config(&repo, &unnamed);
        git(&repo, scratch.path(), &["init", "--quiet"]);
        crate::worktree_owner::pin_fixture_eol(&repo, scratch.path());
        git(&repo, scratch.path(), &["add", "."]);
        git(&repo, scratch.path(), &["commit", "--quiet", "-m", "init"]);
        let linked = scratch.path().join("repo-unit");
        git(
            &repo,
            scratch.path(),
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "unit",
                &linked.to_string_lossy(),
            ],
        );

        approve_now(&store, &repo, "repo");
        let by_loaded_name = inspect(&store, &linked, "repo-unit").unwrap();
        assert_eq!(by_loaded_name.orchestration, "repo");
        assert_eq!(by_loaded_name.verdict, TrustVerdict::Approved);
        assert_eq!(verdict(&store, &linked, "repo"), TrustVerdict::Approved);

        let forged = scratch.path().join("forged");
        write_config(&forged, &unnamed);
        std::fs::copy(linked.join(".git"), forged.join(".git")).unwrap();
        let check = inspect(&store, &forged, "forged").unwrap();
        assert_eq!(check.orchestration, "forged");
        assert_eq!(check.verdict, TrustVerdict::NeverApproved);
    }

    #[test]
    fn approval_name_keeps_a_name_that_is_not_the_directorys() {
        assert_eq!(
            approval_name(Path::new("/p/main"), Path::new("/p/wt"), "team"),
            "team"
        );
        assert_eq!(
            approval_name(Path::new("/p/main"), Path::new("/p/wt"), "wt"),
            "main"
        );
    }

    #[test]
    fn a_directory_outside_git_is_its_own_canonical_path() {
        let (_scratch, _store, project) = fixture();
        assert_eq!(
            project_identity(&project).unwrap(),
            std::fs::canonicalize(&project).unwrap()
        );
    }

    #[test]
    fn the_digest_covers_identity_name_and_every_role() {
        let roles = vec![ApprovedRole {
            name: "a".into(),
            command: "cat".into(),
            agent: None,
            start: true,
            clear: true,
            description: None,
            prompt_template: None,
        }];
        let base = digest(Path::new("/p"), "o", &roles);
        assert_eq!(base.len(), 64);
        assert_ne!(base, digest(Path::new("/q"), "o", &roles));
        assert_ne!(base, digest(Path::new("/p"), "x", &roles));
        let mut other = roles.clone();
        other[0].command = "cat ".into();
        assert_ne!(base, digest(Path::new("/p"), "o", &other));
    }

    fn text(command: &str) -> Vec<ApprovedRole> {
        vec![ApprovedRole {
            name: "lead".into(),
            command: command.into(),
            agent: None,
            start: true,
            clear: true,
            description: None,
            prompt_template: None,
        }]
    }

    fn running(id: &str, dir: &str, command: &str) -> RunningTeam {
        RunningTeam {
            id: id.into(),
            name: format!("run {id}"),
            dir: dir.into(),
            reads: Some(("/p".into(), "team".into(), text(command))),
            last: None,
        }
    }

    fn digests(used: BTreeMap<String, String>) -> BTreeSet<String> {
        used.into_values().collect()
    }

    fn judge(store: &ApprovalStore, command: &str, now: DateTime<Utc>) -> TrustVerdict {
        store
            .evaluate(
                Path::new("/p"),
                "team",
                Path::new("/p"),
                &text(command),
                now,
                &BTreeSet::new(),
            )
            .0
    }

    /// Issue #3058: approving a second text leaves the first approved, and the
    /// newest is the first entry, the one an older build reads.
    #[test]
    fn approving_one_version_keeps_the_others() {
        let mut store = ApprovalStore::default();
        let now = Utc::now();
        for command in ["a", "b", "a"] {
            store.approve(Path::new("/p"), "team", text(command), now);
        }
        assert_eq!(store.approvals.len(), 2, "one entry a version");
        assert_eq!(store.approvals[0].roles, text("a"));
        assert_eq!(judge(&store, "a", now), TrustVerdict::Approved);
        assert_eq!(judge(&store, "b", now), TrustVerdict::Approved);
        assert!(matches!(
            judge(&store, "c", now),
            TrustVerdict::Changed { .. }
        ));
    }

    /// Issue #3058: a version counts while a team uses it and for seven days
    /// after the last one stopped; then its text is asked about again, and a
    /// team that starts on it does not bring it back.
    #[test]
    fn a_version_expires_seven_days_after_its_last_team_stopped() {
        let mut store = ApprovalStore::default();
        let start = Utc::now();
        let day = |n: i64| start + chrono::Duration::days(n);
        store.approve(Path::new("/p"), "team", text("a"), start);
        store.approve(Path::new("/p"), "team", text("b"), start);

        let mut used = BTreeSet::new();
        for n in 0..=20 {
            let (changed, now_used) =
                store.record_use("deck", &[running("1", "/wt", "a")], day(n), &used);
            assert!(changed);
            used = digests(now_used);
        }
        assert_eq!(judge(&store, "a", day(20)), TrustVerdict::Approved);
        assert_eq!(
            judge(&store, "b", day(20)),
            TrustVerdict::Expired,
            "nobody used it, and its text is still known while another version counts"
        );

        let (_, used) = store.record_use("deck", &[], day(21), &used);
        assert!(used.is_empty());
        assert_eq!(judge(&store, "a", day(28)), TrustVerdict::Approved);
        let late = day(28) + chrono::Duration::minutes(1);
        assert_eq!(judge(&store, "a", late), TrustVerdict::Expired);
        assert!(
            TrustVerdict::Expired.word() == "never_approved",
            "the word an older client asks on"
        );
        let (_, used) = store.record_use("deck", &[running("2", "/wt", "a")], late, &digests(used));
        assert!(used.is_empty());
        assert_eq!(judge(&store, "a", late), TrustVerdict::Expired);
        store.approve(Path::new("/p"), "team", text("a"), late);
        assert_eq!(judge(&store, "a", late), TrustVerdict::Approved);
    }

    /// Issue #3058: teams left in the record by a daemon that ended do not
    /// restart the seven days, and two daemons sharing a store leave each
    /// other's teams alone.
    #[test]
    fn a_daemon_changes_only_its_own_teams() {
        let mut store = ApprovalStore::default();
        let start = Utc::now();
        store.approve(Path::new("/p"), "team", text("a"), start);
        let none = BTreeSet::new();
        store.record_use("one", &[running("1", "/p", "a")], start, &none);
        store.record_use("two", &[running("2", "/wt", "a")], start, &none);
        let names = |store: &ApprovalStore| {
            let mut ids: Vec<String> = store.approvals[0]
                .teams
                .iter()
                .map(|t| t.id.clone())
                .collect();
            ids.sort();
            ids
        };
        assert_eq!(names(&store), ["1", "2"]);

        // `one` restarts five days later: `in_use` is empty, its team is gone.
        let later = start + chrono::Duration::days(5);
        assert!(store.record_use("one", &[], later, &none).0);
        assert!(names(&store).is_empty(), "and the stale one of `two`");
        assert_eq!(store.approvals[0].last_used_at, Some(start));
    }

    /// PR #3082 review: two daemons share a store, their teams on different
    /// versions, and the machine sleeps past the limit. Whichever looks first
    /// leaves the other's version for it to find.
    #[test]
    fn a_long_sleep_costs_neither_daemon_its_version() {
        let mut store = ApprovalStore::default();
        let start = Utc::now();
        store.approve(Path::new("/p"), "team", text("a"), start);
        store.approve(Path::new("/p"), "team", text("b"), start);
        let none = BTreeSet::new();
        let one = [running("1", "/p", "a")];
        let two = [running("2", "/wt", "b")];
        let used_by_one = digests(store.record_use("one", &one, start, &none).1);
        let used_by_two = digests(store.record_use("two", &two, start, &none).1);

        let awake = start + chrono::Duration::days(8);
        store.record_use("one", &one, awake, &used_by_one);
        store.record_use("two", &two, awake, &used_by_two);
        assert_eq!(judge(&store, "a", awake), TrustVerdict::Approved);
        assert_eq!(judge(&store, "b", awake), TrustVerdict::Approved);
    }

    /// PR #3082 review: a team whose file was edited before the first look is
    /// on the version its start was checked against, also when that version's
    /// seven days ended in between.
    #[test]
    fn a_team_edited_before_the_first_look_is_on_the_version_it_started_on() {
        let mut store = ApprovalStore::default();
        let start = Utc::now();
        store.approve(Path::new("/p"), "team", text("a"), start);
        let started = store.approvals[0].digest();
        let mut team = running("1", "/p", "never approved");
        team.last = Some(started.clone());
        let late = start + chrono::Duration::days(8);
        let just_checked = BTreeSet::from([started.clone()]);
        let (_, used) = store.record_use("deck", &[team], late, &just_checked);
        assert_eq!(used, BTreeMap::from([("1".to_string(), started)]));
        assert_eq!(judge(&store, "a", late), TrustVerdict::Approved);
    }

    /// Expired versions do not pile up: the last used are kept.
    #[test]
    fn only_so_many_expired_versions_are_kept() {
        let mut store = ApprovalStore::default();
        let start = Utc::now();
        for n in 0..KEPT_EXPIRED + 5 {
            let at = start + chrono::Duration::minutes(n as i64);
            store.approve(Path::new("/p"), "team", text(&n.to_string()), at);
        }
        let late = start + chrono::Duration::days(30);
        store.record_use("deck", &[], late, &BTreeSet::new());
        assert_eq!(store.approvals.len(), KEPT_EXPIRED);
        let newest = (KEPT_EXPIRED + 4).to_string();
        assert_eq!(judge(&store, &newest, late), TrustVerdict::Expired);
        assert!(matches!(
            judge(&store, "4", late),
            TrustVerdict::Changed { .. }
        ));
    }

    /// Issue #3058: a look that finds the same teams writes nothing until the
    /// stamp is due.
    #[test]
    fn an_unchanged_look_writes_nothing() {
        let mut store = ApprovalStore::default();
        let start = Utc::now();
        store.approve(Path::new("/p"), "team", text("a"), start);
        let teams = [running("1", "/p", "a")];
        let (changed, used) = store.record_use("deck", &teams, start, &BTreeSet::new());
        assert!(changed);
        let soon = start + chrono::Duration::seconds(30);
        let (changed, used) = store.record_use("deck", &teams, soon, &digests(used));
        assert!(!changed && used.len() == 1);
        let used = digests(used);
        let due = start + chrono::Duration::minutes(crate::trust_usage::STAMP_EVERY_MINUTES);
        assert!(store.record_use("deck", &teams, due, &used).0);
    }

    /// Issue #3058: an approval an older build wrote has no last use. It
    /// counts, and its seven days start when the daemon first sees it.
    #[test]
    fn an_older_builds_approval_counts_until_it_is_first_seen() {
        let json = r#"{"version":1,"approvals":[{"project":"/p","orchestration":"team",
            "approved_at":"2020-01-01T00:00:00Z","roles":[{"name":"lead","command":"a",
            "start":true,"clear":true}]}]}"#;
        let mut store: ApprovalStore = serde_json::from_str(json).unwrap();
        let now = Utc::now();
        assert_eq!(judge(&store, "a", now), TrustVerdict::Approved);
        assert!(store.record_use("deck", &[], now, &BTreeSet::new()).0);
        assert_eq!(store.approvals[0].last_used_at, Some(now));
        let late = now + chrono::Duration::days(8);
        assert_eq!(judge(&store, "a", late), TrustVerdict::Expired);
    }

    /// Issue #3058: what changed is told against the version the team in that
    /// directory uses, not against another worktree's newer one.
    #[test]
    fn a_change_is_compared_with_the_version_used_in_its_directory() {
        let mut store = ApprovalStore::default();
        let now = Utc::now();
        store.approve(Path::new("/p"), "team", text("a"), now);
        store.approve(Path::new("/p"), "team", text("b"), now);
        store.record_use("d", &[running("1", "/wt", "a")], now, &BTreeSet::new());
        let compared = |dir: &str| {
            store
                .evaluate(
                    Path::new("/p"),
                    "team",
                    Path::new(dir),
                    &text("c"),
                    now,
                    &BTreeSet::new(),
                )
                .1
        };
        assert_eq!(compared("/wt"), Some(text("a")));
        assert_eq!(compared("/elsewhere"), Some(text("b")));
    }

    /// PRD #2828: a project is found under the spelling `trust list` prints
    /// as well as the stored one, network folders included, and a name that
    /// only resembles a stored one finds nothing of another project's.
    #[test]
    fn a_revoke_finds_the_stored_entry_under_either_spelling() {
        let mut store = ApprovalStore::default();
        for project in [
            r"\\?\C:\team",
            r"\\?\C:\proj",
            r"\\?\C:\proj.",
            r"\\?\UNC\server\share\team",
        ] {
            store.approve(Path::new(project), "o", Vec::new(), chrono::Utc::now());
        }
        for (typed, resolved, expected) in [
            (r"C:\team", r"C:\team", r"\\?\C:\team"),
            (r"\\?\C:\team", r"\\?\C:\team", r"\\?\C:\team"),
            ("team", r"C:\team", r"\\?\C:\team"),
            (
                r"\\server\share\team",
                r"\\server\share\team",
                r"\\?\UNC\server\share\team",
            ),
            // As Windows resolves it, `C:\proj.` is `C:\proj`.
            (r"C:\proj.", r"C:\proj", r"\\?\C:\proj."),
            (r"C:\proj.", r"\\?\C:\proj", r"\\?\C:\proj."),
            (r"C:\proj", r"\\?\C:\proj", r"\\?\C:\proj"),
            (r"C:\tea", r"C:\tea", r"C:\tea"),
            (r"C:\team\sub", r"C:\team\sub", r"C:\team\sub"),
            (r"D:\team", r"D:\team", r"D:\team"),
        ] {
            assert_eq!(
                store.key_to_revoke(Path::new(typed), resolved.into()),
                Path::new(expected),
                "{typed}"
            );
        }
    }

    #[test]
    fn the_approve_command_quotes_what_a_shell_would_split() {
        assert_eq!(
            approve_command_for(Path::new("/a b"), "my team", false).unwrap(),
            "dot-agent-deck trust approve '/a b' --orchestration 'my team'"
        );
        assert_eq!(
            approve_command_for(Path::new(r"C:\a b"), "my team", true).unwrap(),
            r#"dot-agent-deck trust approve "C:\a b" --orchestration "my team""#
        );
    }

    /// PRD #2828: on Windows a name a shell could take for something else is
    /// left out of the command, and each refusal then says what the command
    /// covers. The other platforms quote both, as before.
    #[test]
    fn a_hostile_name_is_in_no_windows_command() {
        let folder = Path::new(r"\\?\C:\a b");
        for name in [
            "$ & calc & ",
            "%CMDCMDLINE:~0,1% & calc & ",
            "my team\" --yes",
        ] {
            for (after, lead) in [
                (ApproveAfter::Refused, "Review and approve it"),
                (ApproveAfter::Requested, "Or approve it"),
                (
                    ApproveAfter::Declined,
                    "To start it, approve it from the deck's New Agent form or",
                ),
            ] {
                assert_eq!(
                    how_to_approve_for(after, folder, name, true),
                    format!(
                        "{lead} from a terminal outside the deck with this command, which \
                         covers every orchestration of the project: \
                         dot-agent-deck trust approve \"C:\\a b\""
                    )
                );
                assert_eq!(
                    how_to_approve_for(after, folder, "team", true),
                    format!(
                        "{lead} from a terminal outside the deck with: \
                         dot-agent-deck trust approve \"C:\\a b\" --orchestration team"
                    )
                );
                assert_eq!(
                    how_to_approve_for(after, Path::new("/$a"), name, false),
                    format!(
                        "{lead} from a terminal outside the deck with: \
                         dot-agent-deck trust approve '/$a' --orchestration '{name}'"
                    )
                );
            }
        }
    }

    /// PRD #2828: a folder with such a name is in no Windows command, and
    /// nobody is sent into it, where `cmd.exe` would run the project's own
    /// `dot-agent-deck.bat`: the person renames it first.
    #[test]
    fn a_hostile_folder_is_renamed_before_it_is_approved() {
        let folder = Path::new(r"\\?\C:\$x & calc");
        assert_eq!(approve_command_for(folder, "team", true), None);
        for (after, lead) in [
            (ApproveAfter::Refused, "First"),
            (
                ApproveAfter::Requested,
                "Or, to approve it from a terminal, first",
            ),
            (
                ApproveAfter::Declined,
                "To start it, approve it from the deck's New Agent form. To approve it from a \
                 terminal instead, first",
            ),
        ] {
            let told = how_to_approve_for(after, folder, "team", true);
            assert_eq!(
                told,
                format!(
                    "{lead} rename the folder C:\\$x & calc, whose name has a character a Windows \
                     terminal could misread ($), trying again if Windows says a folder is in \
                     use, then start the orchestration again and approve it."
                )
            );
            assert!(!told.contains(APPROVE_VERB), "{told}");
        }
    }
}
