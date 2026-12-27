//! PRD #1790 stage 2: the interrupted work list, derived from the work
//! journal, the launch records and the kept report files.
//!
//! It works on what its callers hand it: it opens no file and runs no Git and
//! no forge query (the daemon adds Git and PR facts in a separate step,
//! [`crate::interrupted_work_daemon`], per the journal's authority boundary in
//! `docs/develop/work-journal.md`). The one filesystem access is resolving a
//! workspace, which compares paths in their canonical form as the journal's
//! redaction does. It also holds the wire shapes of the stage 2 daemon verbs
//! and the words every client shows for them (decision D2).
//!
//! # What counts as interrupted
//!
//! An attempt is **interrupted** when its `attempt_ended` (keyed by attempt id
//! across the whole read, never by line order) says `interrupted`, or when it
//! has no `attempt_ended` at all and its run is not live: startup recovery
//! runs in the background, so a dead run's open attempt may not have its end
//! written yet. A work is interrupted when one of its attempts is and the
//! work has no `closed` line.
//!
//! # Items
//!
//! Works roll up to one **item** per root work. From a work, the walk goes up
//! its `parent` while the step stays inside one piece of work: a delegation
//! into its orchestration, and an orchestration into the dispatch that
//! started it. Any other parent (the
//! dispatcher's pane or orchestration, a scheduled fire) is the item's
//! **launcher**, not part of it. An item is listed when a work under it is
//! interrupted and no work under it has a live attempt, or when it carries a
//! report left for a caller that is gone (decision D3), and never when its
//! root was closed as dismissed or reclaimed.
//!
//! # Reports left for a caller that is gone
//!
//! A `reported` line's report is joined to its retained file by report id. It
//! was left for a caller that is gone when the file was not acknowledged and
//! either was adopted from an ended run in state pinned, recovered or
//! unlisted, or is this run's own file in state recovered (the inbox accepted
//! it and set it aside when its caller went away, so its line still says
//! `inbox`), or the line says it went to recovery. It is listed under the item
//! of the work that produced it, closed or not.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::launch_records::{LaunchRead, LaunchRecord};
use crate::retained_store::KeptReport;
use crate::work_journal::{
    AttemptId, CloseHow, Destination, EndHow, Event, JournalRead, Launch, Refs, WorkId, Workspace,
};

/// The most `parent` steps a walk takes, so a malformed journal with a cycle
/// or a very long chain cannot loop.
const MAX_WALK: usize = 64;

/// What an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    /// A dispatched unit (`launch=dispatch`), single or orchestration-shaped.
    Unit,
    /// An orchestration started from a client or by a scheduled fire.
    Orchestration,
    /// A plain agent: a pane, or a scheduled fire's pane, or a work whose
    /// `opened` is not in the read. Also what a kind this build does not know
    /// reads as, such as the `issue_dispatch` items a daemon from before issue
    /// #222 lists, so one such item does not fail the whole list.
    #[serde(other)]
    Agent,
}

/// The item's last journal line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastEntry {
    /// The line's `kind`, as the journal writes it (`attempt_ended`, …).
    pub kind: String,
    pub ts_ms: u64,
}

/// A report kept for the item that the caller it was for never read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemReport {
    pub report_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_id: Option<String>,
    /// When the deck removes the report's file, in milliseconds since the
    /// Unix epoch; `null` while it is held with no deadline yet.
    #[serde(default)]
    pub kept_until_ms: Option<u64>,
}

/// One entry of the interrupted work list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterruptedItem {
    /// The root work's id: the item's stable id.
    pub id: WorkId,
    pub kind: ItemKind,
    /// A display name: the unit's or agent's pane name, or the
    /// orchestration's name.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    /// The absolute path of the directory the work ran in (a dispatched
    /// unit's worktree), as the journal and launch records recorded it; not
    /// checked to exist.
    #[serde(default)]
    pub worktree: Option<String>,
    /// What started it: the dispatcher's pane or orchestration name, or a
    /// schedule's name; `null` when it was started from a client.
    #[serde(default)]
    pub launcher: Option<String>,
    pub last_entry: LastEntry,
    #[serde(default)]
    pub reports: Vec<ItemReport>,
    /// Kept reports of the item left out of [`Self::reports`] to keep the
    /// reply bounded ([`fit_list`], [`fit_show_page`]), those before a page
    /// included; list them a page at a time with
    /// [`crate::daemon_protocol::AttachRequest::ShowInterrupted`]'s
    /// `reports_from`, and read one by its id with its `report`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reports_omitted: usize,
    /// A name, path or other string of the item was longer than
    /// [`MAX_FIELD_BYTES`] and was cut to it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    /// How far the item's work got, from the journal.
    #[serde(default)]
    pub progress: Progress,
    /// Live Git and pull request facts about the item's worktree and branch,
    /// read when the list was asked for with them (`git: true`); absent
    /// otherwise, so the plain list's shape does not change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitFacts>,
    /// PRD #1790 stage 3: the agents that served the item, one per distinct
    /// attempt, each with whether it can be restored. Empty from a daemon
    /// before stage 3. Issue #2751: the interrupted ones not yet brought
    /// back come first, in the order they started, then the others, newest
    /// first; a reply carries at most [`MAX_ITEM_AGENTS`] ([`fit_agents`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<ItemAgent>,
    /// The item's agents a reply left out of [`Self::agents`] past
    /// [`MAX_ITEM_AGENTS`] ([`fit_agents`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub agents_omitted: usize,
}

/// PRD #1790 stage 3: the most agents one item of a reply lists
/// ([`fit_agents`]).
pub const MAX_ITEM_AGENTS: usize = 16;

/// Issue #2751: cut `item`'s agents to [`MAX_ITEM_AGENTS`] for a reply,
/// counting the rest in [`InterruptedItem::agents_omitted`]. The derivation
/// orders them so the first are the ones a person needs most (`Index::agents`):
/// the interrupted agents not yet brought back, then the others, newest
/// first. So an interrupted agent is never left out while one the restart did
/// not stop is shown.
pub fn fit_agents(item: &mut InterruptedItem) {
    let total = item.agents.len();
    if total > MAX_ITEM_AGENTS {
        item.agents.truncate(MAX_ITEM_AGENTS);
        item.agents_omitted += total - MAX_ITEM_AGENTS;
    }
}

/// PRD #1790 stage 3: one agent of an interrupted item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemAgent {
    /// The attempt (`<run>/<agent id>`): what a restore or start-over names.
    pub attempt: AttemptId,
    /// Its pane's display name, from its launch record.
    #[serde(default)]
    pub name: Option<String>,
    /// The agent it ran, from its launch record or the session it reported.
    #[serde(default)]
    pub agent_type: Option<crate::event::AgentType>,
    /// Its role, for an orchestration's agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The folder it ran in, from its launch record; not checked to exist.
    #[serde(default)]
    pub folder: Option<String>,
    /// PR #2660 fix24: the orchestration instance it served as a role, from
    /// its launch record ([`crate::agent_pty::TabMembership::Orchestration`]'s
    /// `orchestration_id`, which a restored role keeps), so a client can tell
    /// whether an open orchestration tab is this item's team. Left out when
    /// it is unknown, or longer than [`MAX_FIELD_BYTES`] (an identity is not
    /// cut). Additive: absent from an older daemon, ignored by an older
    /// client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestration_id: Option<String>,
    /// Whether it can be restored, from the journal and the launch records
    /// alone: the folder, the old process and the saved task are checked
    /// when a restore or start-over is asked for. In a daemon's reply also from
    /// the folder's disk, where nobody can bring an agent back on it (PRD #2828).
    pub restore: RestoreVerdict,
    /// Issue #3029: the agent a restore or start over started in its place,
    /// while that one waits at a question of its own before its session
    /// starts ([`RestoreOutcome::waiting`]). The verdict stays what it was,
    /// for when that start fails; a restore asked for meanwhile is refused
    /// `already-restoring`. Additive: an older client ignores it and shows
    /// the verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<WaitingAgent>,
}

/// Issue #3029: an agent a restore or start over started that asked
/// something before its session starts, such as whether to trust its folder.
/// It is kept running until the person answers it in its pane; what a
/// confirmed start does happens then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingAgent {
    /// The interrupted attempt it was started for.
    pub attempt: AttemptId,
    /// The new agent.
    pub agent_id: String,
    /// The new agent's pane, where its question is.
    pub pane_id: String,
    #[serde(default)]
    pub name: Option<String>,
}

/// PRD #1790 stage 3: whether an agent can be restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RestoreVerdict {
    /// The deck holds a conversation id the agent can be resumed into.
    Resume,
    /// It cannot be resumed, but its command and folder can start it again
    /// without its conversation.
    StartOver { reason: RestoreReason },
    /// Neither.
    #[serde(rename = "none")]
    NotRestorable { reason: RestoreReason },
    /// A verdict of a newer daemon's.
    #[serde(other)]
    Unknown,
}

impl RestoreVerdict {
    /// Why it cannot be resumed; `None` for [`RestoreVerdict::Resume`].
    pub fn reason(self) -> Option<RestoreReason> {
        match self {
            RestoreVerdict::Resume => None,
            RestoreVerdict::StartOver { reason } | RestoreVerdict::NotRestorable { reason } => {
                Some(reason)
            }
            RestoreVerdict::Unknown => Some(RestoreReason::Unknown),
        }
    }
}

/// PRD #1790 stage 3: why an agent cannot be resumed. The wire codes are
/// kebab-case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestoreReason {
    /// The agent is one the deck cannot resume by id yet, or an
    /// unrecognised command.
    AgentCannotResume,
    /// The agent never reported a conversation id the deck kept.
    NoSessionId,
    /// The conversation id the deck holds is not of the agent's own syntax.
    SessionIdInvalid,
    /// No launch record says how the agent was started.
    NoLaunchRecord,
    /// More than one launch record could be the agent's, or the journal
    /// holds its attempt under more than one piece of work, or two of the
    /// item's agents were in one conversation.
    AmbiguousRecord,
    /// The folder it started in had been moved away.
    FolderMoved,
    /// Its launch record names no folder it started in.
    FolderUnknown,
    /// It served an orchestration, or a unit run by more than one agent,
    /// which a daemon before PRD #1790 Stage 4 does not restore. This build
    /// never gives it; an older daemon still does.
    OrchestrationLater,
    /// PRD #1790 Stage 4: it served as an orchestration's role, and its
    /// launch was recorded by a deck version that did not keep which seat it
    /// held, so it cannot be put back in its team. Additive: an older client
    /// reads it as [`Self::Unknown`].
    RoleSeatUnknown,
    /// An orchestration's worker that starts fresh for each task.
    ClearWorker,
    /// The pane ran the default shell, not an agent.
    DefaultShell,
    /// The journal or launch-record read was incomplete.
    IncompleteRead,
    /// A restart did not stop it: it ended on its own, or is still running.
    NotInterrupted,
    /// A restore with its conversation was tried and did not take, so it
    /// can only be started over.
    NotResumed,
    /// Review R#2: its launch record does not say which process it was (a
    /// build before stage 3 wrote it), so the deck cannot tell the old agent
    /// is gone and will not resume its conversation; it can be started over.
    OldProcessUnknown,
    /// Review (Qodo #5): the deck already brought this agent back (a
    /// restore or a start over recorded its successor), while another agent
    /// of the same item is still interrupted, so the item stays listed.
    Restored,
    /// PRD #1790 (automatic restore): the deck stopped unexpectedly soon after
    /// it last brought agents back on its own, so this start did not bring
    /// them back ([`AutoRestoreStatus::held`]).
    AutoHeld,
    /// PRD #1790 (automatic restore): bringing agents back after a restart is
    /// switched off (`[daemon] restore_after_restart = false`, or
    /// `DOT_AGENT_DECK_AUTO_RESTORE=off`).
    AutoOff,
    /// PRD #1790 (automatic restore, review R3/A6): the deck brings back at
    /// most [`crate::auto_restore::MAX_AUTO_RESTORE`] agents on its own per
    /// start, and this one was past that limit.
    AutoTooMany,
    /// PRD #1790 (automatic restore, audit A7): the deck could not read its
    /// record of earlier restarts, so it brought nothing back on its own.
    AutoStoreUnreadable,
    /// PRD #1790 (automatic restore, audit A9): the deck's config file exists
    /// but could not be read, so it brought nothing back on its own.
    AutoConfigUnreadable,
    /// PRD #1790 (automatic restore, review R1/N3/K1): the agent's command
    /// gives it a task or runs it without a person, so the deck does not
    /// bring it back on its own. A person still can.
    CommandPrompt,
    /// PR #2646 review: the folder it runs in is not on disk.
    FolderMissing,
    /// PR #2646 review: another account could change the folder it runs in,
    /// or the path to it.
    FolderUnsafe,
    /// PR #2646 review: another agent is, or may be, in its conversation.
    SessionInUse,
    /// PRD #1790 PR C: the agent running now was started outside the deck's
    /// launcher, so a restart cannot bring it back with its conversation
    /// ([`crate::launch_mark`]). A forecast reason only. Additive: an older
    /// client reads it as [`Self::Unknown`].
    OutsideLauncher,
    /// PRD #2828: on Windows, another account of the computer can change the
    /// folder it runs in, so the deck does not bring it back on its own. A
    /// person still can. Additive: an older client reads it as
    /// [`Self::Unknown`].
    FolderOpen,
    /// PRD #2828: on Windows, it belongs to a team and its folder is on a disk
    /// where no team starts, so neither the deck nor a person brings it back
    /// there. Additive, as [`Self::FolderOpen`] is.
    TeamFolder,
    /// PRD #2828: the deck runs as administrator and the agent did not, or its
    /// launch record does not say, so the deck does not bring it back on its
    /// own. A person still can. Additive, as [`Self::FolderOpen`] is.
    AutoElevated,
    /// Issue #2951: an on-demand instance that was idle when the deck stopped,
    /// or is idle now, for a forecast. A restart leaves it stopped on purpose;
    /// a person can still restore it. Additive: an older client reads it as
    /// [`Self::Unknown`].
    IdleInstance,
    /// PRD #2828: on Windows, the folder it runs in is on the network, where
    /// the deck brings no agent back. Additive: an older client reads it as
    /// [`Self::Unknown`].
    FolderOnNetwork,
    /// A reason of a newer daemon's.
    #[serde(other)]
    Unknown,
}

/// How far an item's work got, from its journal lines alone: how many
/// attempts ran under it, the roles they ran as, and how many tasks were
/// delegated and how many of those were closed as done (`closed
/// how=task_done`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// Distinct attempts across every work of the item.
    #[serde(default)]
    pub attempts: u64,
    /// The roles those attempts ran as, in the order the journal first names
    /// each (an `attempt_started`'s role, or the role a delegation's `opened`
    /// names), across all of the item's works, at most [`MAX_PROGRESS_ROLES`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    /// Delegated tasks (`opened launch=delegation`) under the item.
    #[serde(default)]
    pub delegations: u64,
    /// Of those, the ones closed as done.
    #[serde(default)]
    pub delegations_done: u64,
}

/// The most roles a [`Progress`] names.
pub const MAX_PROGRESS_ROLES: usize = 16;

/// What Git (and `gh`) said about an item's worktree and branch when it was
/// listed. Every fact is `None` when it could not be read within its bound,
/// or does not apply (a worktree that is gone has no dirty state).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFacts {
    /// Whether the worktree directory is on disk.
    #[serde(default)]
    pub worktree_exists: Option<bool>,
    /// Whether `git status` reports uncommitted changes in it.
    #[serde(default)]
    pub dirty: Option<bool>,
    /// How many commits its `HEAD` has that no remote-tracking branch holds.
    #[serde(default)]
    pub unpushed_commits: Option<u64>,
    /// Whether the item's branch is a local branch of the repository.
    #[serde(default)]
    pub branch_exists: Option<bool>,
    /// The state of the branch's pull request.
    #[serde(default)]
    pub pr: PrFact,
}

/// The state of an item's pull request, as `gh` reported it within its
/// bound.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrFact {
    Open,
    Merged,
    /// Closed without being merged.
    Closed,
    /// `gh` found no pull request for the branch.
    None,
    /// Not asked, or `gh` did not answer within its bound.
    #[default]
    #[serde(other)]
    Unknown,
}

/// The answer to showing one item: the item and the bodies of its kept
/// reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterruptedShow {
    pub item: InterruptedItem,
    /// The item's kept reports, at most [`MAX_SHOWN_REPORTS`], in the item's
    /// order.
    #[serde(default)]
    pub reports: Vec<ShownReport>,
    /// The listing that found the item was incomplete
    /// ([`InterruptedList::incomplete`]).
    #[serde(default)]
    pub incomplete: bool,
    /// Bodies of the first [`MAX_SHOWN_REPORTS`] reports left out because
    /// the reply would have been too large ([`fit_show`]); read each by its
    /// id.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bodies_omitted: usize,
    /// The index, among all of the item's kept reports, of the first report
    /// entry [`InterruptedItem::reports`] carries here: the page asked for
    /// with `reports_from` ([`fit_show_page`]); `0` for the first page.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reports_from: usize,
    /// Where the next page of the item's kept reports starts, to ask for it
    /// with `reports_from`; `None` when this answer reaches the last one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_reports_from: Option<usize>,
}

/// One kept report's body, for showing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownReport {
    pub report_id: String,
    /// The report, framed as untrusted text written by an agent; `None` when
    /// it could not be read (see `error`).
    #[serde(default)]
    pub body: Option<String>,
    /// The file was longer than [`MAX_SHOWN_REPORT_BYTES`], so `body` holds
    /// its start only.
    #[serde(default)]
    pub cut: bool,
    /// Why the body could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The most reports a show returns bodies for.
pub const MAX_SHOWN_REPORTS: usize = 16;

/// The most of each report's file a show reads.
pub const MAX_SHOWN_REPORT_BYTES: u64 = 64 * 1024;

/// The most items a list answers with; [`InterruptedList::omitted`] counts
/// the rest.
pub const MAX_LISTED_ITEMS: usize = 2_000;

/// The most bytes a list's, a show's or a dismissal's JSON answer may take:
/// half the attach protocol's 16 MiB frame bound, leaving room for the
/// response's envelope and the Git facts a list adds after it is fitted
/// ([`GIT_FACTS_RESERVE`]).
pub const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;

/// The bytes a list sets aside per item for the Git facts it adds after
/// fitting: a [`GitFacts`] with every field set serialises far below this.
pub const GIT_FACTS_RESERVE: usize = 512;

/// The most report entries each item of a list carries;
/// [`InterruptedItem::reports_omitted`] counts the rest.
pub const MAX_LISTED_REPORTS: usize = 16;

/// The most bytes a show's report entries (not their bodies) may take.
pub const MAX_SHOWN_ENTRY_BYTES: usize = 1024 * 1024;

/// The longest string of an item a reply carries, in bytes. A journal line
/// is at most 4 KiB, so only a launch record's longer display string is ever
/// cut.
pub const MAX_FIELD_BYTES: usize = 4096;

/// Why a reclaim or dismissal was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RefusalReason {
    /// The request carried an agent's pane claim (decision D4). A guard for
    /// a cooperative agent, not an authentication boundary: see
    /// [`crate::interrupted_work_daemon`].
    AgentCaller,
    /// The request named nothing, or named items and `all` together.
    BadRequest,
    /// The request named more items, or longer ids, than one request may
    /// ([`crate::interrupted_work_daemon::MAX_DISMISS_IDS`] and its
    /// siblings).
    TooLarge,
    /// The journal could not be read.
    Unreadable,
    /// The journal read stopped at its budget, so the item's state is not
    /// known for certain.
    IncompleteRead,
    /// No listed item has that id, name or branch, or the item is no longer
    /// interrupted.
    NotListed,
    /// More than one listed item matches.
    Ambiguous,
    /// A plain agent's item, which has no worktree the deck created
    /// (decision D1): it can be dismissed, not reclaimed.
    PlainAgent,
    /// The item names no worktree, or it is not on disk.
    NoWorktree,
    /// The directory is not a linked worktree's top level.
    NotLinkedWorktree,
    /// The worktree's checked-out branch is not the item's.
    BranchMismatch,
    /// The worktree carries no deck ownership marker.
    NotOwned,
    /// The worktree's ownership marker names another launch than this item
    /// (PR #2431 review, round 2): the work was dispatched again at the same
    /// path and on the same branch, and that later run created the tree that
    /// is there now.
    NewerRun,
    /// The worktree's ownership marker names no launch the deck can match to
    /// this item (PR #2431 round 2): an older build wrote it, the launch had
    /// no work id to record, or the marker could not be read. Whether the
    /// tree is still this item's cannot be confirmed, so it is kept.
    OwnerUnconfirmed,
    /// Something this daemon runs is still rooted in the worktree.
    StillInUse,
    /// Whether something this daemon runs is rooted in the worktree could not
    /// be told: a directory an agent runs in could not be resolved.
    InUseUnknown,
    /// The journal could not record the close.
    NotRecorded,
    /// Issue #2780: the deck is still bringing an agent of the item back
    /// after its restart ([`crate::auto_restore::AutoRestore::still_bringing_back`]).
    BeingRestored,
    /// Issue #3029: an agent started for the item waits at a question of its
    /// own ([`ItemAgent::waiting`]). Additive: an older client reads it as
    /// unknown.
    WaitingForAnswer,
    #[serde(other)]
    Unknown,
}

/// A refusal and the sentence that explains it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub reason: RefusalReason,
    pub message: String,
}

impl Refusal {
    pub fn new(reason: RefusalReason) -> Self {
        Refusal {
            reason,
            message: refusal_sentence(reason).to_string(),
        }
    }
}

/// What a reclaim did, or would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReclaimVerdict {
    /// The worktree was removed and the branch kept.
    Removed,
    /// A dry run: the worktree would be removed.
    WouldRemove,
    /// Kept: it has uncommitted changes.
    KeptDirty,
    /// Kept: other worktrees lie inside it (decision D6).
    KeptHoldsWorktrees,
    /// Kept: whether it has uncommitted changes could not be checked.
    KeptCouldNotCheck,
    /// Kept: `git worktree remove` failed.
    RemoveFailed,
    /// The removal did not answer within its bound.
    TimedOut,
    /// Kept: just before removing it, the worktree was no longer the one the
    /// reclaim checked (another directory at its path, a missing owner
    /// marker, or another branch checked out), so nothing was removed.
    KeptChanged,
    /// Kept: the repository's worktree lock, which worktree creation and
    /// removal take, was not obtained before the reclaim's wait ran out, so
    /// nothing was removed. Not proof that one operation held it throughout:
    /// the wait samples the lock, so holders taking turns end here too.
    KeptBusy,
    /// Kept: the repository's worktree lock could not be taken for another
    /// reason than another operation holding it (its path could not be
    /// resolved, or its file could not be opened or locked), so nothing was
    /// removed.
    KeptCouldNotLock,
    /// Refused before anything was checked or removed; see
    /// [`ReclaimOutcome::refusal`].
    Refused,
    #[serde(other)]
    Unknown,
}

/// The answer to a reclaim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReclaimOutcome {
    /// The item's id, when the request resolved to one.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    pub verdict: ReclaimVerdict,
    /// The verdict's sentence ([`reclaim_sentence`]), or the refusal's.
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<Refusal>,
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    /// Commits on the branch that no remote holds, counted before removal.
    /// The branch keeps them; it never blocks a reclaim (decision D5).
    #[serde(default)]
    pub unpushed_commits: Option<u64>,
    /// The worktrees inside it, for [`ReclaimVerdict::KeptHoldsWorktrees`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nested_worktrees: Vec<String>,
    /// For [`ReclaimVerdict::Removed`]: the journal recorded the item as
    /// reclaimed, so it is no longer listed. `false` means it will be listed
    /// again although its worktree is gone.
    #[serde(default)]
    pub recorded: bool,
}

impl ReclaimOutcome {
    /// A refusal for `reason`.
    pub fn refused(id: Option<String>, dry_run: bool, reason: RefusalReason) -> Self {
        let refusal = Refusal::new(reason);
        ReclaimOutcome {
            id,
            dry_run,
            verdict: ReclaimVerdict::Refused,
            message: refusal.message.clone(),
            refusal: Some(refusal),
            worktree: None,
            branch: None,
            unpushed_commits: None,
            nested_worktrees: Vec::new(),
            recorded: false,
        }
    }
}

/// One dismissed item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissedItem {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
}

/// One id a dismissal refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissRefused {
    /// The id, name or branch as the request gave it.
    pub id: String,
    pub refusal: Refusal,
}

/// The answer to a dismissal.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissOutcome {
    #[serde(default)]
    pub dismissed: Vec<DismissedItem>,
    #[serde(default)]
    pub refused: Vec<DismissRefused>,
    /// The whole request was refused and nothing was dismissed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<Refusal>,
    /// The listing the ids were matched against was incomplete.
    #[serde(default)]
    pub incomplete: bool,
    /// Items dismissed but left out of [`Self::dismissed`], past
    /// [`MAX_DISMISS_REPORTED`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dismissed_omitted: usize,
    /// Refusals left out of [`Self::refused`], past [`MAX_DISMISS_REPORTED`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub refused_omitted: usize,
    /// Set by a client that sent the dismissal in batches
    /// ([`dismiss_batches`]) when a batch after the first did not answer
    /// with a dismissal: the rest were not sent. The daemon never sets it;
    /// the desktop's bridge hands it to the webview with the outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<DismissStopped>,
}

/// Why a dismissal sent in batches stopped before its last batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DismissStopReason {
    /// The daemon process the batches were pinned to was replaced: a batch
    /// was withheld, or another process answered.
    Replaced,
    /// The daemon refused a batch whole; [`DismissStopped::refusal`] says why.
    Refused,
    /// A batch got no answer: the daemon could not be reached, or did not
    /// answer in time.
    Failed,
    #[serde(other)]
    Unknown,
}

/// A dismissal sent in batches that stopped before its last batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissStopped {
    pub reason: DismissStopReason,
    /// The refusal, for [`DismissStopReason::Refused`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<RefusalReason>,
    /// How many of the confirmed ids were not dismissed by it: the stopped
    /// batch's and every later one's.
    pub not_sent: usize,
}

/// The confirmed `ids` of a dismissal split into the selectors the daemon
/// admits, in order: each batch names at most
/// [`crate::close_agents::MAX_SELECTOR_ENTRIES`] ids, and at most
/// [`crate::close_agents::MAX_SELECTOR_BYTES`] of them together. An id longer
/// than [`crate::close_agents::MAX_SELECTOR_ENTRY_BYTES`] goes in a batch of
/// its own, which the daemon refuses. Every id is in exactly one batch.
pub fn dismiss_batches(ids: &[String]) -> Vec<Vec<String>> {
    use crate::close_agents::{MAX_SELECTOR_BYTES, MAX_SELECTOR_ENTRIES};
    let mut batches: Vec<Vec<String>> = Vec::new();
    let mut bytes = 0usize;
    for id in ids {
        let fits = batches.last().is_some_and(|batch| {
            batch.len() < MAX_SELECTOR_ENTRIES
                && bytes.saturating_add(id.len()) <= MAX_SELECTOR_BYTES
        });
        if !fits {
            batches.push(Vec::new());
            bytes = 0;
        }
        bytes = bytes.saturating_add(id.len());
        batches.last_mut().expect("pushed above").push(id.clone());
    }
    batches
}

/// The most entries each of a dismissal's [`DismissOutcome::dismissed`] and
/// [`DismissOutcome::refused`] carries; the rest are counted.
pub const MAX_DISMISS_REPORTED: usize = 256;

impl DismissOutcome {
    /// Add `batch`, the answer to a later batch of the same dismissal: its
    /// dismissed and refused entries, within [`MAX_DISMISS_REPORTED`] each,
    /// the rest counted, and its incompleteness. A whole-batch refusal is not
    /// added: the caller stops there and records it in [`Self::stopped`].
    pub fn absorb(&mut self, batch: DismissOutcome) {
        self.incomplete |= batch.incomplete;
        self.dismissed_omitted += batch.dismissed_omitted;
        self.refused_omitted += batch.refused_omitted;
        for item in batch.dismissed {
            self.push_dismissed(item);
        }
        for refused in batch.refused {
            if self.refused.len() < MAX_DISMISS_REPORTED {
                self.refused.push(refused);
            } else {
                self.refused_omitted += 1;
            }
        }
    }

    /// How many items it dismissed, named and counted.
    pub fn dismissed_count(&self) -> usize {
        self.dismissed.len() + self.dismissed_omitted
    }

    /// Record `item` as dismissed, within [`MAX_DISMISS_REPORTED`], its name
    /// cut to [`MAX_FIELD_BYTES`] as every display string a reply carries
    /// is (a launch record's name can be far longer).
    pub fn push_dismissed(&mut self, mut item: DismissedItem) {
        if self.dismissed.len() < MAX_DISMISS_REPORTED {
            if let Some(name) = item.name.as_mut() {
                cut_to(name, MAX_FIELD_BYTES);
            }
            self.dismissed.push(item);
        } else {
            self.dismissed_omitted += 1;
        }
    }

    /// Fit the answer into at most `budget` bytes of JSON: refusals are kept
    /// first, then dismissed items, each in order while the whole fits; the
    /// entries left out are counted in [`Self::refused_omitted`] and
    /// [`Self::dismissed_omitted`]. What was dismissed is already written;
    /// this bounds only what the answer names.
    pub fn fit(&mut self, budget: usize) {
        let (dismissed, refused) = (self.dismissed.len(), self.refused.len());
        // The envelope with every entry counted as omitted: the counts can
        // only be smaller once entries are kept.
        let mut used = json_len(&DismissOutcome {
            dismissed: Vec::new(),
            refused: Vec::new(),
            refusal: self.refusal.clone(),
            incomplete: self.incomplete,
            dismissed_omitted: self.dismissed_omitted + dismissed,
            refused_omitted: self.refused_omitted + refused,
            stopped: self.stopped.clone(),
        });
        let mut keep = |sizes: &mut dyn Iterator<Item = usize>| {
            let mut kept = 0;
            for size in sizes {
                // The entry and the comma before it.
                let size = size.saturating_add(1);
                if used.saturating_add(size) > budget {
                    break;
                }
                used += size;
                kept += 1;
            }
            kept
        };
        let kept_refused = keep(&mut self.refused.iter().map(json_len));
        let kept_dismissed = keep(&mut self.dismissed.iter().map(json_len));
        self.refused.truncate(kept_refused);
        self.refused_omitted += refused - kept_refused;
        self.dismissed.truncate(kept_dismissed);
        self.dismissed_omitted += dismissed - kept_dismissed;
    }

    /// Record a refusal of `id`, within [`MAX_DISMISS_REPORTED`].
    pub fn push_refused(&mut self, id: String, reason: RefusalReason) {
        if self.refused.len() < MAX_DISMISS_REPORTED {
            self.refused.push(DismissRefused {
                id,
                refusal: Refusal::new(reason),
            });
        } else {
            self.refused_omitted += 1;
        }
    }
}

// ---------------------------------------------------------------------------
// Decision D2: the words every client shows (CLAUDE.md rule 22). The CLI, the
// TUI and the desktop read them from here; the desktop's copies are pinned to
// these by a test.
// ---------------------------------------------------------------------------

/// The list's title.
pub const INTERRUPTED_WORK_TITLE: &str = "Interrupted work";
/// The group plain (non-dispatched) agents are listed in (decision D1).
pub const OTHER_AGENTS_GROUP: &str = "Other agents";
/// The action that removes an item's worktree and keeps its branch.
pub const RECLAIM_ACTION: &str = "Reclaim";
/// What [`RECLAIM_ACTION`] does.
pub const RECLAIM_EXPLANATION: &str = "remove its worktree, keep its branch";
/// The action that hides one item.
pub const DISMISS_ACTION: &str = "Dismiss";
/// The action that hides every item.
pub const DISMISS_ALL_ACTION: &str = "Dismiss all";
/// The words before a kept report's removal date (decision D7).
pub const KEPT_UNTIL: &str = "kept until";

/// The footer that says how many items there are: "N interrupted items from
/// before the restart", singular for one.
pub fn interrupted_footer(count: usize) -> String {
    if count == 1 {
        "1 interrupted item from before the restart".to_string()
    } else {
        format!("{count} interrupted items from before the restart")
    }
}

pub const RECLAIM_REMOVED: &str = "Reclaimed: its worktree was removed and its branch kept.";
pub const RECLAIM_WOULD_REMOVE: &str = "Reclaim would remove its worktree and keep its branch.";
pub const RECLAIM_KEPT_DIRTY: &str =
    "Kept: its worktree has uncommitted changes. Commit or discard them, then reclaim it again.";
pub const RECLAIM_KEPT_HOLDS_WORKTREES: &str =
    "Kept: other worktrees lie inside its worktree. Remove them first, then reclaim it again.";
pub const RECLAIM_KEPT_COULD_NOT_CHECK: &str =
    "Kept: whether its worktree has uncommitted changes could not be checked.";
pub const RECLAIM_REMOVE_FAILED: &str = "Kept: git could not remove its worktree.";
pub const RECLAIM_TIMED_OUT: &str = "Removing its worktree did not finish in time; it may still be removed, and the deck records it if it is.";
pub const RECLAIM_KEPT_CHANGED: &str = "Kept: its worktree was moved, replaced or switched to another branch while it was being reclaimed, so nothing was removed. List the interrupted work again.";
pub const RECLAIM_KEPT_BUSY: &str = "Kept: the deck could not get its repository's worktree lock in time, so nothing was removed. Reclaim it again.";
pub const RECLAIM_KEPT_COULD_NOT_LOCK: &str =
    "Kept: the deck could not take its repository's worktree lock, so nothing was removed.";
pub const RECLAIM_NOT_RECORDED: &str = "Its worktree was removed and its branch kept, but the deck could not record it, so it may be listed again.";
pub const DISMISSED: &str = "Dismissed.";

pub const REFUSED_AGENT_CALLER: &str = "Refused: this request came from an agent in a deck pane, and reclaiming or dismissing interrupted work is left to the person. Do it from the deck or from a terminal.";
pub const REFUSED_BAD_REQUEST: &str = "Refused: name the items to dismiss, or dismiss all of them.";
pub const REFUSED_TOO_LARGE: &str =
    "Refused: the request names too many items, or an id that is too long.";
pub const REFUSED_UNREADABLE: &str = "Refused: the deck could not read its work journal.";
pub const REFUSED_INCOMPLETE_READ: &str =
    "Refused: the deck could not read its whole work journal, so it cannot be sure of this item.";
pub const REFUSED_NOT_LISTED: &str = "No interrupted item has that id, name or branch.";
pub const REFUSED_AMBIGUOUS: &str = "More than one interrupted item matches; use the item's id.";
pub const REFUSED_PLAIN_AGENT: &str = "Refused: the deck did not create a worktree for this agent, so there is nothing to reclaim. Dismiss it instead.";
pub const REFUSED_NO_WORKTREE: &str = "Refused: its worktree is not on disk.";
pub const REFUSED_NOT_LINKED_WORKTREE: &str =
    "Refused: its directory is not a linked Git worktree.";
pub const REFUSED_BRANCH_MISMATCH: &str =
    "Refused: its worktree has another branch checked out than the one it was started on.";
pub const REFUSED_NOT_OWNED: &str = "Refused: the deck did not create this worktree.";
pub const REFUSED_NEWER_RUN: &str = "Refused: a later run used this worktree, so reclaiming this older item could remove that run's work. Dismiss this item instead.";
pub const REFUSED_OWNER_UNCONFIRMED: &str = "Refused: the deck cannot confirm this worktree is still this item's, for example because an older version of the deck created it. Dismiss this item instead, and remove the worktree with Git if you no longer need it.";
pub const REFUSED_STILL_IN_USE: &str = "Refused: an agent is still running in its worktree.";
pub const REFUSED_IN_USE_UNKNOWN: &str =
    "Refused: the deck could not tell whether an agent is still running in its worktree.";
pub const REFUSED_NOT_RECORDED: &str = "Refused: the deck could not record the dismissal.";
/// Issue #2780: a dismissal or reclaim of an item whose agents the deck is
/// still bringing back after its restart.
pub const REFUSED_BEING_RESTORED: &str = "Refused: the deck is bringing this item's agents back after its restart. Once they are back, close any you do not want.";
/// Issue #3029: a dismissal or reclaim of an item one of whose agents was
/// started again and waits for the person's answer.
pub const REFUSED_WAITING_FOR_ANSWER: &str = "Refused: an agent of this item was started again and is waiting for your answer in its pane. Answer it, or close its pane, then try again.";
pub const REFUSED_UNKNOWN: &str = "Refused.";

/// What an empty list says.
pub const NOTHING_INTERRUPTED: &str = "No interrupted work.";
/// What a list (or a show) read from an incomplete journal read says.
pub const LIST_INCOMPLETE: &str =
    "The deck could not read its whole work journal, so an item may be missing or out of date.";
/// What the list says when asking for it again failed while an earlier
/// answer is still shown, before why it failed (PR #2431 round 4).
pub const LIST_REFRESH_FAILED: &str = "The list could not be refreshed, so it may be out of date.";
/// What the TUI's footer row and the desktop's banner say for a list that
/// came back empty but incomplete: there may be work the deck could not read,
/// so the row still offers a way into the list (verification finding N4).
pub const INTERRUPTED_UNREAD: &str =
    "The deck could not read its whole work journal, so some interrupted work may not be listed.";
/// The labels of an item's facts.
pub const LABEL_BRANCH: &str = "Branch";
/// A dispatched unit's or an orchestration's directory.
pub const LABEL_WORKTREE: &str = "Worktree";
/// A plain agent's directory, which the deck did not create.
pub const LABEL_FOLDER: &str = "Folder";
pub const LABEL_STARTED_BY: &str = "Started by";
pub const LABEL_LAST_ENTRY: &str = "Last entry";
pub const LABEL_GIT: &str = "Git";
pub const LABEL_REPORT: &str = "Report";
pub const LABEL_PROGRESS: &str = "Progress";
/// A show asked for a report the item does not carry.
pub const REPORT_NOT_OF_ITEM: &str = "That report is not one of this item's kept reports.";
/// Before the item's strings when one was cut to [`MAX_FIELD_BYTES`].
pub const ITEM_CUT: &str = "Some of this item's text is too long to show in full.";
/// A worktree inside the one a reclaim kept (decision D6).
pub const LABEL_NESTED_WORKTREE: &str = "Holds worktree";
/// Before a report body that was cut at the show bound.
pub const REPORT_CUT: &str = "This report is longer than shown; this is its start.";
/// Before why a report body could not be shown.
pub const REPORT_UNREADABLE: &str = "This report cannot be shown:";
/// `dismiss --all` with no terminal to confirm on and no `--yes`.
pub const DISMISS_ALL_NEEDS_YES: &str = "Refused: there is no terminal to confirm on, so nothing was dismissed. Add --yes to dismiss every item.";
/// The person answered no to dismissing every item.
pub const NOTHING_DISMISSED: &str = "Nothing was dismissed.";
/// The running daemon does not advertise interrupted work.
pub const UNSUPPORTED: &str = "The running deck daemon does not support interrupted work. Stop it with `dot-agent-deck daemon restart`, then start one from this build: open the TUI, or press Start daemon in the desktop app.";
/// No daemon answered.
pub const NO_DAEMON: &str = "No deck daemon is running.";
/// Before the error of a request the daemon did not answer.
pub const DAEMON_FAILED: &str = "The deck daemon could not answer:";

/// The most characters of a value read from the journal or the daemon (a
/// name, a branch, a path, a daemon message) one line shows.
pub const MAX_SHOWN_CHARS: usize = 300;

/// `value` made safe to show on one terminal line, as the CLI and the TUI show
/// it: a Windows path in its ordinary spelling
/// ([`crate::platform::paths::without_verbatim_prefix`]), control characters
/// (escapes, newlines) and Unicode bidi controls are written escaped
/// (`\u{1b}`, `\u{202e}`: [`crate::untrusted_text::escape_control_and_bidi`]),
/// so none can move the cursor or reorder the text around it, and the result
/// is cut to [`MAX_SHOWN_CHARS`] characters, ending in `…` when it was.
pub fn display_value(value: &str) -> String {
    display_cut(value, MAX_SHOWN_CHARS)
}

/// The most characters of a whole message one place shows: enough for a
/// refusal that names a project, a worktree and the command to run.
pub const MAX_MESSAGE_CHARS: usize = 1000;

/// [`display_value`] for a whole message, cut to [`MAX_MESSAGE_CHARS`].
pub fn display_message(message: &str) -> String {
    display_cut(message, MAX_MESSAGE_CHARS)
}

fn display_cut(value: &str, max: usize) -> String {
    let plain = crate::platform::paths::without_verbatim_prefix(value);
    let escaped = crate::untrusted_text::escape_control_and_bidi(&plain);
    let mut chars = escaped.chars();
    let mut out: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// A report body made safe to print as a block of lines: its newlines and
/// tabs kept as its layout (a `\r\n` read as a newline), and every other
/// control character and the bidi controls escaped as [`display_value`]
/// escapes them; not cut. The daemon frames a body before sending it, and
/// this does not trust that it did.
pub fn display_block(body: &str) -> String {
    body.replace("\r\n", "\n")
        .split('\n')
        .map(|line| {
            line.split('\t')
                .map(crate::untrusted_text::escape_control_and_bidi)
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The word for an item's kind.
pub fn kind_label(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Unit => "Unit",
        ItemKind::Orchestration => "Orchestration",
        ItemKind::Agent => "Agent",
    }
}

/// A time in milliseconds since the Unix epoch, as `YYYY-MM-DD HH:MM UTC`.
pub fn format_time(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|at| at.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| "an unknown time".to_string())
}

/// "kept until <date>" for a kept report (decision D7), or what is said
/// while it is held with no removal date yet.
pub fn kept_until(ms: Option<u64>) -> String {
    match ms {
        Some(ms) => format!("{KEPT_UNTIL} {}", format_time(ms)),
        None => "kept, with no removal date yet".to_string(),
    }
}

/// The question `dismiss --all` asks before it dismisses `count` items.
pub fn dismiss_all_question(count: usize) -> String {
    format!(
        "{DISMISS_ALL_ACTION}: {}? [y/N] ",
        interrupted_footer(count)
    )
}

/// What an item or a show that left out `count` of its kept reports says,
/// and how to read one: `dot-agent-deck interrupted show <id> --report
/// <report id>`.
pub fn more_reports_sentence(count: usize, id: &str) -> String {
    let lead = if count == 1 {
        "1 more report is kept".to_string()
    } else {
        format!("{count} more reports are kept")
    };
    format!("{lead}; read one with `dot-agent-deck interrupted show {id} --report <report id>`.")
}

/// How to list an item's kept reports from the `next`-th on: `dot-agent-deck
/// interrupted show <id> --reports-from <next>`.
pub fn next_reports_sentence(id: &str, next: usize) -> String {
    format!("List the next ones with `dot-agent-deck interrupted show {id} --reports-from {next}`.")
}

/// Which of an item's `total` kept reports a page holds, counted from one.
pub fn report_range_sentence(first: usize, last: usize, total: usize) -> String {
    if first == last {
        format!("Report {first} of {total}.")
    } else {
        format!("Reports {first} to {last} of {total}.")
    }
}

/// What a dismissal that dismissed `count` items more than it named says.
pub fn more_dismissed_sentence(count: usize) -> String {
    if count == 1 {
        "1 more item was dismissed.".to_string()
    } else {
        format!("{count} more items were dismissed.")
    }
}

/// What a dismissal that refused `count` ids more than it named says.
pub fn more_refused_sentence(count: usize) -> String {
    if count == 1 {
        "1 more id was refused.".to_string()
    } else {
        format!("{count} more ids were refused.")
    }
}

/// Why a dismissal sent in batches stopped, when its daemon was replaced.
pub const DISMISS_STOPPED_REPLACED: &str =
    "the deck daemon was replaced. List the interrupted work again.";
/// Why a dismissal sent in batches stopped, when a batch got no answer.
pub const DISMISS_STOPPED_FAILED: &str =
    "the deck daemon did not answer. List the interrupted work again.";

/// What a dismissal sent in batches says after its outcome when it stopped
/// before its last batch ([`DismissOutcome::stopped`]). A refused batch was
/// not dismissed; a batch whose daemon was replaced, or that got no answer,
/// may have been, so that is all it says of them.
pub fn dismiss_stopped_sentence(stopped: &DismissStopped) -> String {
    let n = stopped.not_sent;
    let (one, many) = match stopped.reason {
        DismissStopReason::Refused | DismissStopReason::Unknown => (
            "1 more item was not dismissed",
            "more items were not dismissed",
        ),
        DismissStopReason::Replaced | DismissStopReason::Failed => (
            "1 more item may not have been dismissed",
            "more items may not have been dismissed",
        ),
    };
    let lead = if n == 1 {
        one.to_string()
    } else {
        format!("{n} {many}")
    };
    match stopped.reason {
        DismissStopReason::Replaced => format!("{lead}: {DISMISS_STOPPED_REPLACED}"),
        DismissStopReason::Failed => format!("{lead}: {DISMISS_STOPPED_FAILED}"),
        DismissStopReason::Refused => format!(
            "{lead}. {}",
            refusal_sentence(stopped.refusal.unwrap_or(RefusalReason::Unknown))
        ),
        DismissStopReason::Unknown => format!("{lead}."),
    }
}

/// What a show that left out the bodies of `count` reports says.
pub fn bodies_omitted_sentence(count: usize, id: &str) -> String {
    let lead = if count == 1 {
        "1 report is not shown here, to keep the answer small".to_string()
    } else {
        format!("{count} reports are not shown here, to keep the answer small")
    };
    format!("{lead}; read one with `dot-agent-deck interrupted show {id} --report <report id>`.")
}

/// An item's progress on one line: its attempts, the roles they ran as, and
/// its delegations done of those opened.
pub fn progress_line(progress: &Progress) -> String {
    let mut parts = vec![if progress.attempts == 1 {
        "1 attempt".to_string()
    } else {
        format!("{} attempts", progress.attempts)
    }];
    if !progress.roles.is_empty() {
        parts.push(format!("roles {}", progress.roles.join(", ")));
    }
    if progress.delegations > 0 {
        let noun = if progress.delegations == 1 {
            "delegation"
        } else {
            "delegations"
        };
        parts.push(format!(
            "{} of {} {noun} done",
            progress.delegations_done, progress.delegations
        ));
    }
    parts.join("; ")
}

/// Issue #2751: what an item that left out `count` of its agents says
/// ([`fit_agents`]). Which ones were left out is not said by age: the ones
/// kept are the interrupted ones first.
pub fn agents_omitted_sentence(count: usize) -> String {
    if count == 1 {
        "1 more agent is not shown.".to_string()
    } else {
        format!("{count} more agents are not shown.")
    }
}

/// What a list that left out its oldest `count` items says.
pub fn omitted_sentence(count: usize) -> String {
    if count == 1 {
        "1 older item is not shown.".to_string()
    } else {
        format!("{count} older items are not shown.")
    }
}

/// An item's Git and pull request facts on one line; a fact that could not
/// be read is left out.
pub fn git_facts_line(git: &GitFacts) -> String {
    let mut facts: Vec<String> = Vec::new();
    match git.worktree_exists {
        Some(true) => facts.push("worktree on disk".into()),
        Some(false) => facts.push("worktree gone".into()),
        None => {}
    }
    match git.dirty {
        Some(true) => facts.push("uncommitted changes".into()),
        Some(false) => facts.push("no uncommitted changes".into()),
        None => {}
    }
    match git.unpushed_commits {
        Some(1) => facts.push("1 commit on no remote".into()),
        Some(n) if n > 1 => facts.push(format!("{n} commits on no remote")),
        _ => {}
    }
    match git.branch_exists {
        Some(true) => facts.push("branch kept".into()),
        Some(false) => facts.push("branch gone".into()),
        None => {}
    }
    facts.push(
        match git.pr {
            PrFact::Open => "pull request open",
            PrFact::Merged => "pull request merged",
            PrFact::Closed => "pull request closed",
            PrFact::None => "no pull request",
            PrFact::Unknown => "pull request unknown",
        }
        .into(),
    );
    facts.join(", ")
}

/// The sentence for a reclaim verdict that is not a refusal.
pub fn reclaim_sentence(verdict: ReclaimVerdict) -> &'static str {
    match verdict {
        ReclaimVerdict::Removed => RECLAIM_REMOVED,
        ReclaimVerdict::WouldRemove => RECLAIM_WOULD_REMOVE,
        ReclaimVerdict::KeptDirty => RECLAIM_KEPT_DIRTY,
        ReclaimVerdict::KeptHoldsWorktrees => RECLAIM_KEPT_HOLDS_WORKTREES,
        ReclaimVerdict::KeptCouldNotCheck => RECLAIM_KEPT_COULD_NOT_CHECK,
        ReclaimVerdict::RemoveFailed => RECLAIM_REMOVE_FAILED,
        ReclaimVerdict::TimedOut => RECLAIM_TIMED_OUT,
        ReclaimVerdict::KeptChanged => RECLAIM_KEPT_CHANGED,
        ReclaimVerdict::KeptBusy => RECLAIM_KEPT_BUSY,
        ReclaimVerdict::KeptCouldNotLock => RECLAIM_KEPT_COULD_NOT_LOCK,
        ReclaimVerdict::Refused | ReclaimVerdict::Unknown => REFUSED_UNKNOWN,
    }
}

/// The sentence for a refusal.
pub fn refusal_sentence(reason: RefusalReason) -> &'static str {
    match reason {
        RefusalReason::AgentCaller => REFUSED_AGENT_CALLER,
        RefusalReason::BadRequest => REFUSED_BAD_REQUEST,
        RefusalReason::TooLarge => REFUSED_TOO_LARGE,
        RefusalReason::Unreadable => REFUSED_UNREADABLE,
        RefusalReason::IncompleteRead => REFUSED_INCOMPLETE_READ,
        RefusalReason::NotListed => REFUSED_NOT_LISTED,
        RefusalReason::Ambiguous => REFUSED_AMBIGUOUS,
        RefusalReason::PlainAgent => REFUSED_PLAIN_AGENT,
        RefusalReason::NoWorktree => REFUSED_NO_WORKTREE,
        RefusalReason::NotLinkedWorktree => REFUSED_NOT_LINKED_WORKTREE,
        RefusalReason::BranchMismatch => REFUSED_BRANCH_MISMATCH,
        RefusalReason::NotOwned => REFUSED_NOT_OWNED,
        RefusalReason::NewerRun => REFUSED_NEWER_RUN,
        RefusalReason::OwnerUnconfirmed => REFUSED_OWNER_UNCONFIRMED,
        RefusalReason::StillInUse => REFUSED_STILL_IN_USE,
        RefusalReason::InUseUnknown => REFUSED_IN_USE_UNKNOWN,
        RefusalReason::NotRecorded => REFUSED_NOT_RECORDED,
        RefusalReason::BeingRestored => REFUSED_BEING_RESTORED,
        RefusalReason::WaitingForAnswer => REFUSED_WAITING_FOR_ANSWER,
        RefusalReason::Unknown => REFUSED_UNKNOWN,
    }
}

/// The sentence for unpushed commits a reclaim found (decision D5), or
/// `None` when there are none.
pub fn unpushed_sentence(count: u64) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 commit on its branch is on no remote; the branch keeps it.".to_string()),
        n => Some(format!(
            "{n} commits on its branch are on no remote; the branch keeps them."
        )),
    }
}

/// What a request's id resolved to in a list.
#[derive(Debug, PartialEq, Eq)]
pub enum Resolved<'a> {
    One(&'a InterruptedItem),
    NotListed,
    Ambiguous,
}

/// The listed item `query` names: its id exactly, else the one item whose
/// name or branch equals it, or whose id ends with it.
///
/// A query that parses as a full work id ([`WorkId::parse`]) names that
/// item or none (auditor N1): when the item it named is no longer listed
/// (another client dismissed or reclaimed it), an item whose name or branch
/// happens to be that string is not taken in its place, so a confirmed or
/// batched action cannot land on an item the person did not confirm.
pub fn resolve<'a>(list: &'a InterruptedList, query: &str) -> Resolved<'a> {
    let query = query.trim();
    if query.is_empty() {
        return Resolved::NotListed;
    }
    let exact = list.items.iter().find(|item| item.id.as_str() == query);
    if WorkId::parse(query).is_some() {
        return exact.map_or(Resolved::NotListed, Resolved::One);
    }
    if let Some(item) = exact {
        return Resolved::One(item);
    }
    let mut matches = list.items.iter().filter(|item| {
        item.name.as_deref() == Some(query)
            || item.branch.as_deref() == Some(query)
            || item.id.as_str().ends_with(query)
    });
    match (matches.next(), matches.next()) {
        (Some(item), None) => Resolved::One(item),
        (Some(_), Some(_)) => Resolved::Ambiguous,
        (None, _) => Resolved::NotListed,
    }
}

/// Whether the item rooted at `root` is still interrupted in `read`: a work
/// under it is interrupted, none has a live attempt, and the root was not
/// dismissed or reclaimed. An item listed only for a report left for a
/// caller that is gone (decision D3) is not.
pub fn still_interrupted(
    read: &JournalRead,
    root: &WorkId,
    is_live: impl Fn(&str) -> bool,
) -> bool {
    let no_records = LaunchRead::default();
    let index = Index::build(read, &no_records, is_live);
    let roots = index.roots();
    let Some(works) = roots.under.get(root) else {
        return false;
    };
    !index.closed_by_person(root)
        && index.item_interrupted(works)
        && !works.iter().any(|w| index.has_live_attempt(w))
}

/// PRD #1790 stage 3, review (Qodo #5): whether every interrupted attempt
/// of the item rooted at `root` was brought back (an `attempt_restored`
/// names it as `from`), so a restore or start over may close the item. An
/// item with no interrupted attempt, or one `read` does not hold, is not.
/// Issue #3025: nor is one whose saved task is held for a person to send:
/// sending it closes the item.
pub fn every_interrupted_attempt_restored(
    read: &JournalRead,
    root: &WorkId,
    is_live: impl Fn(&str) -> bool,
) -> bool {
    all_restored(read, root, is_live, false)
}

/// Issue #3025: [`every_interrupted_attempt_restored`] but for the held saved
/// task: whether sending it leaves no agent of the item to bring back.
pub(crate) fn nobody_left_but_the_task(
    read: &JournalRead,
    root: &WorkId,
    is_live: impl Fn(&str) -> bool,
) -> bool {
    all_restored(read, root, is_live, true)
}

fn all_restored(
    read: &JournalRead,
    root: &WorkId,
    is_live: impl Fn(&str) -> bool,
    but_the_task: bool,
) -> bool {
    let no_records = LaunchRead::default();
    let index = Index::build(read, &no_records, is_live);
    let roots = index.roots();
    let Some(works) = roots.under.get(root) else {
        return false;
    };
    let held = works
        .iter()
        .flat_map(|work| index.attempts(work))
        .any(|attempt| index.task_held.contains_key(attempt));
    if held && !but_the_task {
        return false;
    }
    let mut interrupted = works
        .iter()
        .flat_map(|work| index.attempts(work))
        .filter(|attempt| !index.stand_ins.contains(attempt))
        .filter(|attempt| {
            matches!(
                index.attempt_state.get(attempt),
                Some(
                    AttemptState::Ended { interrupted: true } | AttemptState::Open { live: false }
                )
            )
        })
        .peekable();
    interrupted.peek().is_some() && interrupted.all(|attempt| index.restored.contains(attempt))
}

/// PRD #1790 stage 3: the action that opens the restore question.
pub const RESTORE_ACTION: &str = "Restore";
/// The question's choice that restores the agent and lets it carry on.
pub const RESTORE_AND_CONTINUE: &str = "Restore and continue";
/// The question's choice that restores the agent and lets it wait.
pub const RESTORE_ONLY: &str = "Restore only";
/// The question's choice for an agent that cannot be resumed.
pub const START_OVER: &str = "Start over in this worktree";
/// What [`RESTORE_AND_CONTINUE`] does, under the question.
pub const RESTORE_AND_CONTINUE_EXPLANATION: &str =
    "It checks what already happened and carries on where it stopped.";
/// What [`RESTORE_ONLY`] does, under the question.
pub const RESTORE_ONLY_EXPLANATION: &str = "It comes back and waits until you tell it to continue.";

/// The restore question for the agent or item called `name`.
pub fn restore_question(name: &str) -> String {
    format!("Restore {name} with its conversation?")
}

/// The note a restored agent receives first after [`RESTORE_AND_CONTINUE`].
pub const RESTART_NOTE_CONTINUE: &str = "The deck restarted and resumed this session. If your previous turn was cut off before it finished, first check the current state — `git status`, `git log`, whether anything was already pushed, opened or sent — then continue from where you stopped without repeating what already happened. If your previous turn had finished, do nothing and wait for the next message.";
/// The note a restored agent receives first after [`RESTORE_ONLY`].
pub const RESTART_NOTE_ONLY: &str = "The deck restarted and resumed this session. Your previous turn may have been cut off before it finished. Do nothing until you are told to continue; when you are, first check the current state — `git status`, `git log`, whether anything was already pushed, opened or sent — and do not repeat what already happened.";

/// Why an agent is not offered a resume, in the words every client shows.
pub fn restore_reason_sentence(reason: RestoreReason) -> &'static str {
    match reason {
        RestoreReason::AgentCannotResume => {
            "The agent cannot be restored with its conversation yet."
        }
        RestoreReason::NoSessionId => "The deck does not know which conversation the agent was in.",
        RestoreReason::SessionIdInvalid => {
            "The conversation id the deck holds for the agent is not one it can resume."
        }
        RestoreReason::NoLaunchRecord => "The deck has no record of how the agent was started.",
        RestoreReason::AmbiguousRecord => {
            "The deck's records do not say for certain how the agent was started."
        }
        RestoreReason::FolderMoved => {
            "The agent's folder was moved, is gone, or others can write to it."
        }
        RestoreReason::FolderUnknown => "The deck does not know which folder the agent ran in.",
        RestoreReason::OrchestrationLater => "Orchestrations come back in a later version.",
        RestoreReason::ClearWorker => {
            "This worker starts fresh for each task and was between tasks, so it comes back in its team without its conversation."
        }
        RestoreReason::RoleSeatUnknown => {
            "An older version of the deck started this team member without recording its role, so it cannot come back in its team."
        }
        RestoreReason::DefaultShell => {
            "The pane ran a shell, not an agent, so there is no conversation to restore."
        }
        RestoreReason::IncompleteRead => {
            "The deck could not read its whole work journal or all its records of how agents were started."
        }
        RestoreReason::NotInterrupted => "The restart did not stop this agent.",
        RestoreReason::NotResumed => {
            "The deck tried to restore the agent's conversation and could not."
        }
        RestoreReason::OldProcessUnknown => {
            "The deck cannot tell whether this agent's old process is gone, for example because an older version of the deck started it."
        }
        RestoreReason::Restored => "The deck already brought this agent back.",
        RestoreReason::AutoHeld => AUTO_RESTORE_HELD,
        RestoreReason::AutoOff => AUTO_RESTORE_OFF,
        RestoreReason::AutoTooMany => AUTO_RESTORE_TOO_MANY,
        RestoreReason::AutoStoreUnreadable => AUTO_RESTORE_STORE_UNREADABLE,
        RestoreReason::AutoConfigUnreadable => AUTO_RESTORE_CONFIG_UNREADABLE,
        RestoreReason::CommandPrompt => AUTO_RESTORE_COMMAND_PROMPT,
        RestoreReason::FolderMissing => FORECAST_FOLDER_MISSING,
        RestoreReason::FolderUnsafe => FORECAST_FOLDER_UNSAFE,
        RestoreReason::SessionInUse => FORECAST_SESSION_IN_USE,
        RestoreReason::OutsideLauncher => FORECAST_OUTSIDE_LAUNCHER,
        RestoreReason::FolderOpen => AUTO_RESTORE_FOLDER_OPEN,
        RestoreReason::TeamFolder => RESTORE_TEAM_FOLDER,
        RestoreReason::FolderOnNetwork => {
            "The agent's folder is on the network, and on Windows the deck does not bring an agent back there."
        }
        RestoreReason::AutoElevated => AUTO_RESTORE_ELEVATED,
        RestoreReason::IdleInstance => {
            "This on-demand worker was idle, and a restart brings back only the ones that were not."
        }
        RestoreReason::Unknown => "The agent cannot be restored.",
    }
}

/// PRD #1790 stage 3: what every client says of an agent that can be
/// restored with its conversation.
pub const RESTORE_VERDICT_RESUME: &str = "Can be restored with its conversation.";
/// The label of one of an item's agents, where a client lists them.
pub const LABEL_AGENT: &str = "Agent";
/// The label of the attempt id a restore or start-over names.
pub const LABEL_ATTEMPT: &str = "Attempt";

/// What every client says of an agent's verdict: [`RESTORE_VERDICT_RESUME`],
/// or why it cannot be resumed and, when it can be started again, that
/// [`START_OVER`] is offered.
pub fn restore_verdict_sentence(verdict: RestoreVerdict) -> String {
    match verdict {
        RestoreVerdict::Resume => RESTORE_VERDICT_RESUME.to_string(),
        RestoreVerdict::StartOver { reason } => format!(
            "{} It can be started again without it: {START_OVER}.",
            restore_reason_sentence(reason)
        ),
        RestoreVerdict::NotRestorable { reason } => restore_reason_sentence(reason).to_string(),
        RestoreVerdict::Unknown => restore_reason_sentence(RestoreReason::Unknown).to_string(),
    }
}

/// The question a client asks before it starts an agent over.
pub fn start_over_question(name: &str) -> String {
    format!("Start {name} over in this worktree, without its conversation?")
}

/// A restore's answer for one agent brought back.
pub fn restored_sentence(name: &str) -> String {
    format!("Restored {name} with its conversation.")
}

/// A start-over's answer for the agent started again.
pub fn started_over_sentence(name: &str) -> String {
    format!("Started {name} over in this worktree.")
}

/// Issue #3029: the answer of a restore or start over whose agent waits at a
/// question of its own.
pub fn waiting_sentence(name: &str) -> String {
    format!(
        "Started {name}, and it is waiting for your answer in its pane, such as whether to trust its folder. Once you answer, the deck finishes bringing it back."
    )
}

/// Issue #3029: what every client says of an item's agent while the one
/// started in its place waits at a question of its own, instead of what it
/// can be offered.
pub const AGENT_WAITING: &str = "Started again, and waiting for your answer in its pane.";

/// What every client says of an item's agent: [`AGENT_WAITING`], or its
/// verdict ([`restore_verdict_sentence`]).
pub fn agent_sentence(agent: &ItemAgent) -> String {
    match agent.waiting {
        Some(_) => AGENT_WAITING.to_string(),
        None => restore_verdict_sentence(agent.restore),
    }
}

/// A dry run's answer for an agent a restore would bring back.
pub const RESTORE_WOULD: &str = "Restore would bring the agent back with its conversation.";
/// PRD #1790 stage 3 (§4 item 10): what a dry run and the question say when
/// the item's branch has an open pull request.
pub const RESTORE_PR_OPEN: &str =
    "Its branch has an open pull request, which the agent may change.";

/// The note a dry run's Git facts add to the answer and the question:
/// [`RESTORE_PR_OPEN`] for an open pull request, else none.
pub fn restore_git_note(git: Option<&GitFacts>) -> Option<&'static str> {
    git.filter(|git| git.pr == PrFact::Open)
        .map(|_| RESTORE_PR_OPEN)
}

/// A dry run's answer for an agent a start-over would start again.
pub const START_OVER_WOULD: &str =
    "Start over would start the agent again in this worktree, without its conversation.";
/// A restored agent the deck could not give its restart note.
pub const RESTART_NOTE_NOT_SENT: &str = "The deck could not give the restored agent its restart note, so it does not know the deck restarted. Tell it before it continues.";
/// A started-over agent the deck could not give its saved task.
pub const SAVED_TASK_NOT_SENT: &str =
    "The deck could not give the new agent its saved task. Give it the task yourself.";
/// The item's close could not be recorded, so it may be listed again.
pub const RESTORE_NOT_RECORDED: &str =
    "The deck could not record this, so the item may be listed again. Dismiss it if it is.";
/// Nothing was restored.
pub const NOTHING_RESTORED: &str = "Nothing was restored.";
/// A restore asked for with no terminal to confirm on and no `--yes`.
pub const RESTORE_NEEDS_YES: &str =
    "Refused: there is no terminal to confirm on, so nothing was restored. Add --yes to restore.";
/// A start-over asked for with no terminal to confirm on and no `--yes`.
pub const START_OVER_NEEDS_YES: &str =
    "Refused: there is no terminal to confirm on, so nothing was started. Add --yes to start over.";
/// Audit suggestion (CLI confirmation binding): the daemon that answered the
/// question was replaced before the confirmed action reached it.
pub const RESTORE_DAEMON_REPLACED: &str = "Refused: the deck daemon was restarted or replaced while you were answering, so nothing was started. Ask again.";
/// The running daemon does not advertise the restore verbs.
pub const RESTORE_UNSUPPORTED: &str = "The running deck daemon does not support restoring agents. Stop it with `dot-agent-deck daemon restart`, then start one from this build: open the TUI, or press Start daemon in the desktop app.";
/// PR #2497 review: restore asked for an item that lists no agent, or none
/// that can come back ([`offers_restore`]). The TUI
/// offers neither `s` nor its hint for such an item; the desktop's Interrupted
/// work view answers with this.
pub const NO_AGENT_TO_RESTORE: &str = "This item lists no agent to restore.";

/// Whether a client offers Restore for `item`: it lists an agent, and not one
/// that nobody can bring back in its folder (PRD #2828) with no other agent to
/// bring back or start over. For any other agent that cannot come back, the
/// question says why.
pub fn offers_restore(item: &InterruptedItem) -> bool {
    let choice = |agent: &ItemAgent| {
        matches!(
            agent.restore,
            RestoreVerdict::Resume | RestoreVerdict::StartOver { .. }
        )
    };
    let refused_for_all = |agent: &ItemAgent| {
        matches!(
            agent.restore,
            RestoreVerdict::NotRestorable {
                reason: RestoreReason::TeamFolder | RestoreReason::FolderOnNetwork
            }
        )
    };
    !item.agents.is_empty()
        && (item.agents.iter().any(choice) || !item.agents.iter().any(refused_for_all))
}

/// PRD #1790 stage 3: which note a restored agent receives first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreMode {
    /// [`RESTORE_AND_CONTINUE`]: [`RESTART_NOTE_CONTINUE`].
    Continue,
    /// [`RESTORE_ONLY`]: [`RESTART_NOTE_ONLY`].
    Only,
}

impl RestoreMode {
    /// The restart note this mode posts.
    pub fn note(self) -> &'static str {
        match self {
            RestoreMode::Continue => RESTART_NOTE_CONTINUE,
            RestoreMode::Only => RESTART_NOTE_ONLY,
        }
    }
}

/// PRD #1790 stage 3: why a restore or start-over did not act. The wire
/// codes are kebab-case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestoreRefusal {
    /// The request came from an agent in a deck pane.
    AgentCaller,
    /// The request named nothing it could act on.
    BadRequest,
    /// This platform has no way to restore an agent.
    Unsupported,
    /// The work journal could not be read.
    Unreadable,
    /// The journal or launch-record read was incomplete.
    IncompleteRead,
    /// No interrupted item matches, or it is no longer interrupted.
    NotListed,
    /// More than one interrupted item matches.
    Ambiguous,
    /// The attempt named is not one of the item's agents.
    NotAnAgent,
    /// The agent's verdict does not offer what was asked.
    NotRestorable,
    /// The records do not say for certain how the agent was started.
    AmbiguousRecord,
    /// No launch record says how the agent was started.
    NoLaunchRecord,
    /// The folder it started in was moved away, or its recorded path now
    /// leads to a different directory (PR #2660 fix20).
    FolderMoved,
    /// Its record names no folder.
    FolderUnknown,
    /// The folder is not on disk.
    FolderMissing,
    /// The folder, or its path, is one another account can change.
    FolderUnsafe,
    /// PRD #2828: on Windows, the folder, or its path, is one another account
    /// of the computer can change, which keeps the deck's own restore out. A
    /// person's is not refused for it.
    FolderOpen,
    /// PRD #2828: on Windows, it belongs to a team and the folder is on a disk
    /// where no team starts. Additive, as [`Self::FolderOnNetwork`] is.
    TeamFolder,
    /// PRD #2828: on Windows, the folder is on the network, where the deck
    /// brings no agent back. Additive: an older client reads it as
    /// [`Self::Unknown`] and shows the message sent with it.
    FolderOnNetwork,
    /// The deck holds no conversation id for it.
    NoSessionId,
    /// The conversation id is not of the agent's own syntax.
    SessionIdInvalid,
    /// The agent's old process, or a process it left in its session, is
    /// still running.
    StillRunning,
    /// The record does not say which process the agent was, so the deck
    /// cannot tell it is gone.
    OldProcessUnknown,
    /// A restore or start-over of the same agent is already running.
    AlreadyRestoring,
    /// The deck is shutting down or restarting.
    ShuttingDown,
    /// The agent could not be started.
    SpawnFailed,
    /// The agent started but did not come back into its conversation, so it
    /// was stopped before anything was sent to it.
    NotResumed,
    /// Issue #3023: the agent asked something before its session started,
    /// such as whether to trust its folder, and did not get to its session: it
    /// exited (the person declined, say), its pane was closed, or no
    /// confirmation came once it was answered. Nothing was sent to it. What
    /// the item offers is unchanged. Additive: an older client shows the
    /// daemon's sentence.
    StartupQuestion,
    /// The saved task cannot be trusted: a symlink, not a regular file,
    /// another account's, readable or writable by others, or too large.
    TaskUnsafe,
    /// A dispatched unit's saved task is not there.
    NoSavedTask,
    /// PRD #2828: the lead of a dispatched team cannot be told its role and
    /// team, because the file that tells them could not be written; the
    /// message says why. A team that is not approved is
    /// [`Self::TeamNotApproved`]. Additive: an older client reads it as
    /// [`Self::Unknown`] and shows that message.
    TeamBrief,
    /// Another agent the deck runs now is in the same conversation, or is
    /// being restored into it (audit "later slices" 3).
    SessionInUse,
    /// Too many restores are running or waiting for their agents to confirm.
    TooManyPending,
    /// Audit F5: the request named an agent twice, more agents than an item
    /// lists, or an id longer than any the deck makes.
    BadSelection,
    /// Audit F3: the agent's recorded command reopens an earlier
    /// conversation, so starting it over would not start fresh.
    CommandReopens,
    /// PRD #1790 review R1: the arguments the agent is really started with
    /// give it a task, or run it without a person, so the daemon's own
    /// automatic restore did not start it (the launch shim refused before
    /// the agent ran).
    CommandPrompt,
    /// PRD #2828: the agent's program was not started: it is missing, or the
    /// system would not run it. The conversation is as it was, so the same
    /// request can be made again. Additive: an older client reads it as
    /// [`Self::Unknown`] and shows the message sent with it.
    ProgramNotStarted,
    /// Audit F3: the started-over agent reported its old conversation, or
    /// no conversation in time, so it was stopped before anything was sent.
    NotFresh,
    /// Audit F4: the deck stopped the agent it had just started, and could
    /// not confirm that every process of it is gone.
    NotStopped,
    /// Review R#3: the item's branch has an open pull request, which a
    /// start over would replay its task beside.
    PrOpen,
    /// Review R#3: newer work is running in the agent's folder now.
    DirectoryInUse,
    /// Review R#4: the deck's inbox cannot take the restart note now, so
    /// nothing was started.
    NoteRefused,
    /// Review R#4: the agent came back into its conversation, but its
    /// restart note could not be posted, so it was stopped again and the
    /// item stays listed.
    NoteNotDelivered,
    /// Review (Qodo #2): a dispatched unit was started over, but its saved
    /// task could not be posted to it, so it was stopped again and the item
    /// stays listed.
    TaskNotDelivered,
    /// Audit B1: the agent started, but the deck could not record it as the
    /// one that took the old one's place, so it stopped the agent again
    /// and the item stays listed.
    NotRecorded,
    /// Round 5: another restore or start over is acting now, in this deck or
    /// in another one on the same state folder; one acts at a time.
    RestoreBusy,
    /// Issue #3025: a dispatched team's lead is told its role from its
    /// project's configuration, which has no approved orchestration of its
    /// name now. The message says why, and how to approve it (PRD #2828).
    TeamNotApproved,
    /// A refusal of a newer daemon's.
    #[serde(other)]
    Unknown,
}

/// The sentence every client shows for a restore or start-over refusal.
pub fn restore_refusal_sentence(reason: RestoreRefusal) -> &'static str {
    match reason {
        RestoreRefusal::AgentCaller => {
            "Refused: this request came from an agent in a deck pane, and restoring agents is left to the person. Do it from the deck or from a terminal."
        }
        RestoreRefusal::BadRequest => "Refused: name the agent to start over.",
        RestoreRefusal::Unsupported => "Refused: the deck cannot restore agents on this system.",
        RestoreRefusal::Unreadable => REFUSED_UNREADABLE,
        RestoreRefusal::IncompleteRead => {
            "Refused: the deck could not read its whole work journal or all its records of how agents were started, so it cannot be sure how the agent was started."
        }
        RestoreRefusal::NotListed => REFUSED_NOT_LISTED,
        RestoreRefusal::Ambiguous => REFUSED_AMBIGUOUS,
        RestoreRefusal::NotAnAgent => "Refused: that agent is not one of this item's.",
        RestoreRefusal::NotRestorable => {
            "Refused: this agent cannot be brought back that way. Show the item to see what it offers."
        }
        RestoreRefusal::AmbiguousRecord => {
            "Refused: the deck's records do not say for certain how the agent was started."
        }
        RestoreRefusal::NoLaunchRecord => {
            "Refused: the deck has no record of how the agent was started."
        }
        RestoreRefusal::FolderMoved => {
            "Refused: the agent's folder was moved away, or its path now leads to a different folder."
        }
        RestoreRefusal::FolderUnknown => {
            "Refused: the deck does not know which folder the agent ran in."
        }
        RestoreRefusal::FolderMissing => "Refused: the agent's folder is not on disk.",
        RestoreRefusal::FolderUnsafe => {
            "Refused: another account could change the agent's folder, or the path to it."
        }
        RestoreRefusal::FolderOpen => AUTO_RESTORE_FOLDER_OPEN,
        RestoreRefusal::TeamFolder => RESTORE_TEAM_FOLDER,
        RestoreRefusal::FolderOnNetwork => {
            "Refused: the agent's folder is on the network, and on Windows the deck does not bring an agent back there. Start the agent again yourself in that folder, or move the project to a disk of this computer."
        }
        RestoreRefusal::NoSessionId => {
            "Refused: the deck does not know which conversation the agent was in."
        }
        RestoreRefusal::SessionIdInvalid => {
            "Refused: the conversation id the deck holds for the agent is not one it can resume."
        }
        RestoreRefusal::StillRunning => {
            "Refused: the agent's old process, or a process it started, is still running. Stop it first, so two agents do not write to one conversation."
        }
        RestoreRefusal::OldProcessUnknown => {
            "Refused: the deck cannot tell whether the agent's old process is gone: an older version of the deck started it, or the system did not let the deck look. Start it over instead."
        }
        RestoreRefusal::AlreadyRestoring => {
            "Refused: this agent is already being restored or started over."
        }
        RestoreRefusal::ShuttingDown => "Refused: the deck is shutting down or restarting.",
        RestoreRefusal::SpawnFailed => "Refused: the deck could not start the agent.",
        RestoreRefusal::NotResumed => {
            "The agent started but did not come back into its conversation, so the deck stopped it before sending it anything. You can start it over in this worktree instead."
        }
        RestoreRefusal::StartupQuestion => {
            "The agent asked you something as it started, such as whether to trust its folder, and ended before its conversation came back. Nothing was sent to it. Try again, and answer the question in its pane."
        }
        RestoreRefusal::TaskUnsafe => {
            "Refused: the saved task file cannot be trusted (it is a link, not a plain file, another account's, open to other accounts, or too large)."
        }
        RestoreRefusal::NoSavedTask => "Refused: the unit's saved task is not there.",
        RestoreRefusal::TeamBrief => "Refused: the team's lead was not started.",
        RestoreRefusal::SessionInUse => {
            "Refused: another agent the deck runs is in this conversation now, or is being restored into it, or an agent the deck could not confirm it stopped may be in it, so two agents would write to one conversation."
        }
        RestoreRefusal::TooManyPending => {
            "Refused: too many restores are waiting for their agents to start. Try again in a minute."
        }
        RestoreRefusal::BadSelection => {
            "Refused: the request named an agent twice, named too many agents, or used an id that is too long."
        }
        RestoreRefusal::CommandPrompt => {
            "Refused: the agent's command gives it a task or runs it without you, so the deck does not bring it back on its own. Restore it yourself if you want that task run again."
        }
        RestoreRefusal::CommandReopens => {
            "Refused: the agent's command reopens an earlier conversation, so starting it over would not start fresh. Start it yourself without that option."
        }
        RestoreRefusal::ProgramNotStarted => {
            "The deck could not start the agent's program: it may be missing, moved or blocked. The agent's conversation is kept. Once the program starts in a terminal again, try again here."
        }
        RestoreRefusal::NotFresh => {
            "The deck could not confirm that the agent started a new conversation rather than its old one, so it stopped the agent before sending it anything."
        }
        RestoreRefusal::NotStopped => {
            "The deck stopped the agent it had just started, but could not confirm that all of it stopped. Make sure it is not running before you try again."
        }
        RestoreRefusal::PrOpen => {
            "Refused: its branch has an open pull request, and starting the agent over would repeat its task beside it. Restore it with its conversation instead, or close the pull request first."
        }
        RestoreRefusal::DirectoryInUse => {
            "Refused: newer work is running in this agent's folder now. Stop it first, so two agents do not work in one folder."
        }
        RestoreRefusal::NoteRefused => {
            "Refused: the deck's inbox cannot take the restart note now, so nothing was started. Try again in a minute."
        }
        RestoreRefusal::NoteNotDelivered => {
            "The agent came back into its conversation, but the deck could not give it its restart note, so it stopped the agent again. The item is still listed; try again."
        }
        RestoreRefusal::TaskNotDelivered => {
            "The agent started over, but the deck could not give it its saved task, so it stopped the agent again. The item is still listed; try again."
        }
        RestoreRefusal::NotRecorded => {
            "The agent started, but the deck could not record it in its work journal, so it stopped the agent again. The item is still listed; try again."
        }
        RestoreRefusal::RestoreBusy => {
            "Refused: another restore or start over is in progress. Try again in a moment."
        }
        RestoreRefusal::TeamNotApproved => "Refused: the lead's team cannot be used.",
        RestoreRefusal::Unknown => REFUSED_UNKNOWN,
    }
}

/// PRD #1790 stage 3: one agent a restore or start-over started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredAgent {
    /// The interrupted attempt it brings back.
    pub attempt: AttemptId,
    /// The new agent's registry id.
    pub agent_id: String,
    /// The new agent's pane.
    pub pane_id: String,
    #[serde(default)]
    pub name: Option<String>,
    /// Its first message (the restart note, or the saved task) was posted.
    #[serde(default)]
    pub first_message_posted: bool,
    /// What the start had to record was recorded: its successor link and,
    /// once every interrupted agent of the item is back, the item's close,
    /// so it leaves the list (review Qodo #5: an item with an agent still
    /// interrupted stays listed, this one reading as brought back). `false`:
    /// the item may be listed again.
    #[serde(default)]
    pub recorded: bool,
}

/// PRD #1790 stage 3: one refusal of a restore or start-over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreRefused {
    /// The attempt refused; `null` for a refusal of the whole request.
    #[serde(default)]
    pub attempt: Option<AttemptId>,
    pub reason: RestoreRefusal,
    /// [`restore_refusal_sentence`], for a client that does not know the code.
    pub message: String,
}

impl RestoreRefused {
    pub fn new(attempt: Option<AttemptId>, reason: RestoreRefusal) -> Self {
        Self {
            attempt,
            reason,
            message: restore_refusal_sentence(reason).to_string(),
        }
    }

    /// The refusal [`RestoreRefusal::TeamBrief`], its message ending with why.
    pub fn team_brief(attempt: Option<AttemptId>, why: &str) -> Self {
        Self::because(attempt, RestoreRefusal::TeamBrief, why)
    }

    /// The refusal [`RestoreRefusal::TeamNotApproved`], its message ending
    /// with why: the team is missing, cannot be read, or is not approved, with
    /// how to approve it.
    pub fn team_not_approved(attempt: Option<AttemptId>, why: &str) -> Self {
        Self::because(attempt, RestoreRefusal::TeamNotApproved, why)
    }

    fn because(attempt: Option<AttemptId>, reason: RestoreRefusal, why: &str) -> Self {
        let mut refused = Self::new(attempt, reason);
        refused.message = crate::untrusted_text::escape_control_and_bidi(&format!(
            "{} Reason: {why}",
            refused.message
        ));
        refused
    }
}

/// PRD #1790 stage 3: the answer to a restore
/// ([`crate::daemon_protocol::AttachRequest::RestoreInterrupted`]): final,
/// after each agent confirmed its conversation or was stopped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreOutcome {
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub restored: Vec<RestoredAgent>,
    #[serde(default)]
    pub refused: Vec<RestoreRefused>,
    /// With `dry_run`: the attempts a restore would bring back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub would_restore: Vec<AttemptId>,
    /// With `dry_run`: what Git and GitHub say of the item's worktree and
    /// branch now (§4 item 10), so a client can show an open pull request
    /// in its question. Absent for a restore that acted (it reads them again
    /// with its claims held, and does not carry them), and from a daemon
    /// before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitFacts>,
    /// The full id of the item the request's `id` resolved to, so a client
    /// that asked with a short name can act on exactly the item it asked
    /// about (audit suggestion: CLI confirmation binding). Absent when the
    /// request was refused before resolving, and from a daemon before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Issue #3029: the agents started that wait at a question of their own
    /// before their session starts. Neither restored nor refused yet: the
    /// deck finishes each once it is answered, and the item stays listed
    /// until then ([`ItemAgent::waiting`]). Additive: an older client reads
    /// an answer with nothing restored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<WaitingAgent>,
}

/// PRD #1790 stage 3: the answer to a start-over
/// ([`crate::daemon_protocol::AttachRequest::StartOverInterrupted`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartOverOutcome {
    #[serde(default)]
    pub dry_run: bool,
    /// The agent started; `null` when refused, and on a dry run.
    #[serde(default)]
    pub started: Option<RestoredAgent>,
    #[serde(default)]
    pub refused: Option<RestoreRefused>,
    /// With `dry_run`: a start-over would start the agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub would_start: bool,
    /// With `dry_run`: what Git and GitHub say of the item's worktree and
    /// branch now, as [`RestoreOutcome::git`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<GitFacts>,
    /// As [`RestoreOutcome::item`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// As [`RestoreOutcome::waiting`], for its one agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<WaitingAgent>,
}

// ---------------------------------------------------------------------------
// PRD #1790: the automatic restore after a restart, as clients see it.
// ---------------------------------------------------------------------------

/// Where this daemon's automatic restore is ([`AutoRestoreStatus::phase`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoRestorePhase {
    /// Reading what the restart interrupted and choosing what comes back.
    Planning,
    /// Bringing the chosen agents back, one after another.
    Running,
    /// Every chosen agent came back or was left listed.
    Settled,
    /// The deck stopped unexpectedly soon after it last brought agents back,
    /// so this start brought nothing back ([`AutoRestoreStatus::held`]).
    Held,
    /// Bringing agents back after a restart is switched off.
    Off,
    /// A phase of a newer daemon's.
    #[serde(other)]
    Unknown,
}

/// What came of one agent the automatic restore chose, or left because the
/// computer restarted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoRestoreOutcomeKind {
    /// Back in its conversation, waiting for the person.
    Restored,
    /// Started again in its folder without its conversation, nothing sent.
    StartedOver,
    /// Not brought back; it stays in Interrupted work.
    NotRestored,
    /// Issue #3029: started, and waiting at a question of its own for the
    /// person's answer; replaced by one of the others once it is answered or
    /// ends. Additive: an older client reads it as unknown and names it in
    /// none of its lists.
    Waiting,
    /// An outcome of a newer daemon's.
    #[serde(other)]
    Unknown,
}

/// One agent the automatic restore handled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoRestoreOutcome {
    /// The interrupted attempt.
    pub attempt: String,
    /// The agent's name, when it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub outcome: AutoRestoreOutcomeKind,
    /// Why it was started over or not brought back, as a wire code: a
    /// [`RestoreReason`] or a [`RestoreRefusal`] code, or
    /// [`AUTO_RESTORE_REASON_COMPUTER_RESTARTED`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The sentence for `reason`, for a client that does not know the code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The agent id of the agent that took its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub successor_agent: Option<String>,
    /// A started-over dispatched unit whose saved task has not been sent yet:
    /// Send saved task ([`crate::daemon_protocol::AttachRequest::SendSavedTask`])
    /// sends it once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub saved_task_held: bool,
}

/// Why a start held its automatic restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoRestoreHeld {
    /// [`AUTO_RESTORE_HELD_CRASH`].
    pub reason: String,
    /// The daemon run that stopped unexpectedly after its own restore.
    pub of_run: String,
}

/// The wire code of [`AutoRestoreHeld::reason`]: the deck stopped
/// unexpectedly soon after it last restored agents.
pub const AUTO_RESTORE_HELD_CRASH: &str = "crash-after-restore";
/// [`AutoRestoreHeld::reason`]: the record of earlier restarts could not be
/// read (audit A7).
pub const AUTO_RESTORE_HELD_STORE: &str = "store-unreadable";
/// [`AutoRestoreHeld::reason`]: the config file exists and could not be read
/// (audit A9).
pub const AUTO_RESTORE_HELD_CONFIG: &str = "config-unreadable";
/// The outcome reason of an agent from before the computer restarted.
pub const AUTO_RESTORE_REASON_COMPUTER_RESTARTED: &str = "computer-restarted";

/// PRD #1790: what the daemon's automatic restore after its start did, on
/// [`InterruptedList::auto_restore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoRestoreStatus {
    /// The daemon process this is of
    /// ([`crate::daemon_protocol::daemon_instance_id`]): a client shows the
    /// notice only for the daemon it is connected to.
    pub process: String,
    pub phase: AutoRestorePhase,
    /// The attempts this start chose to bring back.
    #[serde(default)]
    pub claimed: Vec<String>,
    /// What came of each, in the order they were handled, and the agents
    /// left because the computer restarted.
    #[serde(default)]
    pub outcomes: Vec<AutoRestoreOutcome>,
    /// Review R4: agents this start has spawned and not yet settled (a
    /// restore waiting for its confirmation), by agent id, so a client that
    /// attaches meanwhile can tell them from agents a person started.
    /// Cleared once the restore settles. Additive: an older daemon sends
    /// none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub starting: Vec<String>,
    /// Set when the phase is [`AutoRestorePhase::Held`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<AutoRestoreHeld>,
    /// Why nothing was brought back: [`RestoreReason::AutoOff`], or, with
    /// [`AutoRestorePhase::Held`], [`RestoreReason::AutoHeld`],
    /// [`RestoreReason::AutoStoreUnreadable`] or
    /// [`RestoreReason::AutoConfigUnreadable`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<RestoreReason>,
    /// PRD #1790 (audit B6): the earlier daemon processes
    /// ([`crate::daemon_protocol::daemon_instance_id`], which is also each
    /// one's work-journal run) whose stopped agents this start took
    /// responsibility for, once it has decided: the runs its plan decided
    /// ([`crate::auto_restore::RunFile::decided_runs`]), whether it brought
    /// their agents back, started them over, left them, held, or found the
    /// automatic restore switched off. One start can decide several runs, and
    /// covers every one: each of their interrupted agents is accounted for by
    /// this notice or listed in Interrupted work. A client hides or dismisses
    /// an agent it saw stopped by a restart, in favour of this notice, only
    /// when the process the agent ran under is listed here. `None` while
    /// planning, and from a daemon that predates the field: the client then
    /// knows nothing of what the notice covers, and keeps every stopped agent
    /// shown. Additive: no `PROTOCOL_VERSION` change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_runs: Option<Vec<String>>,
    /// Issue #2862: the person closed this restart's notice
    /// ([`crate::daemon_protocol::AttachRequest::DismissRestartNotice`]), so
    /// neither client shows it again for this daemon process, a client
    /// started later included. A later restart is another process, which
    /// raises its own. Additive: an older daemon sends nothing, and each
    /// client then remembers only what was closed in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dismissed: bool,
}

impl AutoRestoreStatus {
    /// Issue #3029: whether an agent this start brought back still waits at
    /// a question of its own, so its outcome will change.
    pub fn waits_for_answer(&self) -> bool {
        self.outcomes
            .iter()
            .any(|outcome| outcome.outcome == AutoRestoreOutcomeKind::Waiting)
    }

    /// Issue #2862: the attempts this start left in Interrupted work, which a
    /// person may have dealt with since ([`handled_by_person`]). Not one that
    /// had left the list before the restore came to it: its notice says what
    /// the person may not know.
    pub(crate) fn left_attempts(&self) -> Vec<String> {
        self.outcomes
            .iter()
            .filter(|outcome| {
                outcome.outcome == AutoRestoreOutcomeKind::NotRestored
                    && outcome.reason.as_deref() != Some(AUTO_RESTORE_REASON_NO_LONGER_LISTED)
            })
            .map(|outcome| outcome.attempt.clone())
            .collect()
    }

    /// The outcome whose successor is agent `agent_id`, when it is a
    /// started-over unit whose saved task is still held.
    pub fn saved_task_held(&self, agent_id: &str) -> bool {
        self.outcomes.iter().any(|outcome| {
            outcome.saved_task_held && outcome.successor_agent.as_deref() == Some(agent_id)
        })
    }

    /// Whether this status says anything a person should be told after a
    /// restart: it is still bringing agents back, it held, or it handled at
    /// least one agent.
    pub fn has_notice(&self) -> bool {
        match self.phase {
            AutoRestorePhase::Running | AutoRestorePhase::Held => true,
            AutoRestorePhase::Settled => !self.outcomes.is_empty(),
            _ => false,
        }
    }
}

/// While the automatic restore is bringing agents back.
pub const AUTO_RESTORE_RUNNING: &str = "Bringing agents back after the restart…";
/// The automatic restore held: the deck crashed soon after it last restored.
pub const AUTO_RESTORE_HELD: &str = "The deck stopped unexpectedly soon after it last restored agents, so this time it did not bring them back. They are listed in Interrupted work.";
/// An agent past the most the deck brings back on its own after a restart.
pub const AUTO_RESTORE_TOO_MANY: &str = "The deck brings back at most 64 agents on its own after a restart, and this one is past that limit.";
/// The deck could not read its record of earlier restarts.
pub const AUTO_RESTORE_STORE_UNREADABLE: &str = "The deck could not read its record of earlier restarts, so it does not bring agents back on its own. They are listed in Interrupted work.";
/// The config file exists and could not be read.
pub const AUTO_RESTORE_CONFIG_UNREADABLE: &str = "The deck could not read its config file, so it does not bring agents back on its own until the file is fixed. They are listed in Interrupted work.";
/// Bringing agents back after a restart is switched off.
pub const AUTO_RESTORE_OFF: &str =
    "Bringing agents back after a restart is switched off, so this agent was not brought back.";
/// The notice's list of agents back in their conversations.
pub const AUTO_RESTORE_CONVERSATIONS: &str = "Back with their conversations, waiting for you";
/// The notice's list of agents started over.
pub const AUTO_RESTORE_STARTED_OVER: &str = "Started over without their conversations";
/// Issue #3029: the notice's list of agents waiting at a question of their
/// own.
pub const AUTO_RESTORE_WAITING: &str =
    "Started, and waiting for your answer in their panes before they continue";
/// The notice's list of agents not brought back.
pub const AUTO_RESTORE_NOT_RESTORED: &str = "Not brought back";
/// What the notice opens with.
pub const AUTO_RESTORE_DECK_RESTARTED: &str = "The deck restarted.";
/// What the notice's not-brought-back list ends with.
pub const AUTO_RESTORE_SEE_LIST: &str = "see Interrupted work";
/// An agent from before the computer restarted.
pub const AUTO_RESTORE_COMPUTER_RESTARTED: &str =
    "The computer restarted since this agent ran, so the deck did not bring it back.";
/// A client's start of an agent the automatic restore is bringing back.
pub const AUTO_RESTORE_PENDING: &str = "The deck is bringing this agent back after its restart.";
/// Review R7: a saved workspace's start of an agent the automatic restore
/// already brought back and that is still running.
pub const AUTO_RESTORE_ALREADY_BACK: &str = "This agent is already back after the deck restarted.";
/// PRD #2828: [`AUTO_RESTORE_ALREADY_BACK`] for a start that does not come
/// from a saved workspace, which is let through once the deck has run for
/// [`crate::auto_restore::STABLE_AFTER`] after it brought the agents back.
pub const AUTO_RESTORE_ALREADY_BACK_WAIT: &str = "This agent is already back after the deck restarted. To start another with the same command and folder, wait five minutes.";
/// Review N2: a saved workspace's start of an agent that is, or may be,
/// listed as interrupted and was not brought back.
pub const AUTO_RESTORE_LISTED: &str = "The deck did not start this agent from the saved workspace, because it is or may be listed in Interrupted work. Open Interrupted work to restore it or start it over.";
/// Review R1: the outcome code of an agent whose command gives it a task.
pub const AUTO_RESTORE_REASON_COMMAND_PROMPT: &str = "command-prompt";
/// Review R1: why such an agent was not brought back on its own.
pub const AUTO_RESTORE_COMMAND_PROMPT: &str = "The agent's command gives it a task or runs it without you, so the deck did not bring it back on its own: that would run the task again. Restore it yourself if you want it to.";
/// PR #2646 review G1: a forecast for an agent whose folder is not on disk.
pub const FORECAST_FOLDER_MISSING: &str = "The agent's folder is not on disk.";
/// A forecast for an agent whose folder another account could change.
pub const FORECAST_FOLDER_UNSAFE: &str =
    "Another account could change the agent's folder, or the path to it.";
/// A forecast for an agent another agent shares its conversation with.
pub const FORECAST_SESSION_IN_USE: &str =
    "Another agent is, or may be, in the agent's conversation.";
/// PRD #1790 PR C: a forecast for an agent whose card warns about the deck's
/// launcher. The launch record does not say which of the two warnings it was
/// ([`crate::launch_mark::OUTSIDE_LAUNCHER_REASON`],
/// [`crate::launch_mark::LAUNCHER_MISSING_REASON`]), so this is true of both.
pub const FORECAST_OUTSIDE_LAUNCHER: &str = "It was not started through the deck's launcher.";
/// PRD #2828: the outcome code of an agent whose folder another account can
/// change. Its outcome's message names the folder ([`folder_open_sentence`]).
pub const AUTO_RESTORE_REASON_FOLDER_OPEN: &str = "folder-open";
/// PRD #2828: why such an agent is not brought back on its own.
pub const AUTO_RESTORE_FOLDER_OPEN: &str = "Another account on this computer can change the agent's folder, so the deck does not bring the agent back on its own. Restore it yourself, or close the folder to other accounts first.";
/// PRD #2828: the outcome code of a team's agent whose folder is on a disk where
/// no team starts. Its outcome's message names the folder.
pub const RESTORE_REASON_TEAM_FOLDER: &str = "team-folder";
/// PRD #2828: why such an agent does not come back, for the deck or a person.
pub const RESTORE_TEAM_FOLDER: &str = "The agent belongs to a team, and the deck starts no team on a disk that keeps no file permissions, such as FAT or exFAT. Move the project to a disk formatted with NTFS and start the team there.";
/// PRD #2828: why an agent that did not run as administrator is not brought
/// back by a deck that does.
pub const AUTO_RESTORE_ELEVATED: &str = "The deck runs as administrator, and as far as it knows this agent did not, so the deck does not bring it back on its own: it would run as administrator too. Restore it yourself if you want that.";

/// [`AUTO_RESTORE_FOLDER_OPEN`] for one folder: `who` says which one another
/// account can change, and which account.
pub fn folder_open_sentence(who: &str) -> String {
    format!(
        "{who}, so the deck did not bring this agent back on its own. Restore it yourself, or first close the folder to others: in its Properties, under Security and Advanced, disable inheritance and remove that account."
    )
}

/// [`folder_open_sentence`] for a folder on a disk that keeps no file
/// permissions, such as FAT, where there is nothing to close.
pub fn folder_unprotected_sentence(folder: &str) -> String {
    format!(
        "The disk of `{folder}` keeps no file permissions (FAT and exFAT keep none), so anyone who can use the disk can change the agent's folder, and the deck did not bring this agent back on its own. Restore it yourself, or move the project to a disk formatted with NTFS."
    )
}

/// Audit A4: the outcome code of an agent the automatic restore did not
/// start over because it could not prove the old process gone.
pub const AUTO_RESTORE_REASON_OLD_PROCESS_UNKNOWN: &str = "old-process-unknown";
/// Audit A4: why such an agent was not started over on its own.
pub const AUTO_RESTORE_OLD_PROCESS_UNKNOWN: &str = "The deck cannot tell whether this agent's old process is gone, so it did not start the agent over on its own. Start it over yourself once you know it has stopped.";
/// Issue #2780: the reason code of an agent whose item was no longer listed
/// in Interrupted work when the automatic restore came to it.
pub const AUTO_RESTORE_REASON_NO_LONGER_LISTED: &str = "no-longer-listed";
/// Issue #2780: why such an agent was not brought back, and what to do.
pub const AUTO_RESTORE_NO_LONGER_LISTED: &str = "It was no longer listed in Interrupted work when the deck came to bring it back, for example because it was dismissed in the meantime. If it is not running, start it again yourself in its folder.";
/// A restart's forecast for an agent that comes back with its conversation.
pub const FORECAST_CONVERSATION: &str = "back with its conversation, waiting for you";
/// A restart's forecast for an agent that starts over.
pub const FORECAST_START_OVER: &str =
    "starts over without its conversation; its saved task is not sent";
/// A restart's forecast for an agent that does not come back.
pub const FORECAST_NONE: &str = "will not come back";
/// The card line of a started-over unit whose saved task is held.
pub const SAVED_TASK_HELD: &str =
    "Started over after the restart without its conversation. Its saved task was not sent.";
/// The action that sends a held saved task.
pub const SEND_SAVED_TASK: &str = "Send saved task";
/// What Send saved task says once the task was sent.
pub const SAVED_TASK_SENT: &str = "Saved task sent.";
/// Send saved task for an agent with no held task.
pub const SAVED_TASK_NONE: &str = "Refused: this agent has no saved task waiting to be sent.";
/// The TUI's notice line for a started-over agent whose task is held.
pub const SAVED_TASK_NOT_SENT_HINT: &str = "Its saved task was not sent.";
/// The TUI's key hint for Send saved task.
pub fn send_saved_task_key_hint(key: &str) -> String {
    format!("Select its card and press {key} to send it.")
}
/// The CLI's counterpart of [`send_saved_task_key_hint`]: the command that
/// sends agent `agent`'s held saved task. `agent` must be an id
/// [`is_command_agent_id`] accepts; [`saved_task_command_sentence`] checks.
pub fn send_saved_task_command_hint(agent: &str) -> String {
    format!("Run `dot-agent-deck send-saved-task {agent}` to send it.")
}
/// What the CLI says of a held saved task when it cannot name the new agent
/// in a command: the daemon named no new agent, or named it with an id the
/// deck does not issue. Neither client can then match the agent on screen,
/// so this promises no action in either and points at the by-hand route.
pub const SEND_SAVED_TASK_BY_HAND_HINT: &str =
    "The deck cannot name its new agent, so it cannot send it: give the agent its task by hand.";
/// What `interrupted show` prints under the item when the automatic
/// restore's status was asked for and not read: the daemon did not answer
/// in time, or answered with an error.
pub const AFTER_RESTART_STATUS_UNREAD: &str = "After-restart status could not be read.";
/// The most digits an agent id put in a command may have: a `u64`'s.
const MAX_COMMAND_AGENT_ID_DIGITS: usize = 20;
/// Whether `agent` is an agent id the CLI puts in a runnable command: the
/// deck's registry ids are a decimal counter, so 1 to
/// [`MAX_COMMAND_AGENT_ID_DIGITS`] ASCII digits and nothing else. The
/// value comes from the daemon's restore status, which the CLI does not
/// trust to be a shell-safe word.
fn is_command_agent_id(agent: &str) -> bool {
    !agent.is_empty()
        && agent.len() <= MAX_COMMAND_AGENT_ID_DIGITS
        && agent.bytes().all(|b| b.is_ascii_digit())
}
/// What the CLI says of a started-over agent whose saved task is held, as
/// the TUI's notice says it ([`SAVED_TASK_NOT_SENT_HINT`]), naming the
/// command that sends it, or `None` when `outcome` holds no task. Without
/// a new agent id the command can carry ([`is_command_agent_id`]), missing
/// or malformed, it names no command and says to give the task by hand
/// ([`SEND_SAVED_TASK_BY_HAND_HINT`]).
pub fn saved_task_command_sentence(outcome: &AutoRestoreOutcome) -> Option<String> {
    if !outcome.saved_task_held {
        return None;
    }
    let hint = match sendable_successor(outcome) {
        Some(agent) => send_saved_task_command_hint(agent),
        None => SEND_SAVED_TASK_BY_HAND_HINT.to_string(),
    };
    Some(format!("{SAVED_TASK_NOT_SENT_HINT} {hint}"))
}
/// The new agent `outcome` names, when it is an id the clients can act on
/// ([`is_command_agent_id`]): the CLI puts it in a command, and the TUI's
/// `T` and the desktop's row button can match it to an agent on screen.
/// `None` for a missing or malformed id, which both clients answer with
/// [`SEND_SAVED_TASK_BY_HAND_HINT`] rather than a promise of an action.
pub fn sendable_successor(outcome: &AutoRestoreOutcome) -> Option<&str> {
    outcome
        .successor_agent
        .as_deref()
        .filter(|agent| is_command_agent_id(agent))
}
/// Send saved task with no card selected that holds one.
pub const SAVED_TASK_SELECT: &str =
    "Select the card of an agent the deck started over whose saved task was not sent.";
/// Send saved task pressed on an agent listed by another daemon process than
/// the one running now (review R6): the deck restarted since.
pub const SAVED_TASK_OTHER_PROCESS: &str = "Refused: the deck restarted since this agent was shown, so its saved task was not sent. Look at the agent again and send it from there.";
/// Send saved task against a daemon that cannot send saved tasks.
pub const SAVED_TASK_UNSUPPORTED: &str =
    "This deck's daemon cannot send saved tasks; upgrade it to use Send saved task.";
/// Send saved task that could not read or post the task.
pub const SAVED_TASK_FAILED: &str =
    "The deck could not send the saved task. Give it to the agent yourself.";
/// Send saved task whose send could not be recorded first (PR #2646 audit
/// N2): nothing was sent, so that a restart cannot send it a second time.
pub const SAVED_TASK_NOT_RECORDED: &str = "Refused: the deck could not record that it is sending the saved task, so it did not send it. Give it to the agent yourself.";
/// Send saved task that sent nothing and could not record that either (PR
/// #2646 re-check B1): the agent's work stays unlisted after it stops until
/// a later send succeeds or records that it failed.
pub const SAVED_TASK_NOT_REOPENED: &str = "The deck could not send the saved task, and could not record that it was not sent, so if this agent stops, its work is not listed again. Send saved task again, or give the task to the agent yourself.";

/// What a restart does to one running agent (PRD #1790, the forecast).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComesBackKind {
    /// It comes back with its conversation and waits.
    Conversation,
    /// It is started again without its conversation.
    StartOver,
    /// It does not come back.
    None,
    /// A forecast of a newer daemon's.
    #[serde(other)]
    Unknown,
}

/// A restart's forecast for one running agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComesBack {
    pub kind: ComesBackKind,
    /// Why it starts over or does not come back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<RestoreReason>,
}

impl ComesBack {
    pub fn conversation() -> Self {
        Self {
            kind: ComesBackKind::Conversation,
            reason: None,
        }
    }
    pub fn start_over(reason: RestoreReason) -> Self {
        Self {
            kind: ComesBackKind::StartOver,
            reason: Some(reason),
        }
    }
    pub fn none(reason: RestoreReason) -> Self {
        Self {
            kind: ComesBackKind::None,
            reason: Some(reason),
        }
    }

    /// PRD #1790 decision D5: a restart loses nothing of this agent, so it
    /// does not hold a stop up: it comes back with its conversation, or it is
    /// a worker that starts fresh for each task and was between tasks, which
    /// comes back fresh, the same state (decision 5 of 2026-12-01). Nor does
    /// an idle on-demand instance (issue #2951): a restart leaves it stopped
    /// because nothing is waiting for it.
    pub fn loses_nothing(&self) -> bool {
        self.kind == ComesBackKind::Conversation
            || (self.kind == ComesBackKind::None
                && self.reason == Some(RestoreReason::IdleInstance))
            || (self.kind == ComesBackKind::StartOver
                && self.reason == Some(RestoreReason::ClearWorker))
    }
}

/// The forecast line for one agent, in the words every client shows.
pub fn forecast_sentence(kind: ComesBackKind) -> &'static str {
    match kind {
        ComesBackKind::Conversation => FORECAST_CONVERSATION,
        ComesBackKind::StartOver => FORECAST_START_OVER,
        ComesBackKind::None | ComesBackKind::Unknown => FORECAST_NONE,
    }
}

/// `label — <forecast>`, the line a restart question shows per agent, and,
/// when the agent starts over or does not come back, why (review R12):
/// `label — <forecast>. <reason sentence>`.
pub fn forecast_line(label: &str, comes_back: Option<&ComesBack>) -> String {
    match comes_back {
        Some(comes_back) => {
            let said = forecast_sentence(comes_back.kind);
            match comes_back
                .reason
                .filter(|_| comes_back.kind != ComesBackKind::Conversation)
            {
                Some(reason) => format!("{label} — {said}. {}", restore_reason_sentence(reason)),
                None => format!("{label} — {said}"),
            }
        }
        None => label.to_string(),
    }
}

/// The sentence of an automatic outcome's reason code.
/// The automatic restore's own sentence for an outcome code, where it says
/// more than the manual action's sentence for the same code would: the
/// computer restarted, a command that gives its agent a task (review R1), an
/// old process the deck cannot account for (audit A4), an item that left the
/// list before the restore came to it (issue #2780).
fn auto_code_sentence(code: &str) -> Option<&'static str> {
    match code {
        AUTO_RESTORE_REASON_COMPUTER_RESTARTED => Some(AUTO_RESTORE_COMPUTER_RESTARTED),
        AUTO_RESTORE_REASON_COMMAND_PROMPT => Some(AUTO_RESTORE_COMMAND_PROMPT),
        AUTO_RESTORE_REASON_OLD_PROCESS_UNKNOWN => Some(AUTO_RESTORE_OLD_PROCESS_UNKNOWN),
        AUTO_RESTORE_REASON_NO_LONGER_LISTED => Some(AUTO_RESTORE_NO_LONGER_LISTED),
        _ => None,
    }
}

pub fn auto_outcome_sentence(code: &str) -> String {
    if let Some(sentence) = auto_code_sentence(code) {
        return sentence.to_string();
    }
    let quoted = serde_json::Value::String(code.to_string());
    if let Ok(reason) = serde_json::from_value::<RestoreReason>(quoted.clone())
        && reason != RestoreReason::Unknown
    {
        return restore_reason_sentence(reason).to_string();
    }
    match serde_json::from_value::<RestoreRefusal>(quoted) {
        Ok(refusal) => restore_refusal_sentence(refusal).to_string(),
        Err(_) => restore_reason_sentence(RestoreReason::Unknown).to_string(),
    }
}

/// The sentence saying why an automatic outcome started its agent over or
/// left it (review R12): the sentence of its reason code when this build
/// knows the code, else the daemon's own `message` (a newer daemon's reason),
/// else `None`.
pub fn auto_outcome_reason(outcome: &AutoRestoreOutcome) -> Option<String> {
    if matches!(
        outcome.outcome,
        AutoRestoreOutcomeKind::Restored | AutoRestoreOutcomeKind::Waiting
    ) {
        return None;
    }
    // PRD #2828: the daemon's own words name the folder.
    if matches!(
        outcome.reason.as_deref(),
        Some(AUTO_RESTORE_REASON_FOLDER_OPEN | RESTORE_REASON_TEAM_FOLDER)
    ) && let Some(message) = &outcome.message
    {
        return Some(display_value(message));
    }
    let known = outcome.reason.as_deref().and_then(|code| {
        if let Some(sentence) = auto_code_sentence(code) {
            return Some(sentence.to_string());
        }
        let quoted = serde_json::Value::String(code.to_string());
        if let Ok(reason) = serde_json::from_value::<RestoreReason>(quoted.clone())
            && reason != RestoreReason::Unknown
        {
            return Some(restore_reason_sentence(reason).to_string());
        }
        match serde_json::from_value::<RestoreRefusal>(quoted) {
            Ok(refusal) if refusal != RestoreRefusal::Unknown => {
                Some(restore_refusal_sentence(refusal).to_string())
            }
            _ => None,
        }
    });
    known
        .or_else(|| outcome.message.as_deref().map(display_value))
        .or_else(|| {
            outcome
                .reason
                .as_ref()
                .map(|_| restore_reason_sentence(RestoreReason::Unknown).to_string())
        })
}

/// The sentence of a held automatic restore: why it held (review R12).
pub fn auto_restore_held_sentence(status: &AutoRestoreStatus) -> &'static str {
    match status.reason {
        Some(
            reason @ (RestoreReason::AutoStoreUnreadable | RestoreReason::AutoConfigUnreadable),
        ) => restore_reason_sentence(reason),
        _ => AUTO_RESTORE_HELD,
    }
}

/// The after-restart notice built from the daemon's automatic restore, or
/// `None` when it has nothing to say. One sentence per kind of outcome, each
/// followed by why its agents were started over or left (review R12), one
/// sentence per reason: `name, name: <why>`.
pub fn auto_restore_notice(status: &AutoRestoreStatus) -> Option<String> {
    if !status.has_notice() {
        return None;
    }
    match status.phase {
        AutoRestorePhase::Held => return Some(auto_restore_held_sentence(status).to_string()),
        AutoRestorePhase::Running if status.outcomes.is_empty() => {
            return Some(AUTO_RESTORE_RUNNING.to_string());
        }
        _ => {}
    }
    let of = |kind: AutoRestoreOutcomeKind| -> Vec<&AutoRestoreOutcome> {
        status
            .outcomes
            .iter()
            .filter(|outcome| outcome.outcome == kind)
            .collect()
    };
    let name = |outcome: &AutoRestoreOutcome| {
        outcome
            .name
            .clone()
            .unwrap_or_else(|| outcome.attempt.clone())
    };
    let names = |outcomes: &[&AutoRestoreOutcome]| -> String {
        outcomes
            .iter()
            .map(|outcome| name(outcome))
            .collect::<Vec<_>>()
            .join(", ")
    };
    // The outcomes' reasons, in the order first given, each with the names
    // it is the reason of.
    let why = |outcomes: &[&AutoRestoreOutcome], parts: &mut Vec<String>| {
        let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
        for outcome in outcomes {
            let Some(sentence) = auto_outcome_reason(outcome) else {
                continue;
            };
            match grouped.iter_mut().find(|(said, _)| *said == sentence) {
                Some((_, who)) => who.push(name(outcome)),
                None => grouped.push((sentence, vec![name(outcome)])),
            }
        }
        for (sentence, who) in grouped {
            parts.push(format!("{}: {sentence}", who.join(", ")));
        }
    };
    let mut parts = vec![AUTO_RESTORE_DECK_RESTARTED.to_string()];
    let restored = of(AutoRestoreOutcomeKind::Restored);
    if !restored.is_empty() {
        parts.push(format!(
            "{AUTO_RESTORE_CONVERSATIONS}: {}.",
            names(&restored)
        ));
    }
    let waiting = of(AutoRestoreOutcomeKind::Waiting);
    if !waiting.is_empty() {
        parts.push(format!("{AUTO_RESTORE_WAITING}: {}.", names(&waiting)));
    }
    let started = of(AutoRestoreOutcomeKind::StartedOver);
    if !started.is_empty() {
        parts.push(format!("{AUTO_RESTORE_STARTED_OVER}: {}.", names(&started)));
        why(&started, &mut parts);
    }
    let left = of(AutoRestoreOutcomeKind::NotRestored);
    if !left.is_empty() {
        parts.push(format!(
            "{AUTO_RESTORE_NOT_RESTORED}: {} — {AUTO_RESTORE_SEE_LIST}.",
            names(&left)
        ));
        why(&left, &mut parts);
    }
    if status.phase == AutoRestorePhase::Running {
        parts.push(AUTO_RESTORE_RUNNING.to_string());
    }
    Some(parts.join(" "))
}

/// The line an item's details show under an agent the automatic restore
/// handled and did not bring back with its conversation (review R12):
/// [`AUTO_RESTORE_OUTCOME_STARTED_OVER`] or
/// [`AUTO_RESTORE_OUTCOME_NOT_RESTORED`], then why. `None` for an agent it
/// did not handle, or brought back.
pub fn auto_outcome_detail(status: Option<&AutoRestoreStatus>, attempt: &str) -> Option<String> {
    let outcome = status?
        .outcomes
        .iter()
        .find(|outcome| outcome.attempt == attempt)?;
    let label = match outcome.outcome {
        AutoRestoreOutcomeKind::StartedOver => AUTO_RESTORE_OUTCOME_STARTED_OVER,
        AutoRestoreOutcomeKind::NotRestored => AUTO_RESTORE_OUTCOME_NOT_RESTORED,
        _ => return None,
    };
    Some(match auto_outcome_reason(outcome) {
        Some(sentence) => format!("{label} {sentence}"),
        None => label.to_string(),
    })
}

/// An item's details, under an agent the automatic restore started over.
pub const AUTO_RESTORE_OUTCOME_STARTED_OVER: &str =
    "After the restart the deck started this agent over without its conversation.";
/// An item's details, under an agent the automatic restore did not bring back.
pub const AUTO_RESTORE_OUTCOME_NOT_RESTORED: &str =
    "After the restart the deck did not bring this agent back on its own.";

/// The list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterruptedList {
    /// Most recent last entry first.
    pub items: Vec<InterruptedItem>,
    /// The journal read or the launch-record read stopped at its budget, or
    /// skipped what may hold an item's work (a launch record it could not
    /// read; a journal line of a newer version or an unknown kind), so an
    /// item may be missing, or listed although an end or close that would
    /// hide it was not read. Every agent's restore verdict is then
    /// `incomplete-read`.
    #[serde(default)]
    pub incomplete: bool,
    /// Items left out past [`MAX_LISTED_ITEMS`], the oldest ones.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub omitted: usize,
    /// PRD #1790: what this daemon's automatic restore after its start did
    /// ([`crate::auto_restore`]). Absent from a daemon that does not
    /// advertise [`crate::daemon_protocol::CAP_AUTO_RESTORE`], and from a
    /// daemon with no work journal. Additive and optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_restore: Option<AutoRestoreStatus>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The list, from a journal read, a launch-record read, whether each run is
/// live, and the kept report files. Workspaces under `~` are expanded
/// against the current user's home directory.
pub fn derive(
    read: &JournalRead,
    launches: &LaunchRead,
    is_live: impl Fn(&str) -> bool,
    kept_reports: &[KeptReport],
) -> InterruptedList {
    derive_with_home(
        read,
        launches,
        is_live,
        kept_reports,
        &crate::platform::paths::home_dir(),
    )
}

/// [`derive`] against an explicit home directory.
pub fn derive_with_home(
    read: &JournalRead,
    launches: &LaunchRead,
    is_live: impl Fn(&str) -> bool,
    kept_reports: &[KeptReport],
    home: &Path,
) -> InterruptedList {
    let index = Index::build(read, launches, is_live);
    let roots = index.roots();

    // Reports left for a caller that is gone, by the root of their producer.
    let mut kept_by_id: HashMap<&str, Vec<&KeptReport>> = HashMap::new();
    for kept in kept_reports {
        kept_by_id.entry(&kept.report_id).or_default().push(kept);
    }
    let mut reports_of: HashMap<&WorkId, Vec<ItemReport>> = HashMap::new();
    for reported in &index.reported {
        let Some(kept) = kept_by_id
            .get(reported.report_id.as_str())
            .and_then(|kept| {
                kept.iter().find(|kept| {
                    !kept.acknowledged()
                        && (kept.left_for_gone_caller()
                            || reported.destination == Destination::Recovery)
                })
            })
        else {
            continue;
        };
        let Some(root) = roots.root.get(reported.work) else {
            continue;
        };
        let list = reports_of.entry(*root).or_default();
        if list.iter().all(|r| &r.report_id != reported.report_id) {
            list.push(ItemReport {
                report_id: reported.report_id.clone(),
                task_id: reported.task_id.clone(),
                unit_id: reported.unit_id.clone(),
                kept_until_ms: kept.kept_until_ms,
            });
        }
    }

    // A launch-record read that skipped a record may have skipped the one
    // that would make an agent's record ambiguous; a journal line of a newer
    // version or an unknown kind may close, restore or relate the work in a
    // way this build cannot read (review R2 / audit S5). The same test as
    // pruning's ([`crate::work_tracking::launch_read_incomplete`]).
    let incomplete = crate::work_tracking::launch_read_incomplete(&read.stats)
        || launches.truncated
        || launches.skipped > 0;
    let mut items = Vec::new();
    for (root, works) in &roots.under {
        let reports = reports_of.remove(root).unwrap_or_default();
        // PRD #1790 decision D8: an item a restore or start over closed is
        // still listed while it holds a kept report, so the report stays
        // readable with its work (its restored agents read only their
        // count). One a person dismissed or reclaimed is not.
        if index.closed_by_person(root) && (reports.is_empty() || index.dismissed(root)) {
            continue;
        }
        let interrupted =
            index.item_interrupted(works) && !works.iter().any(|w| index.has_live_attempt(w));
        if !interrupted && reports.is_empty() {
            continue;
        }
        items.push(index.item(
            root,
            works,
            roots.launcher.get(root),
            reports,
            home,
            incomplete,
        ));
    }
    items.sort_by(|a, b| {
        b.last_entry
            .ts_ms
            .cmp(&a.last_entry.ts_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    InterruptedList {
        items,
        incomplete,
        omitted: 0,
        auto_restore: None,
    }
}

/// Issue #2862: of `attempts`, interrupted agents an automatic restore did not
/// bring back, the ones a person has dealt with by what `read` holds: brought
/// back by hand (restored or started over), or in an item dismissed or
/// reclaimed since. The after-restart notice then no longer says they were not
/// brought back.
pub(crate) fn handled_by_person(
    read: &JournalRead,
    attempts: &[String],
    is_live: impl Fn(&str) -> bool,
) -> HashSet<String> {
    let no_records = LaunchRead::default();
    let index = Index::build(read, &no_records, is_live);
    let roots = index.roots();
    attempts
        .iter()
        .filter(|attempt| {
            let Some(attempt) = AttemptId::parse(attempt) else {
                return false;
            };
            index.brought_back(&attempt)
                || index
                    .first_work
                    .get(&attempt)
                    .and_then(|work| roots.root.get(*work))
                    .is_some_and(|root| index.dismissed(root))
        })
        .cloned()
        .collect()
}

/// For every root of one read, the works a dismissal or reclaim of its item
/// closes. Built once per read ([`CloseSets::build`]) and asked per item, so
/// dismissing many items indexes the journal once, not once per item.
#[derive(Debug, Default)]
pub struct CloseSets {
    /// Each root's works with no `closed` line, the root excluded.
    unclosed_under: HashMap<WorkId, Vec<WorkId>>,
}

impl CloseSets {
    /// Index `read` once.
    pub fn build(read: &JournalRead) -> Self {
        let no_records = LaunchRead::default();
        let index = Index::build(read, &no_records, |_| true);
        let roots = index.roots();
        let unclosed_under = roots
            .under
            .iter()
            .map(|(root, works)| {
                let unclosed = works
                    .iter()
                    .filter(|w| *w != root && !index.closes.contains_key(*w))
                    .map(|w| (*w).clone())
                    .collect();
                ((*root).clone(), unclosed)
            })
            .collect();
        CloseSets { unclosed_under }
    }

    /// The works a dismissal or reclaim of the item rooted at `root` closes:
    /// the root itself, closed or not, so the item is hidden, and every work
    /// that rolls up to it and has no `closed` line yet, so none of them is
    /// listed on its own later. The root comes first.
    pub fn works_under(&self, root: &WorkId) -> Vec<WorkId> {
        let mut out = vec![root.clone()];
        if let Some(works) = self.unclosed_under.get(root) {
            out.extend(works.iter().cloned());
        }
        out
    }
}

/// Issue #3025: the dispatch the agents of `work` work for, `work` itself
/// included, followed through every restore and start over; `None` when they
/// are not a dispatched unit's. The unit's saved task is filed under it.
pub fn dispatch_of(read: &JournalRead, work: &WorkId) -> Option<WorkId> {
    let no_records = LaunchRead::default();
    let index = Index::build(read, &no_records, |_| true);
    let work = index.works.iter().copied().find(|w| *w == work)?;
    index.dispatch_of(work).cloned()
}

/// [`dispatch_of`] for every work of `read` that has one, from one index of it.
pub(crate) fn dispatches(read: &JournalRead) -> HashMap<WorkId, WorkId> {
    let no_records = LaunchRead::default();
    let index = Index::build(read, &no_records, |_| true);
    index
        .works
        .iter()
        .filter_map(|work| Some(((*work).clone(), index.dispatch_of(work)?.clone())))
        .collect()
}

/// [`CloseSets::works_under`] for one root, indexing `read` for it alone.
pub fn works_under(read: &JournalRead, root: &WorkId) -> Vec<WorkId> {
    CloseSets::build(read).works_under(root)
}

/// `value` cut to at most `max` bytes on a character boundary; `true` when
/// it was cut.
fn cut_to(value: &mut String, max: usize) -> bool {
    if value.len() <= max {
        return false;
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value.truncate(end);
    true
}

/// Cut every display string of `item` to [`MAX_FIELD_BYTES`], marking it
/// [`InterruptedItem::cut`]. Report ids are never cut: a show selects by
/// them.
fn cut_fields(item: &mut InterruptedItem) {
    let mut cut = false;
    for field in [
        &mut item.name,
        &mut item.branch,
        &mut item.worktree,
        &mut item.launcher,
    ]
    .into_iter()
    .flatten()
    {
        cut |= cut_to(field, MAX_FIELD_BYTES);
    }
    cut |= cut_to(&mut item.last_entry.kind, MAX_FIELD_BYTES);
    for role in &mut item.progress.roles {
        cut |= cut_to(role, MAX_FIELD_BYTES);
    }
    for agent in &mut item.agents {
        for field in [&mut agent.name, &mut agent.role, &mut agent.folder]
            .into_iter()
            .flatten()
        {
            cut |= cut_to(field, MAX_FIELD_BYTES);
        }
        // An identity cut short would name another instance: left out.
        if agent
            .orchestration_id
            .as_ref()
            .is_some_and(|id| id.len() > MAX_FIELD_BYTES)
        {
            agent.orchestration_id = None;
        }
    }
    for report in &mut item.reports {
        for field in [&mut report.task_id, &mut report.unit_id]
            .into_iter()
            .flatten()
        {
            cut |= cut_to(field, MAX_FIELD_BYTES);
        }
    }
    item.cut |= cut;
}

/// The bytes `value` takes as JSON. A value that cannot be serialised counts
/// as too large for any budget.
pub fn json_len<T: Serialize>(value: &T) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

/// Fit a list into a reply of at most `budget` bytes, setting aside
/// `reserve_per_item` bytes for each item kept (the Git facts a list adds
/// afterwards): each item carries at most [`MAX_LISTED_REPORTS`] report
/// entries and at most [`MAX_ITEM_AGENTS`] agents ([`fit_agents`]), each
/// string at most [`MAX_FIELD_BYTES`], and items are kept, newest first,
/// while the whole list fits and at most [`MAX_LISTED_ITEMS`] are kept.
/// [`InterruptedList::omitted`] counts the items left out. The
/// list's own items are cut in place, so what a reclaim or a dismissal acts
/// on must be resolved from an unfitted list.
pub fn fit_list(list: &mut InterruptedList, budget: usize, reserve_per_item: usize) {
    let total = list.items.len();
    let mut used = json_len(&InterruptedList {
        items: Vec::new(),
        incomplete: list.incomplete,
        omitted: total,
        auto_restore: list.auto_restore.clone(),
    });
    let mut kept = 0;
    for item in list.items.iter_mut() {
        if kept == MAX_LISTED_ITEMS {
            break;
        }
        if item.reports.len() > MAX_LISTED_REPORTS {
            item.reports_omitted += item.reports.len() - MAX_LISTED_REPORTS;
            item.reports.truncate(MAX_LISTED_REPORTS);
        }
        fit_agents(item);
        cut_fields(item);
        // The item and the comma before it.
        let size = json_len(item)
            .saturating_add(reserve_per_item)
            .saturating_add(1);
        if used.saturating_add(size) > budget {
            break;
        }
        used += size;
        kept += 1;
    }
    list.items.truncate(kept);
    list.omitted += total - kept;
}

/// Fit a show of `item` into a reply of at most `budget` bytes: the first
/// page of its kept reports' entries, as many as take at most
/// [`MAX_SHOWN_ENTRY_BYTES`] ([`fit_show_page`] with no page asked for).
pub fn fit_show(
    item: InterruptedItem,
    bodies: &[String],
    incomplete: bool,
    budget: usize,
    read: impl FnMut(&str) -> ShownReport,
) -> InterruptedShow {
    fit_show_page(item, None, bodies, incomplete, budget, read)
}

/// Fit a show of `item`, `item` as derived (every kept report listed), into
/// a reply of at most `budget` bytes. Its agents are cut as a list cuts
/// them ([`fit_agents`]), and its strings to [`MAX_FIELD_BYTES`]. Its report
/// entries are kept from the `page`-th (0 when no page is asked for), in
/// order, while they take at most [`MAX_SHOWN_ENTRY_BYTES`] and, for a page
/// asked for, at most [`MAX_SHOWN_REPORTS`] of them; [`InterruptedItem::reports_omitted`]
/// counts every other report of the item, those before the page included.
/// [`InterruptedShow::reports_from`] is where the entries start and
/// [`InterruptedShow::next_reports_from`] where the next page would, so
/// every kept report can be found a page at a time (reviewer 1). Then the
/// bodies `read` answers for `bodies` (report ids) are added, in order,
/// while the whole show fits ([`InterruptedShow::bodies_omitted`] counts the
/// rest).
pub fn fit_show_page(
    mut item: InterruptedItem,
    page: Option<usize>,
    bodies: &[String],
    incomplete: bool,
    budget: usize,
    mut read: impl FnMut(&str) -> ShownReport,
) -> InterruptedShow {
    fit_agents(&mut item);
    cut_fields(&mut item);
    let available = item.reports.len();
    let total = available + item.reports_omitted;
    let from = page.unwrap_or(0).min(available);
    item.reports.drain(..from);
    let most = if page.is_some() {
        MAX_SHOWN_REPORTS
    } else {
        usize::MAX
    };
    let mut entries = 0usize;
    let mut kept = 0usize;
    for report in &item.reports {
        let size = json_len(report).saturating_add(1);
        // At least one entry, so a page always moves on.
        if kept == most || (kept > 0 && entries.saturating_add(size) > MAX_SHOWN_ENTRY_BYTES) {
            break;
        }
        entries += size;
        kept += 1;
    }
    item.reports.truncate(kept);
    item.reports_omitted = total - kept;
    let next = from + kept;
    let mut show = InterruptedShow {
        item,
        reports: Vec::new(),
        incomplete,
        bodies_omitted: 0,
        reports_from: from,
        next_reports_from: (next < available).then_some(next),
    };
    let mut used = json_len(&InterruptedShow {
        bodies_omitted: bodies.len(),
        ..show.clone()
    });
    for (at, report_id) in bodies.iter().enumerate() {
        let shown = read(report_id);
        let size = json_len(&shown).saturating_add(1);
        if used.saturating_add(size) > budget {
            show.bodies_omitted = bodies.len() - at;
            break;
        }
        used += size;
        show.reports.push(shown);
    }
    show
}

/// The resolved directory of `workspace`: the first of `cwds` (absolute
/// paths recorded for the same place, such as launch records' `cwd`) that
/// redacts to it, else the workspace expanded against `home`.
pub fn workspace_path<'a>(
    workspace: &Workspace,
    cwds: impl IntoIterator<Item = &'a str>,
    home: &Path,
) -> Option<String> {
    for cwd in cwds {
        if workspace.matches_path_with_home(Path::new(cwd), home) {
            return Some(cwd.to_string());
        }
    }
    workspace
        .to_path_with_home(home)
        .and_then(|path| path.to_str().map(str::to_string))
}

/// A work's `opened` line.
struct Opened<'a> {
    /// The line's index in the read.
    at: usize,
    launch: Launch,
    parent: Option<&'a WorkId>,
    refs: &'a Refs,
    workspace: Option<&'a Workspace>,
}

/// A `reported` line.
struct Reported<'a> {
    work: &'a WorkId,
    report_id: &'a String,
    task_id: &'a Option<String>,
    unit_id: &'a Option<String>,
    destination: Destination,
}

/// How an attempt stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AttemptState {
    Ended { interrupted: bool },
    Open { live: bool },
}

/// One pass over a read, keyed by work and attempt id.
struct Index<'a> {
    /// Every work a line names, in the order first seen.
    works: Vec<&'a WorkId>,
    opened: HashMap<&'a WorkId, Opened<'a>>,
    attempts_of: HashMap<&'a WorkId, Vec<&'a AttemptId>>,
    /// The roles each work's attempts ran as, each with the index in the
    /// read of the line that first named it for that work.
    roles_of: HashMap<&'a WorkId, Vec<(usize, &'a String)>>,
    attempt_state: HashMap<&'a AttemptId, AttemptState>,
    closes: HashMap<&'a WorkId, Vec<CloseHow>>,
    reported: Vec<Reported<'a>>,
    /// The index in the read of each work's last line.
    last_line: HashMap<&'a WorkId, usize>,
    lines: &'a JournalRead,
    /// Launch records joined to the journal, by attempt.
    records: HashMap<&'a AttemptId, &'a LaunchRecord>,
    /// Attempts with a launch record that could not be joined: more than one
    /// record, or a record whose work the journal does not hold the attempt
    /// under alone.
    ambiguous: HashSet<&'a AttemptId>,
    /// The role each attempt's first `attempt_started` names.
    role_of: HashMap<&'a AttemptId, &'a String>,
    /// PRD #1790 stage 3: attempts a resume was tried for and did not take
    /// (`restore_failed`).
    restore_failed: HashSet<&'a AttemptId>,
    /// Review (Qodo #5): attempts a restore or start over brought back
    /// (`attempt_restored`'s `from`).
    restored: HashSet<&'a AttemptId>,
    /// The agents those became (`attempt_restored`'s `to`).
    successors: HashSet<&'a AttemptId>,
    /// The work each attempt's first `attempt_started` names: its own.
    first_work: HashMap<&'a AttemptId, &'a WorkId>,
    /// Issue #2751: the index in the read of each attempt's first
    /// `attempt_started`, across all of its works.
    first_started: HashMap<&'a AttemptId, usize>,
    /// PR #2646 review Q7: attempts the daemon started over on its own, and
    /// the agent each became. A dispatched unit's is closed only once a
    /// person sent that agent its saved task, so until then this is what
    /// says the unit carries on.
    auto_started_over: HashMap<&'a AttemptId, &'a AttemptId>,
    /// Issue #3025: of those, the ones a dispatched unit's saved task is held
    /// for: its one agent, or its team's lead (`attempt_restored`'s
    /// `task_held`), and the agent each became.
    task_held: HashMap<&'a AttemptId, &'a AttemptId>,
    /// Issue #3025: for each work, the works the agents it was started for
    /// were brought back from.
    came_from: HashMap<&'a WorkId, Vec<&'a WorkId>>,
    /// Attempts whose agent exited by itself.
    exited: HashSet<&'a AttemptId>,
    /// PR #2646 audit A5: the agents a dispatched unit was started over as
    /// on its own, while that unit is not closed: each stands in for its
    /// unit, and is not listed on its own. Issue #3025: nor is one whose unit
    /// was brought back again since, as another agent.
    stand_ins: HashSet<&'a AttemptId>,
    /// Issue #3029: agents a restore or start over started and did not
    /// confirm: their launch record names the attempt they were started for,
    /// no `attempt_restored` names them, and they reported no conversation.
    /// So one a stop or crash of the daemon interrupted is not listed beside
    /// the one it was started for. Only while the journal still holds that
    /// one: its work holds the `attempt_restored`, so once it was let go
    /// nothing says whether they were confirmed, and they are listed.
    unconfirmed: HashSet<&'a AttemptId>,
    /// Each attempt's latest session, as
    /// [`crate::work_journal::latest_session_of`] answers it, indexed in the
    /// one pass (review R5).
    sessions: HashMap<&'a AttemptId, crate::work_journal::SessionReport<'a>>,
}

/// Each work's root, each root's works and each root's launcher work.
struct Roots<'a> {
    root: HashMap<&'a WorkId, &'a WorkId>,
    under: std::collections::BTreeMap<&'a WorkId, Vec<&'a WorkId>>,
    launcher: HashMap<&'a WorkId, &'a WorkId>,
}

impl<'a> Index<'a> {
    fn build(
        read: &'a JournalRead,
        launches: &'a LaunchRead,
        is_live: impl Fn(&str) -> bool,
    ) -> Self {
        let mut index = Index {
            works: Vec::new(),
            opened: HashMap::new(),
            attempts_of: HashMap::new(),
            roles_of: HashMap::new(),
            attempt_state: HashMap::new(),
            closes: HashMap::new(),
            reported: Vec::new(),
            last_line: HashMap::new(),
            lines: read,
            records: HashMap::new(),
            ambiguous: HashSet::new(),
            role_of: HashMap::new(),
            restore_failed: HashSet::new(),
            restored: HashSet::new(),
            successors: HashSet::new(),
            first_work: HashMap::new(),
            first_started: HashMap::new(),
            auto_started_over: HashMap::new(),
            task_held: HashMap::new(),
            came_from: HashMap::new(),
            exited: HashSet::new(),
            stand_ins: HashSet::new(),
            unconfirmed: HashSet::new(),
            sessions: HashMap::new(),
        };
        let mut seen: HashSet<&WorkId> = HashSet::new();
        let mut ends: HashMap<&AttemptId, bool> = HashMap::new();
        let mut superseded: HashSet<&AttemptId> = HashSet::new();
        // Each restored agent, with the work of the one it came from.
        let mut links: Vec<(&AttemptId, &WorkId)> = Vec::new();
        // Which works the journal holds each attempt under.
        let mut works_of: HashMap<&AttemptId, BTreeSet<&WorkId>> = HashMap::new();
        for (at, line) in read.lines.iter().enumerate() {
            let work = line.event.work();
            if seen.insert(work) {
                index.works.push(work);
            }
            index.last_line.insert(work, at);
            match &line.event {
                Event::Opened {
                    launch,
                    parent,
                    refs,
                    workspace,
                    ..
                } => {
                    index.opened.entry(work).or_insert(Opened {
                        at,
                        launch: *launch,
                        parent: parent.as_ref(),
                        refs,
                        workspace: workspace.as_ref(),
                    });
                }
                Event::AttemptStarted { attempt, role, .. } => {
                    let list = index.attempts_of.entry(work).or_default();
                    if !list.contains(&attempt) {
                        list.push(attempt);
                    }
                    works_of.entry(attempt).or_default().insert(work);
                    index.first_work.entry(attempt).or_insert(work);
                    index.first_started.entry(attempt).or_insert(at);
                    if let Some(role) = role {
                        index.role_of.entry(attempt).or_insert(role);
                        let roles = index.roles_of.entry(work).or_default();
                        if !roles.iter().any(|(_, seen)| *seen == role) {
                            roles.push((at, role));
                        }
                    }
                }
                Event::AttemptEnded { attempt, how, .. } => {
                    let interrupted = ends.entry(attempt).or_insert(false);
                    *interrupted |= *how == EndHow::Interrupted;
                    if *how == EndHow::Exited {
                        index.exited.insert(attempt);
                    }
                }
                Event::Reported {
                    report_id,
                    task_id,
                    unit_id,
                    destination,
                    ..
                } => index.reported.push(Reported {
                    work,
                    report_id,
                    task_id,
                    unit_id,
                    destination: *destination,
                }),
                // PR #2646 audit N2: a reopen withdraws the `started_over`
                // closes a saved task's sends wrote before posts that
                // failed. Every one written before it, not only the latest
                // (re-check B1): an earlier send whose reopen could not be
                // written is repaired by a later one. A send whose post
                // succeeded writes no reopen, so its close stays.
                Event::Closed {
                    how: CloseHow::Reopened,
                    ..
                } => {
                    if let Some(hows) = index.closes.get_mut(work) {
                        hows.retain(|h| *h != CloseHow::StartedOver);
                        if hows.is_empty() {
                            index.closes.remove(work);
                        }
                    }
                }
                Event::Closed { how, .. } => index.closes.entry(work).or_default().push(*how),
                // Review R1: an automatic restore the launch shim refused
                // before the agent ran (its command gives it a task) left the
                // conversation untouched, so a person can still restore it.
                // PRD #2828: so did one whose program was missing or blocked,
                // which may be back by the next try.
                Event::RestoreFailed { attempt, shim, .. }
                    if !matches!(
                        shim,
                        Some(
                            crate::work_journal::ShimOutcome::CommandPrompt
                                | crate::work_journal::ShimOutcome::ProgramNotStarted
                        )
                    ) =>
                {
                    index.restore_failed.insert(attempt);
                }
                Event::RestoreFailed { .. } => {}
                Event::AttemptSession { .. } => {
                    if let Some(report) = crate::work_journal::own_session_report(line) {
                        crate::work_journal::keep_latest(&mut index.sessions, report);
                    }
                }
                Event::AttemptRestored {
                    from,
                    to,
                    how,
                    auto,
                    task_held,
                    ..
                } => {
                    index.restored.insert(from);
                    index.successors.insert(to);
                    links.push((to, work));
                    let of_dispatch = index
                        .opened
                        .get(work)
                        .is_some_and(|opened| opened.launch == Launch::Dispatch);
                    let before = if *auto
                        && *how == crate::work_journal::RestoredHow::StartedOver
                        && (*task_held || of_dispatch)
                    {
                        index.task_held.insert(from, to)
                    } else {
                        index.task_held.remove(from)
                    };
                    superseded.extend(before.filter(|before| *before != to));
                    if *auto && *how == crate::work_journal::RestoredHow::StartedOver {
                        index.auto_started_over.insert(from, to);
                    } else {
                        // A person brought it back since.
                        index.auto_started_over.remove(from);
                    }
                }
                Event::Linked { .. } => {}
            }
        }
        let mut live_runs: HashMap<&str, bool> = HashMap::new();
        for attempts in index.attempts_of.values() {
            for attempt in attempts {
                let state = match ends.get(attempt) {
                    Some(interrupted) => AttemptState::Ended {
                        interrupted: *interrupted,
                    },
                    None => {
                        let run = attempt.run();
                        let live = *live_runs.entry(run).or_insert_with(|| is_live(run));
                        AttemptState::Open { live }
                    }
                };
                index.attempt_state.insert(attempt, state);
            }
        }
        index.join_records(launches, &works_of);
        index.unconfirmed = index
            .records
            .iter()
            .filter(|(attempt, record)| {
                record
                    .restore_of
                    .as_ref()
                    .is_some_and(|from| index.first_work.contains_key(from))
                    && !index.successors.contains(*attempt)
                    && !index.sessions.contains_key(*attempt)
            })
            .map(|(attempt, _)| *attempt)
            .collect();
        for (to, before) in links {
            if let Some(now) = index.first_work.get(to).copied()
                && now != before
            {
                let list = index.came_from.entry(now).or_default();
                if !list.contains(&before) {
                    list.push(before);
                }
            }
        }
        superseded.extend(
            index
                .task_held
                .iter()
                .filter(|(from, _)| {
                    index
                        .first_work
                        .get(*from)
                        .is_some_and(|work| !index.closes.contains_key(work))
                })
                .map(|(_, to)| *to),
        );
        index.stand_ins = superseded;
        index
    }

    /// Join launch records by attempt. A record is used only when it is the
    /// one record for its attempt and the journal holds that attempt under
    /// the record's work and under no other work but delegations (whose
    /// `attempt_started` names the worker generation of their role by
    /// design). Anything else is ambiguous and ignored.
    fn join_records(
        &mut self,
        launches: &'a LaunchRead,
        works_of: &HashMap<&'a AttemptId, BTreeSet<&'a WorkId>>,
    ) {
        let mut by_attempt: HashMap<&AttemptId, Vec<&LaunchRecord>> = HashMap::new();
        for record in &launches.records {
            by_attempt.entry(&record.attempt).or_default().push(record);
        }
        for (attempt, records) in by_attempt {
            let Some((journal_attempt, works)) = works_of.get_key_value(attempt) else {
                continue;
            };
            let [record] = records.as_slice() else {
                self.ambiguous.insert(*journal_attempt);
                continue;
            };
            let holds = works.contains(&&record.work);
            let others_are_delegations = works.iter().all(|w| {
                *w == &record.work
                    || self
                        .opened
                        .get(w)
                        .is_some_and(|o| o.launch == Launch::Delegation)
            });
            if holds && others_are_delegations {
                self.records.insert(*journal_attempt, *record);
            } else {
                self.ambiguous.insert(*journal_attempt);
            }
        }
    }

    fn roots(&self) -> Roots<'a> {
        let mut roots = Roots {
            root: HashMap::new(),
            under: std::collections::BTreeMap::new(),
            launcher: HashMap::new(),
        };
        for work in &self.works {
            let (root, launcher) = self.walk(work);
            roots.root.insert(work, root);
            roots.under.entry(root).or_default().push(work);
            if let Some(launcher) = launcher {
                roots.launcher.insert(root, launcher);
            }
        }
        roots
    }

    /// `work`'s root and the work that launched the root, if any.
    fn walk(&self, work: &'a WorkId) -> (&'a WorkId, Option<&'a WorkId>) {
        let mut current = work;
        let mut visited: HashSet<&WorkId> = HashSet::from([work]);
        for _ in 0..MAX_WALK {
            let Some(opened) = self.opened.get(current) else {
                return (current, None);
            };
            let Some(parent) = opened.parent else {
                return (current, None);
            };
            let parent_launch = self.opened.get(parent).map(|o| o.launch);
            let continues = matches!(
                (opened.launch, parent_launch),
                (Launch::Delegation, _) | (Launch::Orchestration, Some(Launch::Dispatch))
            );
            if !continues || !visited.insert(parent) {
                return (current, Some(parent));
            }
            current = parent;
        }
        (current, None)
    }

    fn closed_by_person(&self, work: &WorkId) -> bool {
        self.closes.get(work).is_some_and(|hows| {
            hows.iter().any(|how| {
                matches!(
                    how,
                    CloseHow::Dismissed
                        | CloseHow::Reclaimed
                        | CloseHow::Restored
                        | CloseHow::StartedOver
                )
            })
        })
    }

    /// Whether a person dismissed or reclaimed `work`, as against a restore
    /// or start over closing it.
    fn dismissed(&self, work: &WorkId) -> bool {
        self.closes.get(work).is_some_and(|hows| {
            hows.iter()
                .any(|how| matches!(how, CloseHow::Dismissed | CloseHow::Reclaimed))
        })
    }

    /// The dispatch the agents of `work` work for: `work` itself, the one
    /// that opened its orchestration, or, issue #3025, that of the works its
    /// agents were brought back from, however many restarts ago.
    fn dispatch_of(&self, work: &'a WorkId) -> Option<&'a WorkId> {
        let mut seen: HashSet<&WorkId> = HashSet::from([work]);
        let mut queue: Vec<&'a WorkId> = vec![work];
        while let Some(at) = queue.pop() {
            if let Some(opened) = self.opened.get(at) {
                if opened.launch == Launch::Dispatch {
                    return Some(at);
                }
                if opened.launch == Launch::Orchestration
                    && let Some(parent) = opened.parent
                    && self
                        .opened
                        .get(parent)
                        .is_some_and(|o| o.launch == Launch::Dispatch)
                {
                    return Some(parent);
                }
            }
            for before in self.came_from.get(at).into_iter().flatten().copied() {
                if seen.insert(before) {
                    queue.push(before);
                }
            }
        }
        None
    }

    /// Whether the item made of `works` is interrupted ([`Self::interrupted`]).
    /// Issue #3025: while a team's lead carries on without its saved task
    /// ([`Self::carried_on`]), its unit stays open, so the teammates already
    /// brought back do not list it.
    fn item_interrupted(&self, works: &[&'a WorkId]) -> bool {
        let waiting = works
            .iter()
            .any(|work| self.attempts(work).any(|attempt| self.carried_on(attempt)));
        works.iter().any(|work| self.interrupted(work, waiting))
    }

    fn interrupted(&self, work: &WorkId, waiting: bool) -> bool {
        !self.closes.contains_key(work)
            && self.attempts(work).any(|attempt| {
                matches!(
                    self.attempt_state.get(attempt),
                    Some(
                        AttemptState::Ended { interrupted: true }
                            | AttemptState::Open { live: false }
                    )
                ) && !self.carried_on(attempt)
                    && !self.stand_ins.contains(attempt)
                    && !self.unconfirmed.contains(attempt)
                    && !(waiting && self.brought_back(attempt))
            })
    }

    /// PR #2646 review Q7: whether `attempt`, of a dispatched unit, carries
    /// on as the agent the daemon started it over as, whose saved
    /// task was not sent yet. Not once that agent exited by itself, nor once
    /// a restart interrupted it or its run went away (audit A5): no live
    /// agent holds the saved task then, so it is for a person to start the
    /// unit over with, and the agent's own item is not listed beside it
    /// ([`Self::stand_ins`]). An agent a person closed keeps the unit closed.
    fn carried_on(&self, attempt: &AttemptId) -> bool {
        self.task_held
            .get(attempt)
            .is_some_and(|to| !self.let_go(to))
    }

    /// PR #2646 review Q7, audit A5: `attempt` was started over on its own,
    /// and the agent it became no longer holds its saved task
    /// ([`Self::let_go`]).
    fn successor_exited(&self, attempt: &AttemptId) -> bool {
        self.auto_started_over
            .get(attempt)
            .is_some_and(|to| self.let_go(to))
    }

    /// Whether a restore or start over brought `attempt` back, and it is not
    /// offered again since ([`Self::successor_exited`]).
    fn brought_back(&self, attempt: &AttemptId) -> bool {
        self.restored.contains(attempt) && !self.successor_exited(attempt)
    }

    /// Audit A5: the started-over agent `to` exited by itself, was
    /// interrupted by a restart, or belonged to a run that went away with it
    /// open: no agent in a live run holds the saved task it was started for.
    fn let_go(&self, to: &AttemptId) -> bool {
        self.exited.contains(to)
            || matches!(
                self.attempt_state.get(to),
                Some(
                    AttemptState::Ended { interrupted: true } | AttemptState::Open { live: false }
                )
            )
    }

    /// PRD #1790 Stage 4: whether `attempt` is written under `work` only
    /// because a task delegated before a restart was carried over to it
    /// ([`crate::work_tracking::WorkTracker::task_carried_over`]): an agent
    /// a restore or start over brought back, under a work that is not its
    /// own. It is not one of that work's agents.
    fn carried_into(&self, work: &WorkId, attempt: &AttemptId) -> bool {
        self.successors.contains(attempt)
            && self.first_work.get(attempt).is_some_and(|own| *own != work)
    }

    /// Whether a live agent works on `work`, other than one a task was
    /// carried over to ([`Self::carried_into`]): a team member restored on
    /// its own is written under its team's works then, and the item stays
    /// listed while another member is still interrupted, until every one is
    /// restored, started over or dismissed.
    fn has_live_attempt(&self, work: &WorkId) -> bool {
        self.attempts(work).any(|attempt| {
            !self.carried_into(work, attempt)
                && matches!(
                    self.attempt_state.get(attempt),
                    Some(AttemptState::Open { live: true })
                )
        })
    }

    fn attempts(&self, work: &WorkId) -> impl Iterator<Item = &'a AttemptId> + '_ {
        self.attempts_of.get(work).into_iter().flatten().copied()
    }

    /// How far the item made of `ordered` (its root first) got. Its roles
    /// are ordered by where the journal first names each, across all of the
    /// item's works: an attempt's `attempt_started`, or a delegation's
    /// `opened` naming the role it was delegated to.
    fn progress(&self, ordered: &[&'a WorkId]) -> Progress {
        let mut attempts: HashSet<&AttemptId> = HashSet::new();
        let mut named: Vec<(usize, &String)> = Vec::new();
        let mut progress = Progress::default();
        for work in ordered {
            attempts.extend(self.attempts(work));
            let opened = self.opened.get(*work);
            let delegated_role = opened
                .filter(|o| o.launch == Launch::Delegation)
                .and_then(|o| o.refs.role.as_ref().map(|role| (o.at, role)));
            named.extend(
                self.roles_of
                    .get(*work)
                    .into_iter()
                    .flatten()
                    .copied()
                    .chain(delegated_role),
            );
            if opened.is_some_and(|o| o.launch == Launch::Delegation) {
                progress.delegations += 1;
                if self
                    .closes
                    .get(*work)
                    .is_some_and(|hows| hows.contains(&CloseHow::TaskDone))
                {
                    progress.delegations_done += 1;
                }
            }
        }
        named.sort_by_key(|(at, _)| *at);
        let mut roles: Vec<&String> = Vec::new();
        for (_, role) in named {
            if roles.len() == MAX_PROGRESS_ROLES {
                break;
            }
            if !roles.contains(&role) {
                roles.push(role);
            }
        }
        progress.attempts = attempts.len() as u64;
        progress.roles = roles.into_iter().cloned().collect();
        progress
    }

    /// The launch records joined to `work`'s own attempts, latest first.
    fn records_of(&self, work: &WorkId) -> Vec<&'a LaunchRecord> {
        let mut records: Vec<&LaunchRecord> = self
            .attempts(work)
            .filter_map(|attempt| self.records.get(attempt).copied())
            .filter(|record| &record.work == work)
            .collect();
        records.sort_by_key(|record| std::cmp::Reverse(record.ts_ms));
        records
    }

    /// A short name for `work`, for the launcher field.
    fn label(&self, work: &WorkId) -> String {
        let opened = self.opened.get(work);
        let refs = opened.map(|o| o.refs);
        let by_launch = match opened.map(|o| o.launch) {
            Some(Launch::ScheduleFire) => refs.and_then(|r| r.schedule.clone()),
            Some(Launch::Orchestration) => refs.and_then(|r| r.orchestration.clone()),
            _ => None,
        };
        by_launch
            .or_else(|| {
                self.records_of(work)
                    .into_iter()
                    .find_map(|record| record.name.clone())
            })
            .or_else(|| refs.and_then(|r| r.pane.clone()))
            .unwrap_or_else(|| work.to_string())
    }

    fn item(
        &self,
        root: &'a WorkId,
        works: &[&'a WorkId],
        launcher: Option<&&'a WorkId>,
        reports: Vec<ItemReport>,
        home: &Path,
        incomplete: bool,
    ) -> InterruptedItem {
        let opened = self.opened.get(root);
        // Issue #3025: a unit's agent brought back works under a work of its
        // own, and is the unit's agent still.
        let unit = self.dispatch_of(root);
        let kind = match opened.map(|o| o.launch) {
            _ if unit.is_some() => ItemKind::Unit,
            Some(Launch::Dispatch) => ItemKind::Unit,
            Some(Launch::Orchestration | Launch::Delegation) => ItemKind::Orchestration,
            Some(Launch::Pane | Launch::ScheduleFire) | None => ItemKind::Agent,
        };
        // The root first, then the rest in the order first seen.
        let ordered: Vec<&WorkId> = std::iter::once(root)
            .chain(works.iter().copied().filter(|w| *w != root))
            .collect();
        let refs_of = |w: &WorkId| self.opened.get(w).map(|o| o.refs);
        let first_ref = |pick: &dyn Fn(&Refs) -> Option<String>| {
            ordered.iter().find_map(|w| refs_of(w).and_then(pick))
        };
        let branch = first_ref(&|r| r.branch.clone())
            .or_else(|| unit.and_then(refs_of).and_then(|r| r.branch.clone()));
        let orchestration = first_ref(&|r| r.orchestration.clone());
        let root_record_name = self
            .records_of(root)
            .into_iter()
            .find_map(|record| record.name.clone());
        let root_refs = refs_of(root);
        let name = match kind {
            ItemKind::Unit if opened.is_some_and(|o| o.launch == Launch::Orchestration) => {
                orchestration.or(root_record_name)
            }
            ItemKind::Unit => root_record_name
                .or(orchestration)
                .or_else(|| root_refs.and_then(|r| r.unit_id.clone())),
            ItemKind::Orchestration => orchestration.or_else(|| {
                ordered.iter().find_map(|w| {
                    self.records_of(w)
                        .into_iter()
                        .find_map(|record| record.orchestration.clone())
                })
            }),
            ItemKind::Agent => root_record_name
                .or_else(|| root_refs.and_then(|r| r.pane.clone()))
                .or_else(|| root_refs.and_then(|r| r.schedule.clone())),
        };
        let worktree = ordered.iter().find_map(|w| {
            let workspace = self.opened.get(w)?.workspace?;
            let records: Vec<&LaunchRecord> =
                ordered.iter().flat_map(|w| self.records_of(w)).collect();
            workspace_path(
                workspace,
                records.iter().filter_map(|record| record.cwd.as_deref()),
                home,
            )
        });
        let launcher = launcher
            .copied()
            .or_else(|| self.opened.get(unit?)?.parent)
            .map(|work| self.label(work));
        let last = works
            .iter()
            .filter_map(|w| self.last_line.get(*w))
            .max()
            .and_then(|at| self.lines.lines.get(*at));
        let last_entry = LastEntry {
            kind: last.map_or("", |line| line.event.kind()).to_string(),
            ts_ms: last.map_or(0, |line| line.ts_ms),
        };
        let progress = self.progress(&ordered);
        let agents = self.agents(&ordered, incomplete);
        InterruptedItem {
            id: root.clone(),
            kind,
            name,
            branch,
            worktree,
            launcher,
            last_entry,
            reports,
            reports_omitted: 0,
            cut: false,
            progress,
            git: None,
            agents,
            agents_omitted: 0,
        }
    }

    /// PRD #1790 stage 3: the item's agents, one per distinct attempt of its
    /// works (`ordered`, root first). Each verdict comes from the journal and
    /// the launch records alone.
    ///
    /// Issue #2751: every agent, uncut. The automatic restore's plan, the
    /// stop gate's forecast and a restore all read this list, so a cut here
    /// left an interrupted agent past it out of the plan while the forecast
    /// promised it back. Only a reply is cut ([`fit_agents`]), so they are
    /// ordered for it: the interrupted agents not yet brought back first, the
    /// ones that can come back leading, each in the order they started, then
    /// the others, newest first. Which group an agent is in comes from its
    /// attempt's journal state, not its verdict, which an incomplete read or
    /// an older record can give before that state is read.
    fn agents(&self, ordered: &[&'a WorkId], incomplete: bool) -> Vec<ItemAgent> {
        let mut attempts: Vec<&'a AttemptId> = Vec::new();
        let mut seen: HashSet<&'a AttemptId> = HashSet::new();
        for work in ordered {
            for attempt in self.attempts(work) {
                if self.carried_into(work, attempt) || self.stand_ins.contains(attempt) {
                    continue;
                }
                if seen.insert(attempt) {
                    attempts.push(attempt);
                }
            }
        }
        // PRD #1790 Stage 4: a team's agents are restored like any other,
        // each in its role ([`Self::agent`]).
        let (mut agents, sessions): (Vec<ItemAgent>, Vec<Option<&str>>) = attempts
            .iter()
            .map(|attempt| self.agent(attempt, incomplete))
            .unzip();
        // Two agents resumed into one conversation would both write to it.
        let mut resumers: HashMap<&str, usize> = HashMap::new();
        for session in sessions.iter().flatten() {
            *resumers.entry(session).or_default() += 1;
        }
        for (agent, session) in agents.iter_mut().zip(&sessions) {
            if session.is_some_and(|session| resumers.get(session).is_some_and(|n| *n > 1)) {
                agent.restore = RestoreVerdict::NotRestorable {
                    reason: RestoreReason::AmbiguousRecord,
                };
            }
        }
        // Within the interrupted ones not yet back, the ones that can come
        // back lead (review, Qodo): older ones without a record must not push
        // a resumable one out of a reply.
        let key = |agent: &ItemAgent| {
            let attempt = &agent.attempt;
            let interrupted = matches!(
                self.attempt_state.get(attempt),
                Some(
                    AttemptState::Ended { interrupted: true } | AttemptState::Open { live: false }
                )
            );
            let back = self.brought_back(attempt);
            let started = self
                .first_started
                .get(attempt)
                .copied()
                .unwrap_or(usize::MAX);
            // Resume and start over rank alike: both clients ask about the
            // first agent that can come back, which stays the earliest one,
            // as before this order existed.
            let offered = match agent.restore {
                RestoreVerdict::Resume | RestoreVerdict::StartOver { .. } => 0,
                RestoreVerdict::NotRestorable { .. } | RestoreVerdict::Unknown => 1,
            };
            match (interrupted, back) {
                (true, false) => (0, offered, started),
                (true, true) => (1, 0, usize::MAX - started),
                (false, _) => (2, 0, usize::MAX - started),
            }
        };
        agents.sort_by_cached_key(key);
        agents
    }

    /// One agent of an item, and the session it would be resumed into when
    /// its verdict is [`RestoreVerdict::Resume`].
    fn agent(&self, attempt: &'a AttemptId, incomplete: bool) -> (ItemAgent, Option<&'a str>) {
        let record = self.records.get(attempt).copied();
        let session = self
            .sessions
            .get(attempt)
            .map(|report| (report.session, report.agent, report.own));
        let reported = session.map(|(_, agent, _)| agent);
        let agent_type = match record {
            Some(record) => record.restore_agent_type(reported),
            None => reported.cloned(),
        };
        let none = |reason| RestoreVerdict::NotRestorable { reason };
        let start_over = |reason| RestoreVerdict::StartOver { reason };
        let interrupted = matches!(
            self.attempt_state.get(attempt),
            Some(AttemptState::Ended { interrupted: true } | AttemptState::Open { live: false })
        );
        let mut resumed = None;
        let restore = if incomplete {
            none(RestoreReason::IncompleteRead)
        } else if record.is_some_and(|r| r.is_role() && r.tab_membership().is_none()) {
            none(RestoreReason::RoleSeatUnknown)
        } else if !interrupted {
            none(RestoreReason::NotInterrupted)
        } else if self.brought_back(attempt) {
            // Review (Qodo #5): brought back by a request that left another
            // agent of the item interrupted; not offered again.
            none(RestoreReason::Restored)
        } else if self.ambiguous.contains(attempt) {
            none(RestoreReason::AmbiguousRecord)
        } else if let Some(record) = record {
            let resume = agent_type
                .as_ref()
                .and_then(|agent| crate::agent_registry::spec(agent).resume);
            if record.cwd.is_none() {
                none(if record.cwd_moved_from.is_some() {
                    RestoreReason::FolderMoved
                } else {
                    RestoreReason::FolderUnknown
                })
            } else if matches!(agent_type, None | Some(crate::event::AgentType::None))
                && crate::auto_restore::plain_shell(record.command.as_deref())
            {
                // As the forecast reads it ([`LaunchRecord::restore_agent_type`]).
                start_over(RestoreReason::DefaultShell)
            } else if let Some(resume) = resume {
                match session {
                    None => start_over(RestoreReason::NoSessionId),
                    // Issue #2495: a line an older daemon wrote for an agent
                    // whose id it did not record as the agent's own.
                    Some((_, _, false))
                        if agent_type
                            .as_ref()
                            .is_some_and(crate::agent_registry::needs_own_session) =>
                    {
                        start_over(RestoreReason::NoSessionId)
                    }
                    Some((id, _, _)) if !resume.valid_session_id(id) => {
                        start_over(RestoreReason::SessionIdInvalid)
                    }
                    Some(_) if self.restore_failed.contains(attempt) => {
                        start_over(RestoreReason::NotResumed)
                    }
                    // Review R#2: a record a build before stage 3 wrote,
                    // without the process identity a restore checks first.
                    Some(_) if record.pid.is_none() || record.pid_start.is_none() => {
                        start_over(RestoreReason::OldProcessUnknown)
                    }
                    Some((id, _, _)) => {
                        resumed = Some(id);
                        RestoreVerdict::Resume
                    }
                }
            } else {
                start_over(RestoreReason::AgentCannotResume)
            }
        } else {
            none(RestoreReason::NoLaunchRecord)
        };
        let agent = ItemAgent {
            attempt: attempt.clone(),
            name: record.and_then(|r| r.name.clone()),
            agent_type,
            role: record
                .and_then(|r| r.role.clone())
                .or_else(|| self.role_of.get(attempt).map(|role| (*role).clone())),
            folder: record.and_then(|r| r.cwd.clone()),
            orchestration_id: record.and_then(|r| r.orchestration_id.clone()),
            restore,
            waiting: None,
        };
        (agent, resumed)
    }
}

#[cfg(test)]
#[path = "interrupted_work_tests.rs"]
mod tests;
