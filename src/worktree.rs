//! The worktrees the deck creates for work it starts, and their lifecycle.
//!
//! [`create_worktree`] is the one `git worktree add` in `src/`, and `dispatch`
//! is its production caller: each unit's worktree is created through it. The
//! close path and the interrupted-work and `worktree reclaim` verbs use the
//! removal and keep checks below. [`WorktreeRegistry`] records which pane a worktree
//! was created for, so closing that pane removes the worktree (while keeping
//! one that holds uncommitted work or other git trees; see
//! [`remove_worktree_outcome`] and [`KeptWorktree`]).
//!
//! The `git` and `gh` children run here are bounded in time and output
//! ([`run_git_status`], [`output_bounded`]); `git` is started through
//! [`crate::git_env`], which neutralizes the ambient git location environment.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::agent_pty::{AgentPtyRegistry, AgentRecord, TabMembership};
use crate::worktree_owner::Creator;

// ---------------------------------------------------------------------------
// M2.4 — daemon-side worktree registry (close → cleanup plumbing)
// ---------------------------------------------------------------------------

/// Daemon-owned, in-memory map: per-issue worktree dir → the clone that owns it
/// (preserved on cleanup). Shared between the fire-time dispatch flow (records
/// the worktree the moment it is created, before the spawn) and the `StopAgent`
/// handler (removes it on close).
///
/// Keyed by the **worktree path**, not the spawned agent id, on purpose: the
/// spawn primitive only returns the registry id after the agent is registered
/// and visible to a `StopAgent`, so a tab closed promptly after the agent
/// appears would race a per-agent-id record. The closing agent is instead matched to its worktree via
/// its [`AgentRecord`] (orchestration cwd / single-agent cwd) — available the
/// instant the agent is registered. Wiped on daemon restart; a post-restart
/// close finds no entry and leaves the worktree in place (reclaimed by the
/// worktree-exists idempotency signal on the next fire).
pub type WorktreeRegistry = Arc<Mutex<HashMap<PathBuf, WorktreeEntry>>>;

/// What the close handler needs to clean up one recorded worktree: the clone
/// that owns it, which is always preserved. A recorded worktree is removed
/// under [`RemovalPolicy::KeepIfDirty`]: closing a pane reads as "close this
/// view", not "destroy uncommitted work".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    /// The clone that owns the worktree. Preserved by removal.
    pub clone_dir: PathBuf,
}

/// Whether a worktree may be removed while it still holds uncommitted work.
///
/// * [`RemovalPolicy::KeepIfDirty`] — closing a dispatched unit's pane (PRD
///   #220). The tree is a sibling of the user's own checkout, so Ctrl+W reads
///   as "close this view", not "destroy uncommitted work". A leaked worktree
///   costs disk; a force-removed one costs work, and that asymmetry decides it.
/// * [`RemovalPolicy::Force`] — a removal the user or the deck has already
///   decided on: a failed dispatch's rollback of a tree nothing occupied, and
///   `worktree reclaim`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalPolicy {
    /// Remove unconditionally (`--force`), discarding uncommitted changes.
    Force,
    /// Refuse to remove a worktree with uncommitted changes, or with other
    /// worktrees of the repository inside it (issue #2285); leave it in place
    /// and log so the user can recover the work.
    KeepIfDirty,
}

/// Construct an empty [`WorktreeRegistry`].
pub fn new_worktree_registry() -> WorktreeRegistry {
    Arc::new(Mutex::new(HashMap::new()))
}

/// Record a freshly-created worktree (→ its owning clone) for tab-close
/// cleanup. Idempotent: a re-recorded worktree just refreshes the entry.
pub fn record_worktree(worktrees: &WorktreeRegistry, worktree_dir: &Path, clone_dir: &Path) {
    worktrees.lock().unwrap_or_else(|e| e.into_inner()).insert(
        worktree_dir.to_path_buf(),
        WorktreeEntry {
            clone_dir: clone_dir.to_path_buf(),
        },
    );
}

/// The worktree a closing agent was dispatched into, derived from its
/// [`AgentRecord`]: the orchestration cwd for an orchestration tab, else the
/// single-agent card's cwd. `None` for an agent that carries neither.
pub fn worktree_of_record(record: &AgentRecord) -> Option<PathBuf> {
    match &record.tab_membership {
        Some(TabMembership::Orchestration {
            orchestration_cwd, ..
        }) => orchestration_cwd.clone().map(PathBuf::from),
        _ => record.cwd.clone().map(PathBuf::from),
    }
}

/// If `worktree_dir` is a dispatched worktree, drop its registry entry and
/// return it (its owning clone); `None` otherwise (an ordinary
/// agent's cwd, or an entry already taken). Whoever takes the entry owns the
/// tree's fate, and the entry is never put back.
///
/// Two kinds of caller take it. An ORDINARY cleanup takes it to remove the
/// tree, and only while it holds the directory against new spawns
/// (`close_agents::hold_for_removal`), which it cannot while something runs
/// there: [`cleanup_after_stop`], `close_agents::cleanup_worktree` — so for a
/// multi-role orchestration the entry survives every earlier ordinary sibling
/// close — and a failed dispatch's rollback
/// (`dispatch::rollback_dispatched_worktree`), which leaves a tree still on
/// disk whose entry it could not take. An EXPLICIT keep
/// ([`keep_on_request`]) takes it before stopping anything, whatever siblings
/// still run in the tree, so that no ordinary cleanup finds it afterwards.
pub fn take_worktree(worktrees: &WorktreeRegistry, worktree_dir: &Path) -> Option<WorktreeEntry> {
    worktrees
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(worktree_dir)
}

/// S1: whether any live agent in `records` is still rooted in `worktree_dir` —
/// its orchestration cwd (shared by EVERY role pane of a multi-role
/// orchestration) or a single-agent card's cwd. It answers for the moment
/// `records` was copied, so no removal is decided by it: that takes
/// `close_agents::hold_for_removal`.
pub fn worktree_still_in_use(records: &[AgentRecord], worktree_dir: &Path) -> bool {
    agents_rooted_in_worktree(records, worktree_dir) > 0
}

/// How many live agents in `records` are rooted in `worktree_dir`, under this or
/// another spelling of it (a link, or a drive letter for the share it is
/// connected to); it resolves paths, so it blocks — the counting
/// form of [`worktree_still_in_use`], which is defined in terms of it so the two
/// can never disagree about what "rooted in" means.
pub fn agents_rooted_in_worktree(records: &[AgentRecord], worktree_dir: &Path) -> usize {
    let canonical = std::cell::OnceCell::new();
    let canonical = || canonical.get_or_init(|| std::fs::canonicalize(worktree_dir).ok());
    records
        .iter()
        .filter_map(worktree_of_record)
        .filter(|rooted| {
            rooted == worktree_dir
                || canonical().as_ref().is_some_and(|worktree| {
                    std::fs::canonicalize(rooted).is_ok_and(|rooted| rooted == *worktree)
                })
        })
        .count()
}

/// Does `worktree_dir` hold uncommitted work? The ONE `git status --porcelain`
/// this feature asks, so the removal path and issue #717's close-confirmation
/// preview cannot disagree about what "dirty" means.
///
/// `Err` is "the question could not be answered" (no `git`, the directory is
/// gone, a locked index), never "clean" — both callers treat it as a reason to
/// KEEP, because the fail-safe direction for a deletion gate is to decline.
pub async fn worktree_is_dirty(worktree_dir: &Path) -> Result<bool, String> {
    let worktree = worktree_dir.to_string_lossy();
    let output = run_git_capture(&["-C", &worktree, "status", "--porcelain"]).await?;
    Ok(!output.trim().is_empty())
}

/// Issue #2285: the other git worktrees of `clone_dir`'s repository whose
/// directories lie inside `worktree_dir`, each named under `worktree_dir`.
///
/// `git worktree remove <worktree_dir>` deletes the whole directory, a nested
/// worktree's uncommitted and untracked files included, and a nested worktree
/// under a git-ignored directory is invisible to [`worktree_is_dirty`]'s
/// `git status`. So a removal has to ask this as well.
///
/// Both sides are compared canonicalised, because git lists real paths while
/// the deck may hold the directory through a symlink. An entry whose directory
/// no longer exists is left out: git reports it `prunable`, and removing the
/// parent cannot lose files that are already gone.
///
/// At most [`MAX_NESTED_WORKTREES_REPORTED`] are answered: one is enough to
/// keep the tree, and the list rides in a close report and a broadcast.
///
/// `Err` is "could not ask", which the callers treat as a reason to KEEP, as
/// they do a failed `git status`.
///
/// This knows `clone_dir`'s repository's worktrees only: a worktree of
/// another repository inside the tree is not in its listing. The keep check
/// asks [`nested_trees`], which also looks at the directory.
pub async fn nested_worktrees(
    worktree_dir: &Path,
    clone_dir: &Path,
) -> Result<Vec<String>, String> {
    let clone = clone_dir.to_string_lossy();
    // `-z`, as `worktree reclaim` lists them: the text form C-quotes a path
    // holding a newline or a quote, which would then match nothing.
    let args = ["-C", &clone, "worktree", "list", "--porcelain", "-z"];
    let output = output_within(
        crate::git_env::git_async(),
        crate::git_env::GIT,
        &args,
        SUBPROCESS_TIMEOUT,
    )
    .await?;
    if !output.status.success() {
        return Err(format!(
            "`git {}` failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    nested_in_listing(worktree_dir, &output.stdout).await
}

/// [`nested_worktrees`]'s answer from `listing`, the stdout of
/// `git worktree list --porcelain -z` in the repository: the listed
/// worktrees inside `worktree_dir`, named under it. PRD #1790 stage 2: a
/// reclaim takes the listing through its own bounded runner and reads it
/// here, so the two cannot disagree about what is inside.
pub async fn nested_in_listing(worktree_dir: &Path, listing: &[u8]) -> Result<Vec<String>, String> {
    let own = tokio::fs::canonicalize(worktree_dir)
        .await
        .map_err(|e| format!("could not resolve {}: {e}", worktree_dir.display()))?;
    let mut resolved = Vec::new();
    for listed in crate::worktree_reclaim::worktree_paths_from_porcelain_z(listing) {
        // Only an entry that could lie inside is resolved, so one broken
        // worktree elsewhere in the repository cannot fail every close. Git
        // records absolute paths, so an entry inside starts with the tree's
        // path, as git resolved it or as the deck holds it.
        if !(listed.starts_with(&own)
            || listed.starts_with(as_git_resolves(&own))
            || listed.starts_with(worktree_dir))
        {
            continue;
        }
        match tokio::fs::canonicalize(&listed).await {
            Ok(path) => resolved.push(path),
            // Gone: nothing left to lose.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            // Any other failure may hide live work, so the question was not
            // answered and the caller keeps the tree.
            Err(e) => return Err(format!("could not resolve {}: {e}", listed.display())),
        }
    }
    // Named under `worktree_dir` as the deck holds it, so a report puts each
    // one beside the path it already shows for the tree itself.
    Ok(crate::worktree_reclaim::paths_inside(&own, &resolved)
        .into_iter()
        .take(MAX_NESTED_WORKTREES_REPORTED)
        .map(|p| {
            p.strip_prefix(&own)
                .map_or_else(|_| p.clone(), |inner| worktree_dir.join(inner))
                .to_string_lossy()
                .into_owned()
        })
        .collect())
}

/// `path`, a resolved path, as Git spells one it resolved. On Windows
/// `canonicalize` gives the verbatim form (`\\?\C:\…`), which no path Git
/// lists starts with, so the drive is written as Git writes it.
#[cfg(windows)]
pub(crate) fn as_git_resolves(path: &Path) -> std::borrow::Cow<'_, Path> {
    use std::path::{Component, Prefix};
    let mut components = path.components();
    if let Some(Component::Prefix(prefix)) = components.next()
        && let Prefix::VerbatimDisk(drive) = prefix.kind()
    {
        let mut out = PathBuf::from(format!("{}:\\", char::from(drive)));
        out.extend(components.filter(|c| !matches!(c, Component::RootDir)));
        return std::borrow::Cow::Owned(out);
    }
    std::borrow::Cow::Borrowed(path)
}

/// `path` as Git spells a resolved path: off Windows, `canonicalize`'s form.
#[cfg(not(windows))]
pub(crate) fn as_git_resolves(path: &Path) -> std::borrow::Cow<'_, Path> {
    std::borrow::Cow::Borrowed(path)
}

/// PRD #1790 stage 2 (final review, auditor 1): the Git working trees inside
/// `worktree_dir` that [`crate::nested_git_trees`] finds by looking at the
/// directory, of ANY repository, each named under `worktree_dir`; `Err` when
/// the look could not be finished by `deadline`.
pub async fn git_trees_inside(
    worktree_dir: &Path,
    deadline: std::time::Instant,
) -> Result<Vec<String>, String> {
    crate::nested_git_trees::git_trees_inside_async(
        worktree_dir,
        MAX_NESTED_WORKTREES_REPORTED,
        deadline,
    )
    .await
    .map(|found| {
        found
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    })
}

/// PRD #1790 stage 2 (final review, auditor 1): the worktrees inside a tree,
/// from its repository's listing ([`nested_worktrees`]) and from a look at
/// the directory itself ([`git_trees_inside`]), which finds a worktree of
/// another repository the listing cannot know. Any found is an answer even
/// when the other half failed, since one is enough to keep the tree; with
/// none found, a half that failed makes it `Err`, a reason to keep. At most
/// [`MAX_NESTED_WORKTREES_REPORTED`], each named once.
pub fn merge_nested(
    listed: Result<Vec<String>, String>,
    found: Result<Vec<String>, String>,
) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = Vec::new();
    for name in listed.iter().flatten().chain(found.iter().flatten()) {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names.truncate(MAX_NESTED_WORKTREES_REPORTED);
    if names.is_empty() {
        listed?;
        found?;
    }
    Ok(names)
}

/// The worktrees inside `worktree_dir` — `clone_dir`'s repository's, and
/// any other repository's ([`merge_nested`]) — for close's cleanup, its
/// preview and `worktree_keep_check`'s other callers.
pub async fn nested_trees(worktree_dir: &Path, clone_dir: &Path) -> Result<Vec<String>, String> {
    let deadline = std::time::Instant::now() + crate::nested_git_trees::SCAN_TIMEOUT;
    let (listed, found) = tokio::join!(
        nested_worktrees(worktree_dir, clone_dir),
        git_trees_inside(worktree_dir, deadline)
    );
    merge_nested(listed, found)
}

/// Issue #2285: how many of the worktrees inside a tree [`nested_worktrees`]
/// names.
pub const MAX_NESTED_WORKTREES_REPORTED: usize = 16;

/// Issue #2285: what [`worktree_keep_check`] found in a `KeepIfDirty` tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeKeepCheck {
    /// Nothing that removing the tree would lose.
    Clean,
    /// `git status --porcelain` reported uncommitted work.
    Dirty,
    /// Other worktrees of the repository lie inside it; their paths.
    HoldsWorktrees(Vec<String>),
}

/// The ONE question a `KeepIfDirty` removal and the close preview ask before
/// deleting a tree, so they cannot disagree: does it hold other worktrees, of
/// its repository or any other ([`nested_trees`]), and failing that,
/// uncommitted work ([`worktree_is_dirty`])? An interrupted item's reclaim
/// asks the same two through its own bounded runner and reads them with the
/// same [`keep_check_answer`]. `Err` when the answer depends on one that could
/// not be asked. The two read git concurrently, so the close preview's
/// deadline covers one round trip rather than two.
///
/// The worktrees inside it win over a dirty tree (review on #2316): the usual
/// way to discard a kept tree's changes is `git worktree remove --force`,
/// which deletes them too, so the report has to name them even then.
pub async fn worktree_keep_check(
    worktree_dir: &Path,
    clone_dir: &Path,
) -> Result<TreeKeepCheck, String> {
    let (dirty, nested) = tokio::join!(
        worktree_is_dirty(worktree_dir),
        nested_trees(worktree_dir, clone_dir)
    );
    keep_check_answer(dirty, nested)
}

/// [`worktree_keep_check`]'s answer from its two questions' answers: the
/// worktrees inside win over a dirty tree, and either question unanswered,
/// with nothing found to keep it for, is `Err`. PRD #1790 stage 2: a reclaim
/// asks the two through its own bounded runner and answers here.
pub fn keep_check_answer(
    dirty: Result<bool, String>,
    nested: Result<Vec<String>, String>,
) -> Result<TreeKeepCheck, String> {
    if let Ok(nested) = &nested
        && !nested.is_empty()
    {
        return Ok(TreeKeepCheck::HoldsWorktrees(nested.clone()));
    }
    if dirty? {
        return Ok(TreeKeepCheck::Dirty);
    }
    nested?;
    Ok(TreeKeepCheck::Clean)
}

/// Issue #717: the close-confirmation dialog's advance warning that a
/// dispatched worktree is about to be KEPT rather than removed.
///
/// Used by both halves of the report — the close dialog's PREDICTION
/// ([`kept_worktree_preview`], made while the agent is still alive) and the
/// daemon's post-cleanup FACT ([`remove_worktree`], measured once the agent is
/// reaped). Carries the path because recovering the work means going to it —
/// the whole point of the report.
///
/// `confirmed_dirty` separates the two ways a tree ends up kept, which read
/// differently to a human:
///
/// * `true` — [`worktree_is_dirty`] answered yes. It can be stated flatly.
/// * `false` — the tree is kept, but not because uncommitted work was measured:
///   the probe failed, or blew the preview's deadline, or the `git worktree
///   remove` itself failed. `KeepIfDirty` keeps the tree in all of those cases,
///   so the report is still true; it just has to be phrased conditionally.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KeptWorktree {
    /// Absolute path of the worktree that will be left on disk.
    pub path: String,
    /// Whether `git status --porcelain` actually reported uncommitted work, as
    /// opposed to the probe being inconclusive. See the type docs.
    pub confirmed_dirty: bool,
    /// Issue #1958: kept because the close asked to keep it, not because of
    /// anything measured — `confirmed_dirty` is then `false`, since no probe
    /// ran. Additive, omitted when `false`, so an older client reading a
    /// keep-on-request reads an unmeasured keep, which is still true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_request: bool,
    /// Issue #2285: kept because other worktrees of the repository lie inside
    /// it, which removing it would delete; their paths. `confirmed_dirty` is
    /// then `false`. Additive, omitted when empty, so an older client reads an
    /// unmeasured keep, which is still true.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nested_worktrees: Vec<String>,
}

impl KeptWorktree {
    /// Issue #1958: the report of a worktree kept because the close asked to.
    pub fn on_request(worktree_dir: &Path) -> Self {
        Self {
            path: worktree_dir.to_string_lossy().into_owned(),
            confirmed_dirty: false,
            on_request: true,
            nested_worktrees: Vec::new(),
        }
    }
}

/// Issue #1958: the dispatched worktree recorded for the panes in `pane_ids`,
/// whatever its state and its removal policy — the answer that tells a close
/// dialog to offer "close, keep worktree". The first pane whose worktree the
/// registry holds answers. Peeks only, like [`kept_worktree_preview`], and runs
/// no probe, so it answers even when that preview's probe times out.
pub fn dispatched_worktree_of_panes(
    records: &[AgentRecord],
    worktrees: &WorktreeRegistry,
    pane_ids: &[String],
) -> Option<PathBuf> {
    let registry = worktrees.lock().unwrap_or_else(|e| e.into_inner());
    pane_ids.iter().find_map(|pane_id| {
        let record = records
            .iter()
            .find(|r| r.pane_id_env.as_deref() == Some(pane_id.as_str()))?;
        worktree_of_record(record).filter(|worktree| registry.contains_key(worktree))
    })
}

/// Issue #1958: keep `worktree` on request — take its registry entry, so that
/// no cleanup, this close's or any other's, finds an entry to remove, and
/// answer the keep to report. `None` when the deck holds no entry for it: the
/// tree was never recorded, another keep already holds it, or an ordinary
/// cleanup has already taken it for removal. None of those is a keep this call
/// made, so the caller reports none — and, having asked to keep, runs no
/// ordinary removal either.
///
/// Called SYNCHRONOUSLY by `StopAgent` and `CloseAgents` once the close is
/// admitted and before any agent is stopped, whatever else still runs in the
/// tree. Deciding it later, in the cleanup that follows the stop, lost the keep
/// to every cleanup that ran first: a sibling role's earlier ordinary stop
/// whose cleanup ran after this one's stop, or a successor started in the same
/// directory that made this cleanup think it was not the last.
pub fn keep_on_request(worktrees: &WorktreeRegistry, worktree: &Path) -> Option<KeptWorktree> {
    take_worktree(worktrees, worktree)?;
    tracing::info!(
        worktree = %crate::config_validation::escape_field_for_log(
            &worktree.to_string_lossy(),
            crate::daemon_stop::MAX_LOGGED_PATH_CHARS,
        ),
        "dispatch: worktree kept on request at close"
    );
    Some(KeptWorktree::on_request(worktree))
}

/// The worktree half of an ordinary `StopAgent` (PRD #220), run detached once
/// the agent is stopped. Only when nothing `registry` runs or is starting is
/// rooted in `worktree` was this the last stop, and only then is the entry
/// taken and the tree removed, unless it holds uncommitted work. The hold that
/// decides it refuses starts in the tree until the removal is done, as
/// `close_agents::cleanup_worktree` does, and it asks no other agent's folder,
/// which may be on a disk that does not answer (PRD #2828). A stop that
/// keeps the tree took the entry before it stopped anything
/// ([`keep_on_request`]), so this finds none. Answers what to broadcast as
/// `WorktreeKept`: `None` when the tree was removed or nothing was done.
///
/// Every stop ends here, most of them in a folder the deck dispatched nothing
/// into. Such a folder is not held: the hold would refuse an agent started
/// there meanwhile, for a removal nobody is going to do (issue #3071).
pub async fn cleanup_after_stop(
    registry: &Arc<AgentPtyRegistry>,
    worktrees: &WorktreeRegistry,
    worktree: &Path,
) -> Option<KeptWorktree> {
    let recorded = worktrees
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(worktree);
    if !recorded {
        return None;
    }
    let _removal_hold = crate::close_agents::hold_for_removal(registry, worktree).await?;
    registry.pause_point("stop-worktree-checked").await;
    let entry = take_worktree(worktrees, worktree)?;
    remove_worktree(worktree, &entry.clone_dir, RemovalPolicy::KeepIfDirty).await
}

/// Issue #717: would closing the panes in `pane_ids` leave a dispatched
/// worktree behind, and if so, which one?
///
/// Answers the question the close-confirmation dialog needs BEFORE the
/// keystroke, from the only process that can: the registry that knows which
/// trees were dispatched and the filesystem that holds them both live here,
/// and in remote mode neither is on the client's machine at all.
///
/// Two properties are deliberate:
///
/// * **It PEEKS at the registry, never [`take_worktree`].** This runs while the
///   user is still deciding, and a preview that consumed the entry would strand
///   the directory forever when they pressed Cancel.
/// * **The probe is time-boxed** by `probe_timeout`, because this sits on an
///   interactive key path while `remove_worktree`'s copy does not. A probe that
///   does not finish downgrades to `confirmed_dirty: false` rather than
///   dropping the warning — the tree is kept either way, so the useful half of
///   the report (the path) survives a slow checkout. The timeout abandons the
///   `git` child rather than killing it, and deliberately: `git status`
///   refreshes the index as it walks, so a SIGKILL mid-write is a worse
///   outcome than letting a short read-only process finish and be reaped by
///   tokio's orphan queue.
pub async fn kept_worktree_preview(
    records: &[AgentRecord],
    worktrees: &WorktreeRegistry,
    pane_ids: &[String],
    probe_timeout: Duration,
) -> Option<KeptWorktree> {
    kept_worktree_preview_with(
        records,
        worktrees,
        pane_ids,
        probe_timeout,
        worktree_keep_check,
    )
    .await
}

/// [`kept_worktree_preview`] with the keep probe passed in, so a test can
/// hand it a probe that never answers. A real `git status` cannot make the
/// deadline win deterministically: `tokio::time::timeout` polls the probe
/// before its timer, so a probe that has already finished when the timer fires
/// beats even a 1ns deadline (issue #1449).
async fn kept_worktree_preview_with(
    records: &[AgentRecord],
    worktrees: &WorktreeRegistry,
    pane_ids: &[String],
    probe_timeout: Duration,
    probe: impl AsyncFn(&Path, &Path) -> Result<TreeKeepCheck, String>,
) -> Option<KeptWorktree> {
    let mut seen: Vec<PathBuf> = Vec::new();
    for pane_id in pane_ids {
        let Some(record) = records
            .iter()
            .find(|r| r.pane_id_env.as_deref() == Some(pane_id.as_str()))
        else {
            continue;
        };
        let Some(worktree) = worktree_of_record(record) else {
            continue;
        };
        if seen.contains(&worktree) {
            continue;
        }
        seen.push(worktree.clone());
        let clone_dir = worktrees
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&worktree)
            .map(|entry| entry.clone_dir.clone());
        let Some(clone_dir) = clone_dir else {
            continue;
        };
        let mut nested_worktrees = Vec::new();
        let confirmed_dirty =
            match tokio::time::timeout(probe_timeout, probe(&worktree, &clone_dir)).await {
                Ok(Ok(TreeKeepCheck::Dirty)) => true,
                // Issue #2285: removing it would delete the worktrees inside it.
                Ok(Ok(TreeKeepCheck::HoldsWorktrees(nested))) => {
                    nested_worktrees = nested;
                    false
                }
                // Clean: this tree is about to be REMOVED, and saying so would be
                // the noise that makes the warning worth ignoring. Say nothing.
                Ok(Ok(TreeKeepCheck::Clean)) => continue,
                // A failed probe is what `remove_worktree` itself treats as a
                // reason to keep, so report the path — under wording that does not
                // claim more than was measured.
                Ok(Err(e)) => {
                    tracing::debug!(
                        worktree = %worktree.display(),
                        error = %e,
                        "close preview: could not check worktree status or the worktrees inside it"
                    );
                    false
                }
                // A blown deadline is not an answer either way: the removal path
                // runs the same probe with no deadline and may still find it clean.
                // Report conditionally rather than dropping the path.
                Err(_) => {
                    tracing::debug!(
                        worktree = %worktree.display(),
                        "close preview: worktree status probe timed out"
                    );
                    false
                }
            };
        return Some(KeptWorktree {
            path: worktree.to_string_lossy().into_owned(),
            confirmed_dirty,
            on_request: false,
            nested_worktrees,
        });
    }
    None
}

/// Remove a dispatched worktree from its clone (`git -C <clone> worktree remove
/// <worktree>`), PRESERVING the clone. Best-effort: a non-zero exit (already
/// removed, locked) or a spawn error is logged, not fatal — the tab is already
/// gone.
///
/// `policy` decides what happens when the worktree still holds uncommitted work
/// (see [`RemovalPolicy`]). Under [`RemovalPolicy::KeepIfDirty`] a dirty tree
/// (or a status probe that fails, so dirtiness is unknown) is left in place and
/// logged; under [`RemovalPolicy::Force`] the tree is removed regardless.
///
/// Issue #717: returns `Some` exactly when a tree was KEPT rather than removed,
/// so the caller can tell the user. This is the AUTHORITATIVE answer, and the
/// only one that is: it is measured after `close_agent` has reaped the agent, so
/// nothing is writing to the tree any more and the verdict cannot go stale. The
/// close dialog's [`kept_worktree_preview`] runs while the agent is still alive
/// and is therefore a prediction — a useful one, because it arrives while the
/// user can still cancel, but not a fact.
pub async fn remove_worktree(
    worktree_dir: &Path,
    clone_dir: &Path,
    policy: RemovalPolicy,
) -> Option<KeptWorktree> {
    remove_worktree_outcome(worktree_dir, clone_dir, policy)
        .await
        .kept(worktree_dir)
}

/// PRD #1589 D6: what [`remove_worktree_outcome`] did, with the three ways a
/// tree ends up kept told apart — [`KeptWorktree`] folds a failed status probe
/// and a failed removal into one `confirmed_dirty: false`, which is enough for
/// a warning and not for the `close` verb's report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeRemoval {
    /// Removed; the clone and the branch are kept.
    Removed,
    /// Kept: `git status --porcelain` reported uncommitted work.
    KeptDirty,
    /// Kept: the status probe or the worktree listing failed, so whether
    /// removing it would lose anything is unknown.
    KeptCouldNotCheck,
    /// Kept: `git worktree remove` failed.
    RemoveFailed,
    /// Issue #2285: kept because other worktrees of the repository lie inside
    /// it; their paths.
    KeptHoldsWorktrees(Vec<String>),
}

impl WorktreeRemoval {
    /// The issue #717 report of this outcome: `None` when the tree was
    /// removed.
    pub fn kept(&self, worktree_dir: &Path) -> Option<KeptWorktree> {
        let path = worktree_dir.to_string_lossy().into_owned();
        let (confirmed_dirty, nested_worktrees) = match self {
            WorktreeRemoval::Removed => return None,
            WorktreeRemoval::KeptDirty => (true, Vec::new()),
            WorktreeRemoval::KeptCouldNotCheck | WorktreeRemoval::RemoveFailed => {
                (false, Vec::new())
            }
            WorktreeRemoval::KeptHoldsWorktrees(nested) => (false, nested.clone()),
        };
        Some(KeptWorktree {
            path,
            confirmed_dirty,
            on_request: false,
            nested_worktrees,
        })
    }
}

/// [`remove_worktree`], answering with the typed [`WorktreeRemoval`]. The one
/// implementation: [`remove_worktree`] is this outcome mapped to its report.
pub async fn remove_worktree_outcome(
    worktree_dir: &Path,
    clone_dir: &Path,
    policy: RemovalPolicy,
) -> WorktreeRemoval {
    remove_worktree_outcome_guarded(worktree_dir, clone_dir, policy, || async {
        RemovalGuard::Proceed
    })
    .await
    .unwrap_or(WorktreeRemoval::RemoveFailed)
}

/// PRD #1790 stage 2: what the guard of [`remove_worktree_outcome_guarded`]
/// answers just before `git worktree remove`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalGuard {
    /// Remove it.
    Proceed,
    /// It is no longer the directory that was checked: remove nothing, and
    /// answer `None`.
    Changed,
    /// Keep it, and answer this (a nested worktree found by a check made
    /// again, say).
    Keep(WorktreeRemoval),
}

/// PRD #1790 stage 2: [`remove_worktree_outcome`], asking `guard` after the
/// keep check and immediately before `git worktree remove`, and removing
/// nothing when it does not answer [`RemovalGuard::Proceed`]: `None` for
/// [`RemovalGuard::Changed`], the answer it carries for
/// [`RemovalGuard::Keep`]. The reclaim of an interrupted item re-validates
/// there that the directory is still the worktree it checked. Nothing runs
/// between `guard` answering and the removal starting, but another process
/// can still change the directory in that gap, and `git worktree remove`
/// acts on the path, not on what `guard` looked at.
pub async fn remove_worktree_outcome_guarded<F, Fut>(
    worktree_dir: &Path,
    clone_dir: &Path,
    policy: RemovalPolicy,
    guard: F,
) -> Option<WorktreeRemoval>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = RemovalGuard>,
{
    remove_worktree_outcome_checked(
        worktree_dir,
        clone_dir,
        policy,
        || worktree_keep_check(worktree_dir, clone_dir),
        guard,
    )
    .await
}

/// PRD #1790 stage 2 (final review, auditor 3):
/// [`remove_worktree_outcome_guarded`] with the `KeepIfDirty` keep check
/// passed in, so a reclaim asks it through its own bounded runner instead of
/// [`worktree_keep_check`]'s. `keep_check` is asked only for `KeepIfDirty`.
pub async fn remove_worktree_outcome_checked<K, KFut, F, Fut>(
    worktree_dir: &Path,
    clone_dir: &Path,
    policy: RemovalPolicy,
    keep_check: K,
    guard: F,
) -> Option<WorktreeRemoval>
where
    K: FnOnce() -> KFut,
    KFut: std::future::Future<Output = Result<TreeKeepCheck, String>>,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = RemovalGuard>,
{
    let worktree = worktree_dir.to_string_lossy();
    // PRD #1589 (auditor S5): the path and git's error text are producer
    // values — a directory name may carry a newline or a terminal control — so
    // each is escaped and bounded before it reaches the log.
    let logged = |value: &str| {
        crate::config_validation::escape_field_for_log(
            value,
            crate::daemon_stop::MAX_LOGGED_PATH_CHARS,
        )
    };
    let shown_worktree = logged(&worktree);
    if policy == RemovalPolicy::KeepIfDirty {
        match keep_check().await {
            Ok(TreeKeepCheck::Dirty) => {
                tracing::warn!(
                    worktree = %shown_worktree,
                    "dispatch: worktree has uncommitted changes; leaving in place"
                );
                return Some(WorktreeRemoval::KeptDirty);
            }
            // Issue #2285: `git worktree remove` would delete these with the
            // directory, their uncommitted work included, and exit 0.
            Ok(TreeKeepCheck::HoldsWorktrees(nested)) => {
                tracing::warn!(
                    worktree = %shown_worktree,
                    nested = %logged(&nested.join(", ")),
                    "dispatch: other worktrees lie inside the worktree; leaving in place"
                );
                return Some(WorktreeRemoval::KeptHoldsWorktrees(nested));
            }
            Ok(TreeKeepCheck::Clean) => {}
            Err(e) => {
                tracing::warn!(
                    worktree = %shown_worktree,
                    error = %logged(&e.to_string()),
                    "dispatch: could not check worktree status or the worktrees inside it; leaving in place"
                );
                return Some(WorktreeRemoval::KeptCouldNotCheck);
            }
        }
    }

    match guard().await {
        RemovalGuard::Proceed => {}
        RemovalGuard::Changed => {
            tracing::warn!(
                worktree = %shown_worktree,
                "dispatch: the worktree changed before its removal; leaving in place"
            );
            return None;
        }
        RemovalGuard::Keep(kept) => {
            tracing::warn!(
                worktree = %shown_worktree,
                kept = ?kept,
                "dispatch: a check made again before the removal keeps the worktree; leaving in place"
            );
            return Some(kept);
        }
    }

    let clone = clone_dir.to_string_lossy();
    let mut args = vec!["-C", &clone, "worktree", "remove", &worktree];
    if policy == RemovalPolicy::Force {
        args.push("--force");
    }
    let res = run_git_status(&args).await;
    Some(match res {
        Ok(()) => {
            tracing::info!(
                worktree = %shown_worktree,
                "worktree: removed on tab close (clone preserved)"
            );
            WorktreeRemoval::Removed
        }
        // A FAILED removal leaves the directory on disk too, so the user is
        // told about it for the same reason a deliberate keep is: something
        // they may care about is still there. `confirmed_dirty` is false —
        // nothing measured it — which is also the wording that fits, since the
        // reason is a stuck `git worktree remove` rather than their edits.
        Err(e) => {
            tracing::warn!(
                worktree = %shown_worktree,
                error = %logged(&e.to_string()),
                "worktree: cleanup on close failed"
            );
            WorktreeRemoval::RemoveFailed
        }
    })
}

/// Outcome of [`create_worktree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeCreation {
    /// The worktree was created.
    Created,
    /// The worktree DIRECTORY is already there — a concurrent creation claimed it in
    /// the benign TOCTOU window described below. Callers surface this as a skip
    /// rather than a failure.
    AlreadyClaimed,
    /// The worktree directory is absent but the head BRANCH already exists.
    ///
    /// Distinct from [`Self::AlreadyClaimed`] because the two need different
    /// messages and have different fixes: "another dispatch is using this" (wait
    /// or pick another name) versus "a previous dispatch left this branch
    /// behind" (delete the branch, or pick another name). Collapsing them made
    /// a reused name report a worktree conflict that the user could see was not
    /// true — the directory is plainly gone — with no hint of the real cause.
    BranchExists,
}

/// Attempts (the first included) at `git worktree add` when it fails because a
/// concurrent add's administrative directory was only half written — issue #541.
/// Bounded on purpose: the window is microseconds wide in the wild, so a handful
/// of tries covers a genuine race by orders of magnitude, while a `commondir`
/// that is permanently unreadable still surfaces as an error instead of being
/// retried forever.
const WORKTREE_ADD_ATTEMPTS: u32 = 5;

/// Backoff before retry `attempt` (1-based): 100ms, 200ms, 400ms, 800ms — 1.5s
/// of cover in total, which is ~six orders of magnitude more than the two-syscall
/// window it exists for, and is also the entire latency a genuinely broken repo
/// pays before its error is reported.
fn worktree_add_backoff(attempt: u32) -> Duration {
    // Saturating and capped so the arithmetic stays total: at five attempts the
    // shift never exceeds 3, but raising [`WORKTREE_ADD_ATTEMPTS`] must not be
    // able to turn a backoff into an overflow panic.
    Duration::from_millis(100u64 << attempt.saturating_sub(1).min(10))
}

/// How long to wait for the per-repository worktree lock before giving up on
/// serialization and creating the worktree unserialized. A stuck holder must
/// slow a dispatch down, never wedge it forever.
const WORKTREE_LOCK_WAIT: Duration = Duration::from_secs(60);

/// Issue #541: does this `git worktree add` failure look like the reader side of
/// a concurrent add rather than a real problem?
///
/// `git worktree add` scans the repo's worktree list before creating its own
/// entry, reading every entry's `commondir`. An add that has created its entry
/// but not yet written that file makes the read come back short, and git turns
/// that into `fatal: failed to read '<…>/worktrees/<name>/commondir': Success` —
/// `strerror(errno)` for an errno nothing ever set, which is the tell that the
/// read did not actually fail.
///
/// Keyed on the FILE NAME, not on git's sentence: both the `die_errno` format
/// string and `strerror` are localized, so "failed to read" and "Success"
/// disappear under a non-English locale while `commondir` — a path component —
/// does not. Deliberately narrow all the same: it matches only failures naming
/// that one administrative file, and even those are retried a bounded number of
/// times.
fn is_worktree_scan_short_read(err: &str) -> bool {
    err.contains("commondir")
}

/// Path of the lock that serializes worktree creation for one repository.
///
/// Derived from `git rev-parse --git-common-dir` and placed inside it, because
/// that directory is exactly the contended resource — `worktrees/<name>` lives
/// there — and because `clone_dir` may itself be a linked worktree, whose `.git`
/// is a FILE and whose per-worktree admin dir is private. Asking git means every
/// spelling of one repository (the main checkout, any of its worktrees, a
/// relative path) maps onto a single lock file, which is what makes the
/// exclusion hold between separate deck PROCESSES and not merely between tasks
/// in one.
///
/// Returns `None` when the directory cannot be resolved (not a git repo) — the
/// add itself then fails with git's own message, which is the better error.
pub(crate) async fn worktree_lock_path(clone_dir: &Path) -> Option<PathBuf> {
    let common = run_git_capture(&[
        "-C",
        &clone_dir.to_string_lossy(),
        "rev-parse",
        "--git-common-dir",
    ])
    .await
    .ok()?;
    let common = common.trim();
    if common.is_empty() {
        return None;
    }
    // `--git-common-dir` answers relative to the repository (plain `.git` for an
    // ordinary checkout), and our cwd is the daemon's, not `clone_dir`'s — so a
    // relative answer has to be joined here. Resolved this way rather than with
    // `--path-format=absolute` so the derivation does not depend on git 2.31+.
    let common = Path::new(common);
    let path = if common.is_absolute() {
        common.to_path_buf()
    } else {
        clone_dir.join(common)
    };
    Some(path.join("dot-agent-deck-worktree.lock"))
}

/// Serialize `git worktree add` for one repository across processes (issue
/// #541), so this deck's own concurrent dispatches cannot observe each other's
/// half-created administrative directories.
///
/// Every failure mode degrades to "create the worktree anyway": an unresolvable
/// repo, an unwritable `.git`, or a holder that never lets go all return `None`,
/// which is precisely the pre-#541 behaviour that the bounded retry in
/// [`create_worktree`] already covers. A lock is worth having only while it
/// cannot itself become the reason a dispatch fails or hangs.
///
/// Serialization also does not make the retry redundant, and vice versa: this
/// only binds processes that take the lock, so an add started by the user or by
/// another tool still races us, and only the retry survives that.
///
/// The wait is [`crate::platform::lock::acquire_spawn_lock_within`]'s, so on
/// Unix a wait that runs out leaves no blocking `flock` behind in the
/// runtime's blocking pool. It samples the lock rather than queueing for it,
/// so steady short holders can outlast it; creation then goes on unserialized
/// as for any other timeout.
async fn acquire_worktree_lock(clone_dir: &Path) -> Option<crate::platform::lock::SpawnLock> {
    use crate::platform::lock::LockWaitError;
    let path = worktree_lock_path(clone_dir).await?;
    match crate::platform::lock::acquire_spawn_lock_within(&path, WORKTREE_LOCK_WAIT).await {
        Ok(guard) => Some(guard),
        Err(LockWaitError::Failed(e)) => {
            tracing::warn!(
                lock = %path.display(),
                error = %e,
                "could not take the per-repository worktree lock; creating the worktree \
                 unserialized (the bounded retry still covers a concurrent add)"
            );
            None
        }
        Err(LockWaitError::Busy) => {
            tracing::warn!(
                lock = %path.display(),
                waited_secs = WORKTREE_LOCK_WAIT.as_secs(),
                "timed out waiting for the per-repository worktree lock; creating the \
                 worktree unserialized rather than wedging the dispatch"
            );
            None
        }
    }
}

/// Why [`acquire_worktree_lock_within`] gave up without the lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorktreeLockUnavailable {
    /// It was not obtained before the wait ran out
    /// ([`crate::platform::lock::LockWaitError::Busy`]).
    Busy,
    /// It could not be taken for another reason: the lock's path could not
    /// be resolved, or its file could not be opened or locked.
    Failed,
}

/// PRD #1790 stage 2: the per-repository worktree lock of `clone_dir`
/// ([`worktree_lock_path`]), the one [`create_worktree`] takes, waiting at
/// most `wait` for it ([`crate::platform::lock::acquire_spawn_lock_within`],
/// which on Unix leaves nothing waiting for the lock once it gives up). Unlike
/// [`acquire_worktree_lock`], whose callers go on unserialized without it,
/// an `Err` here is for a caller that must not go on: the reclaim of an
/// interrupted item removes nothing without it, and says which of the two
/// reasons kept it.
pub(crate) async fn acquire_worktree_lock_within(
    clone_dir: &Path,
    wait: Duration,
) -> Result<crate::platform::lock::SpawnLock, WorktreeLockUnavailable> {
    use crate::platform::lock::LockWaitError;
    let Some(path) = worktree_lock_path(clone_dir).await else {
        tracing::warn!("the repository's worktree lock path could not be resolved");
        return Err(WorktreeLockUnavailable::Failed);
    };
    match crate::platform::lock::acquire_spawn_lock_within(&path, wait).await {
        Ok(guard) => Ok(guard),
        Err(LockWaitError::Failed(e)) => {
            tracing::warn!(lock = %path.display(), error = %e, "could not take the repository's worktree lock");
            Err(WorktreeLockUnavailable::Failed)
        }
        Err(LockWaitError::Busy) => {
            tracing::warn!(
                lock = %path.display(),
                waited_ms = wait.as_millis() as u64,
                "timed out waiting for the repository's worktree lock"
            );
            Err(WorktreeLockUnavailable::Busy)
        }
    }
}

/// Create the worktree `worktree_dir` on a new branch `branch`. Its parent
/// directory is created first so the add never trips on a missing dir.
///
/// `git worktree remove` PRESERVES the branch, so a unit whose tab was closed
/// leaves its branch behind. The branch is probed first, and one that already
/// exists is reported as [`WorktreeCreation::BranchExists`] so the caller can
/// refuse the dispatch and say WHY — the branch may hold committed work from a
/// previous dispatch of the same name, so it is never deleted implicitly.
///
/// TOCTOU: a concurrent creation can make the worktree dir in the window
/// before this `worktree add` runs — the add then fails on the now-present
/// path. Its presence after a failed add means a concurrent claim, not our
/// error: report [`WorktreeCreation::AlreadyClaimed`] instead of a hard
/// failure. A genuine add failure (bad ref, permissions, …) leaves the dir
/// absent and still propagates as `Err`.
///
/// Issue #541 — a SECOND, unrelated concurrency hazard, on a different name.
/// The one above is two dispatches racing for the same worktree; this one is any
/// two adds racing on the same *repository*, and it fails the loser even though
/// nothing about its dispatch is wrong. `git worktree add` scans the repo's
/// worktree list before creating its own entry and reads every entry's
/// `commondir`; a concurrent add that has created its entry but not yet written
/// that file makes the read come back short, and the loser dies with `fatal:
/// failed to read '…/worktrees/<name>/commondir': Success`. Two defences, and
/// each covers what the other cannot:
///
/// - [`acquire_worktree_lock`] serializes the adds this deck starts, per
///   repository and across processes, so the deck stops being its own worst
///   offender (three concurrent dispatches — `scheduler/dispatch/015` — is the
///   reported case).
/// - [`is_worktree_scan_short_read`] + [`WORKTREE_ADD_ATTEMPTS`] retry the one
///   transient signature a bounded number of times, which is the only thing that
///   can help against an add the deck did not start (the user's own, another
///   tool's) since those take no lock.
///
/// Neither defence swallows anything: a `commondir` that stays unreadable
/// exhausts the attempts and surfaces as `Err`.
///
/// Issue #425 — `creator`. This is the ONLY `git worktree add` in `src/`, so
/// it is also the only place that can claim a worktree as the deck's own at
/// the moment it comes into existence. On success it writes the ownership
/// marker `worktree_reclaim` later reads, recording `creator` so the claim
/// names the responsible dispatch rather than a bare "the deck". Written on
/// the `Created` arm only, and best-effort — see [`crate::worktree_owner`] for
/// why both of those are load-bearing.
///
/// Issue #791 — the same `Created` arm also WARMS the new worktree's project
/// environment, and being the only `git worktree add` in `src/` is again why
/// this is the place for it: every caller spawns only after awaiting this
/// function, so a warm-up finished before it returns is a warm-up finished
/// before any role starts. That ordering is the entire fix, and
/// [`warm_project_environment`] documents the race it closes and why every way
/// it can fail still returns `Created`.
pub async fn create_worktree(
    clone_dir: &Path,
    worktree_dir: &Path,
    branch: &str,
    creator: Creator,
) -> Result<WorktreeCreation, String> {
    create_worktree_from(clone_dir, worktree_dir, branch, creator, None).await
}

/// [`create_worktree`] with an explicit start-point for a branch it creates.
///
/// Issue #1643: with no start-point, `git worktree add -b` resolves the
/// checkout's `HEAD` itself, at the moment it runs. A caller that has already
/// read `HEAD` and reported it — `dispatch`'s `cut from <branch> at <sha>` —
/// then names one commit while git may cut the branch from another, if `HEAD`
/// moved in between. Passing the sha it read makes the reported base the
/// branch's base by construction.
///
/// `start_point` applies only when this call CREATES the branch (`-b`). A
/// branch that already exists is attached as it stands, and its own history is
/// its base; that covers a retry after a scan short-read, whose branch our own
/// earlier attempt created from the same start-point. `None` is exactly [`create_worktree`]. This stays the only
/// `git worktree add` in `src/`.
pub async fn create_worktree_from(
    clone_dir: &Path,
    worktree_dir: &Path,
    branch: &str,
    creator: Creator,
    start_point: Option<&str>,
) -> Result<WorktreeCreation, String> {
    let created =
        create_worktree_unwarmed(clone_dir, worktree_dir, branch, creator, start_point).await?;
    if created == WorktreeCreation::Created {
        // Issue #791: materialize this worktree's project environment ONCE,
        // HERE, before returning — so that by the time any caller spawns a
        // role into it, there is no cold `.devbox` left to race over. The
        // outcome is deliberately dropped: EVERY one of them, warmed or not,
        // still reports `Created`, because a worktree that exists has been
        // created whatever devbox did afterwards. See
        // [`warm_project_environment`] for why none of them is an error.
        warm_project_environment(worktree_dir).await;
    }
    Ok(created)
}

/// The creation half of [`create_worktree_from`], before its issue #791
/// warm-up.
async fn create_worktree_unwarmed(
    clone_dir: &Path,
    worktree_dir: &Path,
    branch: &str,
    creator: Creator,
    start_point: Option<&str>,
) -> Result<WorktreeCreation, String> {
    if let Some(parent) = worktree_dir.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create worktree parent {}: {e}", parent.display()))?;
    }
    // Issue #541: keep this deck's own concurrent creations off each other's
    // half-created entries. Held across the probe AND the add so the two are
    // atomic with respect to another dispatch of the same name, and DROPPED
    // EXPLICITLY on the `Created` arm below — see the comment there for why the
    // warm-up must not run under it.
    let repo_lock = acquire_worktree_lock(clone_dir).await;

    let clone = clone_dir.to_string_lossy();
    let wt = worktree_dir.to_string_lossy();
    let branch_ref = format!("refs/heads/{branch}");
    let mut attempt: u32 = 1;
    // Issue #692 / PR #1304: what a timed-out add may be cleaned up against.
    // What the FIRST attempt's branch probe found — later attempts can only see
    // a branch our own failed attempt made — and whether the worktree directory
    // was there before the attempt that ended the loop.
    let mut branch_existed_initially = None;
    let mut dir_existed_before_add;
    let add = loop {
        // Re-probed on every attempt, not hoisted out of the loop: a `git
        // worktree add` that dies on the scan has already CREATED its `-b`
        // branch (the branch survives the exit-128), so passing `-b` again would
        // fail with "a branch named … already exists" and turn a transient race
        // into a hard failure — and into a dispatch name the user has to
        // `git branch -D` by hand.
        let probe = probe_branch(&clone, &branch_ref).await;
        let branch_exists = probe == BranchProbe::Present;
        branch_existed_initially.get_or_insert(probe);
        // Only attempt 1 can report BranchExists. Reaching attempt 2 means the
        // branch was PROVEN absent moments ago, so anything there now was
        // created either by our own failed attempt or by a dispatch racing us —
        // never the "may hold committed work from an earlier dispatch" case this
        // guard exists for. (A branch a racing dispatch is really using fails the
        // attach with "already used by worktree at …", and its worktree dir is
        // then present, so the outcome is `AlreadyClaimed` below.)
        if branch_exists && attempt == 1 {
            // …but only when the worktree really IS gone, which is precisely what
            // the BranchExists message asserts ("its worktree is already gone",
            // `dispatch.rs`). A directory that is present is a live claim, and
            // saying otherwise sends the user to `git branch -D` for a worktree
            // they can see. Serializing creation made this reachable by design
            // rather than by luck: the loser of a same-name race now always
            // probes AFTER the winner created the branch, where before it might
            // have probed first and been classified (correctly) as
            // `AlreadyClaimed` by the post-add check below.
            if worktree_dir.exists() {
                return Ok(WorktreeCreation::AlreadyClaimed);
            }
            return Ok(WorktreeCreation::BranchExists);
        }
        dir_existed_before_add = worktree_dir.exists();
        let result = if branch_exists {
            run_git_status(&["-C", &clone, "worktree", "add", &wt, branch]).await
        } else {
            let mut args: Vec<&str> = vec!["-C", &clone, "worktree", "add", &wt, "-b", branch];
            args.extend(start_point);
            run_git_status(&args).await
        };
        match result {
            Err(e) if attempt < WORKTREE_ADD_ATTEMPTS && is_worktree_scan_short_read(&e) => {
                let backoff = worktree_add_backoff(attempt);
                tracing::warn!(
                    clone = %clone_dir.display(),
                    worktree = %worktree_dir.display(),
                    attempt,
                    backoff_ms = backoff.as_millis() as u64,
                    error = %e,
                    "git worktree add read another add's half-created administrative \
                     directory (issue #541); retrying after a backoff"
                );
                tokio::time::sleep(backoff).await;
                attempt += 1;
            }
            // Success, a non-transient failure, or the last attempt: the retry
            // is bounded, so a `commondir` that is genuinely unreadable (a
            // crashed add left an empty one behind) still surfaces as an error
            // rather than looping or being swallowed.
            other => break other,
        }
    };
    match add {
        Ok(()) => {
            // Issue #425: claim the worktree we just created, HERE, so no
            // window exists in which a deck-created worktree is
            // unrecognisable to `worktree list|reclaim`.
            //
            // Only on this arm. `AlreadyClaimed` below means the directory was
            // already on disk when our add ran, so somebody else created it —
            // marking it would be the deck asserting ownership of a directory
            // it did not create, which is the one failure the marker exists to
            // prevent on a path that deletes directories. (A concurrent
            // dispatch that really did create it writes its own marker from
            // its own `Created` arm, so nothing is lost.)
            //
            // Best-effort by construction: `write_marker_best_effort` warns
            // and returns rather than failing the creation. A missing marker
            // costs one `--yes` confirmation later, which is the fail-safe
            // direction; a failed dispatch is not.
            crate::worktree_owner::write_marker_best_effort(worktree_dir, branch, creator).await;
            // Release the per-repository ADD lock before warming. The lock
            // exists to serialize `git worktree add` against itself (#541); the
            // warm-up below is a subprocess that can sit for seconds and is
            // bounded in minutes, and holding a 60s-wait lock across it would
            // push a concurrent dispatch of ANOTHER worktree past
            // `WORKTREE_LOCK_WAIT` into the unserialized path — reintroducing
            // the hazard the lock is for, to protect two materializations that
            // do not touch each other's `.devbox` in the first place.
            drop(repo_lock);
            Ok(WorktreeCreation::Created)
        }
        // Issue #692: an add killed at `SUBPROCESS_TIMEOUT` gets no chance to
        // undo itself, so the directory it had started is on disk — and the
        // TOCTOU arm below would read that as somebody else's claim, leaving the
        // issue skipped on every later fire until someone removed it by hand
        // (raised by Greptile on PR #1304). It is ours to remove only when BOTH
        // hold: the directory was absent when this attempt started, and the
        // per-repository lock is held, which is what keeps another deck
        // dispatch from having created it in between. Without the lock the
        // directory is left alone and the timeout is reported as it stands.
        Err(e) if is_subprocess_timeout(&e) && repo_lock.is_some() && !dir_existed_before_add => {
            // Only a DEFINITE absence licenses deleting the branch: a probe that
            // could not answer (it timed out, or git would not run) proves
            // nothing, and the branch may hold committed work (Qodo, PR #1304).
            let created_branch =
                (branch_existed_initially == Some(BranchProbe::Absent)).then_some(branch);
            discard_timed_out_worktree(clone_dir, worktree_dir, created_branch).await;
            Err(e)
        }
        // Concurrent claim (TOCTOU): the dir is present now though we arrived
        // believing it absent — treat as already-claimed. A real failure leaves
        // the dir absent and surfaces as the original error.
        Err(e) => {
            if worktree_dir.exists() {
                Ok(WorktreeCreation::AlreadyClaimed)
            } else {
                Err(e)
            }
        }
    }
}

/// What `git rev-parse --verify --quiet <ref>` said about a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BranchProbe {
    /// Exit 0: the ref resolves.
    Present,
    /// Exit 1, which is how `--verify --quiet` reports a ref that does not
    /// exist.
    Absent,
    /// Anything else — a timeout, a `git` that would not start, another exit
    /// status. Treated as absent for choosing `-b`, exactly as the old
    /// `is_ok()` probe did, but never as proof that a branch may be deleted.
    Unknown,
}

/// Probe `branch_ref` in `clone`, telling "absent" apart from "could not tell"
/// (Qodo, PR #1304) — the difference decides whether a timed-out add's cleanup
/// may delete the branch.
async fn probe_branch(clone: &str, branch_ref: &str) -> BranchProbe {
    let args = ["-C", clone, "rev-parse", "--verify", "--quiet", branch_ref];
    match output_within(
        crate::git_env::git_async(),
        crate::git_env::GIT,
        &args,
        SUBPROCESS_TIMEOUT,
    )
    .await
    {
        Ok(out) if out.status.success() => BranchProbe::Present,
        Ok(out) if out.status.code() == Some(1) => BranchProbe::Absent,
        _ => BranchProbe::Unknown,
    }
}

/// Undo what a `git worktree add` killed at [`SUBPROCESS_TIMEOUT`] left behind
/// (issue #692): its half-checked-out directory, its administrative entry, and —
/// when `created_branch` names one — the branch its `-b` created.
///
/// Only [`create_worktree`] calls this, and only once it has established the
/// worktree is its own (see the arm that calls it). Every step is best-effort
/// and logged: the caller is already returning the timeout as the dispatch's
/// error, and a cleanup that fails leaves exactly the state that would have
/// existed without it. `--force` twice, because a killed add leaves its entry
/// `locked` ("initializing") and a single `--force` refuses a locked worktree.
/// The branch is deleted only when it did not exist before the first attempt,
/// so a reused branch that may hold committed work is never touched — and `git
/// branch -D` itself refuses a branch another worktree has checked out.
async fn discard_timed_out_worktree(
    clone_dir: &Path,
    worktree_dir: &Path,
    created_branch: Option<&str>,
) {
    let clone = clone_dir.to_string_lossy();
    let wt = worktree_dir.to_string_lossy();
    if let Err(e) = run_git_status(&[
        "-C", &clone, "worktree", "remove", "--force", "--force", &wt,
    ])
    .await
    {
        tracing::debug!(
            worktree = %worktree_dir.display(),
            error = %e,
            "worktree: git could not remove the timed-out worktree; removing its directory"
        );
    }
    // `tokio::fs` so walking a large partial checkout does not hold an async
    // worker (Qodo, PR #1304).
    match tokio::fs::remove_dir_all(worktree_dir).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(
            worktree = %worktree_dir.display(),
            error = %e,
            "worktree: could not remove the timed-out worktree's directory"
        ),
    }
    if let Err(e) = run_git_status(&["-C", &clone, "worktree", "prune"]).await {
        tracing::warn!(error = %e, "worktree: git worktree prune after a timed-out add failed");
    }
    if let Some(branch) = created_branch
        && let Err(e) = run_git_status(&["-C", &clone, "branch", "-D", branch]).await
    {
        tracing::warn!(
            branch,
            error = %e,
            "worktree: could not delete the branch a timed-out add created"
        );
    }
}

// ---------------------------------------------------------------------------
// Issue #791 — warming a freshly created worktree's project environment
// ---------------------------------------------------------------------------

/// The file whose presence means "this worktree has a devbox environment".
/// Absent, there is nothing to materialize and no reason to spawn anything.
const DEVBOX_MANIFEST: &str = "devbox.json";

/// How long [`warm_project_environment`] waits for `devbox` before giving up on
/// the warm-up and letting the roles proceed.
///
/// **A deadlock guard, not a latency budget**, and the distinction is what sets
/// the value. Waiting here is very nearly free in the case that matters: while
/// devbox materializes, every role that launches through `devbox run` would be
/// blocked on exactly the same work anyway, so the wait is moved rather than
/// added — and moved somewhere serial, which is the entire point. Expiring
/// early is NOT free, because it is the one path that puts a role back in the
/// race (see [`warm_project_environment`]). So the bound is only worth setting
/// low enough to rescue a dispatch from a `devbox` that will never return at
/// all, which is pathological rather than merely slow.
///
/// Ten minutes, then, rather than the two this shipped with in review: a cold
/// `.devbox` for this repository's 22-package manifest took **5.2s** against an
/// already-populated nix store (measured 2026-09-04), but a first-ever closure
/// fetch is a download whose length nothing here has measured, and two minutes
/// was a guess dressed as a budget. Ten is not measured either — no honest
/// number is available for "slow link, cold store" — it is simply far enough
/// out that expiry means *stuck*.
const DEVBOX_WARMUP_TIMEOUT: Duration = Duration::from_secs(600);

/// What [`warm_project_environment`] did. Every arm returns normally: a
/// warm-up that cannot run is a missed optimisation, never a failed dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DevboxWarmup {
    /// No `devbox.json` in the new worktree, so there is nothing to
    /// materialize and NO process was started.
    NoManifest,
    /// `devbox run -- true` completed successfully; `.devbox` is warm.
    Warmed,
    /// `devbox` could not be executed at all — not on `PATH`, not executable.
    Unavailable(String),
    /// `devbox` ran and exited non-zero.
    Failed(String),
    /// `devbox` was still running when [`DEVBOX_WARMUP_TIMEOUT`] expired. It is
    /// left running — see [`warm_project_environment`] for why that takes a
    /// detached task rather than simply dropping the future.
    TimedOut,
}

/// Issue #791: materialize a freshly created worktree's `.devbox` ONCE and
/// SERIALLY, before its caller spawns anything into it.
///
/// **What this fixes.** devbox's per-project `.devbox` materialization is not
/// safe against concurrent invocations of itself. Six roles of an orchestration
/// starting together in a fresh worktree are six concurrent first invocations,
/// and the loser dies at launch — reported as
/// `remove …/virtenv/bin/setup-corepack.mjs: no such file or directory` or its
/// complementary `symlink …: file exists`, or, with the nodejs plugin disabled,
/// as `compact json for hashing: unexpected end of JSON input` from a
/// half-written state file. The failure is SILENT unless you count roles: the
/// deck reports the orchestration as started and it simply runs with five roles
/// instead of six, twice observed taking `agent-orchestrator` and so leaving
/// workers with nobody to delegate to. Only the FIRST materialization is
/// exposed; once `.devbox` is warm every later invocation succeeds, which is
/// why the main checkout never fails and why a failed orchestration succeeds on
/// restart.
///
/// So one invocation, awaited to completion, is the whole mechanism: after it
/// there is no first-materialization window left for a role to lose.
///
/// **Why it never fails a dispatch.** Every reachable outcome returns normally
/// and the caller goes on to spawn. A repository with no `devbox.json`, a
/// machine with no `devbox`, a `devbox` that exits non-zero for a reason of its
/// own (an `init_hook` that needs a credential this host lacks) — none of those
/// is a reason to refuse a dispatch that would otherwise have worked. They cost
/// the optimisation, and the roles then race exactly as they did before this
/// existed. Failing closed here would convert a devbox problem into a dispatch
/// problem for every user who has no devbox at all.
///
/// **The timeout path is the one that is honestly worse than doing nothing, and
/// it is bounded rather than removed.** If [`DEVBOX_WARMUP_TIMEOUT`] expires the
/// roles start while devbox is still materializing — the original race, now with
/// this warm-up as one more contender in it. Raised by Greptile on PR #881 and
/// accepted as real. The two alternatives are worse: waiting forever wedges the
/// dispatch, and killing the child abandons a half-written `.devbox`, which is
/// the `compact json for hashing: unexpected end of JSON input` failure by
/// construction. So the bound is set where expiry means *stuck* rather than
/// *slow* (see [`DEVBOX_WARMUP_TIMEOUT`]), and what is left is a narrow,
/// documented residual instead of a claim that there is none.
///
/// **Leaving the child running takes a detached task, not merely leaving
/// `kill_on_drop` off.** This code first claimed the child survived on the
/// strength of that default, and it was FALSE — measured 2026-09-04: dropping a
/// timed-out `Command::output()` future closes our ends of the child's stdout
/// and stderr pipes, and devbox (a Go program) dies on `SIGPIPE` at its next
/// write. A stand-in that logged progress and then wrote a marker never wrote
/// it. So the run is `tokio::spawn`ed and the timeout is applied to the
/// `JoinHandle`: dropping a handle DETACHES its task, so the pipes stay drained
/// and the child finishes. `warm_up_leaves_a_slow_devbox_running_rather_than_
/// killing_it` is the regression test, and it fails against the dropped-future
/// version.
async fn warm_project_environment(worktree_dir: &Path) -> DevboxWarmup {
    warm_project_environment_with(worktree_dir, &devbox_program(), DEVBOX_WARMUP_TIMEOUT).await
}

/// The program the warm-up runs. `devbox`, resolved from `PATH` exactly as the
/// `git` / `gh` calls in this module are.
///
/// The `cfg(test)` override exists for one assertion — that `create_worktree`
/// really does await the warm-up before reporting `Created` — which cannot be
/// made against the real `devbox` without materializing a nix environment
/// inside a unit test. Production has no override and no way to reach one.
fn devbox_program() -> String {
    #[cfg(test)]
    {
        if let Some(p) = tests::devbox_program_override() {
            return p;
        }
    }
    "devbox".to_string()
}

/// The body of [`warm_project_environment`], with the program and the bound
/// passed in so the degradation paths can be driven without a real `devbox`.
async fn warm_project_environment_with(
    worktree_dir: &Path,
    program: &str,
    bound: Duration,
) -> DevboxWarmup {
    // Probed BEFORE anything is spawned: the great majority of repositories
    // have no devbox environment at all, and they must pay nothing — not a
    // failed `exec`, not a `PATH` walk — for a fix that is not about them.
    //
    // The MANIFEST is the gate, deliberately, rather than "do this dispatch's
    // commands actually invoke devbox?". Greptile asked for the narrower test on
    // PR #881 and it is the right instinct with the wrong trade here, for two
    // reasons. The command set is not knowable at this point: `dispatch_one_issue`
    // passes `resolved_target: None` precisely because the shape is derived later
    // from the worktree's own config, and a single agent's command comes from the
    // DECK's `default_command`, which this module never sees. So the narrower
    // test would have to guess — and its failure direction is to skip the warm-up
    // for a dispatch that needed it, which is the silent dropped role this whole
    // change exists to stop, arrived at by a subtler route. The cost it would
    // save, meanwhile, is mostly not a cost: a repository that ships a
    // `devbox.json` materializes it on first use by SOMEBODY, so warming here
    // usually moves that work rather than adding it. It is genuinely wasted only
    // for a worktree in which nothing ever enters the devbox environment, and
    // there it is one `devbox run -- true` — 5.2s against a populated store.
    if !worktree_dir.join(DEVBOX_MANIFEST).is_file() {
        return DevboxWarmup::NoManifest;
    }

    let started = std::time::Instant::now();
    // Owned, because the run has to outlive this call: see the doc comment on
    // why the bound is applied to a DETACHED task rather than to the future.
    let program = program.to_string();
    let dir = worktree_dir.to_path_buf();
    let run = tokio::spawn(async move {
        use crate::platform::helper::HelperCommand as _;
        tokio::process::Command::new(&program)
            .args(["run", "--", "true"])
            .current_dir(&dir)
            .as_helper()
            .output()
            .await
    });

    match tokio::time::timeout(bound, run).await {
        Ok(Ok(Ok(out))) if out.status.success() => {
            tracing::debug!(
                worktree = %worktree_dir.display(),
                elapsed_ms = started.elapsed().as_millis() as u64,
                "warmed the worktree's devbox environment before spawning (issue #791)"
            );
            DevboxWarmup::Warmed
        }
        Ok(Ok(Ok(out))) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            tracing::warn!(
                worktree = %worktree_dir.display(),
                status = %out.status,
                stderr = %stderr,
                "devbox warm-up failed; spawning anyway, so concurrent roles may \
                 race the first materialization (issue #791)"
            );
            DevboxWarmup::Failed(stderr)
        }
        Ok(Ok(Err(e))) => {
            tracing::debug!(
                worktree = %worktree_dir.display(),
                error = %e,
                "no usable `devbox` for the warm-up; spawning without one (issue #791)"
            );
            DevboxWarmup::Unavailable(e.to_string())
        }
        // The task itself panicked or was cancelled. Nothing here can panic, so
        // this is unreachable in practice — reported as unavailable rather than
        // unwrapped, because a panic in a warm-up must not take a dispatch down.
        Ok(Err(join)) => {
            tracing::warn!(
                worktree = %worktree_dir.display(),
                error = %join,
                "the devbox warm-up task did not run to completion; spawning anyway \
                 (issue #791)"
            );
            DevboxWarmup::Unavailable(join.to_string())
        }
        Err(_) => {
            tracing::warn!(
                worktree = %worktree_dir.display(),
                waited_secs = bound.as_secs(),
                "devbox warm-up did not finish within its bound; it is left running \
                 and the roles now start alongside it, so they can still race the \
                 first materialization (issue #791)"
            );
            DevboxWarmup::TimedOut
        }
    }
}

/// Run a subprocess that must exit zero; on failure return a message carrying
/// the program, args, exit status, and any stderr.
///
/// NOT for `git` — use [`run_git_status`], which neutralizes the ambient git
/// location environment. `xtask/linkage-check`'s rule 13 fails the build on a
/// `git` program literal in this module's production half, so that is enforced
/// rather than asked for.
pub async fn run_status(program: &str, args: &[&str]) -> Result<(), String> {
    let mut command = tokio::process::Command::new(program);
    crate::platform::helper::HelperCommand::as_helper(&mut command);
    status_of(command, program, args).await
}

/// [`run_status`] for `git`, built by [`crate::git_env::git_async`] so an
/// ambient `GIT_DIR` cannot redirect it away from the `-C <dir>` in its argv
/// (issue #1181).
pub(crate) async fn run_git_status(args: &[&str]) -> Result<(), String> {
    status_of(crate::git_env::git_async(), crate::git_env::GIT, args).await
}

/// How long one `gh` / `git` subprocess in the dispatch path may run before it
/// is killed and reported as failed (issue #692).
///
/// **A deadlock guard, not a latency budget** — the same reasoning, and the same
/// value, as [`DEVBOX_WARMUP_TIMEOUT`]. Before this bound the calls awaited
/// `.output()` with nothing around it, so one hung `gh` wedged the fire for the
/// rest of the daemon's life while it held the scheduler's `running` flag, and
/// every later fire of that task was reported as skipped. Expiring early is not
/// free either: it fails a dispatch that would have worked. The longest
/// legitimate call here is `gh repo clone` of a large repository, and nothing
/// has measured how long that takes over a slow link, so the value is set far
/// enough out that expiry means *stuck* rather than *slow*. The small API calls
/// (`gh issue list`, `gh pr list`) and the local `git` probes normally return
/// in well under a second, so for them reaching the bound means something was
/// already wrong.
const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(600);

/// The shared body of [`run_status`] and [`run_git_status`] — one
/// implementation, two ways of constructing the command, so the neutralized
/// variant cannot drift from the error text or the exit handling.
async fn status_of(
    cmd: tokio::process::Command,
    program: &str,
    args: &[&str],
) -> Result<(), String> {
    status_within(cmd, program, args, SUBPROCESS_TIMEOUT).await
}

/// [`status_of`] with the bound passed in, so the timeout path can be driven
/// by a unit test without a ten-minute wait.
async fn status_within(
    cmd: tokio::process::Command,
    program: &str,
    args: &[&str],
    bound: Duration,
) -> Result<(), String> {
    let output = output_within(cmd, program, args, bound).await?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(format!(
        "`{program} {}` failed ({}): {}",
        args.join(" "),
        output.status,
        stderr.trim()
    ))
}

/// The prefix every [`output_within`] timeout error starts with, so a caller
/// that has to undo what a killed command left half-done can recognise one —
/// see [`is_subprocess_timeout`].
const SUBPROCESS_TIMEOUT_MARKER: &str = "timed out: ";

/// Whether `err` is the error [`output_within`] returns when it killed a
/// command at its bound, as opposed to the command failing on its own.
fn is_subprocess_timeout(err: &str) -> bool {
    err.starts_with(SUBPROCESS_TIMEOUT_MARKER)
}

/// Run `cmd` with `args` to completion, or kill it once `bound` has elapsed
/// (issue #692).
///
/// **Killed rather than left running**, which is the opposite of the choice
/// [`warm_project_environment_with`] makes, for a reason specific to these
/// calls. A timed-out fire releases the per-repository worktree lock and the
/// scheduler's `running` flag, and the next fire then starts the same `gh repo
/// clone` / `git fetch` / `git worktree add` again — so a survivor would be
/// racing its own replacement over the same directory.
///
/// **On Unix the whole process group is killed, and the direct child is reaped
/// before this returns.** Killing only the direct child is not enough: `gh repo
/// clone` runs `git clone` as a child of its own, and with its stderr not a
/// terminal that `git` prints no progress, so it would not even die of the
/// closed pipe — it would go on writing the clone directory the next fire is
/// about to use. So the command gets a process group of its own
/// (`process_group(0)`), and the timeout `SIGKILL`s that group. The group
/// outlives its leader while any member remains, so the signal reaches the
/// grandchildren even though the leader is gone first. A descendant that moved
/// itself to another group or session escapes it; nothing `gh` or `git` runs in
/// this path is known to. A group of its own also means a terminal's `^C` would
/// not reach the command — which costs nothing here, because every production
/// caller runs inside the daemon, which is detached from any terminal. Windows
/// has no process-group kill in this code, so there the direct child alone is
/// killed.
///
/// **The direct child is not reaped until both pipes have been drained.** The
/// run reads stdout and stderr to end-of-file first, and only then waits for
/// the child. So whenever the group is signalled — on a timeout, on an
/// overflow, or because the caller dropped the run part-way — the child is
/// still unreaped, a zombie at worst, and its pid, which is the group's id,
/// cannot have been reissued: the signal reaches this command's group and no
/// other, including when the child exited early and a backgrounded descendant
/// still holds a pipe open. Waiting alongside the drains instead would let the
/// child be reaped first, leaving either a stale id to signal or no id at all
/// and the descendant running.
///
/// The `.output()`-equivalent defaults are set explicitly because `spawn` does
/// not imply them: stdin is `/dev/null`, so nothing can block reading it, and
/// both output streams are captured. The whole run — the two pipes draining
/// and then the exit — sits under the bound, so a descendant that keeps a pipe
/// open after the child exits cannot stretch the wait past it either.
async fn output_within(
    cmd: tokio::process::Command,
    program: &str,
    args: &[&str],
    bound: Duration,
) -> Result<std::process::Output, String> {
    output_within_capped(cmd, program, args, bound, OutputCaps::UNBOUNDED).await
}

/// The prefix of the error [`output_within_capped`] returns when it killed a
/// command for printing more than its stdout cap — see
/// [`is_subprocess_overflow`].
const SUBPROCESS_OVERFLOW_MARKER: &str = "output too large: ";

/// Whether `err` is the error [`output_within_capped`] returns when it killed
/// a command for printing more than its stdout cap.
pub(crate) fn is_subprocess_overflow(err: &str) -> bool {
    err.starts_with(SUBPROCESS_OVERFLOW_MARKER)
}

/// How much of each output stream [`output_within_capped`] keeps. `None` keeps
/// all of it.
#[derive(Clone, Copy)]
struct OutputCaps {
    /// Past this many bytes of stdout the command is killed and reported with
    /// [`SUBPROCESS_OVERFLOW_MARKER`]: stdout is the result, so a truncated
    /// capture must never pass for the whole of it.
    stdout: Option<usize>,
    /// Past this many bytes of stderr the rest is read and discarded, and the
    /// capture ends with a note of how many bytes were dropped. Stderr is only
    /// ever a diagnostic, and a command that is merely chatty there (`gh` with
    /// `GH_DEBUG` set) still succeeds.
    stderr: Option<usize>,
}

impl OutputCaps {
    /// Keep everything — what [`output_within`]'s callers get.
    const UNBOUNDED: Self = Self {
        stdout: None,
        stderr: None,
    };
}

/// The process group of a spawned command, `SIGKILL`ed when this is dropped
/// unless [`GroupKill::disarm`] ran first — see [`output_within`] for why the
/// id stays the command's own while this is armed. A no-op off Unix.
struct GroupKill(Option<u32>);

impl GroupKill {
    fn kill(&self) {
        let Some(pid) = self.0 else {
            return;
        };
        #[cfg(all(test, unix))]
        group_kill_probe::record(pid);
        #[cfg(unix)]
        // SAFETY: kill(2) with a negative pid signals the process group
        // `process_group(0)` created, whose id is the child's pid. SIGKILL has
        // no failure mode beyond ESRCH/EPERM, both ignored: ESRCH means
        // everything in it has already exited. Every holder of an armed guard
        // keeps the child unreaped, so the id cannot name anybody else's group.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
        #[cfg(not(unix))]
        let _ = pid;
    }

    /// The child has been reaped, so its id is no longer this command's.
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for GroupKill {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Test-only record, per thread, of whether each [`GroupKill::kill`] found the
/// leader still unreaped. A killed descendant cannot show that: a group
/// outlives its reaped leader while any member is left, so a signal sent after
/// the reap still reaches the descendant.
#[cfg(all(test, unix))]
mod group_kill_probe {
    use std::cell::RefCell;

    thread_local! {
        static SIGNALS: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn record(pid: u32) {
        let unreaped = loop {
            // SAFETY: an all-zero `siginfo_t` is a valid out-parameter, and
            // `WNOWAIT` leaves the child waitable, so this reaps nothing. It
            // returns 0 for a child that is running or a zombie, and fails
            // with ECHILD once the child has been reaped.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    libc::id_t::from(pid),
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if rc == 0 {
                break true;
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                break false;
            }
        };
        SIGNALS.with(|signals| signals.borrow_mut().push(unreaped));
    }

    /// The signals recorded on this thread since the last call.
    pub(super) fn take() -> Vec<bool> {
        SIGNALS.with(|signals| std::mem::take(&mut *signals.borrow_mut()))
    }
}

/// [`output_within`] with caps on the bytes captured from each stream (see
/// [`OutputCaps`]). A command that prints more stdout than its cap is killed
/// and reaped the way a timed-out one is.
async fn output_within_capped(
    mut cmd: tokio::process::Command,
    program: &str,
    args: &[&str],
    bound: Duration,
    caps: OutputCaps,
) -> Result<std::process::Output, String> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to run `{program}`: {e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // Declared after `child`, so it is dropped first: a run dropped part-way
    // signals the group before dropping `child` can reap the leader.
    let mut group = GroupKill(child.id());

    async fn drain(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> Vec<u8> {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buf).await;
        }
        buf
    }

    /// The stdout cap was exceeded.
    struct Overflow;

    /// [`drain`], reading at most one byte past `cap` so an overflow is
    /// detected without buffering the rest of the stream.
    async fn drain_capped(
        pipe: Option<impl tokio::io::AsyncRead + Unpin>,
        cap: Option<usize>,
    ) -> Result<Vec<u8>, Overflow> {
        let Some(cap) = cap else {
            return Ok(drain(pipe).await);
        };
        let mut buf = Vec::new();
        if let Some(pipe) = pipe {
            let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
            let _ = pipe.take(limit).read_to_end(&mut buf).await;
        }
        if buf.len() > cap {
            return Err(Overflow);
        }
        Ok(buf)
    }

    /// [`drain`], keeping the first `cap` bytes and reading the rest to
    /// end-of-file into nothing, so the command never blocks on a full pipe.
    async fn drain_prefix(
        pipe: Option<impl tokio::io::AsyncRead + Unpin>,
        cap: Option<usize>,
    ) -> Vec<u8> {
        let Some(cap) = cap else {
            return drain(pipe).await;
        };
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let limit = u64::try_from(cap).unwrap_or(u64::MAX);
            let _ = (&mut pipe).take(limit).read_to_end(&mut buf).await;
            let discarded = tokio::io::copy(&mut pipe, &mut tokio::io::sink())
                .await
                .unwrap_or(0);
            if discarded > 0 {
                buf.extend_from_slice(format!(" [{discarded} more bytes discarded]").as_bytes());
            }
        }
        buf
    }

    let outcome = tokio::time::timeout(bound, async {
        let stderr = async { Ok(drain_prefix(stderr, caps.stderr).await) };
        let (stdout, stderr) = tokio::try_join!(drain_capped(stdout, caps.stdout), stderr)?;
        // Only now that both pipes are at end-of-file — see `output_within`.
        Ok::<_, Overflow>((child.wait().await, stdout, stderr))
    })
    .await;
    let reason = match outcome {
        Ok(Ok((status, stdout, stderr))) => {
            // `id()` turns `None` once `wait` has reaped the child. A `wait`
            // that failed may not have, and then the guard still kills the
            // group as this returns.
            if child.id().is_none() {
                group.disarm();
            }
            return Ok(std::process::Output {
                status: status.map_err(|e| format!("failed to run `{program}`: {e}"))?,
                stdout,
                stderr,
            });
        }
        Ok(Err(Overflow)) => format!(
            "{SUBPROCESS_OVERFLOW_MARKER}`{program} {}` printed more than {} bytes and was killed",
            args.join(" "),
            caps.stdout.unwrap_or_default()
        ),
        Err(_) => format!(
            "{SUBPROCESS_TIMEOUT_MARKER}`{program} {}` did not finish within {}s and was \
             killed; it is treated as failed so the task's later fires are not blocked \
             behind it",
            args.join(" "),
            bound.as_secs_f64()
        ),
    };
    // Unreaped on both arms: an overflow is found before `wait` starts, and a
    // timeout cancels a `wait` that had not returned.
    group.kill();
    let _ = child.start_kill();
    let _ = child.wait().await;
    if child.id().is_none() {
        group.disarm();
    }
    Err(reason)
}

/// Run `git` with `args`, which must exit zero, and return its captured stdout.
/// The fixed-shape probes (`remote get-url
/// origin`, `rev-parse --short HEAD`) build their argv inline, and the command
/// comes from [`crate::git_env::git_async`] so the `-C <dir>` in that argv is
/// what decides the repository (issue #1181).
pub(crate) async fn run_git_capture(args: &[&str]) -> Result<String, String> {
    capture_of(crate::git_env::git_async(), crate::git_env::GIT, args).await
}

/// PRD #1790 stage 2: `cmd` (`program` with `args`) under `bound`, keeping at
/// most `stdout_cap` bytes of stdout (past that it is killed and reported as
/// too large) and `stderr_cap` of stderr ([`output_within_capped`]). On a
/// timeout or an overflow its process group is killed and the child reaped
/// before this returns, so a caller holding a concurrency permit across the
/// call holds it until the child is gone. A non-zero exit is `Ok`: the caller
/// reads `status`.
pub(crate) async fn output_bounded(
    cmd: tokio::process::Command,
    program: &str,
    args: &[&str],
    bound: Duration,
    stdout_cap: usize,
    stderr_cap: usize,
) -> Result<std::process::Output, String> {
    output_within_capped(
        cmd,
        program,
        args,
        bound,
        OutputCaps {
            stdout: Some(stdout_cap),
            stderr: Some(stderr_cap),
        },
    )
    .await
}

/// The shared body of [`run_capture_args`] and [`run_git_capture`] — see
/// [`status_of`] for why it is shared.
async fn capture_of(
    cmd: tokio::process::Command,
    program: &str,
    args: &[&str],
) -> Result<String, String> {
    capture_within(cmd, program, args, SUBPROCESS_TIMEOUT).await
}

/// [`capture_of`] with the bound passed in — see [`status_within`].
async fn capture_within(
    cmd: tokio::process::Command,
    program: &str,
    args: &[&str],
    bound: Duration,
) -> Result<String, String> {
    let output = output_within(cmd, program, args, bound).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "`{program} {}` failed ({}): {}",
            args.join(" "),
            output.status,
            stderr.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scenario: PRD #1589 (auditor S5) — the worktree cleanup a close awaits
    /// is pointed at a directory whose name carries a newline, a CR, an ESC and
    /// a bidi override and runs far past any real path. The status check fails
    /// (nothing is there), and its warning names the path escaped, on one line,
    /// bounded — never with the raw controls that would forge a log line.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn the_worktree_cleanup_log_escapes_and_bounds_the_path() {
        #[derive(Clone, Default)]
        struct CapturedLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for CapturedLog {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLog {
            type Writer = CapturedLog;
            fn make_writer(&'a self) -> Self::Writer {
                self.clone()
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let hostile = dir
            .path()
            .join(String::from("wt\nWARN forged line\r\u{1b}[2J\u{202e}") + &"x".repeat(2000));
        let captured = CapturedLog::default();
        let guard = crate::test_isolation::capture_tracing_on_this_thread(
            tracing_subscriber::fmt()
                .with_writer(captured.clone())
                .with_max_level(tracing_subscriber::filter::LevelFilter::TRACE)
                .with_ansi(false)
                .finish(),
        );
        let outcome =
            remove_worktree_outcome(&hostile, dir.path(), RemovalPolicy::KeepIfDirty).await;
        drop(guard);
        assert_eq!(outcome, WorktreeRemoval::KeptCouldNotCheck);
        let logged = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
        assert!(
            logged.contains("could not check worktree status"),
            "the warning must be logged: {logged:?}"
        );
        assert_eq!(logged.trim_end().lines().count(), 1, "{logged:?}");
        for raw in ['\r', '\u{1b}', '\u{202e}'] {
            assert!(!logged.contains(raw), "{raw:?} reached the log: {logged:?}");
        }
        assert!(logged.contains("wt\\nWARN"), "{logged:?}");
        assert!(
            logged.chars().count() < 1800,
            "each value is bounded: {} chars",
            logged.chars().count()
        );
    }

    /// Issue #692: a subprocess that outlives its bound is reported as a
    /// failure naming the command and the bound, and the call returns promptly
    /// instead of waiting for the child.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_subprocess_that_outlives_its_bound_fails_with_a_clear_error() {
        let bound = Duration::from_millis(200);
        let started = std::time::Instant::now();
        let err = status_within(
            tokio::process::Command::new("sleep"),
            "sleep",
            &["30"],
            bound,
        )
        .await
        .expect_err("a 30s sleep must not pass a 200ms bound");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the bound must end the wait, took {:?}",
            started.elapsed()
        );
        assert!(
            err.contains("`sleep 30` did not finish within 0.2s and was killed"),
            "the error must name the command and the bound: {err}"
        );

        let err = capture_within(
            tokio::process::Command::new("sleep"),
            "sleep",
            &["30"],
            bound,
        )
        .await
        .expect_err("the capturing variant must be bounded too");
        assert!(err.contains("did not finish within"), "{err}");
    }

    /// Scenario: PRD #421 amendment item 10 — a command capped at 1000 bytes of
    /// stdout prints far more and keeps running; it is killed promptly and
    /// reported as an overflow, never returned as a truncated capture. Output
    /// at the cap itself is returned whole.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_subprocess_past_its_stdout_cap_is_killed_and_reported() {
        let started = std::time::Instant::now();
        let err = output_within_capped(
            tokio::process::Command::new("sh"),
            "sh",
            &["-c", "head -c 5000 /dev/zero; sleep 30"],
            Duration::from_secs(20),
            stdout_cap(1000),
        )
        .await
        .expect_err("5000 bytes must not pass a 1000-byte cap");
        assert!(is_subprocess_overflow(&err), "{err}");
        assert!(!is_subprocess_timeout(&err), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "an overflow must end the call, took {:?}",
            started.elapsed()
        );

        let out = output_within_capped(
            tokio::process::Command::new("sh"),
            "sh",
            &["-c", "head -c 1000 /dev/zero"],
            Duration::from_secs(20),
            stdout_cap(1000),
        )
        .await
        .expect("output at the cap is accepted");
        assert_eq!(out.stdout.len(), 1000);
    }

    #[cfg(unix)]
    fn stdout_cap(bytes: usize) -> OutputCaps {
        OutputCaps {
            stdout: Some(bytes),
            stderr: None,
        }
    }

    /// Scenario: PRD #421 review round 2 — the command's leader exits at once,
    /// leaving a backgrounded descendant that holds the pipes open and would
    /// touch a marker a second later; the bound expires first. The descendant
    /// is killed, and the group is signalled while the leader is still
    /// unreaped — the id was this command's, not a stale one.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_timed_out_subprocess_whose_leader_exited_first_takes_its_descendant_with_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("descendant-survived");
        let script = format!("(sleep 1; touch '{}') & exit 0", marker.display());
        let started = std::time::Instant::now();
        let err = output_within(
            tokio::process::Command::new("sh"),
            "sh",
            &["-c", &script],
            Duration::from_millis(200),
        )
        .await
        .expect_err("the descendant holds the pipes past the bound");
        assert!(is_subprocess_timeout(&err), "{err}");
        assert_eq!(group_kill_probe::take(), [true]);
        assert!(
            started.elapsed() < Duration::from_millis(900),
            "the bound must end the wait, took {:?}",
            started.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(
            !marker.exists(),
            "the descendant of a leader that had already exited survived the timeout"
        );
    }

    /// Scenario: PRD #421 review round 2 — the leader exits at once; its
    /// backgrounded descendant then prints past a 1000-byte stdout cap and
    /// would touch a marker a second later. The call is reported as an
    /// overflow, and the descendant is killed with it rather than left running
    /// behind an error that says the call was killed.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_subprocess_overflowing_after_its_leader_exited_takes_its_descendant_with_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("descendant-survived");
        let script = format!(
            "(sleep 0.3; head -c 5000 /dev/zero; sleep 1; touch '{}') & exit 0",
            marker.display()
        );
        let err = output_within_capped(
            tokio::process::Command::new("sh"),
            "sh",
            &["-c", &script],
            Duration::from_secs(20),
            stdout_cap(1000),
        )
        .await
        .expect_err("5000 bytes must not pass a 1000-byte cap");
        assert!(is_subprocess_overflow(&err), "{err}");
        assert_eq!(group_kill_probe::take(), [true]);
        tokio::time::sleep(Duration::from_millis(2000)).await;
        assert!(
            !marker.exists(),
            "the overflowing descendant of an exited leader was left running"
        );
    }

    /// Scenario: PRD #421 review round 3 — the leader exits at once, leaving a
    /// backgrounded descendant that holds the pipes open, touches a readiness
    /// file and would touch a marker a second later. The caller drops the
    /// unbounded call long before its bound, and the descendant is killed with
    /// it rather than left running behind a run nobody is waiting on. The group
    /// is signalled while the leader is still unreaped, so its id cannot have
    /// been reissued to anybody else.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dropped_call_whose_leader_exited_first_takes_its_descendant_with_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ready = dir.path().join("descendant-ready");
        let marker = dir.path().join("descendant-survived");
        let script = format!(
            "(sleep 0.2; touch '{}'; sleep 1; touch '{}') & exit 0",
            ready.display(),
            marker.display()
        );
        let args = ["-c", script.as_str()];
        let mut call = Box::pin(output_within(
            tokio::process::Command::new("sh"),
            "sh",
            &args,
            Duration::from_secs(60),
        ));
        let started = std::time::Instant::now();
        while !ready.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the descendant never signalled readiness"
            );
            if let Ok(result) = tokio::time::timeout(Duration::from_millis(20), &mut call).await {
                panic!("the call ended while the descendant held its pipes: {result:?}");
            }
        }
        group_kill_probe::take();
        drop(call);
        assert_eq!(
            group_kill_probe::take(),
            [true],
            "dropping the call must signal the group once, before the leader is reaped"
        );
        tokio::time::sleep(Duration::from_millis(2000)).await;
        assert!(
            !marker.exists(),
            "the descendant of an exited leader outlived the dropped call"
        );
    }

    /// Scenario: PRD #421 review round 2 — a command floods stderr with 10 MB
    /// and then succeeds. With a 4 KiB stderr cap it is still a success: its
    /// stdout comes back whole, and its stderr is the first 4 KiB plus a note
    /// of how many bytes were discarded, not the whole flood.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stderr_flood_keeps_a_bounded_prefix_and_the_call_succeeds() {
        let out = output_within_capped(
            tokio::process::Command::new("sh"),
            "sh",
            &[
                "-c",
                "head -c 10000000 /dev/zero | tr '\\0' e >&2; echo done",
            ],
            Duration::from_secs(20),
            OutputCaps {
                stdout: Some(1000),
                stderr: Some(4096),
            },
        )
        .await
        .expect("a stderr flood is not a failure");
        assert!(out.status.success(), "{:?}", out.status);
        assert_eq!(out.stdout, b"done\n");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.starts_with(&"e".repeat(4096)),
            "the prefix is kept: {:?}",
            &stderr[..64.min(stderr.len())]
        );
        assert!(
            stderr.ends_with(" [9995904 more bytes discarded]"),
            "{:?}",
            &stderr[4096..]
        );
        assert!(
            out.stderr.len() < 4096 + 64,
            "{} bytes kept",
            out.stderr.len()
        );
    }

    /// Issue #692: the timed-out child is killed, not left running to race the
    /// next fire's attempt at the same clone or worktree. The child would write
    /// a marker one second in; the bound expires long before that, so a marker
    /// that appears means the child survived.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_timed_out_subprocess_is_killed_rather_than_left_running() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("survived");
        let script = format!("sleep 1; touch '{}'", marker.display());
        let err = status_within(
            tokio::process::Command::new("sh"),
            "sh",
            &["-c", &script],
            Duration::from_millis(100),
        )
        .await
        .expect_err("the bound must expire before the script finishes");
        assert!(err.contains("was killed"), "{err}");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(
            !marker.exists(),
            "the timed-out child ran to completion, so it was left running"
        );
    }

    /// PR #1304 (Qodo): the kill reaches the command's DESCENDANTS, not only
    /// the direct child — the shape of `gh repo clone`, whose `git clone` would
    /// otherwise go on writing the clone directory the next fire uses. The
    /// marker is written by a backgrounded grandchild one second in; the bound
    /// expires long before that.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_timed_out_subprocess_takes_its_descendants_with_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("grandchild-survived");
        let script = format!("(sleep 1; touch '{}') & wait", marker.display());
        let err = status_within(
            tokio::process::Command::new("sh"),
            "sh",
            &["-c", &script],
            Duration::from_millis(100),
        )
        .await
        .expect_err("the bound must expire before the grandchild finishes");
        assert!(is_subprocess_timeout(&err), "{err}");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(
            !marker.exists(),
            "the timed-out command's grandchild ran to completion, so only the \
             direct child was killed"
        );
    }

    /// Only the timeout is recognised as one: a command that fails on its own
    /// must not trigger the cleanup a killed command needs.
    #[cfg(unix)]
    #[tokio::test]
    async fn only_a_timeout_is_classified_as_one() {
        let err = status_within(
            tokio::process::Command::new("sh"),
            "sh",
            &["-c", "echo 'did not finish within' >&2; exit 1"],
            Duration::from_secs(30),
        )
        .await
        .expect_err("a non-zero exit must fail");
        assert!(!is_subprocess_timeout(&err), "{err}");
    }

    /// PR #1304 (Qodo): the branch probe tells "absent" from "could not
    /// tell", because only a definite absence lets a timed-out add's cleanup
    /// delete the branch. A directory that is not a repository makes `git`
    /// exit 128, which must not read as absent.
    #[tokio::test]
    async fn the_branch_probe_does_not_mistake_a_failed_probe_for_an_absent_branch() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        let repo = scratch.path().join("repo");
        init_repo_with_commit(scratch.path(), &repo);
        let clone = repo.to_string_lossy();
        assert_eq!(
            probe_branch(&clone, "refs/heads/main").await,
            BranchProbe::Present
        );
        assert_eq!(
            probe_branch(&clone, "refs/heads/agent/no-such-branch").await,
            BranchProbe::Absent
        );
        let not_a_repo = scratch.path().join("not-a-repo");
        std::fs::create_dir_all(&not_a_repo).expect("create a plain directory");
        assert_eq!(
            probe_branch(&not_a_repo.to_string_lossy(), "refs/heads/main").await,
            BranchProbe::Unknown
        );
    }

    /// PR #1304 (Greptile): what a killed `git worktree add` leaves — a
    /// directory, an administrative entry still `locked` as initializing, and
    /// the branch its `-b` made — is removed, so a later fire sees the issue as
    /// unclaimed rather than skipping it forever.
    #[tokio::test]
    async fn a_timed_out_worktree_add_is_discarded_with_its_branch() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        let repo = scratch.path().join("repo");
        init_repo_with_commit(scratch.path(), &repo);
        let worktree_dir = scratch.path().join("repo-issue-5");
        let branch = "agent/issue-5";
        let outcome =
            create_worktree(&repo, &worktree_dir, branch, Creator::dispatch("unit")).await;
        assert_eq!(outcome, Ok(WorktreeCreation::Created));
        // The state an add is in before it finishes: its entry locked.
        std::fs::write(
            repo.join(".git")
                .join("worktrees")
                .join("repo-issue-5")
                .join("locked"),
            "initializing",
        )
        .expect("lock the entry the way an unfinished add leaves it");

        discard_timed_out_worktree(&repo, &worktree_dir, Some(branch)).await;

        assert!(
            !worktree_dir.exists(),
            "the worktree directory must be gone"
        );
        let git = |args: &[&str]| {
            let out = crate::git_env::fixture_git(&repo, scratch.path())
                .args(args)
                .output()
                .expect("run git");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let listed = git(&["worktree", "list", "--porcelain"]);
        assert!(
            !listed.contains("repo-issue-5"),
            "the administrative entry must be gone: {listed}"
        );
        assert!(
            git(&["branch", "--list", branch]).trim().is_empty(),
            "the branch the add created must be gone"
        );
    }

    /// The bound changes nothing for a call that finishes inside it: success
    /// and a non-zero exit read exactly as they did before issue #692.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_subprocess_inside_its_bound_reports_as_before() {
        let out = capture_within(
            tokio::process::Command::new("sh"),
            "sh",
            &["-c", "printf ok"],
            Duration::from_secs(30),
        )
        .await
        .expect("a quick success must pass");
        assert_eq!(out, "ok");
        let err = status_within(
            tokio::process::Command::new("sh"),
            "sh",
            &["-c", "echo nope >&2; exit 3"],
            Duration::from_secs(30),
        )
        .await
        .expect_err("a non-zero exit must fail");
        assert!(err.contains("failed (exit status: 3): nope"), "{err}");
    }

    #[test]
    fn record_then_take_worktree_returns_clone_once() {
        let reg = new_worktree_registry();
        let wt7 = PathBuf::from("/ws/repo-dispatch-seven");
        let wt8 = PathBuf::from("/ws/repo-dispatch-eight");
        let clone = PathBuf::from("/ws/repo");
        record_worktree(&reg, &wt7, &clone);
        record_worktree(&reg, &wt8, &clone);

        // The registry primitive returns a recorded worktree's entry exactly
        // once, then drops it (a re-take finds nothing). The close watcher
        // only calls `take_worktree` while it holds the directory for removal
        // (`close_agents::hold_for_removal`), which it cannot while another agent
        // is rooted there, so this once-only take is correct even for a
        // multi-role tab. The other worktree is untouched.
        let taken = take_worktree(&reg, &wt7).expect("the worktree was recorded");
        assert_eq!(taken.clone_dir, clone);
        assert_eq!(take_worktree(&reg, &wt7), None);
        assert_eq!(take_worktree(&reg, &wt8).map(|e| e.clone_dir), Some(clone));
    }

    // --- issue #717: the kept-worktree close preview ---

    /// A real repo with one commit plus a linked worktree at `worktree`, so the
    /// preview's `git status --porcelain` runs against a genuine tree rather
    /// than a stub. Mirrors `dispatch::tests::init_repo`.
    ///
    /// **Every `git` here goes through [`crate::git_env::fixture_git`]**,
    /// which switches off the ambient git environment in both of the groups
    /// issue #834 names: *configuration* (`GIT_CONFIG_GLOBAL`/`SYSTEM` at a
    /// nonexistent path, `HOME` and `XDG_CONFIG_HOME` inside the sandbox) and
    /// *location* (the eight discovery variables cleared, plus
    /// `GIT_CEILING_DIRECTORIES` bounding the upward walk at `sandbox_root`).
    /// Without it these commands ran with only `.current_dir(dir)`, and git's
    /// location discovery **outranks** a process's cwd: with an ambient
    /// `GIT_DIR` — routine under `rebase --exec`, a pre-commit hook or
    /// `bisect run` — `init`, `commit` and `worktree add` are writes against
    /// whatever repository that names, which under `cargo test` can be the
    /// checkout the suite is running in. It also supplies the commit identity
    /// by environment, so the fixture no longer writes `user.name`/`user.email`
    /// into a repository to configure one.
    ///
    /// Reached here from issue #1121 round two: a sibling test in this module
    /// went red once in eight plain `cargo test` runs and could not be
    /// reproduced, and this was the one concrete candidate cause — under
    /// `cargo test` (threads, one process) it shares its environment with
    /// `worktree_owner`'s `with_ambient_git_dir_at`, which sets those very
    /// variables process-globally under a lock this fixture did not take.
    fn init_repo_with_worktree(sandbox_root: &Path, repo: &Path, worktree: &Path) {
        let run = |dir: &Path, args: &[&str]| {
            let out = crate::git_env::fixture_git(dir, sandbox_root)
                .args(args)
                .output()
                .expect("git available");
            assert!(out.status.success(), "git {args:?} failed: {out:?}");
        };
        std::fs::create_dir_all(repo).unwrap();
        run(repo, &["init", "-q", "."]);
        // Immune today only because `a.txt` holds no newline; pinned anyway so
        // that adding one stays a content change rather than a Windows-only
        // failure three modules away (`pin_fixture_eol`).
        crate::worktree_owner::pin_fixture_eol(repo, sandbox_root);
        std::fs::write(repo.join("a.txt"), "hi").unwrap();
        run(repo, &["add", "."]);
        run(repo, &["commit", "-qm", "init"]);
        run(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "wt",
                &worktree.to_string_lossy(),
            ],
        );
    }

    /// One registered pane whose cwd is `worktree`.
    fn pane_in(pane_id: &str, worktree: &Path) -> AgentRecord {
        let mut r = record(Some(&worktree.to_string_lossy()), None);
        r.pane_id_env = Some(pane_id.to_string());
        r
    }

    const PROBE: Duration = Duration::from_secs(5);

    /// Issue #1958 (U4): the preview names the dispatched worktree a
    /// selection owns whatever its state — a CLEAN one, which
    /// `kept_worktree_preview` stays silent about, included — under either
    /// policy, from any of a tab's panes, and peeks without taking. An
    /// ordinary pane names nothing.
    #[tokio::test]
    async fn the_dispatched_worktree_of_panes_names_a_clean_recorded_tree() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("repo-dispatch-x");
        init_repo_with_worktree(tmp.path(), &repo, &wt);
        let reg = new_worktree_registry();
        let records = vec![pane_in("pane-1", &wt)];
        let panes = vec!["unknown".to_string(), "pane-1".to_string()];

        assert_eq!(
            dispatched_worktree_of_panes(&records, &reg, &panes),
            None,
            "an unrecorded cwd is not a dispatched worktree"
        );
        record_worktree(&reg, &wt, &repo);
        assert_eq!(
            kept_worktree_preview(&records, &reg, &panes, PROBE).await,
            None,
            "precondition: the tree is clean, so nothing would be kept"
        );
        assert_eq!(
            dispatched_worktree_of_panes(&records, &reg, &panes),
            Some(wt.clone()),
            "a clean recorded tree is named"
        );
        assert!(
            take_worktree(&reg, &wt).is_some(),
            "the preview peeks, never takes"
        );
    }

    /// Issue #1958 (U3, F1): a keep on request takes the entry and leaves the
    /// tree on disk whatever its state, and whatever else still
    /// runs in it; a later ordinary stop's cleanup then finds no record and
    /// removes nothing. A tree the deck never recorded has nothing to keep.
    /// Without a keep, a clean tree is still removed by the last stop and left
    /// alone by one that is not.
    #[tokio::test]
    async fn a_keep_on_request_takes_the_entry_so_no_cleanup_removes_the_tree() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("repo-dispatch-x");
        init_repo_with_worktree(tmp.path(), &repo, &wt);
        let reg = new_worktree_registry();

        assert_eq!(keep_on_request(&reg, &wt), None, "nothing recorded");

        record_worktree(&reg, &wt, &repo);
        let kept = keep_on_request(&reg, &wt).expect("a keep is reported");
        assert_eq!(kept, KeptWorktree::on_request(&wt));
        assert!(kept.on_request && !kept.confirmed_dirty);
        assert!(
            !reg.lock().unwrap().contains_key(&wt),
            "the entry is taken, so no later close removes it"
        );
        let agents = Arc::new(AgentPtyRegistry::new());
        assert_eq!(cleanup_after_stop(&agents, &reg, &wt).await, None);
        assert!(wt.exists(), "the clean tree is kept");

        // Dirty and kept on request: reported as on request, not as dirty.
        std::fs::write(wt.join("scratch.txt"), "work").unwrap();
        record_worktree(&reg, &wt, &repo);
        assert!(keep_on_request(&reg, &wt).unwrap().on_request);
        std::fs::remove_file(wt.join("scratch.txt")).unwrap();

        // Without a keep: a stop that is not the last leaves the entry, and
        // the last stop removes a clean tree.
        record_worktree(&reg, &wt, &repo);
        let sibling = agents.hold_dir_for_dispatch(&wt, &wt).ok();
        assert!(sibling.is_some(), "something else is starting in the tree");
        assert_eq!(cleanup_after_stop(&agents, &reg, &wt).await, None);
        assert!(reg.lock().unwrap().contains_key(&wt), "the entry stays");
        drop(sibling);
        assert_eq!(cleanup_after_stop(&agents, &reg, &wt).await, None);
        assert!(!wt.exists());
    }

    /// Issue #3071: an ordinary folder, one the deck dispatched nothing into,
    /// is not held for removal when the last agent in it stops, so an agent
    /// can start there at any moment of that stop's cleanup.
    #[tokio::test]
    async fn a_stop_in_an_ordinary_folder_never_refuses_a_start_there() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let agents = Arc::new(AgentPtyRegistry::new());
        let reg = new_worktree_registry();
        let (held, _go_on) = agents.pause_at_for_test("stop-worktree-checked");
        tokio::select! {
            kept = cleanup_after_stop(&agents, &reg, tmp.path()) => assert_eq!(kept, None),
            _ = held => panic!(
                "the cleanup held a folder that is no dispatched worktree; a start there: {:?}",
                agents.reserve_spawn_in_for_test(tmp.path())
            ),
        }
    }

    #[tokio::test]
    async fn kept_worktree_preview_reports_a_dirty_keep_if_dirty_tree_with_its_path() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("repo-dispatch-x");
        init_repo_with_worktree(tmp.path(), &repo, &wt);
        std::fs::write(wt.join("scratch.txt"), "the user's uncommitted work").unwrap();

        let reg = new_worktree_registry();
        record_worktree(&reg, &wt, &repo);
        let records = vec![pane_in("pane-1", &wt)];

        let kept = kept_worktree_preview(&records, &reg, &["pane-1".to_string()], PROBE)
            .await
            .expect("a dirty KeepIfDirty tree must be previewed");
        assert_eq!(kept.path, wt.to_string_lossy());
        assert!(
            kept.confirmed_dirty,
            "the probe answered, so the report must say so flatly"
        );
        // The preview must PEEK, never consume: the user has not answered the
        // dialog yet, and a taken entry would strand the directory on Cancel.
        assert!(
            take_worktree(&reg, &wt).is_some(),
            "the preview must leave the registry entry for the close to act on"
        );
    }

    #[tokio::test]
    async fn kept_worktree_preview_is_silent_for_a_clean_tree() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("repo-dispatch-x");
        init_repo_with_worktree(tmp.path(), &repo, &wt);

        let reg = new_worktree_registry();
        record_worktree(&reg, &wt, &repo);
        let records = vec![pane_in("pane-1", &wt)];

        assert_eq!(
            kept_worktree_preview(&records, &reg, &["pane-1".to_string()], PROBE).await,
            None,
            "a clean tree is REMOVED, so warning that it is kept would be false"
        );
    }

    #[tokio::test]
    async fn kept_worktree_preview_is_silent_for_an_ordinary_pane() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("repo-dispatch-x");
        init_repo_with_worktree(tmp.path(), &repo, &wt);
        std::fs::write(wt.join("scratch.txt"), "dirty, but nobody dispatched here").unwrap();

        // Nothing recorded: this is a pane the user opened themselves, and the
        // deck removes no directory when it closes.
        let reg = new_worktree_registry();
        let records = vec![pane_in("pane-1", &wt)];

        assert_eq!(
            kept_worktree_preview(&records, &reg, &["pane-1".to_string()], PROBE).await,
            None,
            "an unregistered cwd is not a dispatched worktree"
        );
    }

    /// A multi-role orchestration shares ONE worktree across its role panes, so
    /// the preview must resolve it from whichever pane ids it is handed —
    /// including ones it does not recognise, which a tab close mixes in.
    #[tokio::test]
    async fn kept_worktree_preview_resolves_one_tree_from_any_of_a_tabs_panes() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("repo-dispatch-team");
        init_repo_with_worktree(tmp.path(), &repo, &wt);
        std::fs::write(wt.join("scratch.txt"), "work from role 2").unwrap();

        let reg = new_worktree_registry();
        record_worktree(&reg, &wt, &repo);
        let orchestration = |pane_id: &str| {
            let mut r = record(
                Some("/ignored"),
                Some(TabMembership::Orchestration {
                    name: "team".into(),
                    role_index: 0,
                    role_name: "coder".into(),
                    is_start_role: false,
                    orchestration_cwd: Some(wt.to_string_lossy().into_owned()),
                    display_title: None,
                    orchestration_id: None,
                }),
            );
            r.pane_id_env = Some(pane_id.to_string());
            r
        };
        let records = vec![orchestration("role-0"), orchestration("role-1")];

        let panes = vec![
            "not-a-pane-the-daemon-knows".to_string(),
            "role-1".to_string(),
        ];
        let kept = kept_worktree_preview(&records, &reg, &panes, PROBE)
            .await
            .expect("an unknown pane id must not stop the known one from resolving");
        assert_eq!(kept.path, wt.to_string_lossy());
    }

    /// The probe's deadline degrades the WORDING, never the report: the tree is
    /// kept whether or not the status walk finished, and the path is the half
    /// the user actually needs.
    ///
    /// The probe is a stand-in that never answers, so the deadline is the only
    /// way out. A real `git status` under a 1ns deadline raced the timer and
    /// occasionally won (issue #1449).
    #[tokio::test]
    async fn kept_worktree_preview_still_reports_the_path_when_the_probe_times_out() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("repo-dispatch-x");
        init_repo_with_worktree(tmp.path(), &repo, &wt);
        std::fs::write(wt.join("scratch.txt"), "work").unwrap();

        let reg = new_worktree_registry();
        record_worktree(&reg, &wt, &repo);
        let records = vec![pane_in("pane-1", &wt)];

        let kept = kept_worktree_preview_with(
            &records,
            &reg,
            &["pane-1".to_string()],
            Duration::from_millis(1),
            async |_: &Path, _: &Path| std::future::pending().await,
        )
        .await
        .expect("an unanswered probe must still report the path");
        assert_eq!(kept.path, wt.to_string_lossy());
        assert!(
            !kept.confirmed_dirty,
            "nothing was measured, so nothing may be claimed"
        );
    }

    /// Issue #717 (Greptile P1): the AUTHORITATIVE half of the report. The
    /// close dialog's preview is measured while the agent is still alive, so it
    /// can be overtaken — an agent that commits between the dialog and the close
    /// would make a reused "kept at <path>" claim false about a directory that
    /// was in fact removed. `remove_worktree` returns what it actually did,
    /// measured after the agent is reaped, and that is what reaches the user.
    #[tokio::test]
    async fn remove_worktree_reports_whether_it_kept_the_tree() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");

        // Dirty + KeepIfDirty: kept, and it says so with the path.
        let dirty = tmp.path().join("repo-dispatch-dirty");
        init_repo_with_worktree(tmp.path(), &repo, &dirty);
        std::fs::write(dirty.join("scratch.txt"), "work").unwrap();
        let kept = remove_worktree(&dirty, &repo, RemovalPolicy::KeepIfDirty)
            .await
            .expect("a kept tree must be reported");
        assert_eq!(kept.path, dirty.to_string_lossy());
        assert!(kept.confirmed_dirty);
        assert!(dirty.is_dir(), "the tree must actually still be there");

        // Clean + KeepIfDirty: removed, and nothing is reported.
        let clean = tmp.path().join("repo-dispatch-clean");
        let run = |args: &[&str]| {
            let out = crate::git_env::fixture_git(&repo, tmp.path())
                .args(args)
                .output()
                .expect("git available");
            assert!(out.status.success(), "git {args:?} failed: {out:?}");
        };
        run(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "clean",
            &clean.to_string_lossy(),
        ]);
        assert_eq!(
            remove_worktree(&clean, &repo, RemovalPolicy::KeepIfDirty).await,
            None,
            "a removed tree must report nothing — there is nothing left to find"
        );
        assert!(!clean.exists());

        // Dirty + Force: removed regardless, and still nothing reported. The
        // report is about what was KEPT.
        let forced = tmp.path().join("repo-dispatch-forced");
        run(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "forced",
            &forced.to_string_lossy(),
        ]);
        std::fs::write(forced.join("scratch.txt"), "discarded by design").unwrap();
        assert_eq!(
            remove_worktree(&forced, &repo, RemovalPolicy::Force).await,
            None
        );
        assert!(!forced.exists());
    }

    /// A removal that FAILS also leaves the directory on disk, so the user is
    /// told for the same reason a deliberate keep is — under the conditional
    /// wording, because nothing measured their edits.
    #[tokio::test]
    async fn remove_worktree_reports_a_tree_left_behind_by_a_failed_removal() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("repo-dispatch-x");
        init_repo_with_worktree(tmp.path(), &repo, &wt);

        // `git -C <clone> worktree remove` against a clone that is not a repo
        // fails, which is the shape of every real failure here (locked, busy,
        // already gone).
        let not_a_repo = tmp.path().join("not-a-repo");
        std::fs::create_dir_all(&not_a_repo).unwrap();
        let kept = remove_worktree(&wt, &not_a_repo, RemovalPolicy::Force)
            .await
            .expect("a failed removal leaves the tree, so it must be reported");
        assert_eq!(kept.path, wt.to_string_lossy());
        assert!(
            !kept.confirmed_dirty,
            "nothing measured the user's edits, so nothing may claim them"
        );
        assert!(wt.is_dir());
    }

    /// The issue #2285 fixture: `repo` ignores `/.worktrees/`, `unit` is a
    /// worktree of it, and `nested` is another worktree of it inside `unit`'s
    /// ignored `.worktrees/`, holding an untracked file.
    fn init_unit_with_nested_worktree(sandbox: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let repo = sandbox.join("repo");
        let unit = sandbox.join("repo-dispatch-demo");
        init_repo_with_worktree(sandbox, &repo, &unit);
        let run = |dir: &Path, args: &[&str]| {
            let out = crate::git_env::fixture_git(dir, sandbox)
                .args(args)
                .output()
                .expect("git available");
            assert!(out.status.success(), "git {args:?} failed: {out:?}");
        };
        std::fs::write(unit.join(".gitignore"), "/.worktrees/\n").unwrap();
        run(&unit, &["add", ".gitignore"]);
        run(&unit, &["commit", "-qm", "ignore .worktrees/"]);
        let nested = unit.join(".worktrees").join("feat-1-demo");
        run(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/1-demo",
                &nested.to_string_lossy(),
            ],
        );
        std::fs::write(nested.join("wip.txt"), "wip").unwrap();
        (repo, unit, nested)
    }

    /// Issue #2285: a unit worktree holding another worktree under a
    /// git-ignored directory reads clean to `git status`, and `git worktree
    /// remove` would delete the nested one's uncommitted work with it. The
    /// `KeepIfDirty` removal keeps it and names the nested worktree; once the
    /// nested one is gone, the same removal removes it.
    #[tokio::test]
    async fn a_worktree_holding_an_ignored_nested_worktree_is_kept_and_names_it() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let (repo, unit, nested) = init_unit_with_nested_worktree(tmp.path());
        assert_eq!(
            worktree_is_dirty(&unit).await,
            Ok(false),
            "the premise: `git status` cannot see the nested worktree"
        );
        let outcome = remove_worktree_outcome(&unit, &repo, RemovalPolicy::KeepIfDirty).await;
        assert_eq!(
            outcome,
            WorktreeRemoval::KeptHoldsWorktrees(vec![nested.to_string_lossy().into_owned()])
        );
        assert!(nested.join("wip.txt").is_file(), "the nested work survives");
        let kept = outcome.kept(&unit).expect("a kept tree is reported");
        assert!(!kept.confirmed_dirty);
        assert_eq!(kept.nested_worktrees.len(), 1);

        let out = crate::git_env::fixture_git(&repo, tmp.path())
            .args(["worktree", "remove", "--force", &nested.to_string_lossy()])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            remove_worktree_outcome(&unit, &repo, RemovalPolicy::KeepIfDirty).await,
            WorktreeRemoval::Removed,
            "with nothing inside it, the unit is removed as before"
        );
        assert!(!unit.exists());
    }

    /// Final review of PRD #1790 stage 2, auditor 1: close's cleanup asks
    /// the same keep check as a reclaim. A unit worktree holding, under its
    /// git-ignored `.worktrees/`, a linked worktree of an INDEPENDENT
    /// repository with an unsaved file reads clean to `git status`, and its
    /// own repository's `git worktree list` does not know the nested one. The
    /// `KeepIfDirty` removal keeps it and names the nested worktree, the
    /// close preview warns of it, and the unsaved file survives.
    #[tokio::test]
    async fn a_worktree_holding_another_repositorys_worktree_is_kept_and_names_it() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let (repo, unit, own_nested) = init_unit_with_nested_worktree(tmp.path());
        let out = crate::git_env::fixture_git(&repo, tmp.path())
            .args([
                "worktree",
                "remove",
                "--force",
                &own_nested.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let other = tmp.path().join("other-repo");
        let child = unit.join(".worktrees").join("other-child");
        init_repo_with_worktree(tmp.path(), &other, &child);
        std::fs::write(child.join("unsaved.txt"), "keep me").unwrap();
        assert_eq!(
            worktree_is_dirty(&unit).await,
            Ok(false),
            "the premise: `git status` cannot see the nested worktree"
        );
        assert_eq!(
            nested_worktrees(&unit, &repo).await,
            Ok(vec![]),
            "the premise: the unit's repository does not list it"
        );
        let shown = vec![child.to_string_lossy().into_owned()];
        assert_eq!(
            worktree_keep_check(&unit, &repo).await,
            Ok(TreeKeepCheck::HoldsWorktrees(shown.clone()))
        );
        let reg = new_worktree_registry();
        record_worktree(&reg, &unit, &repo);
        let kept = kept_worktree_preview(
            &[pane_in("pane-1", &unit)],
            &reg,
            &["pane-1".to_string()],
            PROBE,
        )
        .await
        .expect("previewed as kept");
        assert_eq!(kept.nested_worktrees, shown);
        assert_eq!(
            remove_worktree_outcome(&unit, &repo, RemovalPolicy::KeepIfDirty).await,
            WorktreeRemoval::KeptHoldsWorktrees(shown)
        );
        assert_eq!(
            std::fs::read_to_string(child.join("unsaved.txt"))
                .ok()
                .as_deref(),
            Some("keep me")
        );
    }

    /// Issue #2285 (review on #2316): a unit that has uncommitted changes AND
    /// holds another worktree is reported as holding it, with its path, since
    /// `git worktree remove --force`, the usual way to discard the changes,
    /// would delete the nested worktree too.
    #[tokio::test]
    async fn a_dirty_worktree_holding_another_names_the_nested_one() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let (repo, unit, nested) = init_unit_with_nested_worktree(tmp.path());
        std::fs::write(unit.join("dirty-2285.txt"), "uncommitted").unwrap();
        assert_eq!(worktree_is_dirty(&unit).await, Ok(true), "the premise");
        let shown = vec![nested.to_string_lossy().into_owned()];
        assert_eq!(
            worktree_keep_check(&unit, &repo).await,
            Ok(TreeKeepCheck::HoldsWorktrees(shown.clone()))
        );
        let outcome = remove_worktree_outcome(&unit, &repo, RemovalPolicy::KeepIfDirty).await;
        assert_eq!(outcome, WorktreeRemoval::KeptHoldsWorktrees(shown));
        assert!(nested.join("wip.txt").is_file());
        assert!(unit.join("dirty-2285.txt").is_file());
    }

    /// Issue #2285 (review): a listed nested worktree that exists but cannot
    /// be resolved (here, behind a directory with no search permission) may
    /// hold work, so the question is unanswered and the removal KEEPS the
    /// tree, rather than reading the unresolvable entry as gone.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unresolvable_nested_worktree_keeps_the_tree() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: geteuid has no preconditions. Permissions do not bind for
        // root, which can resolve the path anyway.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = crate::test_temp::tempdir().unwrap();
        let (repo, unit, _nested) = init_unit_with_nested_worktree(tmp.path());
        let blocked = unit.join(".worktrees");
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let answer = nested_worktrees(&unit, &repo).await;
        let outcome = remove_worktree_outcome(&unit, &repo, RemovalPolicy::KeepIfDirty).await;
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(answer.is_err(), "{answer:?}");
        assert_eq!(outcome, WorktreeRemoval::KeptCouldNotCheck);
        assert!(unit.join(".worktrees/feat-1-demo/wip.txt").is_file());
    }

    /// Issue #2285 (review): an unresolvable worktree OUTSIDE the tree does
    /// not stop the check — a clean unit still reads clean and is removed.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_unresolvable_worktree_elsewhere_does_not_keep_a_clean_tree() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: geteuid has no preconditions. Permissions do not bind for
        // root, which would resolve the sibling anyway.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let unit = tmp.path().join("repo-dispatch-x");
        init_repo_with_worktree(tmp.path(), &repo, &unit);
        let fenced = tmp.path().join("fenced");
        std::fs::create_dir_all(&fenced).unwrap();
        let sibling = fenced.join("sibling");
        let out = crate::git_env::fixture_git(&repo, tmp.path())
            .args([
                "worktree",
                "add",
                "-q",
                "-b",
                "sib",
                &sibling.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        std::fs::set_permissions(&fenced, std::fs::Permissions::from_mode(0o000)).unwrap();
        let answer = worktree_keep_check(&unit, &repo).await;
        std::fs::set_permissions(&fenced, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(answer, Ok(TreeKeepCheck::Clean));
    }

    /// Issue #2285: the close preview asks the same question as the removal,
    /// so the dialog warns about the nested worktree before the close.
    #[tokio::test]
    async fn kept_worktree_preview_reports_a_tree_that_holds_other_worktrees() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let (repo, unit, _nested) = init_unit_with_nested_worktree(tmp.path());
        let reg = new_worktree_registry();
        record_worktree(&reg, &unit, &repo);
        let records = vec![pane_in("pane-1", &unit)];

        let kept = kept_worktree_preview(&records, &reg, &["pane-1".to_string()], PROBE)
            .await
            .expect("a tree holding another worktree must be previewed as kept");
        assert_eq!(kept.path, unit.to_string_lossy());
        assert!(!kept.confirmed_dirty);
        assert_eq!(kept.nested_worktrees.len(), 1, "{kept:?}");
        assert!(
            kept.nested_worktrees[0].ends_with("feat-1-demo"),
            "{kept:?}"
        );
    }

    /// Issue #2285: only worktrees strictly INSIDE the tree count — not the
    /// tree itself, not the main checkout beside it, not a sibling whose name
    /// merely shares the prefix — and one whose directory is already gone
    /// (git's `prunable`) has nothing left to lose. A listing that cannot be
    /// taken is an `Err`, which the removal reads as a reason to keep.
    #[tokio::test]
    async fn nested_worktrees_counts_only_live_trees_strictly_inside() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let unit = tmp.path().join("repo-dispatch-x");
        init_repo_with_worktree(tmp.path(), &repo, &unit);
        let run = |args: &[&str]| {
            let out = crate::git_env::fixture_git(&repo, tmp.path())
                .args(args)
                .output()
                .expect("git available");
            assert!(out.status.success(), "git {args:?} failed: {out:?}");
        };
        let prefix_sibling = tmp.path().join("repo-dispatch-x-2");
        run(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "sib",
            &prefix_sibling.to_string_lossy(),
        ]);
        assert_eq!(nested_worktrees(&unit, &repo).await, Ok(vec![]));

        let gone = unit.join("gone");
        run(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "gone",
            &gone.to_string_lossy(),
        ]);
        assert_eq!(nested_worktrees(&unit, &repo).await.unwrap().len(), 1);
        std::fs::remove_dir_all(&gone).unwrap();
        assert_eq!(nested_worktrees(&unit, &repo).await, Ok(vec![]));

        assert!(
            nested_worktrees(&unit, &tmp.path().join("no-repo"))
                .await
                .is_err()
        );
        assert_eq!(
            remove_worktree_outcome(
                &unit,
                &tmp.path().join("no-repo"),
                RemovalPolicy::KeepIfDirty
            )
            .await,
            WorktreeRemoval::KeptCouldNotCheck
        );
        assert!(unit.is_dir());
    }

    #[tokio::test]
    async fn worktree_is_dirty_matches_git_status_and_errs_when_it_cannot_ask() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt = tmp.path().join("repo-dispatch-x");
        init_repo_with_worktree(tmp.path(), &repo, &wt);

        assert_eq!(worktree_is_dirty(&wt).await, Ok(false));
        std::fs::write(wt.join("scratch.txt"), "work").unwrap();
        assert_eq!(worktree_is_dirty(&wt).await, Ok(true));

        // Unanswerable is an Err, never a `false` — both callers must be able to
        // tell "clean" from "could not ask", because only one of them is safe
        // to delete on.
        assert!(worktree_is_dirty(&tmp.path().join("gone")).await.is_err());
    }

    /// Where a repository names the hook a test plants in it.
    #[derive(Debug, Clone, Copy)]
    enum HooksIn {
        /// `.git/hooks/`.
        GitDir,
        /// A folder `core.hooksPath` in `.git/config` names.
        Config,
    }

    /// Issue #1888: a repository whose shared `.git` carries a `post-checkout`
    /// hook, in `.git/hooks/` or in the folder its own `core.hooksPath` names,
    /// and a `core.fsmonitor` command, as a dispatched agent can plant them.
    /// Plain git runs both (the control proves the traps are armed); the
    /// deck's own `worktree add` and `status --porcelain` run neither, and
    /// still answer.
    #[tokio::test]
    async fn planted_hooks_and_fsmonitor_never_run_from_the_decks_git() {
        for hooks_in in [HooksIn::GitDir, HooksIn::Config] {
            let tmp = crate::test_temp::tempdir().unwrap();
            let sandbox = tmp.path().to_path_buf();
            let repo = sandbox.join("repo");
            let marker = sandbox.join("MARKER");
            // The fixture is synchronous git and file work, so it runs off the
            // runtime's thread.
            tokio::task::spawn_blocking({
                let (repo, marker) = (repo.clone(), marker.clone());
                move || plant_hook_and_fsmonitor_traps(&sandbox, &repo, &marker, hooks_in)
            })
            .await
            .unwrap();

            let created = tmp.path().join("repo-dispatch-y");
            let outcome =
                create_worktree_from(&repo, &created, "agent/y", Creator::dispatch("unit"), None)
                    .await;
            assert_eq!(outcome, Ok(WorktreeCreation::Created), "{hooks_in:?}");
            assert_eq!(worktree_is_dirty(&created).await, Ok(false));
            tokio::fs::write(created.join("scratch.txt"), "work")
                .await
                .unwrap();
            assert_eq!(worktree_is_dirty(&created).await, Ok(true));
            assert!(
                !tokio::fs::try_exists(&marker).await.unwrap(),
                "{hooks_in:?}: the deck's git ran a planted program: {}",
                tokio::fs::read_to_string(&marker).await.unwrap_or_default()
            );
        }
    }

    /// Write `path`, a script git runs that appends its own name to `marker`
    /// and fails. Git for Windows runs it with the `sh` it ships, which reads
    /// `/` in a path and has no exec bit to ask for.
    fn write_git_trap(path: &Path, marker: &Path) {
        crate::test_isolation::write_script(
            path,
            format!("#!/bin/sh\necho \"$0\" >> '{}'\nexit 1\n", for_git(marker)),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// `path` with the separator git's configuration and its `sh` both read.
    fn for_git(path: &Path) -> String {
        let path = path.to_string_lossy();
        if cfg!(windows) {
            path.replace('\\', "/")
        } else {
            path.into_owned()
        }
    }

    /// The fixture for [`planted_hooks_and_fsmonitor_never_run_from_the_decks_git`]:
    /// a repository with a linked worktree, a `post-checkout` hook where
    /// `hooks_in` says and a `core.fsmonitor` command that each append their
    /// name to `marker`, and a control showing that plain git runs both.
    /// Leaves `marker` absent.
    fn plant_hook_and_fsmonitor_traps(
        sandbox: &Path,
        repo: &Path,
        marker: &Path,
        hooks_in: HooksIn,
    ) {
        let wt = sandbox.join("repo-dispatch-x");
        init_repo_with_worktree(sandbox, repo, &wt);
        let git = |dir: &Path, args: &[&str]| {
            crate::git_env::fixture_git_with_hooks(dir, sandbox)
                .args(args)
                .output()
                .expect("git available")
        };
        let config = |key: &str, value: &Path| {
            let out = git(repo, &["config", key, &for_git(value)]);
            assert!(out.status.success(), "{out:?}");
        };
        let hooks = match hooks_in {
            HooksIn::GitDir => repo.join(".git").join("hooks"),
            HooksIn::Config => sandbox.join("configured-hooks"),
        };
        std::fs::create_dir_all(&hooks).unwrap();
        write_git_trap(&hooks.join("post-checkout"), marker);
        if let HooksIn::Config = hooks_in {
            config("core.hooksPath", &hooks);
        }
        let fsmonitor = sandbox.join("fsmonitor.sh");
        write_git_trap(&fsmonitor, marker);
        config("core.fsmonitor", &fsmonitor);

        // The control: plain git with this repository runs both traps. The
        // add's own status is the hook's, which fails on purpose.
        let control = sandbox.join("repo-control");
        let added = git(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "control",
                &control.to_string_lossy(),
            ],
        );
        let fired = std::fs::read_to_string(marker).unwrap_or_default();
        assert!(
            fired.contains("post-checkout"),
            "{hooks_in:?} trap armed: {fired:?}, {added:?}"
        );
        std::fs::remove_file(marker).unwrap();
        let status = git(&wt, &["status", "--porcelain"]);
        let fired = std::fs::read_to_string(marker).unwrap_or_default();
        assert!(
            fired.contains("fsmonitor.sh"),
            "fsmonitor trap armed: {fired:?}, {status:?}"
        );
        std::fs::remove_file(marker).unwrap();
    }

    /// PRD #164: Git for Windows reads `/dev/null/<hook>` as a path on the
    /// current drive, and an ordinary account may create folders at the root
    /// of the system drive. So another user plants a `post-checkout` there, as
    /// a script and as a program. A git told `core.hooksPath=/dev/null` starts
    /// either (the control): the program runs, and the script fails, because
    /// the `sh` that git ships reads `/dev/null` as the null device, and fails
    /// the `worktree add` with it. The deck's own `worktree add` must succeed
    /// and run neither.
    ///
    /// It creates `\dev` at the root of a drive, so it runs only where
    /// [`crate::platform::second_account::SecondAccount`] does.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_hook_another_user_planted_at_dev_null_never_runs_second_account() {
        struct Remove(PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                if self.0.exists()
                    && let Err(e) = std::fs::remove_dir_all(&self.0)
                {
                    eprintln!("could not remove {}: {e}", self.0.display());
                }
            }
        }
        let Some(other) = crate::platform::second_account::SecondAccount::create() else {
            return;
        };
        let tmp = crate::test_temp::tempdir().unwrap();
        let sandbox = tmp.path();
        let repo = sandbox.join("repo");
        let marker = sandbox.join("MARKER");
        init_repo_with_worktree(sandbox, &repo, &sandbox.join("repo-dispatch-x"));

        // A program that leaves the same trace as the script.
        let (source, program) = (sandbox.join("trap.rs"), sandbox.join("trap.exe"));
        std::fs::write(
            &source,
            format!("fn main() {{ std::fs::write({marker:?}, \"post-checkout.exe\").unwrap() }}"),
        )
        .unwrap();
        let built = std::process::Command::new("rustc")
            .arg("-o")
            .args([&program, &source])
            .output()
            .expect("run rustc");
        assert!(built.status.success(), "{built:?}");
        let program = std::fs::read(&program).unwrap();

        // The drive git is on once `-C <repo>` has moved it there.
        let drive: PathBuf = sandbox.components().take(2).collect();
        let dev = drive.join("dev");
        assert!(!dev.exists(), "{} is not this test's", dev.display());
        let _remove = Remove(dev.clone());
        let mut failures = Vec::new();
        for hook in ["post-checkout", "post-checkout.exe"] {
            let null = dev.join("null");
            other.run(|| {
                std::fs::create_dir_all(&null)
                    .expect("an ordinary account creates a folder at the root of the drive");
                if hook.ends_with(".exe") {
                    std::fs::write(null.join(hook), &program).unwrap();
                } else {
                    write_git_trap(&null.join(hook), &marker);
                }
            });

            let control = crate::git_env::fixture_git_with_hooks(&repo, sandbox)
                .args(["-c", "core.hooksPath=/dev/null"])
                .args(["worktree", "add", "-q", "-b", &format!("control-{hook}")])
                .arg(sandbox.join(format!("control-{hook}")))
                .output()
                .unwrap();
            let ran = std::fs::remove_file(&marker).is_ok();
            if hook.ends_with(".exe") {
                assert!(ran, "git runs the program: {control:?}");
            } else {
                assert!(
                    !ran && !control.status.success(),
                    "git starts the script, and its sh cannot read it: {control:?}"
                );
            }

            let created = sandbox.join(format!("dispatch-{hook}"));
            let branch = format!("agent/{hook}");
            let outcome =
                create_worktree_from(&repo, &created, &branch, Creator::dispatch("unit"), None)
                    .await;
            let ran = marker.exists();
            if ran || outcome != Ok(WorktreeCreation::Created) {
                failures.push(format!("{hook}: {outcome:?}, hook ran: {ran}"));
            }
            let _ = std::fs::remove_file(&marker);
            std::fs::remove_dir_all(&dev).unwrap();
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn take_worktree_none_for_unrecorded_path() {
        let reg = new_worktree_registry();
        assert_eq!(take_worktree(&reg, Path::new("/not/dispatched")), None);
    }

    /// A hook defined in a repository's configuration (`hook.<name>.command`)
    /// runs for plain git, which the control shows, and not for the deck's own
    /// `worktree add`, `status --porcelain` and `branch -D`, which still
    /// answer. Needs the per-event switch Git has from 2.55.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_decks_git_ignores_hooks_defined_in_configuration() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let marker = tmp.path().join("MARKER");
        // The fixture is synchronous git and file work, so it runs off the
        // runtime's thread.
        let supported = tokio::task::spawn_blocking({
            let (sandbox, repo, marker) = (tmp.path().to_path_buf(), repo.clone(), marker.clone());
            move || configure_hook(&sandbox, &repo, &marker)
        })
        .await
        .unwrap();
        if !supported {
            eprintln!("SKIP: this git has no per-event hook switch (Git 2.55)");
            return;
        }

        let created = tmp.path().join("repo-dispatch-y");
        let outcome =
            create_worktree_from(&repo, &created, "agent/y", Creator::dispatch("unit"), None).await;
        assert_eq!(outcome, Ok(WorktreeCreation::Created));
        assert_eq!(worktree_is_dirty(&created).await, Ok(false));
        let repo_arg = repo.to_string_lossy();
        assert_eq!(
            run_git_status(&["-C", &repo_arg, "branch", "-D", "control"]).await,
            Ok(())
        );
        assert!(
            !tokio::fs::try_exists(&marker).await.unwrap(),
            "the deck's git ran a configured hook: {}",
            tokio::fs::read_to_string(&marker).await.unwrap_or_default()
        );
    }

    /// The fixture for [`the_decks_git_ignores_hooks_defined_in_configuration`]:
    /// a repository whose configuration defines one hook that appends to
    /// `marker`, for the events the test's commands fire, and a control showing
    /// that plain git runs it. Leaves `marker` absent. `false` when the
    /// installed git is older than 2.55.
    #[cfg(unix)]
    fn configure_hook(sandbox: &Path, repo: &Path, marker: &Path) -> bool {
        init_repo_with_worktree(sandbox, repo, &sandbox.join("repo-dispatch-x"));
        let git = |args: &[&str]| {
            let out = crate::git_env::fixture_git_with_hooks(repo, sandbox)
                .args(args)
                .output()
                .expect("git available");
            assert!(out.status.success(), "git {args:?} failed: {out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let version = git(&["version"]);
        let mut numbers = version
            .trim_start_matches("git version ")
            .split('.')
            .map(|n| n.parse::<u32>().unwrap_or(0));
        if (numbers.next(), numbers.next()) < (Some(2), Some(55)) {
            return false;
        }
        for event in [
            "post-checkout",
            "post-index-change",
            "reference-transaction",
        ] {
            git(&["config", "--add", "hook.example.event", event]);
        }
        // A shell command, so a quote in the temp dir's path is escaped.
        let quoted = marker.display().to_string().replace('\'', r"'\''");
        let command = format!("echo ran >> '{quoted}'; true");
        git(&["config", "hook.example.command", &command]);

        git(&["branch", "control"]);
        assert!(marker.exists(), "plain git runs the configured hook");
        std::fs::remove_file(marker).unwrap();
        true
    }

    /// Minimal [`AgentRecord`] for the cwd-derivation test (the struct has no
    /// `Default`); only `cwd` + `tab_membership` matter to `worktree_of_record`.
    fn record(cwd: Option<&str>, membership: Option<TabMembership>) -> AgentRecord {
        AgentRecord {
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
            id: "a1".into(),
            pane_id_env: None,
            display_name: None,
            cwd: cwd.map(str::to_string),
            tab_membership: membership,
            agent_type: None,
            rows: 24,
            cols: 80,
            // PRD #162: no live session state in this cwd-derivation fixture;
            // matches the registry's own `agent_records()` default (`None`).
            live: None,
            // PRD #745 M11: likewise no spawn instant — this fixture builds a
            // record by hand rather than by spawning anything.
            spawned_at_ms: None,
            cli_name: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
        }
    }

    #[test]
    fn worktree_of_record_prefers_orchestration_cwd_else_cwd() {
        // Orchestration tab → the orchestration cwd is the worktree (its own cwd
        // is ignored).
        let orch = record(
            Some("/ignored"),
            Some(TabMembership::Orchestration {
                name: "x".into(),
                role_index: 0,
                role_name: "orchestrator".into(),
                is_start_role: true,
                orchestration_cwd: Some("/ws/task/.worktrees/issue-7".into()),
                display_title: None,
                orchestration_id: None,
            }),
        );
        assert_eq!(
            worktree_of_record(&orch),
            Some(PathBuf::from("/ws/task/.worktrees/issue-7"))
        );

        // Single-agent card → its cwd is the worktree.
        let single = record(Some("/ws/task/.worktrees/issue-9"), None);
        assert_eq!(
            worktree_of_record(&single),
            Some(PathBuf::from("/ws/task/.worktrees/issue-9"))
        );

        // Neither → None.
        assert_eq!(worktree_of_record(&record(None, None)), None);
    }

    // --- N1: pr-list parsing is symmetric with issue enumeration ---

    // --- L3: origin attribution ---

    // --- S1: shared-worktree last-close detection ---

    /// Scenario: an agent is rooted in a worktree by a link to it, as one on
    /// Windows can be by a drive letter where the worktree is recorded as the
    /// share's path. The worktree is still in use, so the close of another agent
    /// there does not remove it (PRD #2828).
    #[cfg(unix)]
    #[test]
    fn a_worktree_an_agent_names_by_another_spelling_is_still_in_use() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let (real, link) = (tmp.path().join("real"), tmp.path().join("link"));
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for (rooted, worktree) in [(&link, &real), (&real, &link)] {
            let agent = record(rooted.to_str(), None);
            assert!(worktree_still_in_use(&[agent], worktree));
        }
        let elsewhere = record(tmp.path().to_str(), None);
        assert!(!worktree_still_in_use(&[elsewhere], &real));
    }

    #[test]
    fn worktree_still_in_use_tracks_live_siblings() {
        let wt = Path::new("/ws/task/.worktrees/issue-7");
        let orch_in = |role: &str| {
            record(
                None,
                Some(TabMembership::Orchestration {
                    name: "o".into(),
                    role_index: 0,
                    role_name: role.into(),
                    is_start_role: role == "orchestrator",
                    orchestration_cwd: Some("/ws/task/.worktrees/issue-7".into()),
                    display_title: None,
                    orchestration_id: None,
                }),
            )
        };

        // Two role panes share the worktree → in use.
        let both = vec![orch_in("orchestrator"), orch_in("reviewer")];
        assert!(worktree_still_in_use(&both, wt));

        // After the reviewer closes, the orchestrator still roots it → in use.
        let one = vec![orch_in("orchestrator")];
        assert!(worktree_still_in_use(&one, wt));

        // After the last role closes → free. An unrelated agent doesn't count.
        let other = vec![record(Some("/somewhere/else"), None)];
        assert!(!worktree_still_in_use(&other, wt));
        assert!(!worktree_still_in_use(&[], wt));
    }

    // --- TOCTOU: concurrent-claim worktree race ---

    // When the worktree dir is already present (a concurrent creation claimed it
    // after the caller looked), `create_worktree` reports AlreadyClaimed rather
    // than failing.
    // Deterministic: the production code keys solely on `worktree_dir.exists()`
    // after a failed `git worktree add`, so a non-git clone dir suffices to force
    // the add to fail; the pre-created worktree dir drives the already-claimed verdict.
    #[tokio::test]
    async fn create_worktree_already_claimed_when_dir_present() {
        let ws = tempfile::tempdir().unwrap();
        let clone_dir = ws.path().join("clone"); // not a git repo → add fails
        std::fs::create_dir_all(&clone_dir).unwrap();
        let worktree_dir = ws.path().join("clone-dispatch-unit");
        // Simulate a concurrent creation having already made the worktree dir.
        std::fs::create_dir_all(&worktree_dir).unwrap();

        let outcome = create_worktree(
            &clone_dir,
            &worktree_dir,
            "agent/dispatch-unit",
            Creator::dispatch("unit"),
        )
        .await;
        assert_eq!(
            outcome,
            Ok(WorktreeCreation::AlreadyClaimed),
            "an already-present worktree dir is a concurrent claim → skip, not failure"
        );
    }

    // A genuine `git worktree add` failure with NO worktree dir on disk stays a
    // hard failure (Err), so real problems (bad ref, permissions, …) are
    // surfaced rather than masked as a concurrent claim.
    #[tokio::test]
    async fn create_worktree_propagates_genuine_failure() {
        let ws = tempfile::tempdir().unwrap();
        let clone_dir = ws.path().join("clone"); // not a git repo → add fails
        std::fs::create_dir_all(&clone_dir).unwrap();
        let worktree_dir = clone_dir.join(".worktrees").join("issue-9"); // absent

        let outcome = create_worktree(
            &clone_dir,
            &worktree_dir,
            "agent/issue-9",
            Creator::dispatch("unit"),
        )
        .await;
        assert!(
            outcome.is_err(),
            "a real add failure with no worktree on disk must propagate as Err, got {outcome:?}"
        );
    }

    // --- Issue #541: concurrent `git worktree add` reads a half-created
    // administrative directory ---

    /// A real git repo with one commit — `git worktree add` needs a commit to
    /// branch from. Disk-backed (issue #322 / CLAUDE.md rule 14): this fixture
    /// is a git repository plus its worktrees, not a scratch file.
    ///
    /// Through [`crate::git_env::fixture_git`], for exactly the reasons
    /// [`init_repo_with_worktree`] spells out — this fixture was the other half
    /// of the same module and was missed when that one was isolated (issue
    /// #1121 round three). The three `git config` writes it used to make are
    /// gone with it: the identity now arrives as `GIT_AUTHOR_*`/`GIT_COMMITTER_*`
    /// in the environment, and `commit.gpgsign` no longer needs neutralizing
    /// per-repo because no global or system config reaches the fixture at all.
    fn init_repo_with_commit(sandbox_root: &Path, repo: &Path) {
        std::fs::create_dir_all(repo).expect("create repo dir");
        let git = |args: &[&str]| {
            let out = crate::git_env::fixture_git(repo, sandbox_root)
                .args(args)
                .output()
                .unwrap_or_else(|e| panic!("spawn git {args:?}: {e}"));
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "--initial-branch=main", "--quiet"]);
        // The one config a fixture repository must carry itself, because
        // production `create_worktree` checks this repository out with the
        // ambient config while the assertions read it with the neutralized one
        // — see `pin_fixture_eol`, and issue #1121's `build-windows` red.
        crate::worktree_owner::pin_fixture_eol(repo, sandbox_root);
        std::fs::write(repo.join("README.md"), "seed\n").expect("write seed file");
        git(&["add", "README.md"]);
        git(&["commit", "--quiet", "-m", "seed"]);
    }

    /// Stage the state a `git worktree add` leaves in
    /// `$GIT_COMMON_DIR/worktrees/<name>` *between* creating the entry and
    /// finishing it — the window issue #541 is about.
    ///
    /// The byte sequence is git's own, read off an `strace` of `git worktree
    /// add` (2.55.0), which in order: `mkdir(worktrees/<name>)`, writes
    /// `locked`, writes `gitdir`, then `openat("commondir", O_CREAT|O_TRUNC)`
    /// — and only on the NEXT syscall writes `../..` into it. Every other `git
    /// worktree add` on the repo scans the worktree list before creating its own
    /// entry and reads each entry's `commondir`; on a short read git calls
    /// `die_errno()`, which prints `strerror(errno)` for an errno that was never
    /// set. That is where the reported message's giveaway `: Success` comes from.
    ///
    /// Staged rather than raced because that window is two adjacent syscalls
    /// wide. It IS reachable by genuine concurrency — measured on this box with
    /// N concurrent real `git worktree add`s against one repo: 12 failures in 960
    /// adds at N=64, 7 in 1024 at N=128, 0 in 960 at N=3 and 0 in 400 at N=16,
    /// every failure carrying the reported `fatal: failed to read
    /// .git/worktrees/<name>/commondir: Success` verbatim. About a thousand real
    /// worktree checkouts per observed failure is neither affordable in the fast
    /// tier nor a reliable gate, so the test stages the identical bytes and
    /// closes the window on a timer instead of on luck.
    fn begin_half_created_entry(repo: &Path, name: &str) -> PathBuf {
        let entry = repo.join(".git").join("worktrees").join(name);
        std::fs::create_dir_all(&entry).expect("create half-created worktree entry");
        std::fs::write(entry.join("locked"), "creating\n").expect("write locked");
        std::fs::write(
            entry.join("gitdir"),
            format!("{}\n", repo.join(name).join(".git").display()),
        )
        .expect("write gitdir");
        // The `O_CREAT|O_TRUNC` has happened; the write of `../..` has not.
        std::fs::write(entry.join("commondir"), b"").expect("create empty commondir");
        entry
    }

    /// The writer's very next syscall: `commondir` becomes readable and the
    /// window closes, exactly as it does when the concurrent add proceeds.
    fn finish_half_created_entry(entry: &Path) {
        std::fs::write(entry.join("commondir"), "../..\n").expect("finish commondir");
    }

    /// Issue #541 — three concurrent dispatches (`scheduler/dispatch/015`'s
    /// shape) must each end up with their worktree even though an unrelated
    /// `git worktree add` is mid-flight on the same repo. Each of the three
    /// scans the half-created entry, so each dies on it before its own worktree
    /// is created — the reported symptom, in the setup step, before any agent
    /// runs.
    ///
    /// The window is closed by a fourth party that holds no deck lock, so this
    /// exercises the case serialization alone cannot fix: a `git worktree add`
    /// the deck did not start (the user's own, or another tool's).
    ///
    /// Also pins the second-order defect: the add that dies on the scan has
    /// ALREADY created its `-b` branch, so a retry has to re-probe and ATTACH
    /// that branch rather than pass `-b` again — hence the per-dispatch HEAD
    /// assertion.
    #[tokio::test]
    async fn create_worktree_survives_a_concurrent_adds_half_created_entry() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        let repo = scratch.path().join("repo");
        init_repo_with_commit(scratch.path(), &repo);
        let entry = begin_half_created_entry(&repo, "concurrent-add");

        // Closes while the three dispatches are in flight. Not a timing race:
        // without a retry there is no second attempt for the timer to rescue,
        // so a slow machine cannot turn this green by accident.
        let closing = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            finish_half_created_entry(&entry);
        });

        let mut fires = Vec::new();
        for name in ["alpha", "beta", "gamma"] {
            let clone_dir = repo.clone();
            let worktree_dir = scratch.path().join(format!("repo-dispatch-{name}"));
            fires.push(tokio::spawn(async move {
                let branch = format!("agent/dispatch-{name}");
                let outcome = create_worktree(
                    &clone_dir,
                    &worktree_dir,
                    &branch,
                    Creator::dispatch("unit"),
                )
                .await;
                (name, worktree_dir, branch, outcome)
            }));
        }
        closing.await.expect("window-closing task");

        for fire in fires {
            let (name, worktree_dir, branch, outcome) = fire.await.expect("dispatch task");
            assert_eq!(
                outcome,
                Ok(WorktreeCreation::Created),
                "dispatch '{name}' must get its worktree despite a concurrent add's \
                 half-created entry; `Err(… commondir …)` is issue #541 itself, and \
                 `Ok(BranchExists)`/`… already exists` is a retry that failed to \
                 re-probe the branch its own failed attempt left behind"
            );
            assert!(
                worktree_dir.join("README.md").exists(),
                "dispatch '{name}' reported Created but its worktree has no checkout at {}",
                worktree_dir.display()
            );
            let head = run_git_capture(&[
                "-C",
                &worktree_dir.to_string_lossy(),
                "branch",
                "--show-current",
            ])
            .await
            .expect("read the new worktree's branch");
            assert_eq!(
                head.trim(),
                branch,
                "dispatch '{name}' must be checked out on its own branch"
            );
        }
    }

    /// Control for the test above, and the guard on the retry's blast radius: a
    /// `commondir` that never becomes readable is NOT transient — a crashed add
    /// leaves exactly this behind — so it must still surface as `Err` naming the
    /// file, not be retried away or swallowed. Bounds the retry too: if it ever
    /// became unbounded this test would hang rather than fail.
    #[tokio::test]
    async fn create_worktree_surfaces_a_half_created_entry_that_never_completes() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        let repo = scratch.path().join("repo");
        init_repo_with_commit(scratch.path(), &repo);
        let _entry = begin_half_created_entry(&repo, "abandoned-add");
        let worktree_dir = scratch.path().join("repo-dispatch-stuck");

        let err = create_worktree(
            &repo,
            &worktree_dir,
            "agent/dispatch-stuck",
            Creator::dispatch("stuck"),
        )
        .await
        .expect_err("a permanently unreadable commondir must surface as an error");
        assert!(
            err.contains("commondir"),
            "the error must still name the file git could not read, got: {err}"
        );
        assert!(
            !worktree_dir.exists(),
            "a failed creation must not leave a worktree behind at {}",
            worktree_dir.display()
        );
    }

    /// Issue #541, the other half of the fix: worktree creation is serialized
    /// PER REPOSITORY and, because the lock is an `flock(2)` on a file (a named
    /// mutex on Windows), between separate deck processes rather than merely
    /// between tasks in one — concurrent dispatches can come from different
    /// decks, and an in-process mutex would silently not cover them.
    ///
    /// Written the way the platform lock's own contract test is: a held lock
    /// makes the creation block, and releasing it lets the creation complete.
    /// The lock is taken through the SAME derivation production uses, so a
    /// change that moved worktree creation off this key would fail here rather
    /// than quietly stop serializing.
    #[tokio::test]
    async fn create_worktree_serializes_per_repository_across_processes() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        let repo = scratch.path().join("repo");
        init_repo_with_commit(scratch.path(), &repo);

        let lock_path = worktree_lock_path(&repo)
            .await
            .expect("a git repo must resolve a worktree lock path");
        assert!(
            lock_path.starts_with(repo.join(".git")),
            "the lock must live in the repository's git common dir (the contended \
             directory), got {}",
            lock_path.display()
        );
        let held = crate::platform::lock::acquire_spawn_lock(&lock_path)
            .await
            .expect("hold the repository's worktree lock, as another deck process would");

        let clone_dir = repo.clone();
        let worktree_dir = scratch.path().join("repo-dispatch-serialized");
        let creating = tokio::spawn(async move {
            create_worktree(
                &clone_dir,
                &worktree_dir,
                "agent/dispatch-serialized",
                Creator::dispatch("serialized"),
            )
            .await
        });
        // Long enough to reach the blocking wait. Not a race: while the lock is
        // held the creation can NEVER finish, so a slow machine also passes.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !creating.is_finished(),
            "worktree creation must wait while another process holds this \
             repository's worktree lock; not waiting is how two `git worktree add`s \
             end up reading each other's half-created entries (#541)"
        );

        drop(held);

        let outcome = tokio::time::timeout(Duration::from_secs(30), creating)
            .await
            .expect("releasing the lock must let the creation proceed")
            .expect("the creating task must not panic");
        assert_eq!(
            outcome,
            Ok(WorktreeCreation::Created),
            "once the lock is released the worktree must be created normally"
        );
    }

    /// A dispatch whose name is claimed by a LIVE worktree must be told that,
    /// not that its branch is left over from a dispatch "whose worktree is
    /// already gone" — the user can see the directory, and the leftover-branch
    /// message sends them to `git branch -D` for a tree another dispatch is
    /// working in.
    ///
    /// The mirror image of `dispatch.rs`'s
    /// `second_dispatch_of_a_name_reports_branch_exists_after_cleanup`, which
    /// pins the same distinction from the other side (dir gone → BranchExists).
    /// Serializing creation (#541) is what makes this reachable by design rather
    /// than by luck: the loser of a same-name race now always probes the branch
    /// AFTER the winner created it.
    #[tokio::test]
    async fn create_worktree_reports_a_live_claim_not_a_leftover_branch() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        let repo = scratch.path().join("repo");
        init_repo_with_commit(scratch.path(), &repo);
        let worktree_dir = scratch.path().join("repo-dispatch-claimed");

        assert_eq!(
            create_worktree(
                &repo,
                &worktree_dir,
                "agent/dispatch-claimed",
                Creator::dispatch("claimed")
            )
            .await,
            Ok(WorktreeCreation::Created),
            "precondition: the first dispatch claims the name"
        );

        assert_eq!(
            create_worktree(
                &repo,
                &worktree_dir,
                "agent/dispatch-claimed",
                Creator::dispatch("claimed")
            )
            .await,
            Ok(WorktreeCreation::AlreadyClaimed),
            "a second dispatch of a name whose worktree is still THERE is a live \
             claim; reporting BranchExists would tell the user their worktree is \
             gone while it is in front of them"
        );
        assert!(
            worktree_dir.exists(),
            "the live claim must be left untouched at {}",
            worktree_dir.display()
        );
    }

    /// The retry predicate matches the reported signature — including the
    /// `: Success` tell (`strerror` on an errno nothing set) — and does not
    /// match ordinary `git worktree add` failures, which must stay hard
    /// failures rather than costing a dispatch 1.5s of pointless backoff.
    #[test]
    fn worktree_scan_short_read_matches_only_the_commondir_signature() {
        // Verbatim from the issue…
        assert!(is_worktree_scan_short_read(
            "fatal: failed to read '.git/worktrees/repo-dispatch-alpha/commondir': Success"
        ));
        // …and verbatim from a real concurrent reproduction on git 2.55.0,
        // which prints the path unquoted.
        assert!(is_worktree_scan_short_read(
            "`git -C /tmp/repo worktree add /tmp/wt -b agent/x` failed (exit status: 128): \
             Preparing worktree (new branch 'agent/x')\n\
             fatal: failed to read .git/worktrees/w-2-2/commondir: Success"
        ));

        for genuine in [
            "fatal: a branch named 'agent/dispatch-alpha' already exists",
            "fatal: '/ws/repo-dispatch-alpha' already exists",
            "fatal: invalid reference: agent/nope",
            "fatal: not a git repository (or any of the parent directories): .git",
            "error: could not create leading directories of '/ws/x': Permission denied",
        ] {
            assert!(
                !is_worktree_scan_short_read(genuine),
                "a genuine failure must not be retried: {genuine}"
            );
        }
    }

    // --- Issue #425: the ownership marker is written at creation time ---

    /// The marker `worktree_reclaim` reads must actually be written by the one
    /// code path that runs `git worktree add`, and it must land in the
    /// worktree's own git metadata dir rather than anywhere in the working
    /// tree. Both halves matter: a marker inside the tree makes
    /// `git status --porcelain` non-empty forever, and the reclaim gate keeps
    /// every dirty worktree — so an in-tree marker would make the worktree
    /// permanently UNreclaimable, defeating the feature it enables.
    #[tokio::test]
    async fn create_worktree_marks_the_worktree_as_deck_owned_without_dirtying_it() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        let repo = scratch.path().join("repo");
        init_repo_with_commit(scratch.path(), &repo);
        let worktree_dir = scratch.path().join("repo-dispatch-marked");

        assert_eq!(
            create_worktree(
                &repo,
                &worktree_dir,
                "agent/dispatch-marked",
                Creator::dispatch("marked"),
            )
            .await,
            Ok(WorktreeCreation::Created)
        );

        let marker = crate::worktree_owner::marker_path(&worktree_dir)
            .expect("the created worktree must have a resolvable git metadata dir");
        assert!(
            marker.is_file(),
            "the deck must claim the worktree it just created; no marker at {}",
            marker.display()
        );
        assert!(
            !marker.starts_with(&worktree_dir),
            "the marker must live in the worktree's git metadata dir, never inside the \
             working tree — got {}",
            marker.display()
        );

        let status = crate::git_env::fixture_git(&worktree_dir, scratch.path())
            .args(["status", "--porcelain"])
            .output()
            .expect("git status");
        assert!(
            String::from_utf8_lossy(&status.stdout).trim().is_empty(),
            "marking a worktree must not make it dirty — a dirty worktree is kept by the \
             reclaim gate, so an in-tree marker would make marked worktrees permanently \
             unreclaimable; got:\n{}",
            String::from_utf8_lossy(&status.stdout)
        );

        // Idempotent: a re-created or re-attached worktree must not accumulate
        // state. Checked by parsing rather than by comparing bytes, because an
        // APPEND is exactly what would break — two concatenated documents are
        // not one document — while a legitimate rewrite changes the timestamp.
        crate::worktree_owner::write_marker(
            &worktree_dir,
            "agent/dispatch-marked",
            &Creator::dispatch("marked"),
        )
        .expect("re-marking an already-marked worktree must succeed");
        let after = std::fs::read_to_string(&marker).expect("read marker again");
        serde_json::from_str::<serde_json::Value>(&after).unwrap_or_else(|e| {
            panic!(
                "re-marking must REPLACE the marker, never append to it: after a second \
                 write the file must still be one document, but it did not parse ({e}):\n\
                 {after}"
            )
        });
    }

    /// PR #2431 round 2: the marker names the launch the worktree was created
    /// for, and a unit dispatched again at the same path and on the same
    /// branch, after the first tree and its branch were removed, leaves a marker naming the
    /// LATER launch, so a reclaim of the earlier launch's item can tell the
    /// tree is no longer its own. A creation that names no launch (the journal
    /// is disabled) leaves a marker the ownership gate still accepts and that
    /// names none.
    #[tokio::test]
    async fn create_worktree_marks_the_launch_and_a_recreation_names_the_latest() {
        use crate::worktree_owner::{MarkedLaunch, marked_launch_in};
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        let repo = scratch.path().join("repo");
        init_repo_with_commit(scratch.path(), &repo);
        let worktree_dir = scratch.path().join("repo-dispatch-unit");
        let branch = "agent/dispatch-unit";
        let repo_arg = repo.to_string_lossy().into_owned();
        let drop_branch =
            || async { run_git_status(&["-C", &repo_arg, "branch", "-D", branch]).await };
        let first = crate::work_journal::WorkId::parse("w-abcdefgh-0000000000000001").unwrap();
        let second = crate::work_journal::WorkId::parse("w-abcdefgh-0000000000000002").unwrap();
        let launch_of = |dir: &Path| {
            marked_launch_in(&crate::worktree_owner::git_dir_of(dir).expect("git dir resolves"))
        };
        // What the marker on disk names, read directly rather than through the
        // reader.
        let stored = |dir: &Path| -> Option<String> {
            let git_dir = crate::worktree_owner::git_dir_of(dir).expect("git dir resolves");
            let marker = git_dir.join(crate::worktree_owner::OWNER_MARKER_FILENAME);
            let doc: serde_json::Value =
                serde_json::from_slice(&std::fs::read(marker).ok()?).ok()?;
            doc["creator"]["launch"].as_str().map(str::to_owned)
        };

        assert_eq!(
            create_worktree(
                &repo,
                &worktree_dir,
                branch,
                Creator::dispatch("unit").for_launch(Some(&first)),
            )
            .await,
            Ok(WorktreeCreation::Created)
        );
        assert_eq!(launch_of(&worktree_dir), MarkedLaunch::Names(first.clone()));
        assert_eq!(stored(&worktree_dir).as_deref(), Some(first.as_str()));

        remove_worktree(&worktree_dir, &repo, RemovalPolicy::Force).await;
        assert!(!worktree_dir.exists(), "fixture precondition: removed");
        drop_branch().await.expect("delete the first unit's branch");
        assert_eq!(
            create_worktree(
                &repo,
                &worktree_dir,
                branch,
                Creator::dispatch("unit").for_launch(Some(&second)),
            )
            .await,
            Ok(WorktreeCreation::Created),
            "the same path and branch are created again"
        );
        assert_eq!(
            stored(&worktree_dir).as_deref(),
            Some(second.as_str()),
            "the recreated tree's marker file names the latest launch"
        );
        assert_eq!(
            launch_of(&worktree_dir),
            MarkedLaunch::Names(second),
            "the recreated tree's marker names the latest launch"
        );

        remove_worktree(&worktree_dir, &repo, RemovalPolicy::Force).await;
        drop_branch()
            .await
            .expect("delete the second unit's branch");
        assert_eq!(
            create_worktree(
                &repo,
                &worktree_dir,
                branch,
                Creator::dispatch("unit").for_launch(None),
            )
            .await,
            Ok(WorktreeCreation::Created)
        );
        assert!(crate::worktree_owner::is_marked(&worktree_dir));
        assert_eq!(launch_of(&worktree_dir), MarkedLaunch::Unnamed);
    }

    /// The dangerous direction. `AlreadyClaimed` means the worktree DIRECTORY
    /// was already on disk when our `git worktree add` ran, so this process did
    /// not create it — and the marker is an ownership claim consumed by a path
    /// that DELETES directories. Claiming a directory we did not create is the
    /// one failure this marker exists to prevent, so the already-claimed arm
    /// must leave the marker alone. (A concurrent dispatch that genuinely
    /// created it writes its own marker from its own `Created` arm.)
    #[tokio::test]
    async fn create_worktree_never_marks_a_worktree_it_did_not_create() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        let repo = scratch.path().join("repo");
        init_repo_with_commit(scratch.path(), &repo);
        let worktree_dir = scratch.path().join("repo-dispatch-foreign");

        // Somebody else's worktree, on this same repo, at the path our dispatch
        // is about to want: a real linked worktree, so it HAS a git metadata
        // dir a marker could be written into.
        let add = crate::git_env::fixture_git(&repo, scratch.path())
            .args(["worktree", "add", "-b", "someone-elses"])
            .arg(&worktree_dir)
            .output()
            .expect("git worktree add");
        assert!(
            add.status.success(),
            "fixture precondition: {}",
            String::from_utf8_lossy(&add.stderr)
        );
        let marker = crate::worktree_owner::marker_path(&worktree_dir)
            .expect("the foreign worktree must have a resolvable git metadata dir");
        assert!(
            !marker.is_file(),
            "fixture precondition: a plain `git worktree add` leaves no marker"
        );

        assert_eq!(
            create_worktree(
                &repo,
                &worktree_dir,
                "agent/dispatch-foreign",
                Creator::dispatch("foreign"),
            )
            .await,
            Ok(WorktreeCreation::AlreadyClaimed),
            "precondition: a present worktree dir is reported as already claimed"
        );
        assert!(
            !marker.is_file(),
            "a worktree the deck did not create must never be marked as deck-owned — \
             the marker gates an unattended `git worktree remove`; found one at {}",
            marker.display()
        );
    }

    // --- .worktrees/ git-status hygiene via .git/info/exclude ---

    // --- S5: workspace absolutization ---

    // --- Issue #791: warming a fresh worktree's devbox environment ---

    /// The program [`devbox_program`] hands back, when a test has set one.
    ///
    /// Exists for [`create_worktree_warms_the_environment_before_it_reports_created`]
    /// alone: the ordering it asserts is a property of `create_worktree`, and
    /// there is no way to observe it against the real `devbox` without
    /// materializing a nix environment inside a unit test. Under `cargo
    /// nextest` — the runner CLAUDE.md rule 5 names — every test is its own
    /// process, so this global is not shared with any other test.
    static DEVBOX_PROGRAM_OVERRIDE: Mutex<Option<String>> = Mutex::new(None);

    pub(super) fn devbox_program_override() -> Option<String> {
        DEVBOX_PROGRAM_OVERRIDE
            .lock()
            .expect("devbox program override lock")
            .clone()
    }

    /// Write an executable stand-in for `devbox` and return its path. `body` is
    /// the shell script after the shebang.
    #[cfg(unix)]
    fn stub_devbox(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("devbox-stub");
        crate::test_isolation::write_script(&path, format!("#!/bin/sh\n{body}\n"))
            .expect("write devbox stand-in");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod devbox stand-in");
        path
    }

    /// A worktree with no `devbox.json` must not spawn anything at all. Proven
    /// by pointing the warm-up at a program that does not exist: reaching the
    /// spawn would report `Unavailable`, so `NoManifest` is evidence the
    /// manifest probe short-circuited before any `exec`.
    #[tokio::test]
    async fn warm_up_starts_no_process_for_a_worktree_with_no_devbox_manifest() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        assert_eq!(
            warm_project_environment_with(
                scratch.path(),
                "/nonexistent/dot-agent-deck-devbox",
                Duration::from_secs(5),
            )
            .await,
            DevboxWarmup::NoManifest
        );
    }

    /// A machine with no `devbox` on `PATH` degrades to "no warm-up" rather
    /// than to a failed dispatch. devbox is optional for this project, so this
    /// is the ordinary case for most contributors, not an error path.
    #[tokio::test]
    async fn warm_up_degrades_when_devbox_is_not_installed() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        std::fs::write(scratch.path().join(DEVBOX_MANIFEST), "{}\n").expect("write devbox.json");
        let outcome = warm_project_environment_with(
            scratch.path(),
            "/nonexistent/dot-agent-deck-devbox",
            Duration::from_secs(5),
        )
        .await;
        assert!(
            matches!(outcome, DevboxWarmup::Unavailable(_)),
            "an absent devbox must be reported as unavailable, never propagated as a \
             dispatch failure; got {outcome:?}"
        );
    }

    /// A `devbox` that runs and fails — an `init_hook` needing a credential
    /// this host lacks, a manifest referencing a flake that will not build —
    /// is reported and stepped over. The roles then race exactly as they did
    /// before the warm-up existed, which is the pre-#791 status quo and not a
    /// new failure mode.
    #[cfg(unix)]
    #[tokio::test]
    async fn warm_up_degrades_when_devbox_exits_non_zero() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        std::fs::write(scratch.path().join(DEVBOX_MANIFEST), "{}\n").expect("write devbox.json");
        let stub = stub_devbox(scratch.path(), "echo 'nix build failed' >&2\nexit 3");
        let outcome = warm_project_environment_with(
            scratch.path(),
            &stub.to_string_lossy(),
            Duration::from_secs(30),
        )
        .await;
        match outcome {
            DevboxWarmup::Failed(stderr) => assert!(
                stderr.contains("nix build failed"),
                "the failure must carry devbox's own words, or the log says nothing \
                 actionable; got {stderr:?}"
            ),
            other => panic!("a non-zero devbox must report Failed, got {other:?}"),
        }
    }

    /// A `devbox` that never returns must cost the dispatch its bound and no
    /// more. Without this the warm-up would be a new way to wedge a dispatch
    /// forever — a strictly worse failure than the race it removes.
    #[cfg(unix)]
    #[tokio::test]
    async fn warm_up_is_bounded_when_devbox_hangs() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        std::fs::write(scratch.path().join(DEVBOX_MANIFEST), "{}\n").expect("write devbox.json");
        // Short, because the child now SURVIVES the bound by design (see the
        // test below) — a `sleep 600` here would leave one behind per run.
        let stub = stub_devbox(scratch.path(), "sleep 5");
        let started = std::time::Instant::now();
        let outcome = warm_project_environment_with(
            scratch.path(),
            &stub.to_string_lossy(),
            Duration::from_millis(300),
        )
        .await;
        assert_eq!(outcome, DevboxWarmup::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "the bound must actually bound: a 5s stand-in against a 300ms bound \
             returned after {:?}",
            started.elapsed()
        );
    }

    /// A `devbox` that outlives the bound must be LEFT RUNNING, not killed.
    ///
    /// This is a regression test for a claim that shipped into review as false.
    /// The code asserted the child survived because `kill_on_drop` is off, which
    /// is true and insufficient: dropping a timed-out `Command::output()` future
    /// closes our ends of the child's pipes, and devbox is a Go program that
    /// dies on `SIGPIPE` at its next write to stderr — which it does constantly,
    /// since materializing prints progress. Measured directly: against the
    /// dropped-future version this test fails, because the stand-in below never
    /// reaches its final line.
    ///
    /// It matters because killing it is the one outcome strictly worse than
    /// never having warmed at all: a half-written `.devbox` state file is the
    /// `compact json for hashing: unexpected end of JSON input` half of #791, so
    /// an abandoned warm-up would MANUFACTURE the second failure mode while
    /// trying to prevent the first.
    #[cfg(unix)]
    #[tokio::test]
    async fn warm_up_leaves_a_slow_devbox_running_rather_than_killing_it() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        std::fs::write(scratch.path().join(DEVBOX_MANIFEST), "{}\n").expect("write devbox.json");
        let finished = scratch.path().join("finished");
        // Chatty on stderr first — that is what makes a killed child observable
        // at all, since the death is a SIGPIPE on a write.
        let stub = stub_devbox(
            scratch.path(),
            &format!(
                "i=0\nwhile [ $i -lt 8 ]; do echo \"Info: installing $i\" >&2; sleep 0.25; \
                 i=$((i+1)); done\nprintf done > {}",
                finished.to_string_lossy()
            ),
        );
        let outcome = warm_project_environment_with(
            scratch.path(),
            &stub.to_string_lossy(),
            Duration::from_millis(300),
        )
        .await;
        assert_eq!(outcome, DevboxWarmup::TimedOut);
        assert!(
            !finished.is_file(),
            "the stand-in must still have been running when the bound expired, or \
             this proves nothing about what happens to a slow one"
        );

        // Wait for the stand-in to finish on its own. A killed one never writes
        // the marker, so the deadline is the red path; it is a diagnostic bound,
        // not a guess at how long ~2 s of stand-in takes on a loaded runner. A
        // fixed 5 s sleep here read a merely slow stand-in as a killed one.
        let _ = tokio::time::timeout(Duration::from_secs(30), async {
            while !finished.is_file() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        assert!(
            finished.is_file(),
            "a devbox that outlives the bound must be left running — killing it \
             abandons a half-materialized .devbox, which is the second failure \
             mode of #791 rather than a fix for the first"
        );
    }

    /// THE ordering assertion, and the reason the warm-up lives inside
    /// `create_worktree` rather than at its call sites.
    ///
    /// `create_worktree` is the only `git worktree add` in `src/`, so a
    /// worktree cannot come into existence anywhere else; every caller spawns
    /// only after awaiting it. This pins the remaining link: that the warm-up
    /// has already COMPLETED by the time `Created` is reported. The stand-in
    /// writes a marker file, and the marker is asserted the instant
    /// `create_worktree` returns — so a warm-up moved into the background, or
    /// after the return, or dropped altogether, fails here.
    ///
    /// It is a structural claim, deliberately: reproducing the race itself
    /// proves nothing either way (issue #791 measured 6/6 clean and later 1/6
    /// failing on the same code), so what is worth pinning is the ordering.
    #[cfg(unix)]
    #[tokio::test]
    async fn create_worktree_warms_the_environment_before_it_reports_created() {
        let scratch = crate::test_temp::tempdir().expect("scratch tempdir");
        let repo = scratch.path().join("repo");
        init_repo_with_commit(scratch.path(), &repo);
        // Committed, so the fresh worktree checks one out and the warm-up's
        // manifest probe sees it — exactly as a real dispatched worktree does.
        std::fs::write(repo.join(DEVBOX_MANIFEST), "{}\n").expect("write devbox.json");
        let git_add = crate::git_env::fixture_git(&repo, scratch.path())
            .args(["add", DEVBOX_MANIFEST])
            .output()
            .expect("git add devbox.json");
        assert!(git_add.status.success());
        let git_commit = crate::git_env::fixture_git(&repo, scratch.path())
            .args(["commit", "--quiet", "-m", "devbox"])
            .output()
            .expect("git commit devbox.json");
        assert!(git_commit.status.success());

        let evidence = scratch.path().join("warmed");
        let stub = stub_devbox(
            scratch.path(),
            &format!(
                "sleep 0.2\nprintf '%s' \"$PWD\" > {}\n",
                evidence.to_string_lossy()
            ),
        );
        *DEVBOX_PROGRAM_OVERRIDE
            .lock()
            .expect("devbox program override lock") = Some(stub.to_string_lossy().into_owned());

        let worktree_dir = scratch.path().join("repo-dispatch-warm");
        let outcome = create_worktree(
            &repo,
            &worktree_dir,
            "agent/dispatch-warm",
            Creator::dispatch("warm"),
        )
        .await;
        assert_eq!(outcome, Ok(WorktreeCreation::Created));
        assert!(
            evidence.is_file(),
            "create_worktree must not report Created until the warm-up has finished — \
             a role spawned against a still-cold .devbox is precisely issue #791"
        );
        // CANONICALIZED on both sides, not compared as strings. On macOS the
        // temp root is `/var/...`, which is a symlink to `/private/var/...`, so
        // the shell's `$PWD` — read from `getcwd()`, already resolved — never
        // equals the path we passed in. Caught by `build-macos` on PR #881,
        // where this assertion was the only failure in 2402 tests. What the
        // assertion is about is directory IDENTITY, so resolving both is the
        // fix rather than a workaround.
        let reported = std::fs::read_to_string(&evidence).expect("read the warm-up's evidence");
        assert_eq!(
            std::fs::canonicalize(reported.trim()).expect("canonicalize the reported cwd"),
            std::fs::canonicalize(&worktree_dir).expect("canonicalize the worktree dir"),
            "the warm-up must run in the NEW worktree; warming any other directory \
             leaves that worktree's .devbox exactly as cold as it was"
        );
    }
}
