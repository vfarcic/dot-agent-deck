//! Issue #2418 (D4, D5): the daemon's own check of the pull requests and
//! issues the Fleet view names.
//!
//! Two halves, joined by [`ReferenceChecks`], which the Fleet view's store owns:
//!
//! * the Fleet view's rows, whose computation does no I/O, reads the cached answers
//!   ([`ReferenceChecks::view`]) and says which references and which agent
//!   folders it needed ([`ReferenceChecks::set_wanted`]);
//! * [`run_reference_monitor`], a background task like the branch badge's
//!   ([`crate::pull_request::run_pull_request_monitor`]), which resolves each
//!   wanted folder's GitHub `origin` and looks each wanted reference up with
//!   `gh` on the daemon's host. It shares the badge's job bound, timeouts and
//!   refresh policy ([`crate::pull_request::fetch_due`]): an open pull request
//!   or issue is read again every interval, a merged or closed one is not
//!   (unless its CI is still settling), and a failure backs off.
//!
//! The lookups it runs, with `<n>` the number and `<owner/name>` the
//! repository:
//!
//! * a pull request: `gh pr view <n> --repo <owner/name> --json`
//!   [`PR_VIEW_FIELDS`];
//! * an issue: `gh issue view <n> --repo <owner/name> --json`
//!   [`ISSUE_VIEW_FIELDS`]. GitHub numbers issues and pull requests in one
//!   sequence, and `gh issue view` answers a pull request's number too (with
//!   a `MERGED` state and a `/pull/` URL), which is read as that pull request.
//!   The same lookup reads an issue's labels (round 2, D13), bounded by
//!   [`MAX_LABELS`] and [`MAX_LABEL_NAME_CHARS`]; no second call is made.
//! * PRD #2557: a pull request's lookup also reads `mergeable`,
//!   `mergeStateStatus` and `labels` (bounded as an issue's are), and the
//!   daemon computes the pull request's verdict from it ([`verdict`]);
//! * PRD #2557: the CI of a repository's default branch, one GraphQL call
//!   ([`gh_main_ci_args`]) reading the status rollup of that branch's newest
//!   commit, under the same budget, backoff and timeout as the lookups above.
//!
//! What is looked up is what the fleet view's rows want
//! ([`ReferenceChecks::set_wanted`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::agent_pty::AgentPtyRegistry;
use crate::github_refs::{GithubReference, ReferenceKind, ResolvedReference};
use crate::pull_request::{
    GhFailure, GhFailureReason, JobPool, LookupAnswer, LookupEntry, failure_backoff, fetch_due,
    origin_repo, resolve_due, run_gh,
};
use crate::pull_request_info::{
    MainCiResult, MainCiState, PullRequestChecks, PullRequestChecksState, PullRequestMergeState,
    PullRequestReview, PullRequestState, PullRequestVerdict,
};
use crate::untrusted_text::escape_control_and_bidi;

/// The `--json` fields of a pull request lookup. `headRefName` and `url` are
/// ones the branch badge's parser requires; `mergeable`, `mergeStateStatus`
/// and `labels` are PRD #2557's.
pub const PR_VIEW_FIELDS: &str = "number,state,isDraft,reviewDecision,url,headRefName,statusCheckRollup,title,mergeable,mergeStateStatus,labels";

/// The labels that make a pull request's verdict `needs_person`: a person,
/// not an agent, has to read it before it merges. Matched without regard to
/// case.
pub const NEEDS_PERSON_LABELS: &[&str] = &["needs-human-eye"];

/// The `--json` fields of an issue lookup.
pub const ISSUE_VIEW_FIELDS: &str = "number,state,title,url,labels";

/// The most labels a checked issue keeps, in the order `gh` lists them.
pub const MAX_LABELS: usize = 20;

/// The longest label name an answer carries, in characters. GitHub's own limit
/// is 50, so this cuts only what GitHub would not have let through.
pub const MAX_LABEL_NAME_CHARS: usize = 50;

/// The arguments of `gh issue view` for issue `number` of `repo_slug`.
pub fn gh_issue_view_args<'a>(number: &'a str, repo_slug: &'a str) -> [&'a str; 7] {
    [
        "issue",
        "view",
        number,
        "--repo",
        repo_slug,
        "--json",
        ISSUE_VIEW_FIELDS,
    ]
}

/// Issue #2418 (D4): a pull request or issue an agent reported in a field of
/// type `pull_request` or `issue`, beside what the deck found when it looked
/// it up itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedReference {
    /// The report field it came from.
    pub field: String,
    /// `pull_request` or `issue`: the field's type, or what a URL names.
    pub kind: String,
    /// The value as the agent reported it.
    pub claim: String,
    /// `owner/name`, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    /// The reference's page on github.com, once its repository is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub result: CheckResult,
}

/// Issue #2418 (D13): one label of a checked issue, as the daemon kept it.
/// Repository text, so untrusted: the daemon caps the name's length and
/// keeps `color` only when it is six hex digits (`d73a4a`, no `#`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueLabel {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Issue #2418 (D5): what the deck's own lookup of a reference found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CheckResult {
    /// Not looked up yet.
    Pending,
    /// Looked up on the daemon's host.
    Checked {
        /// `open`, `draft`, `merged` or `closed`. An issue is `open` or
        /// `closed`, or `merged` when its number is a merged pull request.
        state: crate::pull_request_info::PullRequestState,
        /// A pull request's CI checks, when it has any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ci: Option<crate::pull_request_info::PullRequestChecks>,
        /// A pull request's review decision, when GitHub reports one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review: Option<crate::pull_request_info::PullRequestReview>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// When the lookup that answered this finished.
        checked_at: DateTime<Utc>,
        /// A later lookup failed, so this is the last answer that
        /// succeeded rather than a fresh one.
        #[serde(default)]
        stale: bool,
        /// An issue's labels, read in the same lookup and bounded by the
        /// daemon (round 2, D13). A pull request carries none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        labels: Vec<IssueLabel>,
        /// PRD #2557: whether a pull request merges into its base, as
        /// GitHub's `mergeStateStatus` says. Absent for an issue, while
        /// GitHub has not computed it, and from an older daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        merge_state: Option<crate::pull_request_info::PullRequestMergeState>,
        /// PRD #2557: the deck's word for a pull request
        /// ([`crate::reference_check::verdict`]). Absent for an issue and
        /// from an older daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        verdict: Option<crate::pull_request_info::PullRequestVerdict>,
        /// PRD #2557: a pull request's labels, bounded as an issue's are.
        /// Kept apart from `labels`, which stays issue-only.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pull_request_labels: Vec<IssueLabel>,
    },
    /// The deck could not check it.
    Unavailable {
        /// `no_github_access`, `not_found` (not found, or private to the
        /// daemon host's GitHub login), `rate_limited`, `unrecognised` (not a
        /// GitHub reference) or `error`.
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// A result this build does not know, sent by a newer daemon.
    #[serde(other)]
    Unknown,
}

/// What a lookup found about one reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefAnswer {
    pub state: PullRequestState,
    pub ci: Option<PullRequestChecks>,
    pub review: Option<PullRequestReview>,
    pub title: Option<String>,
    /// An issue's labels, bounded ([`labels_of`]); empty for a pull request.
    pub labels: Vec<IssueLabel>,
    /// PRD #2557: a pull request's labels, bounded as an issue's are; empty
    /// for an issue. Kept apart from [`Self::labels`] so the issue
    /// labels keep their meaning.
    pub pull_request_labels: Vec<IssueLabel>,
    /// PRD #2557: whether a pull request merges into its base; `None` for an
    /// issue, or while GitHub has not computed it.
    pub merge_state: Option<PullRequestMergeState>,
    /// PRD #2557: the deck's word for a pull request ([`verdict`]); `None`
    /// for an issue, and for a pull request read through the issue lookup,
    /// which has no CI or review to judge by.
    pub verdict: Option<PullRequestVerdict>,
    /// The page GitHub names for it — for an issue number that is a pull
    /// request, the pull request's.
    pub url: String,
    /// When the lookup finished, by the wall clock.
    pub checked_at: DateTime<Utc>,
}

impl LookupAnswer for RefAnswer {
    fn is_terminal(&self) -> bool {
        matches!(
            self.state,
            PullRequestState::Merged | PullRequestState::Closed
        )
    }

    fn still_settling(&self) -> bool {
        crate::pull_request::checks_still_running(self.ci.as_ref())
    }

    fn same_subject(&self, _other: &Self) -> bool {
        // The key is the reference itself: one repository, kind and number.
        true
    }
}

#[derive(serde::Deserialize)]
struct Titled {
    #[serde(default)]
    title: Option<String>,
}

/// The longest title an answer carries, in characters.
const MAX_TITLE_CHARS: usize = 300;

fn title_of(json: &str) -> Option<String> {
    let title = serde_json::from_str::<Titled>(json).ok()?.title?;
    let title = escape_control_and_bidi(title.trim());
    (!title.is_empty()).then(|| title.chars().take(MAX_TITLE_CHARS).collect())
}

#[derive(serde::Deserialize)]
struct Labelled {
    #[serde(default)]
    labels: serde_json::Value,
}

/// A label colour as GitHub gives it: exactly six hex digits, no `#`.
fn label_color(value: Option<&serde_json::Value>) -> Option<String> {
    let color = value?.as_str()?;
    (color.len() == 6 && color.bytes().all(|b| b.is_ascii_hexdigit())).then(|| color.to_string())
}

/// The labels in `gh issue view --json labels` output, as an answer keeps them
/// (D13): repository text, so each name is trimmed, escaped and cut to
/// [`MAX_LABEL_NAME_CHARS`], a label with no usable name is skipped, at most
/// [`MAX_LABELS`] are kept, and a colour that is not six hex digits is
/// dropped while its label stays. A `labels` value that is not a list reads
/// as none rather than failing the lookup.
pub fn labels_of(json: &str) -> Vec<IssueLabel> {
    let mut labels = every_label_of(json);
    labels.truncate(MAX_LABELS);
    labels
}

/// Every label [`labels_of`] reads, before it keeps at most [`MAX_LABELS`].
fn every_label_of(json: &str) -> Vec<IssueLabel> {
    let Ok(Labelled { labels }) = serde_json::from_str::<Labelled>(json) else {
        return Vec::new();
    };
    let Some(labels) = labels.as_array() else {
        return Vec::new();
    };
    labels
        .iter()
        .filter_map(|label| {
            let name = label.get("name")?.as_str()?;
            let name = escape_control_and_bidi(name.trim());
            if name.is_empty() {
                return None;
            }
            Some(IssueLabel {
                name: name.chars().take(MAX_LABEL_NAME_CHARS).collect(),
                color: label_color(label.get("color")),
            })
        })
        .collect()
}

/// Whether `label` is one of [`NEEDS_PERSON_LABELS`].
fn needs_person_label(label: &IssueLabel) -> bool {
    NEEDS_PERSON_LABELS
        .iter()
        .any(|wanted| label.name.eq_ignore_ascii_case(wanted))
}

/// A pull request's labels as its answer keeps them: at most [`MAX_LABELS`],
/// the [`NEEDS_PERSON_LABELS`] first so the cap never hides the label its
/// verdict reads, the rest in `gh`'s order.
fn pull_request_labels_kept(all: &[IssueLabel]) -> Vec<IssueLabel> {
    let (mut kept, rest): (Vec<IssueLabel>, Vec<IssueLabel>) =
        all.iter().cloned().partition(needs_person_label);
    kept.extend(rest);
    kept.truncate(MAX_LABELS);
    kept
}

/// The page a lookup of `asked` answered with `url`, as its canonical
/// github.com URL — review A2: read as a URL only
/// ([`ResolvedReference::from_github_url`]), naming `asked`'s number in
/// `asked`'s repository (whatever its case), and a pull request's page when
/// `pull_request_only`; an issue lookup may answer a pull request's page,
/// since GitHub numbers both in one sequence. A repository renamed on GitHub
/// answers under its new name, which this refuses, so such a reference reads
/// as unavailable rather than as another repository's page.
fn answered_page(
    url: &str,
    asked: &ResolvedReference,
    pull_request_only: bool,
) -> Result<String, String> {
    let page = ResolvedReference::from_github_url(url).ok_or_else(|| {
        "gh answered a link that is not a github.com pull request or issue page".to_string()
    })?;
    if page.number != asked.number {
        return Err(format!(
            "gh answered the page of #{} for #{}",
            page.number, asked.number
        ));
    }
    if pull_request_only && page.kind != ReferenceKind::PullRequest {
        return Err("gh answered an issue page for a pull request".into());
    }
    if !page.repo.eq_ignore_ascii_case(&asked.repo) {
        return Err("gh answered a page of another repository".into());
    }
    Ok(page.url())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mergeability {
    #[serde(default)]
    mergeable: Option<String>,
    #[serde(default)]
    merge_state_status: Option<String>,
}

/// What `gh pr view --json mergeable,mergeStateStatus` says about whether a
/// pull request merges: `mergeStateStatus` when GitHub computed it, else
/// `dirty` when `mergeable` reads `CONFLICTING`, else `None` (`UNKNOWN`,
/// absent, or a value this build does not know).
pub fn merge_state_of(json: &str) -> Option<PullRequestMergeState> {
    let m = serde_json::from_str::<Mergeability>(json).ok()?;
    let from_status = match m.merge_state_status.as_deref() {
        Some("CLEAN") => Some(PullRequestMergeState::Clean),
        Some("BEHIND") => Some(PullRequestMergeState::Behind),
        Some("BLOCKED") => Some(PullRequestMergeState::Blocked),
        Some("DIRTY") => Some(PullRequestMergeState::Dirty),
        Some("DRAFT") => Some(PullRequestMergeState::Draft),
        Some("HAS_HOOKS") => Some(PullRequestMergeState::HasHooks),
        Some("UNSTABLE") => Some(PullRequestMergeState::Unstable),
        _ => None,
    };
    from_status.or_else(|| {
        (m.mergeable.as_deref() == Some("CONFLICTING")).then_some(PullRequestMergeState::Dirty)
    })
}

/// PRD #2557: the deck's word for a pull request, from its own lookup. First
/// match wins:
///
/// 1. `merged`, 2. `closed` — terminal, whatever else is true;
/// 3. `draft` — not offered for merging yet;
/// 4. `conflicts` — GitHub reports it `DIRTY` (or `CONFLICTING`); nothing
///    merges until that is fixed;
/// 5. `ci_failing` — a check failed, even while others still run;
/// 6. `changes_requested` — a reviewer asked for changes;
/// 7. `ci_running` — a check has not finished;
/// 8. `needs_person` — it carries one of [`NEEDS_PERSON_LABELS`];
/// 9. `needs_review` — a review is required, or GitHub reports the merge
///    `BLOCKED` for a reason the deck does not read;
/// 10. `ready_to_merge` — none of the above: approved or no review required,
///     CI green or absent, no conflict.
pub fn verdict(
    state: PullRequestState,
    merge_state: Option<PullRequestMergeState>,
    ci: Option<&PullRequestChecks>,
    review: Option<PullRequestReview>,
    labels: &[IssueLabel],
) -> PullRequestVerdict {
    use PullRequestVerdict as V;
    match state {
        PullRequestState::Merged => return V::Merged,
        PullRequestState::Closed => return V::Closed,
        PullRequestState::Draft => return V::Draft,
        PullRequestState::Open | PullRequestState::Unknown => {}
    }
    if merge_state == Some(PullRequestMergeState::Draft) {
        return V::Draft;
    }
    if merge_state == Some(PullRequestMergeState::Dirty) {
        return V::Conflicts;
    }
    let ci_state = ci.map(|c| c.state);
    if ci_state == Some(PullRequestChecksState::Failing) {
        return V::CiFailing;
    }
    if review == Some(PullRequestReview::ChangesRequested) {
        return V::ChangesRequested;
    }
    if ci_state == Some(PullRequestChecksState::Pending) || ci.is_some_and(|c| c.pending > 0) {
        return V::CiRunning;
    }
    if labels.iter().any(needs_person_label) {
        return V::NeedsPerson;
    }
    if matches!(
        review,
        Some(PullRequestReview::ReviewRequired | PullRequestReview::Unknown)
    ) || merge_state == Some(PullRequestMergeState::Blocked)
    {
        return V::NeedsReview;
    }
    V::ReadyToMerge
}

/// Read `gh pr view --json` [`PR_VIEW_FIELDS`] output for pull request
/// `asked`, answered at `now`. `mergeable`, `mergeStateStatus` and `labels`
/// are optional: a reply without them (an older `gh`) reads as unknown
/// mergeability and no labels.
pub fn parse_pr_reference(
    json: &str,
    asked: &ResolvedReference,
    now: DateTime<Utc>,
) -> Result<RefAnswer, String> {
    let pr = crate::pull_request::parse_pr_view(json)?
        .ok_or_else(|| "gh answered a pull request this build cannot read".to_string())?;
    if pr.number != asked.number {
        return Err(format!(
            "gh answered pull request #{} for #{}",
            pr.number, asked.number
        ));
    }
    let url = answered_page(&pr.url, asked, true)?;
    let merge_state = merge_state_of(json);
    // The verdict reads every label gh returned; only the kept list is
    // bounded (review finding of 2026-11-28: a `needs-human-eye` past the
    // twentieth label read as ready to merge).
    let every_label = every_label_of(json);
    let verdict = verdict(
        pr.state,
        merge_state,
        pr.checks.as_ref(),
        pr.review,
        &every_label,
    );
    let pull_request_labels = pull_request_labels_kept(&every_label);
    Ok(RefAnswer {
        state: pr.state,
        ci: pr.checks,
        review: pr.review,
        title: title_of(json),
        labels: Vec::new(),
        pull_request_labels,
        merge_state,
        verdict: Some(verdict),
        url,
        checked_at: now,
    })
}

#[derive(serde::Deserialize)]
struct GhIssue {
    number: u64,
    state: String,
    url: String,
}

/// Read `gh issue view --json` [`ISSUE_VIEW_FIELDS`] output for issue
/// `asked`, answered at `now`. A state this build does not know, or a URL
/// that is not `asked`'s github.com issue or pull request page, is an error.
pub fn parse_issue_reference(
    json: &str,
    asked: &ResolvedReference,
    now: DateTime<Utc>,
) -> Result<RefAnswer, String> {
    let issue: GhIssue =
        serde_json::from_str(json).map_err(|e| format!("could not parse gh output: {e}"))?;
    if issue.number != asked.number {
        return Err(format!(
            "gh answered issue #{} for #{}",
            issue.number, asked.number
        ));
    }
    let state = match issue.state.as_str() {
        "OPEN" => PullRequestState::Open,
        "CLOSED" => PullRequestState::Closed,
        "MERGED" => PullRequestState::Merged,
        _ => return Err("gh answered an issue state this build does not know".into()),
    };
    let url = answered_page(&issue.url, asked, false)?;
    // Issues only (D13): a number GitHub answers as a pull request keeps no
    // labels; a pull request's labels are a later step.
    let is_issue_page = ResolvedReference::from_github_url(&url)
        .is_some_and(|page| page.kind == ReferenceKind::Issue);
    Ok(RefAnswer {
        state,
        ci: None,
        review: None,
        title: title_of(json),
        labels: if is_issue_page {
            labels_of(json)
        } else {
            Vec::new()
        },
        pull_request_labels: Vec::new(),
        merge_state: None,
        verdict: None,
        url,
        checked_at: now,
    })
}

/// Look `reference` up with `gh`, on the daemon's host. Runs in no
/// directory: the reference names its repository.
pub async fn look_up(reference: &ResolvedReference) -> Result<RefAnswer, GhFailure> {
    let number = reference.number.to_string();
    let (what, args) = match reference.kind {
        ReferenceKind::PullRequest => (
            "gh pr view",
            crate::pull_request::gh_pr_view_args(&number, &reference.repo, PR_VIEW_FIELDS),
        ),
        ReferenceKind::Issue => (
            "gh issue view",
            gh_issue_view_args(&number, &reference.repo),
        ),
    };
    let stdout = run_gh(what, None, &args).await?;
    let json = String::from_utf8_lossy(&stdout);
    let parsed = match reference.kind {
        ReferenceKind::PullRequest => parse_pr_reference(&json, reference, Utc::now()),
        ReferenceKind::Issue => parse_issue_reference(&json, reference, Utc::now()),
    };
    parsed.map_err(GhFailure::error)
}

/// What the projection reads: each probed folder's GitHub `origin`
/// (`None`: it has none), each looked-up reference's lookup state, and each
/// looked-up repository's default-branch CI (PRD #2557), keyed by
/// [`main_ci_key`].
#[derive(Debug, Clone, Default)]
pub struct ReferenceView {
    pub origins: HashMap<String, Option<String>>,
    pub answers: HashMap<ResolvedReference, LookupEntry<RefAnswer>>,
    pub main_ci: HashMap<String, LookupEntry<MainCiAnswer>>,
}

/// What a producer needed: the folders of agents that reported a `#N`
/// reference, the references it could resolve, and (PRD #2557) the
/// repositories whose default-branch CI it shows, keyed by [`main_ci_key`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WantedRefs {
    pub cwds: BTreeSet<String>,
    pub refs: HashSet<ResolvedReference>,
    pub main_ci: HashSet<String>,
}

impl WantedRefs {
    /// Add everything `other` wants to this set.
    pub fn extend(&mut self, other: &WantedRefs) {
        self.cwds.extend(other.cwds.iter().cloned());
        self.refs.extend(other.refs.iter().cloned());
        self.main_ci.extend(other.main_ci.iter().cloned());
    }
}

#[derive(Default)]
struct Shared {
    view: ReferenceView,
    wanted: WantedRefs,
}

/// The cache both halves share. In memory only.
#[derive(Default)]
pub struct ReferenceChecks {
    shared: Mutex<Shared>,
    /// Rung when the wanted set changes, so a new reference is looked up at
    /// once rather than at the monitor's next tick.
    wake: tokio::sync::Notify,
}

impl std::fmt::Debug for ReferenceChecks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReferenceChecks").finish_non_exhaustive()
    }
}

impl ReferenceChecks {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A copy of the cached answers, for one projection.
    pub fn view(&self) -> ReferenceView {
        self.lock().view.clone()
    }

    /// Replace what the fleet view needs now, and wake the monitor when it
    /// changed.
    pub fn set_wanted(&self, wanted: WantedRefs) {
        let changed = {
            let mut shared = self.lock();
            let changed = shared.wanted != wanted;
            shared.wanted = wanted;
            changed
        };
        if changed {
            self.wake.notify_one();
        }
    }

    /// What the monitor looks up.
    pub fn wanted(&self) -> WantedRefs {
        self.lock().wanted.clone()
    }
}

/// The reference `claim` (of kind `field_kind`) of an agent working in `cwd`
/// names, and the pull request or issue it is of, as far as it is known:
/// `None` for no GitHub reference at all.
struct Claimed {
    reference: GithubReference,
    of: ClaimedOf,
}

enum ClaimedOf {
    Resolved(ResolvedReference),
    /// It names no repository, and the agent's folder is not probed yet.
    Unprobed,
    /// It names no repository, and the agent's folder gives none.
    NoOrigin,
}

/// Read `claim`, recording in `wanted` what the monitor must resolve or look
/// up for it. Copies no answer.
fn claimed(
    claim: &str,
    field_kind: ReferenceKind,
    cwd: Option<&str>,
    view: &ReferenceView,
    wanted: &mut WantedRefs,
) -> Option<Claimed> {
    let reference = GithubReference::parse(claim, field_kind)?;
    let origin = match (&reference.repo, cwd) {
        (Some(_), _) | (None, None) => None,
        (None, Some(cwd)) => {
            wanted.cwds.insert(cwd.to_string());
            match view.origins.get(cwd) {
                None => {
                    return Some(Claimed {
                        reference,
                        of: ClaimedOf::Unprobed,
                    });
                }
                Some(origin) => origin.as_deref(),
            }
        }
    };
    let of = match reference.resolve(origin) {
        Some(resolved) => {
            wanted.refs.insert(resolved.clone());
            ClaimedOf::Resolved(resolved)
        }
        None => ClaimedOf::NoOrigin,
    };
    Some(Claimed { reference, of })
}

/// What [`check_reference`] records in `wanted` for `claim`, without the
/// answer: for a producer that keeps the wanted set and shows nothing.
pub fn want_reference(
    claim: &str,
    field_kind: ReferenceKind,
    cwd: Option<&str>,
    view: &ReferenceView,
    wanted: &mut WantedRefs,
) {
    claimed(claim, field_kind, cwd, view, wanted);
}

/// What [`check_main_ci`] records in `wanted` for `repo`, without the answer.
pub fn want_main_ci(repo: &str, wanted: &mut WantedRefs) {
    wanted.main_ci.extend(main_ci_key(repo));
}

/// The projection's half: what reference field `field` (`claim`, of kind
/// `field_kind`) of an agent working in `cwd` checks out as, given `view`.
/// Records in `wanted` what the monitor must resolve or look up for it.
pub fn check_reference(
    field: &str,
    claim: &str,
    field_kind: ReferenceKind,
    cwd: Option<&str>,
    view: &ReferenceView,
    wanted: &mut WantedRefs,
) -> CheckedReference {
    let unavailable = |reason: &str, detail: &str| CheckResult::Unavailable {
        reason: reason.to_string(),
        detail: Some(detail.to_string()),
    };
    let mut checked = CheckedReference {
        field: field.to_string(),
        kind: field_kind.as_str().to_string(),
        claim: claim.to_string(),
        repo: None,
        number: None,
        url: None,
        result: CheckResult::Pending,
    };
    let Some(claimed) = claimed(claim, field_kind, cwd, view, wanted) else {
        checked.result = unavailable(
            REASON_UNRECOGNISED,
            "not a GitHub pull request or issue reference",
        );
        return checked;
    };
    checked.kind = claimed.reference.kind.as_str().to_string();
    checked.number = Some(claimed.reference.number);
    let resolved = match claimed.of {
        ClaimedOf::Resolved(resolved) => resolved,
        ClaimedOf::Unprobed => return checked,
        ClaimedOf::NoOrigin => {
            checked.result = unavailable(REASON_UNRECOGNISED, NO_ORIGIN);
            return checked;
        }
    };
    checked.repo = Some(resolved.repo.clone());
    checked.url = Some(resolved.url());
    let Some(entry) = view.answers.get(&resolved) else {
        return checked;
    };
    checked.result = match (&entry.value, &entry.last_failure) {
        (Some(answer), _) => {
            checked.url = Some(answer.url.clone());
            CheckResult::Checked {
                state: answer.state,
                ci: answer.ci,
                review: answer.review,
                title: answer.title.clone(),
                checked_at: answer.checked_at,
                stale: entry.is_stale(),
                labels: answer.labels.clone(),
                merge_state: answer.merge_state,
                verdict: answer.verdict,
                pull_request_labels: answer.pull_request_labels.clone(),
            }
        }
        // Review A3: the answer says why in fixed words; what `gh` printed
        // stays in the daemon's log ([`run_reference_monitor`]).
        (None, Some(failure)) => CheckResult::Unavailable {
            reason: failure.reason.as_str().to_string(),
            detail: Some(unavailable_detail(failure.reason).to_string()),
        },
        (None, None) => CheckResult::Pending,
    };
    checked
}

/// The detail an answer carries for a lookup that failed for `reason`. Review
/// A3: a fixed sentence per reason, never `gh`'s own output, which can name
/// paths, hosts or tokens of the deck's host and reaches every client,
/// remote ones included. The daemon logs `gh`'s output instead, once per run
/// of failures.
pub fn unavailable_detail(reason: GhFailureReason) -> &'static str {
    match reason {
        GhFailureReason::NoGithubAccess => "gh is missing or not logged in on the deck's host",
        GhFailureReason::NotFound => "not found, or private to the deck's GitHub login",
        GhFailureReason::RateLimited => "GitHub rate limit reached on the deck's host",
        GhFailureReason::Error => "the deck's host could not check it; the deck's log says why",
    }
}

/// [`CheckResult::Unavailable`]'s reason for a value that
/// is not a GitHub reference, or a `#N` with no GitHub repository to read it
/// in.
pub const REASON_UNRECOGNISED: &str = "unrecognised";

const NO_ORIGIN: &str = "no GitHub origin for this agent's folder";

// ---------------------------------------------------------------------------
// Default-branch CI (PRD #2557)
// ---------------------------------------------------------------------------

/// The GraphQL query of a default-branch CI lookup: the default branch's
/// name, its newest commit and GitHub's rollup of every check on that
/// commit. One call, whichever workflows the repository runs.
pub const MAIN_CI_QUERY: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){defaultBranchRef{name target{... on Commit{oid committedDate statusCheckRollup{state}}}}}}";

/// The longest branch name a default-branch CI answer carries, in
/// characters. Git allows longer; GitHub's default branches are short.
const MAX_BRANCH_CHARS: usize = 255;

/// The key a repository's default-branch CI is wanted and cached under:
/// `owner/name` in lowercase, since GitHub names are case-insensitive.
/// `None` for anything that is not a repository slug.
pub fn main_ci_key(repo: &str) -> Option<String> {
    let repo = repo.trim();
    crate::github_names::is_repo_slug(repo).then(|| repo.to_ascii_lowercase())
}

/// The arguments of the `gh api graphql` call that reads `repo_slug`'s
/// default-branch CI. `None` when `repo_slug` is not a repository slug.
pub fn gh_main_ci_args(repo_slug: &str) -> Option<Vec<String>> {
    let key = main_ci_key(repo_slug)?;
    let (owner, name) = key.split_once('/')?;
    Some(vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={MAIN_CI_QUERY}"),
        "-f".into(),
        format!("owner={owner}"),
        "-f".into(),
        format!("name={name}"),
    ])
}

/// What a default-branch CI lookup found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainCiAnswer {
    pub branch: String,
    pub commit: String,
    pub state: MainCiState,
    pub url: String,
    pub committed_at: Option<DateTime<Utc>>,
    pub checked_at: DateTime<Utc>,
}

impl LookupAnswer for MainCiAnswer {
    // A branch moves on: its CI is read again every interval, like an open
    // pull request's.
    fn is_terminal(&self) -> bool {
        false
    }

    fn still_settling(&self) -> bool {
        false
    }

    fn same_subject(&self, _other: &Self) -> bool {
        true
    }
}

#[derive(serde::Deserialize)]
struct GqlMainCi {
    data: Option<GqlData>,
}

#[derive(serde::Deserialize)]
struct GqlData {
    repository: Option<GqlRepository>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlRepository {
    default_branch_ref: Option<GqlBranch>,
}

#[derive(serde::Deserialize)]
struct GqlBranch {
    name: String,
    target: Option<GqlCommit>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlCommit {
    oid: Option<String>,
    #[serde(default)]
    committed_date: Option<String>,
    #[serde(default)]
    status_check_rollup: Option<GqlRollup>,
}

#[derive(serde::Deserialize)]
struct GqlRollup {
    state: Option<String>,
}

/// Read the [`MAIN_CI_QUERY`] answer for `repo`, answered at `now`. A
/// repository GitHub does not know, one with no default branch (empty), a
/// commit id that is not hex, or a rollup state this build does not know is
/// an error. The URL is built from `repo` and the commit id, never taken from
/// the answer.
pub fn parse_main_ci(json: &str, repo: &str, now: DateTime<Utc>) -> Result<MainCiAnswer, String> {
    let key = main_ci_key(repo).ok_or_else(|| "not a repository".to_string())?;
    let answer: GqlMainCi =
        serde_json::from_str(json).map_err(|e| format!("could not parse gh output: {e}"))?;
    let branch = answer
        .data
        .and_then(|d| d.repository)
        .ok_or_else(|| "gh answered no repository".to_string())?
        .default_branch_ref
        .ok_or_else(|| "the repository has no default branch".to_string())?;
    let commit = branch
        .target
        .ok_or_else(|| "the default branch names no commit".to_string())?;
    let oid = commit
        .oid
        .filter(|oid| (7..=64).contains(&oid.len()) && oid.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "gh answered a commit id that is not hex".to_string())?
        .to_ascii_lowercase();
    let state = match commit
        .status_check_rollup
        .and_then(|rollup| rollup.state)
        .as_deref()
    {
        None => MainCiState::None,
        Some("SUCCESS") => MainCiState::Passing,
        Some("FAILURE" | "ERROR") => MainCiState::Failing,
        Some("PENDING" | "EXPECTED") => MainCiState::Running,
        Some(_) => return Err("gh answered a check state this build does not know".into()),
    };
    let name = escape_control_and_bidi(branch.name.trim());
    if name.is_empty() {
        return Err("gh answered an empty branch name".into());
    }
    Ok(MainCiAnswer {
        branch: name.chars().take(MAX_BRANCH_CHARS).collect(),
        url: format!("https://github.com/{key}/commit/{oid}"),
        commit: oid,
        state,
        committed_at: commit
            .committed_date
            .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
            .map(|at| at.with_timezone(&Utc)),
        checked_at: now,
    })
}

/// Look `repo`'s default-branch CI up with `gh`, on the daemon's host.
pub async fn look_up_main_ci(repo: &str) -> Result<MainCiAnswer, GhFailure> {
    let args = gh_main_ci_args(repo)
        .ok_or_else(|| GhFailure::error(format!("not a repository: {repo}")))?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let stdout = run_gh("gh api graphql", None, &args).await?;
    parse_main_ci(&String::from_utf8_lossy(&stdout), repo, Utc::now()).map_err(GhFailure::error)
}

/// The projection's half for a default-branch CI reference: what `repo`'s
/// CI checks out as, given `view`. Records the repository in `wanted`.
pub fn check_main_ci(repo: &str, view: &ReferenceView, wanted: &mut WantedRefs) -> MainCiResult {
    let Some(key) = main_ci_key(repo) else {
        return MainCiResult::Unavailable {
            reason: REASON_UNRECOGNISED.to_string(),
            detail: Some("not a GitHub owner/name repository".to_string()),
        };
    };
    wanted.main_ci.insert(key.clone());
    let Some(entry) = view.main_ci.get(&key) else {
        return MainCiResult::Pending;
    };
    match (&entry.value, &entry.last_failure) {
        (Some(answer), _) => MainCiResult::Checked {
            branch: answer.branch.clone(),
            commit: answer.commit.clone(),
            state: answer.state,
            url: answer.url.clone(),
            committed_at: answer.committed_at,
            checked_at: answer.checked_at,
            stale: entry.is_stale(),
        },
        (None, Some(failure)) => MainCiResult::Unavailable {
            reason: failure.reason.as_str().to_string(),
            detail: Some(unavailable_detail(failure.reason).to_string()),
        },
        (None, None) => MainCiResult::Pending,
    }
}

// ---------------------------------------------------------------------------
// Admission (review A1/R4)
// ---------------------------------------------------------------------------
//
// The job bound limits how many lookups run at once, not how many run per
// hour, and a reference's refresh and failure backoff belong to its cache
// entry. What a report names is up to the agent, so the scheduler below
// makes both hold whatever the reports do:
//
// * a daemon-wide token bucket ([`LOOKUP_BURST`], one more every
//   [`LOOKUP_REFILL_EVERY`]) caps the lookups started per hour, however the
//   references change;
// * a `rate_limited` answer stops reference lookups for
//   [`RATE_LIMIT_COOLDOWN`], not only that reference's: none is admitted,
//   and one admitted but still waiting for its permits hands its turn back
//   without running `gh` and is admitted again after the cooldown
//   ([`gated`]). A lookup already running when the answer arrives finishes;
// * a reference no view names any more keeps its entry for a while
//   ([`retired_ttl`]) once a lookup of it has finished, so naming it again
//   finds its last answer, its retry deadline and its terminal state, rather
//   than a fresh entry that is due at once. At most [`MAX_RETIRED`] are
//   kept: past that, the entries holding neither an answer nor a failure
//   still inside its backoff go first, then the oldest;
// * at most [`MAX_QUEUED_LOOKUPS`] lookups are started and unfinished, and
//   the oldest-due reference goes first, so a stream of new references does
//   not hold back the refresh of ones already shown;
// * the lookups and `origin` probes hold at most [`REFERENCE_LANE_PERMITS`]
//   of the job bound's permits ([`JobPool::with_lane`]), so the branch
//   badge's monitor, which shares the bound, still gets the rest.

/// The lookups the bucket allows back to back.
const LOOKUP_BURST: u32 = 16;

/// One more lookup is allowed this often: at most 1200 an hour after the
/// burst, a quarter of the 5000 requests an hour GitHub gives one
/// authenticated user. At the default refresh interval that keeps about 20
/// open references fresh every minute; more are refreshed less often.
const LOOKUP_REFILL_EVERY: Duration = Duration::from_secs(3);

/// How long every reference lookup waits after one answered `rate_limited`.
const RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(5 * 60);

/// The most reference lookups started and not yet finished.
const MAX_QUEUED_LOOKUPS: usize = 8;

/// The permits of the shared job bound the reference monitor may hold at
/// once, of [`crate::pull_request`]'s four.
const REFERENCE_LANE_PERMITS: usize = 2;

/// The most entries kept for references no view names any more.
const MAX_RETIRED: usize = 512;

/// The shortest time an entry is kept after no view names its reference.
const MIN_RETIRED_TTL: Duration = Duration::from_secs(30 * 60);

/// How long an entry is kept after no view names its reference: at least
/// one failure backoff at `interval`, so naming it again cannot cut a
/// backoff short.
fn retired_ttl(interval: Duration) -> Duration {
    MIN_RETIRED_TTL.max(failure_backoff(interval))
}

/// When the cooldown after a `rate_limited` answer ends. One is shared by
/// the scheduler, which admits no lookup while it runs, and every lookup job,
/// which checks it once it holds its permits and hands its turn back unrun
/// while it runs ([`gated`]).
#[derive(Debug, Clone, Default)]
struct Cooldown(Arc<Mutex<Option<Instant>>>);

impl Cooldown {
    fn lock(&self) -> MutexGuard<'_, Option<Instant>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start a cooldown at `now`, or keep a later-ending one.
    fn start(&self, now: Instant) {
        let until = now + RATE_LIMIT_COOLDOWN;
        let mut current = self.lock();
        if current.is_none_or(|current| current < until) {
            *current = Some(until);
        }
    }

    fn active(&self, now: Instant) -> bool {
        self.lock().is_some_and(|until| now < until)
    }
}

/// The daemon-wide budget of reference lookups: a token bucket and the
/// cooldown after a rate limit.
#[derive(Debug)]
struct Budget {
    tokens: u32,
    refilled_at: Instant,
    cooldown: Cooldown,
}

impl Budget {
    fn new(now: Instant) -> Self {
        Self {
            tokens: LOOKUP_BURST,
            refilled_at: now,
            cooldown: Cooldown::default(),
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.refilled_at);
        let earned = elapsed.as_nanos() / LOOKUP_REFILL_EVERY.as_nanos();
        if earned == 0 {
            return;
        }
        let earned = u32::try_from(earned).unwrap_or(u32::MAX);
        self.tokens = self.tokens.saturating_add(earned).min(LOOKUP_BURST);
        self.refilled_at = if self.tokens == LOOKUP_BURST {
            now
        } else {
            self.refilled_at + LOOKUP_REFILL_EVERY * earned
        };
    }

    /// Spend one lookup at `now`, or `false` when none is allowed.
    fn take(&mut self, now: Instant) -> bool {
        if self.cooldown.active(now) {
            return false;
        }
        self.refill(now);
        if self.tokens == 0 {
            return false;
        }
        self.tokens -= 1;
        true
    }

    /// Give back a token spent on a lookup that never ran.
    fn refund(&mut self) {
        self.tokens = self.tokens.saturating_add(1).min(LOOKUP_BURST);
    }

    fn rate_limited(&mut self, now: Instant) {
        self.cooldown.start(now);
    }
}

/// A lookup job's work once it holds its permits: `lookup`, unless a rate
/// limit's cooldown is running, in which case it returns `None` without
/// polling `lookup` — no `gh` runs — and so releases its permits at once
/// rather than sleeping on them. A `rate_limited` answer starts the cooldown
/// here, before the job releases its lane permit, so a lookup waiting for
/// that permit sees it. A lookup already running when the cooldown starts
/// finishes.
async fn gated<A>(
    cooldown: Cooldown,
    lookup: impl std::future::Future<Output = Result<A, GhFailure>>,
) -> Option<Result<A, GhFailure>> {
    if cooldown.active(Instant::now()) {
        return None;
    }
    let result = lookup.await;
    if matches!(&result, Err(f) if f.reason == GhFailureReason::RateLimited) {
        cooldown.start(Instant::now());
    }
    Some(result)
}

/// What the scheduler can key a lookup by: a reference, or (PRD #2557) a
/// repository whose default-branch CI is wanted. `order` breaks ties between
/// lookups due at the same moment, so the order is deterministic.
trait LookupKey: Clone + Eq + std::hash::Hash {
    fn order(&self, other: &Self) -> std::cmp::Ordering;
}

impl LookupKey for ResolvedReference {
    fn order(&self, other: &Self) -> std::cmp::Ordering {
        (&self.repo, self.kind.as_str(), self.number).cmp(&(
            &other.repo,
            other.kind.as_str(),
            other.number,
        ))
    }
}

impl LookupKey for String {
    fn order(&self, other: &Self) -> std::cmp::Ordering {
        self.cmp(other)
    }
}

/// The reference monitor's bookkeeping, without I/O: which wanted keys to
/// look up at a given moment ([`Self::plan`]) and what a finished lookup
/// changes ([`Self::finished`]). One scheduler per kind of lookup; the
/// default-branch CI's shares the references' [`Budget`]
/// ([`Self::sharing_budget`]), so both spend one daemon-wide allowance and
/// one rate limit pauses both.
#[derive(Debug)]
struct Scheduler<K = ResolvedReference, A = RefAnswer> {
    budget: Arc<Mutex<Budget>>,
    /// Entries of keys no producer wants any more, with when they left.
    retired: HashMap<K, (LookupEntry<A>, Instant)>,
    /// When each wanted key was first wanted: how long a key never looked up
    /// has been waiting.
    first_wanted: HashMap<K, Instant>,
    interval: Duration,
}

impl<K: LookupKey, A: LookupAnswer> Scheduler<K, A> {
    fn new(now: Instant, interval: Duration) -> Self {
        Self {
            budget: Arc::new(Mutex::new(Budget::new(now))),
            retired: HashMap::new(),
            first_wanted: HashMap::new(),
            interval,
        }
    }

    /// A scheduler for another kind of lookup, spending this one's budget.
    fn sharing_budget<K2: LookupKey, A2: LookupAnswer>(&self) -> Scheduler<K2, A2> {
        Scheduler {
            budget: self.budget.clone(),
            retired: HashMap::new(),
            first_wanted: HashMap::new(),
            interval: self.interval,
        }
    }

    fn budget(&self) -> MutexGuard<'_, Budget> {
        self.budget.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Move the entries of `answers` no view wants into the retired ones,
    /// bring back a retired entry whose reference is wanted again, and
    /// return the references to look up now — due ([`fetch_due`]), the
    /// oldest-due first, within the budget and the queue bound. `running`
    /// says whether a lookup is still unfinished, and `queued` how many are.
    fn plan(
        &mut self,
        answers: &mut HashMap<K, LookupEntry<A>>,
        wanted: &HashSet<K>,
        running: impl Fn(&K) -> bool,
        mut queued: usize,
        now: Instant,
    ) -> Vec<K> {
        let gone: Vec<K> = answers
            .keys()
            .filter(|r| !wanted.contains(*r))
            .cloned()
            .collect();
        for reference in gone {
            // An entry no lookup ever finished for holds nothing to keep: no
            // answer and no retry deadline. Retiring it would only let a
            // stream of references never looked up push out entries that
            // do. A lookup of it still running records its result in a
            // retired entry of its own ([`Self::finished`]).
            if let Some(entry) = answers.remove(&reference)
                && entry.fetched_at.is_some()
            {
                self.retired.insert(reference, (entry, now));
            }
        }
        let ttl = retired_ttl(self.interval);
        self.retired
            .retain(|_, (_, since)| now.saturating_duration_since(*since) < ttl);
        if self.retired.len() > MAX_RETIRED {
            // The entries that protect nothing go first — no answer, and no
            // failure still inside its backoff — then the oldest.
            let interval = self.interval;
            let mut by_worth: Vec<(bool, Instant, K)> = self
                .retired
                .iter()
                .map(|(r, (entry, since))| {
                    let protects = entry.value.is_some()
                        || (entry.failed
                            && entry.fetched_at.is_some_and(|at| {
                                now.saturating_duration_since(at) < failure_backoff(interval)
                            }));
                    (protects, *since, r.clone())
                })
                .collect();
            by_worth.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then_with(|| a.2.order(&b.2)));
            let excess = self.retired.len() - MAX_RETIRED;
            for (_, _, reference) in by_worth.into_iter().take(excess) {
                self.retired.remove(&reference);
            }
        }
        self.first_wanted.retain(|r, _| wanted.contains(r));

        let mut due: Vec<(Instant, K)> = Vec::new();
        for reference in wanted {
            let since = *self.first_wanted.entry(reference.clone()).or_insert(now);
            let entry = answers.entry(reference.clone()).or_insert_with(|| {
                self.retired
                    .remove(reference)
                    .map(|(entry, _)| entry)
                    .unwrap_or_default()
            });
            entry.in_flight = running(reference);
            if fetch_due(entry, now, self.interval) {
                due.push((entry.fetched_at.unwrap_or(since), reference.clone()));
            }
        }
        due.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.order(&b.1)));
        let mut start = Vec::new();
        for (_, reference) in due {
            if queued >= MAX_QUEUED_LOOKUPS || !self.budget().take(now) {
                break;
            }
            queued += 1;
            if let Some(entry) = answers.get_mut(&reference) {
                entry.in_flight = true;
                entry.kicked = false;
            }
            start.push(reference);
        }
        start
    }

    /// Take back the lookup of `reference` that was admitted but handed its
    /// turn back unrun, because a rate limit was recorded while it waited
    /// for its permits ([`gated`]). It ran no `gh`, so its token is
    /// refunded, and its entry is left as it was — still due, in its place —
    /// for the first pass after the cooldown.
    fn deferred(&mut self, answers: &mut HashMap<K, LookupEntry<A>>, reference: &K) {
        self.budget().refund();
        if let Some(entry) = answers.get_mut(reference) {
            entry.in_flight = false;
        }
    }

    /// Record the lookup of `reference` that finished at `now` with
    /// `result`, in its entry whether or not a view still names it. Returns
    /// `gh`'s detail when the failure starts a run of failures — the one to
    /// log.
    fn finished(
        &mut self,
        answers: &mut HashMap<K, LookupEntry<A>>,
        reference: &K,
        result: Result<A, GhFailure>,
        now: Instant,
    ) -> Option<String> {
        if matches!(&result, Err(f) if f.reason == GhFailureReason::RateLimited) {
            self.budget().rate_limited(now);
        }
        let entry = match answers.get_mut(reference) {
            Some(entry) => entry,
            None => {
                &mut self
                    .retired
                    .entry(reference.clone())
                    .or_insert_with(|| (LookupEntry::default(), now))
                    .0
            }
        };
        entry.in_flight = false;
        entry.fetched_at = Some(now);
        match result {
            Ok(answer) => {
                entry.record(answer, now);
                None
            }
            Err(failure) => {
                let detail = failure.detail.clone();
                entry.record_failure(failure).then_some(detail)
            }
        }
    }
}

/// The two producers that share the lookup queue and budget — references and
/// (PRD #2557) default-branch CI — take turns at the first pick of a free
/// slot: whichever planned first and started something hands the first pick
/// to the other on the next pass. References alone could otherwise take every
/// slot a finished lookup frees, so a deck with more open references than the
/// queue holds never checked its default-branch CI (round 10 of the
/// 2026-11-28 review). Neither producer gets more than the shared queue bound
/// and budget allow; a producer with nothing due leaves every slot to the
/// other.
#[derive(Debug, Default)]
struct SharedTurns {
    ci_first: bool,
}

impl SharedTurns {
    /// One pass of both schedulers over the shared queue (`queued` lookups
    /// unfinished), in this pass's order. Returns what each starts now.
    #[allow(clippy::too_many_arguments)]
    fn plan(
        &mut self,
        refs: &mut Scheduler,
        ci: &mut Scheduler<String, MainCiAnswer>,
        view: &mut ReferenceView,
        wanted: &WantedRefs,
        ref_running: impl Fn(&ResolvedReference) -> bool,
        ci_running: impl Fn(&String) -> bool,
        queued: usize,
        now: Instant,
    ) -> (Vec<ResolvedReference>, Vec<String>) {
        if self.ci_first {
            let ci_due = ci.plan(&mut view.main_ci, &wanted.main_ci, ci_running, queued, now);
            let ref_due = refs.plan(
                &mut view.answers,
                &wanted.refs,
                ref_running,
                queued + ci_due.len(),
                now,
            );
            if !ci_due.is_empty() {
                self.ci_first = false;
            }
            (ref_due, ci_due)
        } else {
            let ref_due = refs.plan(&mut view.answers, &wanted.refs, ref_running, queued, now);
            let ci_due = ci.plan(
                &mut view.main_ci,
                &wanted.main_ci,
                ci_running,
                queued + ref_due.len(),
                now,
            );
            if !ref_due.is_empty() {
                self.ci_first = true;
            }
            (ref_due, ci_due)
        }
    }
}

/// The daemon's background task that resolves the folders and looks up the
/// references the Fleet view wants ([`ReferenceChecks`]). Runs until
/// aborted; its jobs, and the children they run, go with it. Every `git` and
/// `gh` it runs holds a permit of `permits`, the bound the branch badge's
/// monitor shares, and at most [`REFERENCE_LANE_PERMITS`] of them at once;
/// lookups are admitted as the section above describes.
pub async fn run_reference_monitor(
    registry: Arc<AgentPtyRegistry>,
    interval: Duration,
    permits: Arc<tokio::sync::Semaphore>,
) {
    monitor_references(
        registry.fleet_views().references(),
        interval,
        permits,
        |reference: ResolvedReference| async move { look_up(&reference).await },
        |repo: String| async move { look_up_main_ci(&repo).await },
    )
    .await;
}

/// [`run_reference_monitor`] over `checks`, with `lookup` the call that
/// checks one reference ([`look_up`] in the daemon, a stand-in in tests) and
/// `main_ci_lookup` the one that checks a repository's default-branch CI
/// ([`look_up_main_ci`]). Each future does no work until it is first polled,
/// which is after its job holds its permits.
async fn monitor_references<L, F, M, G>(
    checks: &ReferenceChecks,
    interval: Duration,
    permits: Arc<tokio::sync::Semaphore>,
    lookup: L,
    main_ci_lookup: M,
) where
    L: Fn(ResolvedReference) -> F,
    F: std::future::Future<Output = Result<RefAnswer, GhFailure>> + Send + 'static,
    M: Fn(String) -> G,
    G: std::future::Future<Output = Result<MainCiAnswer, GhFailure>> + Send + 'static,
{
    let lane = Arc::new(tokio::sync::Semaphore::new(REFERENCE_LANE_PERMITS));
    let mut probes: JobPool<String, Option<String>> =
        JobPool::with_lane(permits.clone(), lane.clone());
    let mut lookups: JobPool<ResolvedReference, Option<Result<RefAnswer, GhFailure>>> =
        JobPool::with_lane(permits.clone(), lane.clone());
    let mut ci_lookups: JobPool<String, Option<Result<MainCiAnswer, GhFailure>>> =
        JobPool::with_lane(permits, lane);
    let mut scheduler: Scheduler = Scheduler::new(Instant::now(), interval);
    let mut ci_scheduler: Scheduler<String, MainCiAnswer> = scheduler.sharing_budget();
    let mut turns = SharedTurns::default();
    let mut probed_at: HashMap<String, Instant> = HashMap::new();
    let mut ticker = tokio::time::interval(interval.min(Duration::from_secs(5)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = checks.wake.notified() => {}
            Some((cwd, origin)) = probes.next() => {
                probed_at.insert(cwd.clone(), Instant::now());
                checks.lock().view.origins.insert(cwd, origin);
            }
            Some((reference, outcome)) = lookups.next() => match outcome {
                // Handed back unrun during a rate limit's cooldown.
                None => scheduler.deferred(&mut checks.lock().view.answers, &reference),
                Some(result) => {
                    let logged = scheduler.finished(
                        &mut checks.lock().view.answers,
                        &reference,
                        result,
                        Instant::now(),
                    );
                    if let Some(detail) = logged {
                        warn!(
                            repo = %escape_control_and_bidi(&reference.repo),
                            kind = reference.kind.as_str(),
                            number = reference.number,
                            error = %escape_control_and_bidi(&detail),
                            "checking a reference an agent reported failed; its answer \
                             says so until a later lookup succeeds"
                        );
                    }
                }
            },
            Some((repo, outcome)) = ci_lookups.next() => match outcome {
                None => ci_scheduler.deferred(&mut checks.lock().view.main_ci, &repo),
                Some(result) => {
                    let logged = ci_scheduler.finished(
                        &mut checks.lock().view.main_ci,
                        &repo,
                        result,
                        Instant::now(),
                    );
                    if let Some(detail) = logged {
                        warn!(
                            repo = %escape_control_and_bidi(&repo),
                            error = %escape_control_and_bidi(&detail),
                            "checking a repository's default-branch CI failed; the \
                             fleet view says so until a later lookup succeeds"
                        );
                    }
                }
            },
        }
        let now = Instant::now();
        let wanted = checks.wanted();

        // Folders: only those a view still needs, each re-read once an
        // interval.
        probed_at.retain(|cwd, _| wanted.cwds.contains(cwd));
        probes.retain(|cwd| wanted.cwds.contains(cwd));
        checks
            .lock()
            .view
            .origins
            .retain(|cwd, _| wanted.cwds.contains(cwd));
        for cwd in &wanted.cwds {
            if probes.is_running(cwd)
                || !resolve_due(probed_at.get(cwd).copied(), false, now, interval)
            {
                continue;
            }
            let dir = cwd.clone();
            probes.spawn(
                cwd.clone(),
                async move { origin_repo(Path::new(&dir)).await },
            );
        }

        // References and default-branch CI (PRD #2557): one budget, queue
        // bound and refresh policy, with the first pick of a free slot
        // alternating between them ([`SharedTurns`]). A lookup a producer
        // stopped wanting is not cancelled, so a call it makes is recorded
        // rather than wasted; an entry no producer wants any more is dropped
        // from the view.
        let (ref_due, ci_due) = turns.plan(
            &mut scheduler,
            &mut ci_scheduler,
            &mut checks.lock().view,
            &wanted,
            |reference| lookups.is_running(reference),
            |repo| ci_lookups.is_running(repo),
            lookups.len() + ci_lookups.len(),
            now,
        );
        for reference in ref_due {
            debug!(
                repo = %escape_control_and_bidi(&reference.repo),
                kind = reference.kind.as_str(),
                number = reference.number,
                "checking a reference an agent reported"
            );
            let job = gated(
                scheduler.budget().cooldown.clone(),
                lookup(reference.clone()),
            );
            lookups.spawn(reference, job);
        }

        for repo in ci_due {
            debug!(repo = %escape_control_and_bidi(&repo), "checking a default-branch CI");
            let job = gated(
                ci_scheduler.budget().cooldown.clone(),
                main_ci_lookup(repo.clone()),
            );
            ci_lookups.spawn(repo, job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pull_request_info::PullRequestChecksState;

    fn at() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-20T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn resolved(repo: &str, kind: ReferenceKind, number: u64) -> ResolvedReference {
        ResolvedReference {
            repo: repo.into(),
            kind,
            number,
        }
    }

    #[test]
    fn a_pull_request_lookup_reads_state_ci_review_and_title() {
        let json = r#"{"number": 7, "state": "MERGED", "isDraft": false,
            "reviewDecision": "APPROVED", "url": "https://github.com/o/r/pull/7",
            "headRefName": "b", "title": "Fix it\u001b[31m",
            "statusCheckRollup": [{"__typename": "CheckRun", "name": "ci",
                "status": "COMPLETED", "conclusion": "FAILURE"}]}"#;
        let asked = resolved("o/r", ReferenceKind::PullRequest, 7);
        let answer = parse_pr_reference(json, &asked, at()).unwrap();
        assert_eq!(answer.state, PullRequestState::Merged);
        assert_eq!(answer.review, Some(PullRequestReview::Approved));
        assert_eq!(answer.ci.unwrap().state, PullRequestChecksState::Failing);
        assert_eq!(answer.url, "https://github.com/o/r/pull/7");
        assert_eq!(answer.checked_at, at());
        // Control characters in a title are escaped, never passed through.
        assert!(!answer.title.unwrap().contains('\u{1b}'));
        let other = resolved("o/r", ReferenceKind::PullRequest, 8);
        assert!(parse_pr_reference(json, &other, at()).is_err());
    }

    #[test]
    fn an_issue_lookup_reads_state_and_tolerates_a_pull_request_number() {
        let issue = r#"{"number": 3, "state": "CLOSED", "title": "Bug",
            "url": "https://github.com/o/r/issues/3"}"#;
        let asked = resolved("o/r", ReferenceKind::Issue, 3);
        let answer = parse_issue_reference(issue, &asked, at()).unwrap();
        assert_eq!(answer.state, PullRequestState::Closed);
        assert_eq!(answer.title.as_deref(), Some("Bug"));
        // What `gh issue view` answers for a pull request's number.
        let pr = r#"{"number": 4, "state": "MERGED", "title": "PR",
            "url": "https://github.com/o/r/pull/4"}"#;
        let answer =
            parse_issue_reference(pr, &resolved("o/r", ReferenceKind::Issue, 4), at()).unwrap();
        assert_eq!(answer.state, PullRequestState::Merged);
        assert_eq!(answer.url, "https://github.com/o/r/pull/4");
        for bad in [
            r#"{"number": 3, "state": "LOCKED", "url": "https://github.com/o/r/issues/3"}"#,
            r#"{"number": 3, "state": "OPEN", "url": "https://evil.example/o/r/issues/3"}"#,
            r#"{"number": 3, "state": "OPEN", "url": "https://github.com/o/r/issues/4"}"#,
            r#"{"number": 9, "state": "OPEN", "url": "https://github.com/o/r/issues/9"}"#,
        ] {
            assert!(parse_issue_reference(bad, &asked, at()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_lookup_arguments_name_the_number_and_repository() {
        assert_eq!(
            gh_issue_view_args("12", "o/r"),
            [
                "issue",
                "view",
                "12",
                "--repo",
                "o/r",
                "--json",
                "number,state,title,url,labels"
            ]
        );
    }

    /// Issue #2418 (D13): an issue's labels come from the same lookup,
    /// bounded and validated as untrusted repository text.
    #[test]
    fn an_issue_lookup_keeps_its_labels_bounded_and_validated() {
        let issue = r##"{"number": 3, "state": "OPEN", "title": "Bug",
            "url": "https://github.com/o/r/issues/3",
            "labels": [
                {"name": "bug", "color": "d73a4a", "id": "x", "description": "d"},
                {"name": "  needs triage  ", "color": "#ededed"},
                {"name": "no colour"},
                {"name": "short", "color": "abc"},
                {"name": "not hex", "color": "zzzzzz"},
                {"name": "", "color": "ffffff"},
                {"name": "   "},
                {"color": "ffffff"},
                {"name": 7},
                {"name": "esc\u001b[31m", "color": "00FF00"}
            ]}"##;
        let asked = resolved("o/r", ReferenceKind::Issue, 3);
        let answer = parse_issue_reference(issue, &asked, at()).unwrap();
        let label = |name: &str, color: Option<&str>| IssueLabel {
            name: name.into(),
            color: color.map(str::to_string),
        };
        assert_eq!(
            answer.labels,
            [
                label("bug", Some("d73a4a")),
                label("needs triage", None),
                label("no colour", None),
                label("short", None),
                label("not hex", None),
                label(&escape_control_and_bidi("esc\u{1b}[31m"), Some("00FF00")),
            ]
        );
        assert!(!answer.labels[5].name.contains('\u{1b}'));

        // A pull request's number answered through the issue lookup keeps
        // none: pull request labels are a later step.
        let pr = r#"{"number": 4, "state": "OPEN", "title": "PR",
            "url": "https://github.com/o/r/pull/4",
            "labels": [{"name": "bug", "color": "d73a4a"}]}"#;
        let answer =
            parse_issue_reference(pr, &resolved("o/r", ReferenceKind::Issue, 4), at()).unwrap();
        assert!(answer.labels.is_empty());

        // No labels key, or one that is not a list, is no labels rather than
        // a failed lookup.
        for json in [
            r#"{"number": 3, "state": "OPEN", "url": "https://github.com/o/r/issues/3"}"#,
            r#"{"number": 3, "state": "OPEN", "url": "https://github.com/o/r/issues/3", "labels": null}"#,
            r#"{"number": 3, "state": "OPEN", "url": "https://github.com/o/r/issues/3", "labels": "bug"}"#,
        ] {
            let answer = parse_issue_reference(json, &asked, at()).expect(json);
            assert!(answer.labels.is_empty(), "{json}");
        }
    }

    #[test]
    fn labels_are_capped_in_count_and_name_length() {
        let long = "x".repeat(MAX_LABEL_NAME_CHARS + 30);
        let mut labels = vec![
            serde_json::json!({"name": ""}),
            serde_json::json!({"name": long, "color": "123456"}),
        ];
        labels.extend((0..MAX_LABELS + 5).map(|i| serde_json::json!({"name": format!("l{i}")})));
        let json = serde_json::json!({"labels": labels}).to_string();
        let kept = labels_of(&json);
        assert_eq!(kept.len(), MAX_LABELS, "skipped labels do not count");
        assert_eq!(kept[0].name.chars().count(), MAX_LABEL_NAME_CHARS);
        assert_eq!(kept[0].color.as_deref(), Some("123456"));
        assert_eq!(kept[1].name, "l0", "kept in gh's order");
        assert_eq!(kept[MAX_LABELS - 1].name, format!("l{}", MAX_LABELS - 2));
        // A multi-byte name is cut on characters, not bytes.
        let wide = "é".repeat(MAX_LABEL_NAME_CHARS + 1);
        let kept = labels_of(&serde_json::json!({"labels": [{"name": wide}]}).to_string());
        assert_eq!(kept[0].name, "é".repeat(MAX_LABEL_NAME_CHARS));
        assert!(labels_of("not json").is_empty());
    }

    /// D4/D5: what a reference checks out as, from the claim to the cache.
    #[test]
    fn a_reference_is_pending_checked_stale_or_unavailable() {
        let mut view = ReferenceView::default();
        let mut wanted = WantedRefs::default();
        let check =
            |claim: &str, cwd: Option<&str>, view: &ReferenceView, wanted: &mut WantedRefs| {
                check_reference(
                    "pull-request",
                    claim,
                    ReferenceKind::PullRequest,
                    cwd,
                    view,
                    wanted,
                )
            };

        // Not a GitHub reference: unrecognised, nothing wanted.
        let c = check(
            "https://gitlab.com/o/r/-/merge_requests/1",
            Some("/w"),
            &view,
            &mut wanted,
        );
        assert!(
            matches!(&c.result, CheckResult::Unavailable { reason, .. } if reason == "unrecognised")
        );
        assert_eq!(wanted, WantedRefs::default());

        // `#N` before its folder's origin is known: pending, and the folder
        // is wanted.
        let c = check("#5", Some("/w"), &view, &mut wanted);
        assert_eq!(c.result, CheckResult::Pending);
        assert_eq!(c.number, Some(5));
        assert!(c.repo.is_none());
        assert!(wanted.cwds.contains("/w"));
        // A folder with no GitHub origin, or no folder at all.
        view.origins.insert("/w".into(), None);
        let c = check("#5", Some("/w"), &view, &mut wanted);
        assert!(
            matches!(&c.result, CheckResult::Unavailable { reason, detail }
            if reason == "unrecognised" && detail.as_deref() == Some(NO_ORIGIN))
        );
        let c = check("#5", None, &view, &mut wanted);
        assert!(
            matches!(&c.result, CheckResult::Unavailable { reason, .. } if reason == "unrecognised")
        );

        // Resolved, not looked up yet: pending, with its repository and page.
        view.origins.insert("/w".into(), Some("o/r".into()));
        let mut wanted = WantedRefs::default();
        let c = check("#5", Some("/w"), &view, &mut wanted);
        assert_eq!(c.result, CheckResult::Pending);
        assert_eq!(c.repo.as_deref(), Some("o/r"));
        assert_eq!(c.url.as_deref(), Some("https://github.com/o/r/pull/5"));
        let key = resolved("o/r", ReferenceKind::PullRequest, 5);
        assert!(wanted.refs.contains(&key));

        // A first lookup that failed: unavailable, with gh's reason.
        let mut entry = LookupEntry::<RefAnswer>::default();
        entry.record_failure(GhFailure {
            reason: GhFailureReason::NotFound,
            detail: "gh pr view failed".into(),
        });
        view.answers.insert(key.clone(), entry.clone());
        let c = check("#5", Some("/w"), &view, &mut wanted);
        assert!(
            matches!(&c.result, CheckResult::Unavailable { reason, .. } if reason == "not_found")
        );

        // A success: checked, fresh.
        let answer = RefAnswer {
            state: PullRequestState::Open,
            ci: None,
            review: None,
            title: Some("T".into()),
            labels: Vec::new(),
            pull_request_labels: Vec::new(),
            merge_state: None,
            verdict: None,
            url: "https://github.com/o/r/pull/5".into(),
            checked_at: at(),
        };
        entry.record(answer, Instant::now());
        view.answers.insert(key.clone(), entry.clone());
        let c = check("#5", Some("/w"), &view, &mut wanted);
        assert!(
            matches!(&c.result, CheckResult::Checked { stale: false, checked_at, .. } if *checked_at == at())
        );

        // A later failure keeps the answer, marked stale.
        entry.record_failure(GhFailure {
            reason: GhFailureReason::RateLimited,
            detail: "rate limit".into(),
        });
        view.answers.insert(key, entry);
        let c = check("#5", Some("/w"), &view, &mut wanted);
        assert!(matches!(
            &c.result,
            CheckResult::Checked { stale: true, .. }
        ));
    }

    /// D4: a URL names its own kind and repository; `owner/repo#N` names its
    /// repository and takes the field's kind, needing no folder.
    #[test]
    fn a_full_reference_needs_no_folder() {
        let view = ReferenceView::default();
        let mut wanted = WantedRefs::default();
        let c = check_reference(
            "issue",
            "https://github.com/o/r/pull/9",
            ReferenceKind::Issue,
            None,
            &view,
            &mut wanted,
        );
        assert_eq!(c.kind, "pull_request");
        assert_eq!(c.repo.as_deref(), Some("o/r"));
        let c = check_reference(
            "issue",
            "o/r#3",
            ReferenceKind::Issue,
            None,
            &view,
            &mut wanted,
        );
        assert_eq!(c.kind, "issue");
        assert_eq!(c.url.as_deref(), Some("https://github.com/o/r/issues/3"));
        assert!(wanted.cwds.is_empty());
        assert_eq!(wanted.refs.len(), 2);
    }

    /// Review A2: a lookup's answer is checked as the page of the reference
    /// asked for — a github.com URL, not shorthand or another page, naming
    /// that number, a pull request's page for a pull request, in that
    /// repository whatever its case — and the answer links to its canonical
    /// form.
    #[test]
    fn an_answer_must_link_to_the_page_asked_for() {
        let pr_json = |url: &str, number: u64| {
            serde_json::json!({"number": number, "state": "OPEN", "isDraft": false,
                "url": url, "headRefName": "b"})
            .to_string()
        };
        let issue_json = |url: &str, number: u64| {
            serde_json::json!({"number": number, "state": "OPEN", "url": url}).to_string()
        };
        let pr = resolved("o/r", ReferenceKind::PullRequest, 7);
        let issue = resolved("o/r", ReferenceKind::Issue, 7);
        let answer =
            parse_pr_reference(&pr_json("https://github.com/O/R/pull/7/", 7), &pr, at()).unwrap();
        assert_eq!(answer.url, "https://github.com/O/R/pull/7");
        let answer = parse_issue_reference(
            &issue_json("HTTPS://GITHUB.COM/o/r/pull/7", 7),
            &issue,
            at(),
        )
        .unwrap();
        assert_eq!(answer.url, "https://github.com/o/r/pull/7");
        for bad in [
            "o/r#7",
            "#7",
            "https://github.com/login",
            "https://github.com/o/r/pull/8",
            "https://github.com/o/other/pull/7",
            "https://github.com/o/r/pull/%37",
            "https://user:token@github.com/o/r/pull/7",
            "https://github.com/o/r/pull/7?tab=files",
        ] {
            assert!(
                parse_pr_reference(&pr_json(bad, 7), &pr, at()).is_err(),
                "pull request answer {bad:?}"
            );
            assert!(
                parse_issue_reference(&issue_json(bad, 7), &issue, at()).is_err(),
                "issue answer {bad:?}"
            );
        }
        // A pull request lookup answering an issue's page is refused; an
        // issue lookup may answer either.
        assert!(
            parse_pr_reference(&pr_json("https://github.com/o/r/issues/7", 7), &pr, at()).is_err()
        );
        assert!(
            parse_issue_reference(
                &issue_json("https://github.com/o/r/issues/7", 7),
                &issue,
                at()
            )
            .is_ok()
        );
    }

    /// Review R2: a merged pull request with a failed check and another still
    /// running is still settling, though its summary reads failing.
    #[test]
    fn a_reference_with_a_running_check_is_still_settling() {
        let answer = |failing, pending| RefAnswer {
            state: PullRequestState::Merged,
            ci: Some(PullRequestChecks {
                state: PullRequestChecksState::Failing,
                passing: 0,
                failing,
                pending,
                skipped: 0,
            }),
            review: None,
            title: None,
            labels: Vec::new(),
            pull_request_labels: Vec::new(),
            merge_state: None,
            verdict: None,
            url: "https://github.com/o/r/pull/1".into(),
            checked_at: at(),
        };
        assert!(answer(1, 1).still_settling());
        assert!(!answer(2, 0).still_settling());
    }

    /// Review A3: what `gh` printed never reaches the answer — a client, maybe
    /// remote, sees a fixed sentence per reason, even for a last-known answer
    /// gone stale.
    #[test]
    fn gh_output_never_reaches_the_answers_detail() {
        let secret = "ghp_S3CRETtoken";
        let key = resolved("o/r", ReferenceKind::PullRequest, 5);
        for reason in [
            GhFailureReason::NoGithubAccess,
            GhFailureReason::NotFound,
            GhFailureReason::RateLimited,
            GhFailureReason::Error,
        ] {
            let mut entry = LookupEntry::<RefAnswer>::default();
            entry.record_failure(GhFailure {
                reason,
                detail: format!(
                    "gh pr view failed (exit 1): Post https://x:{secret}@api.github.com/graphql \
                     in /home/someone/.config/gh"
                ),
            });
            let mut view = ReferenceView::default();
            view.answers.insert(key.clone(), entry);
            let c = check_reference(
                "pull-request",
                "o/r#5",
                ReferenceKind::PullRequest,
                None,
                &view,
                &mut WantedRefs::default(),
            );
            let json = serde_json::to_string(&c).unwrap();
            assert!(!json.contains(secret), "{json}");
            assert!(!json.contains("/home/"), "{json}");
            assert!(
                matches!(&c.result, CheckResult::Unavailable { reason: r, detail: Some(d) }
                    if r == reason.as_str() && d == unavailable_detail(reason)),
                "{c:?}"
            );
        }
    }

    // ---- Review A1/R4: admission ----

    fn failed(reason: GhFailureReason) -> Result<RefAnswer, GhFailure> {
        Err(GhFailure {
            reason,
            detail: "failed".into(),
        })
    }

    /// Run `scheduler` for `secs` simulated seconds from `start`, one pass a
    /// second, with `wanted_at(second)` the references wanted then and every
    /// started lookup finishing with `result` before the next pass. Returns
    /// how many lookups started.
    fn simulate(
        scheduler: &mut Scheduler,
        answers: &mut HashMap<ResolvedReference, LookupEntry<RefAnswer>>,
        start: Instant,
        secs: u64,
        wanted_at: impl Fn(u64) -> HashSet<ResolvedReference>,
        result: impl Fn() -> Result<RefAnswer, GhFailure>,
    ) -> usize {
        let mut started = 0;
        for second in 0..secs {
            let now = start + Duration::from_secs(second);
            let due = scheduler.plan(answers, &wanted_at(second), |_| false, 0, now);
            started += due.len();
            for reference in due {
                scheduler.finished(answers, &reference, result(), now);
            }
        }
        started
    }

    /// A report that names new references every second — 32 at a time, the
    /// most a report holds — starts no more lookups in an hour than the
    /// budget allows, however many it named.
    #[test]
    fn rotating_references_stay_inside_the_budget() {
        let interval = Duration::from_secs(60);
        let start = Instant::now();
        let mut scheduler = Scheduler::new(start, interval);
        let mut answers = HashMap::new();
        let hour = 3600;
        let started = simulate(
            &mut scheduler,
            &mut answers,
            start,
            hour,
            |second| {
                (0..32)
                    .map(|i| resolved("o/r", ReferenceKind::Issue, second * 32 + i + 1))
                    .collect()
            },
            || failed(GhFailureReason::NotFound),
        );
        let budget = LOOKUP_BURST as u64 + hour / LOOKUP_REFILL_EVERY.as_secs();
        assert!(started as u64 <= budget, "{started} lookups > {budget}");
        assert!(started > 0);
        // The entries kept for references no longer named stay bounded.
        assert!(scheduler.retired.len() <= MAX_RETIRED);
    }

    /// Clearing a failing reference and naming it again inside its backoff
    /// finds its failure, not a fresh entry: no lookup until the backoff
    /// passes, however often it is cleared and named again.
    #[test]
    fn clearing_and_renaming_a_failing_reference_keeps_its_backoff() {
        let interval = Duration::from_secs(60);
        let start = Instant::now();
        let mut scheduler = Scheduler::new(start, interval);
        let mut answers = HashMap::new();
        let key = resolved("o/r", ReferenceKind::PullRequest, 9);
        let backoff = failure_backoff(interval).as_secs();
        let started = simulate(
            &mut scheduler,
            &mut answers,
            start,
            backoff - 1,
            // Named on even seconds, cleared on odd ones.
            |second| {
                if second % 2 == 0 {
                    HashSet::from([key.clone()])
                } else {
                    HashSet::new()
                }
            },
            || failed(GhFailureReason::Error),
        );
        assert_eq!(started, 1, "one lookup, then its backoff");
        // Named again once the backoff passed: looked up again.
        let due = scheduler.plan(
            &mut answers,
            &HashSet::from([key.clone()]),
            |_| false,
            0,
            start + Duration::from_secs(backoff),
        );
        assert_eq!(due, [key]);
    }

    /// A terminal answer outlives a clear: a merged pull request named again
    /// is not looked up again.
    #[test]
    fn a_renamed_terminal_reference_is_not_looked_up_again() {
        let interval = Duration::from_secs(60);
        let start = Instant::now();
        let mut scheduler = Scheduler::new(start, interval);
        let mut answers = HashMap::new();
        let key = resolved("o/r", ReferenceKind::PullRequest, 2);
        let wanted = HashSet::from([key.clone()]);
        let due = scheduler.plan(&mut answers, &wanted, |_| false, 0, start);
        assert_eq!(due.len(), 1);
        let merged = RefAnswer {
            state: PullRequestState::Merged,
            ci: None,
            review: None,
            title: None,
            labels: Vec::new(),
            pull_request_labels: Vec::new(),
            merge_state: None,
            verdict: None,
            url: key.url(),
            checked_at: at(),
        };
        scheduler.finished(&mut answers, &key, Ok(merged), start);
        let later = start + Duration::from_secs(600);
        assert!(
            scheduler
                .plan(&mut answers, &HashSet::new(), |_| false, 0, later)
                .is_empty()
        );
        assert!(answers.is_empty());
        assert!(
            scheduler
                .plan(&mut answers, &wanted, |_| false, 0, later)
                .is_empty()
        );
        assert!(answers[&key].value.is_some(), "its answer is back");
    }

    /// One `rate_limited` answer stops the scheduler admitting any reference
    /// lookup, not only that reference's, for the cooldown. This drives
    /// [`Scheduler::plan`] alone: the lookups already admitted and waiting
    /// for the lane are
    /// `a_rate_limit_holds_the_lookups_queued_behind_it`'s.
    #[test]
    fn a_rate_limit_pauses_every_reference_lookup() {
        let interval = Duration::from_secs(60);
        let start = Instant::now();
        let mut scheduler = Scheduler::new(start, interval);
        let mut answers = HashMap::new();
        let first = resolved("o/r", ReferenceKind::PullRequest, 1);
        let due = scheduler.plan(
            &mut answers,
            &HashSet::from([first.clone()]),
            |_| false,
            0,
            start,
        );
        assert_eq!(due.len(), 1);
        scheduler.finished(
            &mut answers,
            &first,
            failed(GhFailureReason::RateLimited),
            start,
        );
        let started = simulate(
            &mut scheduler,
            &mut answers,
            start + Duration::from_secs(1),
            RATE_LIMIT_COOLDOWN.as_secs() - 1,
            |second| {
                (0..4)
                    .map(|i| resolved("a/b", ReferenceKind::Issue, second * 4 + i + 1))
                    .collect()
            },
            || failed(GhFailureReason::RateLimited),
        );
        assert_eq!(started, 0);
        let other = resolved("c/d", ReferenceKind::Issue, 1);
        let due = scheduler.plan(
            &mut answers,
            &HashSet::from([other.clone()]),
            |_| false,
            0,
            start + RATE_LIMIT_COOLDOWN,
        );
        assert_eq!(due, [other]);
    }

    /// Wait up to ten seconds for `done`.
    async fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Review N1: the monitor admits [`MAX_QUEUED_LOOKUPS`] lookups, two of
    /// which run while the rest wait for the lane. Once a running one
    /// answers `rate_limited`, the waiting ones give their turn back without
    /// calling `gh`, the other running one finishes, nothing more starts
    /// during the cooldown, and a pool outside the lane — the branch
    /// badge's — still runs its jobs throughout.
    #[tokio::test]
    async fn a_rate_limit_holds_the_lookups_queued_behind_it() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let checks = Arc::new(ReferenceChecks::default());
        let permits = crate::pull_request::new_job_bound();
        let started = Arc::new(AtomicUsize::new(0));
        // Each permit lets one running stand-in answer `rate_limited`.
        let answer = Arc::new(tokio::sync::Semaphore::new(0));
        let refs: HashSet<ResolvedReference> = (1..=MAX_QUEUED_LOOKUPS as u64)
            .map(|n| resolved("o/r", ReferenceKind::Issue, n))
            .collect();
        checks.set_wanted(WantedRefs {
            cwds: BTreeSet::new(),
            refs: refs.clone(),
            main_ci: HashSet::new(),
        });
        let monitor = {
            let (checks, permits) = (checks.clone(), permits.clone());
            let (started, answer) = (started.clone(), answer.clone());
            tokio::spawn(async move {
                monitor_references(
                    &checks,
                    Duration::from_secs(60),
                    permits,
                    move |_reference: ResolvedReference| {
                        let (started, answer) = (started.clone(), answer.clone());
                        async move {
                            started.fetch_add(1, Ordering::SeqCst);
                            answer.acquire().await.expect("never closed").forget();
                            failed(GhFailureReason::RateLimited)
                        }
                    },
                    |_repo: String| {
                        std::future::ready(Err::<MainCiAnswer, _>(GhFailure::error(
                            "no default-branch CI is wanted here".into(),
                        )))
                    },
                )
                .await;
            })
        };
        let branch_jobs_run = |permits: Arc<tokio::sync::Semaphore>| async move {
            let mut branch: JobPool<u32, u32> = JobPool::new(permits);
            for id in 0..10 {
                branch.spawn(id, async move { id });
            }
            let mut served = 0;
            while tokio::time::timeout(Duration::from_secs(10), branch.next())
                .await
                .expect("the branch jobs are served")
                .is_some()
            {
                served += 1;
            }
            assert_eq!(served, 10);
        };

        wait_for("the lane full", || {
            started.load(Ordering::SeqCst) == REFERENCE_LANE_PERMITS
        })
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(started.load(Ordering::SeqCst), REFERENCE_LANE_PERMITS);
        branch_jobs_run(permits.clone()).await;

        // The first running lookup answers `rate_limited`, then the other.
        answer.add_permits(1);
        let settled = |checks: &ReferenceChecks| {
            let view = checks.view();
            let answered = refs
                .iter()
                .filter(|r| view.answers.get(*r).is_some_and(|e| e.fetched_at.is_some()))
                .count();
            let held = refs
                .iter()
                .filter(|r| {
                    view.answers
                        .get(*r)
                        .is_some_and(|e| e.fetched_at.is_none() && !e.in_flight)
                })
                .count();
            (answered, held)
        };
        wait_for("the queued lookups held, or one started", || {
            started.load(Ordering::SeqCst) > REFERENCE_LANE_PERMITS
                || settled(&checks) == (1, MAX_QUEUED_LOOKUPS - REFERENCE_LANE_PERMITS)
        })
        .await;
        assert_eq!(
            started.load(Ordering::SeqCst),
            REFERENCE_LANE_PERMITS,
            "a queued lookup ran gh after the rate limit"
        );
        answer.add_permits(1);
        wait_for("the running lookup finished", || {
            settled(&checks) == (2, MAX_QUEUED_LOOKUPS - REFERENCE_LANE_PERMITS)
        })
        .await;

        // A newly named reference wakes the monitor; nothing starts.
        let mut more = refs.clone();
        more.insert(resolved("o/r", ReferenceKind::Issue, 99));
        checks.set_wanted(WantedRefs {
            cwds: BTreeSet::new(),
            refs: more,
            main_ci: HashSet::new(),
        });
        branch_jobs_run(permits.clone()).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(started.load(Ordering::SeqCst), REFERENCE_LANE_PERMITS);
        monitor.abort();
    }

    /// Review N1: lookups handed back unrun during a cooldown cost no
    /// budget, keep their place, and go first once the cooldown ends.
    #[test]
    fn lookups_held_by_a_rate_limit_go_first_after_it() {
        let interval = Duration::from_secs(60);
        let start = Instant::now();
        let mut scheduler = Scheduler::new(start, interval);
        let mut answers = HashMap::new();
        let held: HashSet<ResolvedReference> = (1..=MAX_QUEUED_LOOKUPS as u64)
            .map(|n| resolved("o/r", ReferenceKind::Issue, n))
            .collect();
        let due = scheduler.plan(&mut answers, &held, |_| false, 0, start);
        assert_eq!(due.len(), MAX_QUEUED_LOOKUPS);
        let tokens = scheduler.budget().tokens;
        scheduler.finished(
            &mut answers,
            &due[0],
            failed(GhFailureReason::RateLimited),
            start,
        );
        for reference in &due[1..] {
            scheduler.deferred(&mut answers, reference);
        }
        assert_eq!(
            scheduler.budget().tokens,
            tokens + MAX_QUEUED_LOOKUPS as u32 - 1,
            "a lookup that never ran is refunded"
        );
        let mut wanted = held.clone();
        let newer = resolved("o/r", ReferenceKind::Issue, 99);
        wanted.insert(newer.clone());
        let later = start + Duration::from_secs(1);
        assert!(
            scheduler
                .plan(&mut answers, &wanted, |_| false, 0, later)
                .is_empty()
        );
        let after = start + RATE_LIMIT_COOLDOWN;
        let due_after = scheduler.plan(&mut answers, &wanted, |_| false, 0, after);
        assert_eq!(due_after.len(), MAX_QUEUED_LOOKUPS);
        assert!(
            !due_after.contains(&newer),
            "the held lookups go before a newer reference"
        );
        assert!(
            due_after
                .iter()
                .all(|r| due[1..].contains(r) || *r == due[0])
        );
    }

    /// Review N2: references named and dropped without ever being looked up
    /// keep no entry, so however many rotate through, a failed reference
    /// named again inside its backoff still finds its failure.
    #[test]
    fn untouched_references_do_not_evict_a_failed_ones_backoff() {
        let interval = Duration::from_secs(60);
        let start = Instant::now();
        let mut scheduler = Scheduler::new(start, interval);
        let mut answers = HashMap::new();
        let key = resolved("o/r", ReferenceKind::PullRequest, 9);
        let due = scheduler.plan(
            &mut answers,
            &HashSet::from([key.clone()]),
            |_| false,
            0,
            start,
        );
        assert_eq!(due, std::slice::from_ref(&key));
        scheduler.finished(&mut answers, &key, failed(GhFailureReason::Error), start);
        // The budget is spent, so none of the references below is looked up.
        let rotate_at = start + Duration::from_secs(1);
        while scheduler.budget().take(rotate_at) {}
        let sets = MAX_RETIRED / 32 + 2;
        for set in 0..sets {
            let wanted: HashSet<ResolvedReference> = (0..32)
                .map(|i| resolved("a/b", ReferenceKind::Issue, (set * 32 + i + 1) as u64))
                .collect();
            let now = rotate_at + Duration::from_millis(set as u64);
            assert!(
                scheduler
                    .plan(&mut answers, &wanted, |_| false, 0, now)
                    .is_empty()
            );
        }
        assert!(scheduler.retired.len() <= MAX_RETIRED);
        let again = start + Duration::from_secs(10);
        assert!(again < start + failure_backoff(interval));
        let due = scheduler.plan(
            &mut answers,
            &HashSet::from([key.clone()]),
            |_| false,
            0,
            again,
        );
        assert!(due.is_empty(), "named again inside its backoff: {due:?}");
        assert!(answers[&key].failed, "its failure is back");
    }

    /// Review N2: when more than [`MAX_RETIRED`] entries are kept, the ones
    /// that protect nothing — no answer, and a failure whose backoff has
    /// passed — go before an older one holding an answer.
    #[test]
    fn a_full_retired_set_drops_what_protects_nothing_first() {
        let interval = Duration::from_secs(60);
        let start = Instant::now();
        let mut scheduler = Scheduler::new(start, interval);
        let mut answers = HashMap::new();
        let kept = resolved("o/r", ReferenceKind::PullRequest, 1);
        let open = RefAnswer {
            state: PullRequestState::Open,
            ci: None,
            review: None,
            title: None,
            labels: Vec::new(),
            pull_request_labels: Vec::new(),
            merge_state: None,
            verdict: None,
            url: kept.url(),
            checked_at: at(),
        };
        let answered = LookupEntry {
            value: Some(open),
            fetched_at: Some(start),
            ..LookupEntry::default()
        };
        scheduler.retired.insert(kept.clone(), (answered, start));
        for n in 0..MAX_RETIRED as u64 {
            let spent = LookupEntry {
                failed: true,
                fetched_at: Some(start),
                ..LookupEntry::default()
            };
            scheduler.retired.insert(
                resolved("a/b", ReferenceKind::Issue, n + 1),
                (spent, start + Duration::from_secs(1)),
            );
        }
        let now = start + failure_backoff(interval) + Duration::from_secs(1);
        assert!(now < start + retired_ttl(interval));
        scheduler.plan(&mut answers, &HashSet::new(), |_| false, 0, now);
        assert_eq!(scheduler.retired.len(), MAX_RETIRED);
        assert!(scheduler.retired.contains_key(&kept), "the answer is kept");
    }

    /// At most [`MAX_QUEUED_LOOKUPS`] lookups are unfinished, and the
    /// reference waiting longest goes first: a burst of new references does
    /// not hold back the refresh of one already shown.
    #[test]
    fn the_queue_is_bounded_and_the_oldest_due_goes_first() {
        let interval = Duration::from_secs(60);
        let start = Instant::now();
        let mut scheduler = Scheduler::new(start, interval);
        let mut answers = HashMap::new();
        let shown = resolved("o/r", ReferenceKind::PullRequest, 1);
        let open = RefAnswer {
            state: PullRequestState::Open,
            ci: None,
            review: None,
            title: None,
            labels: Vec::new(),
            pull_request_labels: Vec::new(),
            merge_state: None,
            verdict: None,
            url: shown.url(),
            checked_at: at(),
        };
        let due = scheduler.plan(
            &mut answers,
            &HashSet::from([shown.clone()]),
            |_| false,
            0,
            start,
        );
        assert_eq!(due, std::slice::from_ref(&shown));
        scheduler.finished(&mut answers, &shown, Ok(open), start);
        let later = start + interval;
        let mut wanted: HashSet<ResolvedReference> = (2..40)
            .map(|n| resolved("o/r", ReferenceKind::Issue, n))
            .collect();
        wanted.insert(shown.clone());
        let due = scheduler.plan(&mut answers, &wanted, |_| false, 0, later);
        assert_eq!(due.len(), MAX_QUEUED_LOOKUPS);
        assert_eq!(due[0], shown, "the shown reference's refresh goes first");
        // With the queue full, nothing more starts.
        let more = scheduler.plan(
            &mut answers,
            &wanted,
            |r| due.contains(r),
            MAX_QUEUED_LOOKUPS,
            later,
        );
        assert!(more.is_empty());
    }

    /// Review A1: `O/R#1` and `o/r#1` are one lookup.
    #[test]
    fn one_repository_in_two_cases_is_looked_up_once() {
        let view = ReferenceView::default();
        let mut wanted = WantedRefs::default();
        for claim in ["Owner/Repo#1", "owner/repo#1"] {
            check_reference(
                "pull-request",
                claim,
                ReferenceKind::PullRequest,
                None,
                &view,
                &mut wanted,
            );
        }
        assert_eq!(wanted.refs.len(), 1);
    }

    fn pr_json_with(extra: serde_json::Value) -> String {
        let mut pr = serde_json::json!({"number": 7, "state": "OPEN", "isDraft": false,
            "reviewDecision": "APPROVED", "url": "https://github.com/o/r/pull/7",
            "headRefName": "b", "title": "T",
            "statusCheckRollup": [{"__typename": "CheckRun", "name": "ci",
                "status": "COMPLETED", "conclusion": "SUCCESS"}]});
        for (k, v) in extra.as_object().unwrap() {
            pr[k] = v.clone();
        }
        pr.to_string()
    }

    /// PRD #2557: a pull request's lookup reads whether it merges into its
    /// base (DIRTY, BEHIND, CLEAN and the rest), falling back to
    /// `mergeable`, and an older reply without either reads as unknown.
    #[test]
    fn a_pull_request_lookup_reads_its_merge_state() {
        let asked = resolved("o/r", ReferenceKind::PullRequest, 7);
        let state = |extra: serde_json::Value| {
            parse_pr_reference(&pr_json_with(extra), &asked, at())
                .unwrap()
                .merge_state
        };
        use PullRequestMergeState as M;
        for (status, want) in [
            ("DIRTY", Some(M::Dirty)),
            ("BEHIND", Some(M::Behind)),
            ("CLEAN", Some(M::Clean)),
            ("BLOCKED", Some(M::Blocked)),
            ("UNSTABLE", Some(M::Unstable)),
            ("HAS_HOOKS", Some(M::HasHooks)),
            ("DRAFT", Some(M::Draft)),
            ("UNKNOWN", None),
            ("SOMETHING_NEW", None),
        ] {
            assert_eq!(
                state(serde_json::json!({"mergeStateStatus": status, "mergeable": "MERGEABLE"})),
                want,
                "{status}"
            );
        }
        assert_eq!(
            state(serde_json::json!({"mergeStateStatus": "UNKNOWN", "mergeable": "CONFLICTING"})),
            Some(M::Dirty),
            "CONFLICTING reads as a conflict while the status is not computed"
        );
        assert_eq!(state(serde_json::json!({})), None, "an older gh");
        assert_eq!(
            state(serde_json::json!({"mergeStateStatus": null, "mergeable": null})),
            None
        );
    }

    /// PRD #2557: a pull request keeps its own labels, bounded as an
    /// issue's are, apart from the issue labels.
    #[test]
    fn a_pull_request_lookup_keeps_its_labels_apart() {
        let asked = resolved("o/r", ReferenceKind::PullRequest, 7);
        let mut labels: Vec<serde_json::Value> = vec![
            serde_json::json!({"name": "needs-human-eye", "color": "ededed"}),
            serde_json::json!({"name": "esc\u{1b}[31m"}),
        ];
        labels.extend((0..30).map(|n| serde_json::json!({"name": format!("l{n}")})));
        let answer = parse_pr_reference(
            &pr_json_with(serde_json::json!({"labels": labels})),
            &asked,
            at(),
        )
        .unwrap();
        assert!(answer.labels.is_empty(), "the issue labels stay empty");
        assert_eq!(answer.pull_request_labels.len(), MAX_LABELS);
        assert_eq!(answer.pull_request_labels[0].name, "needs-human-eye");
        assert_eq!(
            answer.pull_request_labels[0].color.as_deref(),
            Some("ededed")
        );
        assert!(!answer.pull_request_labels[1].name.contains('\u{1b}'));
        assert_eq!(answer.verdict, Some(PullRequestVerdict::NeedsPerson));
        let none = parse_pr_reference(&pr_json_with(serde_json::json!({})), &asked, at()).unwrap();
        assert!(none.pull_request_labels.is_empty());
        // The issue lookup carries no verdict and no pull request labels.
        let issue = parse_issue_reference(
            r#"{"number": 7, "state": "OPEN", "url": "https://github.com/o/r/pull/7",
                "labels": [{"name": "needs-human-eye"}]}"#,
            &resolved("o/r", ReferenceKind::Issue, 7),
            at(),
        )
        .unwrap();
        assert_eq!(issue.verdict, None);
        assert!(issue.pull_request_labels.is_empty());
    }

    /// Review finding of 2026-11-28: the verdict read the labels after the
    /// display cap, so `needs-human-eye` as the twenty-first label of a
    /// clean, approved, green pull request read as ready to merge.
    #[test]
    fn a_needs_person_label_past_the_cap_still_decides_the_verdict() {
        let asked = resolved("o/r", ReferenceKind::PullRequest, 7);
        let mut labels: Vec<serde_json::Value> = (0..MAX_LABELS)
            .map(|n| serde_json::json!({"name": format!("l{n}")}))
            .collect();
        labels.push(serde_json::json!({"name": "needs-human-eye", "color": "d73a4a"}));
        labels.push(serde_json::json!({"name": "after"}));
        let answer = parse_pr_reference(
            &pr_json_with(serde_json::json!({"labels": labels})),
            &asked,
            at(),
        )
        .unwrap();
        assert_eq!(answer.verdict, Some(PullRequestVerdict::NeedsPerson));
        // The kept list shows the label the verdict read, within the cap.
        assert_eq!(answer.pull_request_labels.len(), MAX_LABELS);
        assert_eq!(answer.pull_request_labels[0].name, "needs-human-eye");
        assert_eq!(answer.pull_request_labels[1].name, "l0");
        // The same labels without it: the verdict the rest of the reply gives.
        let without: Vec<serde_json::Value> = (0..MAX_LABELS + 2)
            .map(|n| serde_json::json!({"name": format!("l{n}")}))
            .collect();
        let clean = parse_pr_reference(
            &pr_json_with(serde_json::json!({"labels": without})),
            &asked,
            at(),
        )
        .unwrap();
        assert_eq!(clean.verdict, Some(PullRequestVerdict::ReadyToMerge));
    }

    /// One verdict case: what it shows, the verdict wanted, and the state,
    /// merge state, CI, review and labels that give it.
    type Case<'a> = (
        &'a str,
        PullRequestVerdict,
        PullRequestState,
        Option<PullRequestMergeState>,
        Option<&'a PullRequestChecks>,
        Option<PullRequestReview>,
        &'a [IssueLabel],
    );

    /// PRD #2557: the verdict's precedence, one rung at a time — each case
    /// carries everything that would trigger the rungs below it.
    #[test]
    fn the_verdict_follows_its_documented_precedence() {
        use PullRequestMergeState as M;
        use PullRequestVerdict as V;
        let checks = |state, pending| PullRequestChecks {
            state,
            passing: 1,
            failing: u32::from(state == PullRequestChecksState::Failing),
            pending,
            skipped: 0,
        };
        let failing = checks(PullRequestChecksState::Failing, 1);
        let running = checks(PullRequestChecksState::Pending, 1);
        let green = checks(PullRequestChecksState::Passing, 0);
        let person = [IssueLabel {
            name: "Needs-Human-Eye".into(),
            color: None,
        }];
        let open = PullRequestState::Open;
        let review = Some(PullRequestReview::ReviewRequired);
        let changes = Some(PullRequestReview::ChangesRequested);
        let approved = Some(PullRequestReview::Approved);
        let cases: [Case; 13] = [
            (
                "merged wins over everything",
                V::Merged,
                PullRequestState::Merged,
                Some(M::Dirty),
                Some(&failing),
                changes,
                &person,
            ),
            (
                "closed",
                V::Closed,
                PullRequestState::Closed,
                Some(M::Dirty),
                Some(&failing),
                changes,
                &person,
            ),
            (
                "draft",
                V::Draft,
                PullRequestState::Draft,
                Some(M::Dirty),
                Some(&failing),
                changes,
                &person,
            ),
            (
                "draft by merge state",
                V::Draft,
                open,
                Some(M::Draft),
                Some(&failing),
                changes,
                &person,
            ),
            (
                "conflicts",
                V::Conflicts,
                open,
                Some(M::Dirty),
                Some(&failing),
                changes,
                &person,
            ),
            (
                "ci failing, even while another runs",
                V::CiFailing,
                open,
                Some(M::Blocked),
                Some(&failing),
                changes,
                &person,
            ),
            (
                "changes requested",
                V::ChangesRequested,
                open,
                Some(M::Blocked),
                Some(&running),
                changes,
                &person,
            ),
            (
                "ci running",
                V::CiRunning,
                open,
                Some(M::Blocked),
                Some(&running),
                review,
                &person,
            ),
            (
                "needs a person",
                V::NeedsPerson,
                open,
                Some(M::Blocked),
                Some(&green),
                review,
                &person,
            ),
            (
                "needs review",
                V::NeedsReview,
                open,
                Some(M::Clean),
                Some(&green),
                review,
                &[],
            ),
            (
                "blocked for a reason the deck does not read",
                V::NeedsReview,
                open,
                Some(M::Blocked),
                Some(&green),
                approved,
                &[],
            ),
            (
                "ready, behind main",
                V::ReadyToMerge,
                open,
                Some(M::Behind),
                Some(&green),
                approved,
                &[],
            ),
            (
                "ready, no checks and no review required",
                V::ReadyToMerge,
                open,
                None,
                None,
                None,
                &[],
            ),
        ];
        for (what, want, state, merge, ci, review, labels) in cases {
            assert_eq!(verdict(state, merge, ci, review, labels), want, "{what}");
        }
        // The verdict a pull request lookup computes, end to end.
        let asked = resolved("o/r", ReferenceKind::PullRequest, 7);
        let answer = parse_pr_reference(
            &pr_json_with(serde_json::json!({"mergeStateStatus": "DIRTY"})),
            &asked,
            at(),
        )
        .unwrap();
        assert_eq!(answer.verdict, Some(V::Conflicts));
        let answer = parse_pr_reference(
            &pr_json_with(serde_json::json!({"mergeStateStatus": "CLEAN"})),
            &asked,
            at(),
        )
        .unwrap();
        assert_eq!(answer.verdict, Some(V::ReadyToMerge));
        assert_eq!(
            serde_json::to_value(V::CiFailing).unwrap(),
            serde_json::json!("ci_failing")
        );
        let newer: V = serde_json::from_str(r#""on_fire""#).unwrap();
        assert_eq!(newer, V::Unknown);
    }

    #[test]
    fn the_pull_request_lookup_asks_for_mergeability_and_labels() {
        let fields: Vec<&str> = PR_VIEW_FIELDS.split(',').collect();
        for field in [
            "mergeable",
            "mergeStateStatus",
            "labels",
            "headRefName",
            "url",
        ] {
            assert!(fields.contains(&field), "{field}");
        }
    }

    /// Setting the same wanted set again does not wake the monitor; a set that
    /// differs does.
    #[tokio::test]
    async fn only_a_changed_wanted_set_wakes_the_monitor() {
        let checks = ReferenceChecks::default();
        let wanted = WantedRefs {
            refs: HashSet::from([resolved("o/r", ReferenceKind::Issue, 1)]),
            ..WantedRefs::default()
        };
        let woke = || async {
            tokio::time::timeout(Duration::from_millis(50), checks.wake.notified())
                .await
                .is_ok()
        };
        checks.set_wanted(wanted.clone());
        assert!(woke().await, "the first set wakes it");
        checks.set_wanted(wanted);
        assert!(!woke().await, "the same set again");
        checks.set_wanted(WantedRefs::default());
        assert!(woke().await, "nothing wanted any more");
    }

    /// Issue #2418 (D13): a checked issue's labels ride the `checked` result
    /// as `labels: [{name, color}]`, `color` omitted when the daemon kept none
    /// and `labels` omitted when empty, and a result from a daemon that sends
    /// no labels still reads.
    #[test]
    fn a_checked_issues_labels_are_an_optional_wire_field() {
        let checked = |labels: Vec<IssueLabel>| CheckResult::Checked {
            state: crate::pull_request_info::PullRequestState::Open,
            ci: None,
            review: None,
            title: None,
            checked_at: "2026-11-21T10:00:00Z".parse().unwrap(),
            stale: false,
            labels,
            merge_state: None,
            verdict: None,
            pull_request_labels: Vec::new(),
        };
        let with = serde_json::to_value(checked(vec![
            IssueLabel {
                name: "bug".into(),
                color: Some("d73a4a".into()),
            },
            IssueLabel {
                name: "plain".into(),
                color: None,
            },
        ]))
        .unwrap();
        assert_eq!(
            with["labels"],
            serde_json::json!([{"name": "bug", "color": "d73a4a"}, {"name": "plain"}])
        );
        let without = serde_json::to_value(checked(Vec::new())).unwrap();
        assert!(without.get("labels").is_none(), "{without}");
        let older: CheckResult = serde_json::from_value(without).unwrap();
        assert_eq!(older, checked(Vec::new()));
        let back: CheckResult = serde_json::from_value(with).unwrap();
        assert!(matches!(back, CheckResult::Checked { labels, .. } if labels.len() == 2));
    }

    fn main_ci_json(rollup: serde_json::Value) -> String {
        serde_json::json!({"data": {"repository": {"defaultBranchRef": {"name": "main",
            "target": {"oid": "ABCDEF0123456789abcdef0123456789abcdef01",
                "committedDate": "2026-11-28T09:00:00Z", "statusCheckRollup": rollup}}}}})
        .to_string()
    }

    /// PRD #2557: the default branch's CI, from one GraphQL call.
    #[test]
    fn a_default_branch_ci_lookup_reads_the_rollup() {
        for (rollup, want) in [
            (
                serde_json::json!({"state": "SUCCESS"}),
                MainCiState::Passing,
            ),
            (
                serde_json::json!({"state": "FAILURE"}),
                MainCiState::Failing,
            ),
            (serde_json::json!({"state": "ERROR"}), MainCiState::Failing),
            (
                serde_json::json!({"state": "PENDING"}),
                MainCiState::Running,
            ),
            (
                serde_json::json!({"state": "EXPECTED"}),
                MainCiState::Running,
            ),
            (serde_json::Value::Null, MainCiState::None),
        ] {
            let answer = parse_main_ci(&main_ci_json(rollup.clone()), "O/R", at()).unwrap();
            assert_eq!(answer.state, want, "{rollup}");
            assert_eq!(answer.branch, "main");
            assert_eq!(answer.commit, "abcdef0123456789abcdef0123456789abcdef01");
            assert_eq!(
                answer.url,
                "https://github.com/o/r/commit/abcdef0123456789abcdef0123456789abcdef01"
            );
            assert_eq!(
                answer.committed_at,
                Some("2026-11-28T09:00:00Z".parse().unwrap())
            );
            assert_eq!(answer.checked_at, at());
        }
        for bad in [
            main_ci_json(serde_json::json!({"state": "ON_FIRE"})),
            r#"{"data": {"repository": null}}"#.to_string(),
            r#"{"data": {"repository": {"defaultBranchRef": null}}}"#.to_string(),
            r#"{"data": {"repository": {"defaultBranchRef": {"name": "main", "target": {"oid": "not hex!"}}}}}"#.to_string(),
            "not json".to_string(),
        ] {
            assert!(parse_main_ci(&bad, "o/r", at()).is_err(), "{bad}");
        }
        assert!(parse_main_ci(&main_ci_json(serde_json::Value::Null), "not a repo", at()).is_err());
        let args = gh_main_ci_args("Owner/Repo").unwrap();
        assert_eq!(args[..3], ["api", "graphql", "-f"]);
        assert_eq!(args[3], format!("query={MAIN_CI_QUERY}"));
        assert_eq!(args[4..], ["-f", "owner=owner", "-f", "name=repo"]);
        assert!(gh_main_ci_args("../etc").is_none());
    }

    /// PRD #2557: what a `main-ci` reference reads as, from the cache, and
    /// what it adds to the wanted set.
    #[test]
    fn a_default_branch_ci_is_pending_checked_stale_or_unavailable() {
        let mut view = ReferenceView::default();
        let mut wanted = WantedRefs::default();
        assert_eq!(
            check_main_ci("O/R", &view, &mut wanted),
            MainCiResult::Pending
        );
        assert_eq!(wanted.main_ci, HashSet::from(["o/r".to_string()]));
        assert!(matches!(
            check_main_ci("nope", &view, &mut wanted),
            MainCiResult::Unavailable { reason, .. } if reason == REASON_UNRECOGNISED
        ));
        let mut entry = LookupEntry::<MainCiAnswer>::default();
        entry.record(
            parse_main_ci(
                &main_ci_json(serde_json::json!({"state": "FAILURE"})),
                "o/r",
                at(),
            )
            .unwrap(),
            Instant::now(),
        );
        view.main_ci.insert("o/r".into(), entry.clone());
        assert!(matches!(
            check_main_ci("o/r", &view, &mut wanted),
            MainCiResult::Checked {
                state: MainCiState::Failing,
                stale: false,
                ..
            }
        ));
        entry.record_failure(GhFailure {
            reason: GhFailureReason::RateLimited,
            detail: "secret gh output".into(),
        });
        view.main_ci.insert("o/r".into(), entry);
        assert!(matches!(
            check_main_ci("o/r", &view, &mut wanted),
            MainCiResult::Checked { stale: true, .. }
        ));
        let mut failed = LookupEntry::<MainCiAnswer>::default();
        failed.record_failure(GhFailure {
            reason: GhFailureReason::NotFound,
            detail: "secret gh output".into(),
        });
        view.main_ci.insert("o/r".into(), failed);
        let result = check_main_ci("o/r", &view, &mut wanted);
        assert!(
            matches!(&result, MainCiResult::Unavailable { reason, .. } if reason == "not_found")
        );
        assert!(!serde_json::to_string(&result).unwrap().contains("secret"));
        let wire = serde_json::to_value(MainCiResult::Pending).unwrap();
        assert_eq!(wire, serde_json::json!({"status": "pending"}));
    }

    /// Round 10 of the 2026-11-28 review (Greptile P1): with the shared
    /// queue saturated by ~50 open references, a due default-branch CI
    /// lookup still starts within a bounded number of passes, rather than
    /// losing every freed slot to the references; and references still take
    /// every slot the CI lookup does not need.
    #[test]
    fn a_due_main_ci_lookup_is_not_starved_by_references() {
        let interval = Duration::from_secs(60);
        let start = Instant::now();
        let mut refs: Scheduler = Scheduler::new(start, interval);
        let mut ci: Scheduler<String, MainCiAnswer> = refs.sharing_budget();
        let mut turns = SharedTurns::default();
        let mut view = ReferenceView::default();
        let mut wanted = WantedRefs {
            refs: (1..=50u64)
                .map(|n| resolved("o/r", ReferenceKind::Issue, n))
                .collect(),
            ..WantedRefs::default()
        };
        let mut running: Vec<ResolvedReference> = Vec::new();
        let (first, none) = turns.plan(
            &mut refs,
            &mut ci,
            &mut view,
            &wanted,
            |_| false,
            |_| false,
            0,
            start,
        );
        assert_eq!(first.len(), MAX_QUEUED_LOOKUPS, "references fill the queue");
        assert!(none.is_empty());
        running.extend(first);

        // The CI lookup becomes due while the queue is full of references.
        wanted.main_ci.insert("o/r".to_string());
        let mut ci_started_at = None;
        let mut refs_started_after_ci = 0;
        for pass in 1..=6u32 {
            let now = start + LOOKUP_REFILL_EVERY * pass;
            // One reference lookup finishes each pass, freeing one slot.
            let done = running.remove(0);
            refs.finished(
                &mut view.answers,
                &done,
                failed(GhFailureReason::Error),
                now,
            );
            let queued = running.len() + usize::from(ci_started_at.is_some());
            let held = running.clone();
            let (ref_due, ci_due) = turns.plan(
                &mut refs,
                &mut ci,
                &mut view,
                &wanted,
                |r| held.contains(r),
                |_| ci_started_at.is_some(),
                queued,
                now,
            );
            assert!(
                ref_due.len() + ci_due.len() <= MAX_QUEUED_LOOKUPS - queued,
                "never past the shared queue bound"
            );
            if !ci_due.is_empty() {
                assert_eq!(ci_due, ["o/r"]);
                assert!(ci_started_at.is_none(), "one CI lookup at a time");
                ci_started_at = Some(pass);
            } else if ci_started_at.is_some() {
                refs_started_after_ci += ref_due.len();
            }
            running.extend(ref_due);
        }
        let at = ci_started_at.expect("the due main-CI lookup must get a freed slot");
        assert!(
            at <= 2,
            "within two freed slots, not after every reference: pass {at}"
        );
        assert!(
            refs_started_after_ci > 0,
            "references take the slots the CI lookup does not need"
        );

        // With no CI wanted, references take every freed slot, as before.
        let mut refs: Scheduler = Scheduler::new(start, interval);
        let mut ci: Scheduler<String, MainCiAnswer> = refs.sharing_budget();
        let mut turns = SharedTurns::default();
        let mut view = ReferenceView::default();
        wanted.main_ci.clear();
        let (first, _) = turns.plan(
            &mut refs,
            &mut ci,
            &mut view,
            &wanted,
            |_| false,
            |_| false,
            0,
            start,
        );
        let mut running = first;
        for pass in 1..=4u32 {
            let now = start + LOOKUP_REFILL_EVERY * pass;
            let done = running.remove(0);
            refs.finished(
                &mut view.answers,
                &done,
                failed(GhFailureReason::Error),
                now,
            );
            let held = running.clone();
            let (ref_due, ci_due) = turns.plan(
                &mut refs,
                &mut ci,
                &mut view,
                &wanted,
                |r| held.contains(r),
                |_| false,
                running.len(),
                now,
            );
            assert!(ci_due.is_empty());
            assert_eq!(ref_due.len(), 1, "the freed slot goes to a reference");
            running.extend(ref_due);
        }
    }

    /// PRD #2557: default-branch CI lookups spend the references' budget,
    /// so one cannot run past the daemon-wide allowance by being the other
    /// kind.
    #[test]
    fn default_branch_ci_shares_the_reference_budget() {
        let interval = Duration::from_secs(60);
        let start = Instant::now();
        let mut refs: Scheduler = Scheduler::new(start, interval);
        let mut ci: Scheduler<String, MainCiAnswer> = refs.sharing_budget();
        let mut answers = HashMap::new();
        let wanted: HashSet<ResolvedReference> = (1..=LOOKUP_BURST as u64)
            .map(|n| resolved("o/r", ReferenceKind::Issue, n))
            .collect();
        let mut started = 0;
        while started < LOOKUP_BURST as usize {
            let due = refs.plan(&mut answers, &wanted, |_| false, 0, start);
            assert!(!due.is_empty());
            for reference in due {
                refs.finished(
                    &mut answers,
                    &reference,
                    failed(GhFailureReason::Error),
                    start,
                );
                started += 1;
            }
        }
        let mut ci_answers = HashMap::new();
        let repos = HashSet::from(["o/r".to_string()]);
        assert!(
            ci.plan(&mut ci_answers, &repos, |_| false, 0, start)
                .is_empty(),
            "the shared bucket is empty"
        );
        let later = start + LOOKUP_REFILL_EVERY;
        assert_eq!(
            ci.plan(&mut ci_answers, &repos, |_| false, 0, later),
            ["o/r"]
        );
        // A rate limit on a CI lookup pauses the references too.
        ci.finished(
            &mut ci_answers,
            &"o/r".to_string(),
            Err(GhFailure {
                reason: GhFailureReason::RateLimited,
                detail: "x".into(),
            }),
            later,
        );
        let much_later = later + LOOKUP_REFILL_EVERY * 4;
        let more: HashSet<ResolvedReference> =
            HashSet::from([resolved("o/r", ReferenceKind::Issue, 999)]);
        assert!(
            refs.plan(&mut answers, &more, |_| false, 0, much_later)
                .is_empty()
        );
    }

    #[test]
    fn the_wire_shape_of_a_result() {
        let json = serde_json::to_value(CheckResult::Pending).unwrap();
        assert_eq!(json, serde_json::json!({"status": "pending"}));
        let json = serde_json::to_value(CheckResult::Unavailable {
            reason: "not_found".into(),
            detail: None,
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"status": "unavailable", "reason": "not_found"})
        );
        let newer: CheckResult = serde_json::from_str(r#"{"status": "verified"}"#).unwrap();
        assert_eq!(newer, CheckResult::Unknown);
    }
}
