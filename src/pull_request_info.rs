//! PRD #1401: the wire types for the pull request an agent's work produced,
//! carried on [`crate::state::SessionSnapshot::pull_request`].
//!
//! Types only, kept apart from [`crate::pull_request`] on purpose. That module
//! is the daemon's resolver — it runs `git` and `gh` against each session's
//! working directory — and the desktop crate must not reach it
//! (`xtask/linkage-check`'s desktop project boundary). Clients need only the
//! value's shape, so the shape lives here, with no I/O at all.
//!
//! Every enum is tolerant of values it does not know: a newer daemon may
//! report a state, review decision or check result an older client has never
//! heard of, and that must read as [`PullRequestState::Unknown`] /
//! [`PullRequestReview::Unknown`] / [`PullRequestChecksState::Unknown`] rather
//! than fail the whole agent record it rides on.

/// A pull request linked to an agent session.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PullRequestInfo {
    /// The PR number on its forge (e.g. `1401`).
    pub number: u64,
    /// The PR's web URL.
    pub url: String,
    /// Where the PR is in its lifecycle.
    pub state: PullRequestState,
    /// The review decision, when the forge reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<PullRequestReview>,
    /// Issue #1781: the PR's CI checks as GitHub rolls them up. Absent when
    /// the PR has no checks, and from a daemon that predates the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<PullRequestChecks>,
}

/// Issue #1781: a pull request's CI checks, summarised the way GitHub's pull
/// request list shows them — one overall result, and how many checks are in
/// each bucket for the words beside it. Field names are single words so the
/// desktop can pass the type to its webview as is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PullRequestChecks {
    /// The overall result: failing when any check failed, otherwise pending
    /// when any has not finished, otherwise passing.
    pub state: PullRequestChecksState,
    #[serde(default)]
    pub passing: u32,
    #[serde(default)]
    pub failing: u32,
    #[serde(default)]
    pub pending: u32,
    /// Skipped and neutral checks, which GitHub counts as neither passing nor
    /// failing.
    #[serde(default)]
    pub skipped: u32,
}

/// Issue #1781: a pull request's overall CI result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestChecksState {
    Passing,
    Failing,
    Pending,
    /// A result this build does not know, sent by a newer daemon. Never
    /// produced by this build; it only exists so deserialization succeeds.
    #[serde(other)]
    Unknown,
}

/// A pull request's lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestState {
    Open,
    Draft,
    Merged,
    Closed,
    /// A state this build does not know, sent by a newer daemon. Never
    /// produced by this build; it only exists so deserialization succeeds.
    #[serde(other)]
    Unknown,
}

/// A pull request's review decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestReview {
    Approved,
    ChangesRequested,
    ReviewRequired,
    /// A review decision this build does not know, sent by a newer daemon.
    /// Never produced by this build; it only exists so deserialization
    /// succeeds.
    #[serde(other)]
    Unknown,
}

/// PRD #2557: whether a pull request can merge into its base, as GitHub's
/// `mergeStateStatus` reports it. `None` where it is carried means GitHub
/// had not computed it yet (`UNKNOWN`), or the lookup did not ask for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestMergeState {
    /// Mergeable, and the commit status is passing.
    Clean,
    /// The head branch is out of date with the base; it still merges.
    Behind,
    /// The merge is blocked, by a required review, check or conversation.
    Blocked,
    /// The pull request conflicts with its base.
    Dirty,
    /// The pull request is a draft.
    Draft,
    /// Mergeable, with passing status and pre-receive hooks.
    HasHooks,
    /// Mergeable, with a non-passing commit status.
    Unstable,
    /// A value this build does not know, sent by a newer daemon. Never
    /// produced by this build; it only exists so deserialization succeeds.
    #[serde(other)]
    Unknown,
}

/// PRD #2557: the deck's one word for where a pull request stands, computed
/// in the daemon from its own lookup so every client shows the same word.
///
/// The precedence, first match wins (`verdict` in `crate::reference_check`):
/// `merged`, `closed`, `draft`, `conflicts`, `ci_failing`,
/// `changes_requested`, `ci_running`, `needs_person`, `needs_review`,
/// `ready_to_merge`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestVerdict {
    Merged,
    Closed,
    Draft,
    /// It conflicts with its base branch.
    Conflicts,
    /// A CI check failed.
    CiFailing,
    /// A reviewer asked for changes.
    ChangesRequested,
    /// CI checks are still running.
    CiRunning,
    /// It carries a label that asks for a person (such as
    /// `needs-human-eye`).
    NeedsPerson,
    /// It waits for a review, or GitHub blocks the merge for a reason the
    /// deck does not read (an unresolved conversation, for one).
    NeedsReview,
    /// Approved (or no review required), CI green or absent, no conflict.
    ReadyToMerge,
    /// A verdict this build does not know, sent by a newer daemon. Never
    /// produced by this build; it only exists so deserialization succeeds.
    #[serde(other)]
    Unknown,
}

/// PRD #2557: the CI of a repository's default branch, as GitHub rolls up
/// every check on its newest commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MainCiState {
    Passing,
    Failing,
    /// Some check has not finished (or is expected and not reported yet).
    Running,
    /// The commit has no checks at all.
    None,
    /// A state this build does not know, sent by a newer daemon. Never
    /// produced by this build; it only exists so deserialization succeeds.
    #[serde(other)]
    Unknown,
}

/// PRD #2557: what the deck's own check of a repository's default-branch CI
/// found, as a fleet view's `main-ci` reference carries it. Shaped like the
/// cards' checked references: `status` names the variant.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum MainCiResult {
    /// Not looked up yet.
    Pending,
    /// Looked up on the daemon's host.
    Checked {
        /// The default branch's name, as GitHub reports it.
        branch: String,
        /// The newest commit on it (full hex object id).
        commit: String,
        state: MainCiState,
        /// That commit's page on github.com, where its checks are listed.
        url: String,
        /// When that commit was made, when GitHub reports it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        committed_at: Option<chrono::DateTime<chrono::Utc>>,
        /// When the lookup that answered this finished.
        checked_at: chrono::DateTime<chrono::Utc>,
        /// A later lookup failed, so this is the last answer that succeeded.
        #[serde(default)]
        stale: bool,
    },
    /// The deck could not check it: `reason` is one of the cards' checked
    /// reference reasons (`no_github_access`, `not_found`, `rate_limited`,
    /// `unrecognised`, `error`).
    Unavailable {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// A result this build does not know, sent by a newer daemon.
    #[serde(other)]
    Unknown,
}
