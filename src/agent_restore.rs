//! PRD #1790 stage 3: the daemon side of bringing an interrupted agent back —
//! [`crate::daemon_protocol::AttachRequest::RestoreInterrupted`] (with its
//! conversation) and `StartOverInterrupted` (without it, in the folder it ran
//! in).
//!
//! **Nothing the list said is trusted.** Each request reads the journal, the
//! launch records and the kept reports afresh
//! ([`crate::interrupted_work_daemon::snapshot`]), resolves the item, and
//! checks again, at act time and in a dry run alike, what
//! `docs/develop/work-journal.md` ("For the PRDs that build on it") asks of a
//! consumer:
//!
//! 1. the journal read and the launch-record read are complete
//!    ([`crate::launch_records::read_all_with_stats`]: nothing truncated,
//!    nothing skipped);
//! 2. the attempt has exactly one launch record, whose work is one of the
//!    item's works;
//! 3. the item is still interrupted (nothing of it is live, it was not
//!    dismissed, reclaimed, restored or started over) and the agent's verdict
//!    offers what was asked;
//! 4. for a restore, the conversation id the journal holds
//!    ([`crate::work_journal::latest_session_of`]) is of the agent's own
//!    syntax ([`crate::agent_registry::ResumeSpec::valid_session_id`]); it
//!    reaches the agent only as its own argument, through the launch shim
//!    ([`crate::telemetry::shim`]), never in the command string, which runs
//!    exactly as it was recorded;
//! 5. the folder is the recorded one, absolute, on disk, opened without
//!    following a final symlink, and, by owner and mode bits, one only this
//!    account can change, as is every directory on its path
//!    ([`crate::orchestrator_context::resolve_trusted_dir_path`],
//!    [`crate::orchestrator_context::project_root_refusal`]); the agent starts
//!    through that held descriptor ([`AgentPtyRegistry::spawn_agent_in`]);
//! 6. the old process is gone, on evidence: the kernel says no process holds
//!    the record's pid, or the one holding it started at another time
//!    ([`crate::launch_records::process_gone`]); and no process is left in
//!    the old agent's session ([`old_session_left`], Linux and macOS). A
//!    record without the pid fields (written by a build before stage 3) is
//!    listed as Start over (`old-process-unknown`, review R#2); it, a
//!    process the OS would not let the deck look at, or a session it could
//!    not list, refuses a restore but not a start over. A process that has
//!    exited and only waits to be reaped counts as gone, here and in every
//!    later check alike (audit F4b). The same holds, strictly, for every
//!    agent an earlier failed restore of the attempt started
//!    (`restore_failed`'s `to`, audit F4): a restore or start over is
//!    refused while any process of it may be left;
//! 7. no other agent the deck runs is in the same conversation, nor being
//!    restored into it (`session-in-use`, [`Sessions::in_use`],
//!    [`InFlight`], [`claim`]): an agent a restore confirmed counts as in
//!    its conversation from the durable successor link alone (audit B1),
//!    and, once it ended or its daemon is gone, until its launch is proven
//!    gone ([`launch_gone`]: a child it left in its session counts), and
//!    an agent a failed restore could not be proven to stop fences the
//!    conversations it may be writing to, from every item, until it is
//!    proven gone ([`Sessions::fenced`], audit B2); and no newer live work
//!    runs in the agent's folder, by whatever path it was started there
//!    (`directory-in-use`, review R#3, audit S1);
//! 8. for a start over of a dispatched unit, the saved task is read through
//!    the held folder without following a symlink, a regular owner-only file
//!    of bounded size ([`crate::dispatch_task::read_saved_in`]), and for a
//!    team's lead its orchestration's configuration in that folder is there
//!    and approved ([`approved_team`]);
//! 9. the request came from the person: one carrying a pane claim
//!    ([`CallerClaim`](crate::daemon_protocol::CallerClaim)) is refused, as reclaim's is,
//!    and so is one whose sending process runs in one of the daemon's panes
//!    or cannot be placed ([`crate::request_origin`], decision 2026-12-03),
//!    so an agent cannot pass for the person by removing its pane's
//!    variables (not an authentication boundary against a deliberate
//!    same-uid adversary);
//! 10. Git and GitHub, with the list's bounded probes
//!     ([`crate::interrupted_work_daemon::item_git_facts`], review R#3),
//!     read for a start that acts in [`start`], with its claims held, for
//!     the item as the fresh read found it (audit S5): a worktree that is
//!     gone refuses either action (`folder-missing`); an open pull request on
//!     the item's branch refuses a start over (`pr-open`), which would repeat
//!     the task beside it, and only adds a note to a restore's question,
//!     since the resumed agent may be the one maintaining it;
//! 11. for a start over, a recorded command the deck can read does not
//!     reopen an earlier conversation
//!     ([`crate::agent_registry::FreshSpec::command_reopens`],
//!     `command-reopens`, audit F3): an early refusal only; the launch
//!     shim's check at the real arguments is the guarantee (below).
//!
//! **The request is bounded before anything is read** (audit F5): more
//! agents than an item lists ([`MAX_ITEM_AGENTS`]), an agent named twice, or
//! an id longer than [`MAX_SELECTOR_BYTES`] / [`MAX_ITEM_ID_BYTES`] refuses
//! the whole request (`bad-selection`), and at most [`MAX_PENDING_RESTORES`]
//! requests are prepared or running at once (`too-many-pending`).
//!
//! **One restore at a time, one writer per conversation** (audit F1, F2,
//! round 5). A restore or start over that acts holds the state directory's
//! one restore lock ([`claim::restore_lock`]) from just after its first read
//! to its answer; another one meanwhile, from this daemon or another on the
//! state directory, is refused whole (`restore-busy`). A dry run takes no
//! lock. Before an agent is started, its attempt and the conversation a
//! restore resumes into are claimed too, in this daemon ([`InFlight`]) and
//! across every daemon sharing the state directory ([`claim`]: a `flock`ed
//! file per attempt and per conversation in an owner-only directory of it).
//! With them held, every check above runs again from a fresh read
//! ([`revalidate`]), fences included. A started agent's claims are released
//! once its successor link, `attempt_restored` with the conversation it was
//! confirmed in, has been written and waited for (audit B1), or once it was
//! stopped after a failure. A link that cannot be written stops the agent
//! (`not-recorded`). Before the agent is started, a durable fence marker as
//! wide as that start could need is written ([`fenced_spawn`]; none written:
//! nothing started), narrowed once the agent's leader and its failure are
//! known, and lifted once the start is proven to have left no agent behind.
//! Every fence is written with the lock held, so no restore that acts is
//! between its checks and its spawn when one appears. A request after it
//! finds the item closed, the new agent in the conversation, or the fence.
//!
//! **Restore.** The restart note is admitted to the inbox first
//! (`note-refused`, review R#4). The agent is started as a dashboard pane of
//! its own (a fresh pane work, `launch: pane`), with the recorded command,
//! `SHELL` override, agent type and name, a one-shot resume request in its
//! environment ([`crate::telemetry::shim::RESUME_ENV_KEYS`]: a fresh token
//! bound to the confirmation's lifetime,
//! [`crate::telemetry::shim::mint_token`]) and the installed shim directory
//! first on that one spawn's `PATH` ([`restore_path`]). It is confirmed only
//! when its first attested hook session
//! ([`AgentPtyRegistry::watch_restore_session`]) is the requested one, or, for
//! an agent that reports nothing before its first prompt (Codex), when it
//! writes the requested conversation into its own store after the shim
//! applied the resume ([`crate::agent_registry::StoreWitness`], #2492), within
//! [`CONFIRM_TIMEOUT`]. A different session, a refused acknowledgement from
//! the shim, the agent exiting, or no confirmation in time stops the new
//! agent before anything is posted to it ([`stop_proven`]), writes
//! `restore_failed` for the attempt (so the list offers Start over from then
//! on) and answers `not-resumed`, or `not-stopped` when the stop could not be
//! confirmed. An agent that asks a question before its session starts, such as
//! whether to trust its folder, is kept running instead (issue #3029, "An
//! agent that waits for an answer" below). A confirmed restore posts the restart note
//! as the agent's first inbox message (reason `restart note`), then writes
//! `attempt_restored{how: resumed}`. Once every agent the request selected
//! was handled, `closed how=restored` is written on the item's works when a
//! fresh read finds every interrupted agent of the item brought back
//! ([`settle_item`]); while one is still interrupted (refused, or not
//! selected), the item stays listed and the agents brought back read as
//! such (`restored`), not offered again. A note that
//! cannot be posted after all stops the agent again and leaves the item
//! listed as it was (`note-not-delivered`).
//!
//! **Start over.** The recorded command, in the verified folder. For an
//! agent with a [`crate::agent_registry::FreshSpec`] (Claude Code, Codex,
//! OpenCode, Pi), the spawn carries a one-shot fresh-start request
//! ([`crate::telemetry::shim::FRESH_ENV_KEYS`]) and the shim directory first
//! on its `PATH`: the shim checks the arguments the program it stands in
//! front of is started with (the first program of the agent's name on
//! `PATH` after the shim, which may be a script of the user's) and refuses
//! ones that select an existing conversation, and starts Claude Code under a
//! new conversation id the deck chose. A refusal answers
//! `command-reopens`; a shim not reached, a Claude Code whose first
//! attested conversation is not the new one, or an OpenCode or Pi
//! whose first attested conversation is the old one, answers `not-fresh`;
//! either stops the agent before anything is posted to it
//! ([`confirm_fresh`], audit B3). Antigravity and a plain shell carry no request and are not
//! checked. A dispatched unit's saved task is posted as its first inbox
//! message (reason `saved task`; for a team's lead, the line naming the file
//! that holds its role, its team and the task, [`LeadBrief`]), and no restart
//! note: the agent is new and
//! has no conversation to be told about; one that cannot be posted stops the
//! agent again and leaves the item listed (`task-not-delivered`). Then
//! `attempt_restored{how: started_over}` and, on the same terms as a
//! restore's close ([`settle_item`]), `closed how=started_over`.
//!
//! **An agent that waits for an answer** (issue #3029). Once a started agent
//! is seen at its own startup question, the request answers that it is
//! waiting ([`Started::Waiting`]) and gives up the restore lock, while the
//! confirmation goes on in the background with the attempt's and the
//! conversation's claims and the fence still held. [`Clock`] does not count
//! the time at the question against [`CONFIRM_TIMEOUT`]. Before anything is
//! recorded for the agent, confirmed or stopped, the restore lock is taken
//! again; a daemon that is stopping, or a lock that cannot be taken, does not
//! keep a failure from being recorded. A question declined, an agent that exits and a pane that is closed
//! end as a failed start does; a daemon that dies meanwhile leaves the fence
//! for the next one to settle.
//!
//! **Stopping an agent it started** ([`stop_proven`], audit F4, F4a,
//! round-4 F5) kills every process in the POSIX session its leader leads (a
//! child that moved to another process group, or ignores `SIGTERM`), the
//! leader stopped first and killed last, while that leader, named by the
//! pid and start time read as it was spawned, shows the session is still
//! the launch's ([`sweep_session`]: identity-checked, through a pidfd on
//! Linux); then retires the agent's signals and closes it as `StopAgent`
//! would, without a signal (round 5, N1). It answers stopped only once no
//! process in that session can run.
//!
//! **What this does not guard against.** Another process can change the
//! folder between the last check and the spawn, as for reclaim, and GitHub
//! can change after its last read. The session scans see processes still in
//! a session; one that left it (`setsid`) is not found. Outside Linux's
//! pidfds a pid reissued between the sweep's identity check and its signal
//! is not ruled out ([`crate::platform::proc::ProcessHandle`]). A launch in
//! which no program of the agent's name is started through `PATH` (the
//! agent called by an absolute path, `PATH` replaced) gets no
//! acknowledgement, so it is not confirmed (`not-resumed`, `not-fresh`). A
//! Claude Code start over is confirmed by the first conversation the launch
//! reports; for Codex, OpenCode and Pi the check is of the arguments
//! the shim sees, and, for the last three when the old conversation is
//! known, of the first conversation the launch reports within
//! [`CONFIRM_TIMEOUT`] ([`confirm_fresh`]), so a script of the user's named
//! after Codex, or after one of the others when the old conversation is not
//! known or no report comes in time, that selects a conversation itself is
//! not checked (round-4 F3/B1). For every
//! agent, a program the user's command or script starts after the first one
//! (a second Claude Code in a conversation it chose, say) is not checked: the
//! deck verifies the first conversation the launch reports (round 5, B3). An
//! agent started some other way than a restore or start over takes no
//! restore lock and reads no fence. A Codex restore confirmed from its
//! rollout file (#2492) is not told apart from another Codex, one the deck
//! did not start, resuming the same conversation while the restore waits.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

use crate::agent_pty::AgentPtyRegistry;
#[cfg(unix)]
use crate::agent_pty::SignalAuthority;
use crate::agent_pty::{DOT_AGENT_DECK_PANE_ID, SpawnOptions};
use crate::event::{AgentType, BroadcastMsg};
use crate::interrupted_work::{
    CloseSets, GitFacts, InterruptedItem, ItemKind, MAX_ITEM_AGENTS, PrFact, Resolved, RestoreMode,
    RestoreOutcome, RestoreReason, RestoreRefusal, RestoreRefused, RestoreVerdict, RestoredAgent,
    StartOverOutcome, WaitingAgent, resolve, still_interrupted,
};
use crate::launch_records::{ENDING_FOR, LaunchRecord, ProcessNotGone};
use crate::work_journal::{
    AttemptId, CloseHow, Event, RestoreFailure, RestoredHow, ShimOutcome, WorkId, WorkJournal,
};

/// How long a restore waits for the restored agent to confirm its
/// conversation.
pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(30);

/// How often the confirmation looks, and the e2e test barrier with it.
const CONFIRM_POLL: Duration = Duration::from_millis(50);

/// How long [`stop_proven`] keeps killing what is left in a stopped agent's
/// session before it answers that it could not confirm the stop.
const STOP_PROOF_BOUND: Duration = Duration::from_secs(5);

/// How long past the confirmation's bound a restore's resume token stays
/// usable: room for the agent's launch script to reach the shim.
const TOKEN_SLACK_SECS: u64 = 60;

/// The inbox reason the restart note is posted under.
pub const RESTART_NOTE_REASON: &str = "restart note";

/// The inbox reason a start-over's saved task is posted under.
pub const SAVED_TASK_REASON: &str = "saved task";

/// Audit F5: the longest attempt id a request may name. The deck's own are
/// a run id, `/` and an agent number, far shorter.
pub const MAX_SELECTOR_BYTES: usize = 128;

/// Audit F5: the longest item id or name a request may give, as a
/// dismissal's selector is bounded.
pub const MAX_ITEM_ID_BYTES: usize = 512;

/// The bound on a restore's confirmation: [`CONFIRM_TIMEOUT`], or in an e2e
/// build the seconds `DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS` names.
fn confirm_timeout() -> Duration {
    #[cfg(feature = "e2e")]
    if let Some(secs) = std::env::var("DOT_AGENT_DECK_TEST_RESTORE_CONFIRM_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        return Duration::from_secs(secs);
    }
    CONFIRM_TIMEOUT
}

/// Whether the first message's post fails on purpose: in an e2e build only,
/// the restart note's when `DOT_AGENT_DECK_TEST_RESTORE_REFUSE_NOTE` is `1`
/// and a start over's saved task's when
/// `DOT_AGENT_DECK_TEST_RESTORE_REFUSE_TASK` is `1`, so lane 1 can reach the
/// path a full inbox takes after the agent started (review R#4, Qodo #2).
fn seed_post_refused_for_test(reason: &str) -> bool {
    #[cfg(feature = "e2e")]
    {
        let var = match reason {
            RESTART_NOTE_REASON => "DOT_AGENT_DECK_TEST_RESTORE_REFUSE_NOTE",
            SAVED_TASK_REASON => "DOT_AGENT_DECK_TEST_RESTORE_REFUSE_TASK",
            _ => return false,
        };
        if std::env::var(var).as_deref() == Ok("1") {
            return true;
        }
    }
    let _ = reason;
    false
}

/// In an e2e build only: a start over that acts waits here, after its
/// request was read and checked and before it takes the restore lock or
/// anything of [`start`], while the file `DOT_AGENT_DECK_TEST_RESTORE_BARRIER`
/// names exists (at most two minutes), having first created that path with
/// the extension `reached`. Lane 1's `journal/restore/020` restores the agent
/// meanwhile, to show a request prepared before another acted reads
/// everything again (audit F1). With `DOT_AGENT_DECK_TEST_RESTORE_LOCK_BARRIER`
/// instead, a restore or start over that acts waits the same way just after
/// it took the restore lock (round 5, `journal/restore/033`).
#[cfg(feature = "e2e")]
async fn test_barrier(var: &str) {
    let Some(path) = std::env::var_os(var) else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    let _ = std::fs::write(path.with_extension("reached"), b"");
    let deadline = Instant::now() + Duration::from_secs(120);
    while path.exists() && Instant::now() < deadline {
        tokio::time::sleep(CONFIRM_POLL).await;
    }
}

/// The most restores and start-overs running at once (audit S3), and the
/// most requests prepared at once (audit F5).
pub const MAX_PENDING_RESTORES: usize = 16;

/// Audit F5: the requests being prepared or run. A request takes a permit
/// before its first read and holds it to its answer; with none left it is
/// refused `too-many-pending` before anything is read.
static REQUESTS: LazyLock<tokio::sync::Semaphore> =
    LazyLock::new(|| tokio::sync::Semaphore::new(MAX_PENDING_RESTORES));

/// What the running restores and start-overs hold: each one's attempt, and
/// for a restore the conversation it resumes into.
#[derive(Default)]
struct Held {
    attempts: HashSet<AttemptId>,
    sessions: HashSet<String>,
    /// Issue #3029: of `attempts`, the ones whose new agent waits at a
    /// question of its own, with that agent. They stay held, for as long as
    /// nobody answers, and do not count to [`MAX_PENDING_RESTORES`].
    waiting: HashMap<AttemptId, Waiting>,
}

/// Issue #3029: an agent started for an attempt that waits at a question of
/// its own, and the attempt it runs as.
#[derive(Clone)]
struct Waiting {
    agent: WaitingAgent,
    to: Option<AttemptId>,
}

/// Issue #3029: the agent that waits at a question of its own for each
/// attempt this daemon started one for.
pub(crate) fn waiting_agents() -> HashMap<AttemptId, WaitingAgent> {
    let held = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
    held.waiting
        .iter()
        .map(|(attempt, waiting)| (attempt.clone(), waiting.agent.clone()))
        .collect()
}

/// Issue #3029: each waiting agent's own attempt, and the one it was started
/// for: the pairs an `attempt_restored` will name once it is confirmed.
fn waiting_successors() -> Vec<(AttemptId, AttemptId)> {
    let held = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
    held.waiting
        .iter()
        .filter_map(|(from, waiting)| Some((waiting.to.clone()?, from.clone())))
        .collect()
}

static IN_FLIGHT: LazyLock<Mutex<Held>> = LazyLock::new(|| Mutex::new(Held::default()));

/// One attempt, and the conversation a restore of it resumes into, held
/// against a second restore or start-over in this daemon until dropped: of
/// the same attempt (`already-restoring`), or of any attempt into the same
/// conversation (`session-in-use`, audit "later slices" 3); and at most
/// [`MAX_PENDING_RESTORES`] at once (`too-many-pending`). [`claim`] holds
/// the same against another daemon on the state directory. A dry run takes
/// these too, so it answers `already-restoring` while one acts; what keeps
/// two restores that act from interleaving is [`claim::restore_lock`].
struct InFlight {
    attempt: AttemptId,
    session: Option<String>,
}

impl InFlight {
    fn take(attempt: &AttemptId, session: Option<&str>) -> Result<Self, RestoreRefusal> {
        let mut held = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        if held.attempts.contains(attempt) {
            return Err(RestoreRefusal::AlreadyRestoring);
        }
        if let Some(session) = session
            && held.sessions.contains(session)
        {
            return Err(RestoreRefusal::SessionInUse);
        }
        if held.attempts.len() - held.waiting.len() >= MAX_PENDING_RESTORES {
            return Err(RestoreRefusal::TooManyPending);
        }
        held.attempts.insert(attempt.clone());
        if let Some(session) = session {
            held.sessions.insert(session.to_string());
        }
        Ok(InFlight {
            attempt: attempt.clone(),
            session: session.map(str::to_string),
        })
    }

    /// Issue #3029: the agent started for it waits at a question of its own.
    fn wait(&self, waiting: Waiting) {
        let mut held = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        held.waiting.insert(self.attempt.clone(), waiting);
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut held = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        held.attempts.remove(&self.attempt);
        held.waiting.remove(&self.attempt);
        if let Some(session) = &self.session {
            held.sessions.remove(session);
        }
    }
}

/// Audit F2: the claims of one restore or start over across every daemon
/// that shares the state directory. An owner-only directory in it,
/// [`CLAIMS_DIR`], holds one file per claimed attempt and one per claimed
/// conversation; a claim is an exclusive `flock` on that file, taken without
/// waiting, so a second daemon's claim of either is refused. The lock goes
/// with the descriptor, so a daemon that dies releases what it held.
///
/// Round 5 (R1, R2): the same directory holds the state directory's one
/// [`RESTORE_LOCK`], which every restore and start over that acts holds from
/// before its claims to its answer ([`restore_lock`]), and the durable
/// [`Marker`]s of the agents restores and start overs start (round 6:
/// placed before each spawn, [`super::fenced_spawn`]).
pub(crate) mod claim {
    use std::io::{Read as _, Write as _};
    use std::path::Path;

    use serde::{Deserialize, Serialize};

    use crate::event::AgentType;
    use crate::interrupted_work::RestoreRefusal;
    use crate::platform::trusted_dir::TrustedDir;
    use crate::work_journal::AttemptId;

    /// The claims directory, under the state directory.
    pub(crate) const CLAIMS_DIR: &str = "restore-claims";

    /// Round 5: the file the state directory's one restore lock locks. It
    /// is never removed, so every daemon locks the same file.
    pub(crate) const RESTORE_LOCK: &str = "restore.lock";

    /// Round 5: what a fence marker's name starts and ends with.
    const MARKER_PREFIX: &str = "fence-";
    const MARKER_SUFFIX: &str = ".json";

    /// The most a marker file is read; a longer one fences like one that
    /// cannot be read.
    const MARKER_MAX_BYTES: u64 = 64 * 1024;

    /// One claimed name. Dropping it removes the name while the lock is
    /// still held, then closes the file, which releases the lock: a claimer
    /// that opened the old file before the removal finds, once it holds the
    /// lock, that the name no longer names it, and is refused.
    struct One {
        dir: TrustedDir,
        name: String,
        _file: std::fs::File,
    }

    impl Drop for One {
        fn drop(&mut self) {
            let _ = self.dir.remove_file(&self.name);
        }
    }

    /// An attempt's claim, and its conversation's for a restore, held until
    /// dropped.
    pub(crate) struct Claims {
        _held: Vec<One>,
    }

    fn hex(text: &str) -> String {
        text.bytes().map(|b| format!("{b:02x}")).collect()
    }

    /// The file an attempt's claim locks.
    pub(crate) fn attempt_name(attempt: &AttemptId) -> String {
        format!("attempt-{}.lock", hex(attempt.as_str()))
    }

    /// The file a conversation's claim locks.
    pub(crate) fn session_name(session: &str) -> String {
        format!("session-{}.lock", hex(session))
    }

    /// The claims directory under `state_dir`, created owner-only when
    /// `create`.
    fn claims_dir(state_dir: &Path, create: bool) -> std::io::Result<TrustedDir> {
        TrustedDir::anchor(state_dir).and_then(|anchor| anchor.child(CLAIMS_DIR, create))
    }

    /// Lock `name` in `dir` without waiting: `Ok(None)` when another
    /// descriptor holds it, or the name was removed or replaced after it was
    /// opened (a claim being released then).
    fn lock(dir: &TrustedDir, name: &str) -> std::io::Result<Option<One>> {
        let file = match dir.create_new_owner_only(name) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                match dir.open_regular(name) {
                    Ok(file) => file,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(e) => return Err(e),
                }
            }
            Err(e) => return Err(e),
        };
        if !crate::platform::lock::try_lock_file(&file)? {
            return Ok(None);
        }
        let opened = crate::platform::trusted_dir::identity_of(&file)?;
        match dir.identity(name) {
            Ok(named) if named == opened => {}
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
        Ok(Some(One {
            dir: dir.try_clone()?,
            name: name.to_string(),
            _file: file,
        }))
    }

    /// Claim `attempt`, then `session` when given, in the state directory
    /// `state_dir`. Refused `already-restoring` or `session-in-use` when
    /// another daemon holds either; `spawn-failed` when the directory cannot
    /// be opened or a lock cannot be taken for another reason.
    pub(crate) fn take(
        state_dir: &Path,
        attempt: &AttemptId,
        session: Option<&str>,
    ) -> Result<Claims, RestoreRefusal> {
        let failed = |error: std::io::Error| {
            tracing::warn!(%error, "restore: could not take a claim in the state directory");
            RestoreRefusal::SpawnFailed
        };
        let dir = claims_dir(state_dir, true).map_err(failed)?;
        let mut held = Vec::new();
        match lock(&dir, &attempt_name(attempt)).map_err(failed)? {
            Some(one) => held.push(one),
            None => return Err(RestoreRefusal::AlreadyRestoring),
        }
        if let Some(session) = session {
            match lock(&dir, &session_name(session)).map_err(failed)? {
                Some(one) => held.push(one),
                None => return Err(RestoreRefusal::SessionInUse),
            }
        }
        Ok(Claims { _held: held })
    }

    /// Round 5 (R1, R2): the state directory's one restore lock, held while
    /// a restore or start over acts. The file stays when it is dropped; only
    /// the lock goes, with the descriptor (and with a daemon that dies).
    pub(crate) struct RestoreLock {
        _file: std::fs::File,
    }

    /// Take the state directory's restore lock without waiting. Refused
    /// `restore-busy` while any descriptor holds it, in this daemon or in
    /// another one on the state directory (an `flock` belongs to the open
    /// file, not the process); `spawn-failed` when the directory or the file
    /// cannot be opened or locked for another reason.
    pub(crate) fn restore_lock(state_dir: &Path) -> Result<RestoreLock, RestoreRefusal> {
        let failed = |error: std::io::Error| {
            tracing::warn!(%error, "restore: could not take the restore lock");
            RestoreRefusal::SpawnFailed
        };
        let dir = claims_dir(state_dir, true).map_err(failed)?;
        let file = match dir.create_new_owner_only(RESTORE_LOCK) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                dir.open_regular(RESTORE_LOCK).map_err(failed)?
            }
            Err(e) => return Err(failed(e)),
        };
        if !crate::platform::lock::try_lock_file(&file).map_err(failed)? {
            return Err(RestoreRefusal::RestoreBusy);
        }
        Ok(RestoreLock { _file: file })
    }

    /// Round 5 (R1, R2), round 6 (B1): a durable fence on what an agent a
    /// restore or start over starts may be writing to. It is placed before
    /// the spawn, as wide as that start could need ([`super::start`]), and
    /// only narrowed after; it is lifted once the start is proven to have
    /// left no agent behind, and otherwise stays until the agent it names is
    /// proven gone. Every restore's checks read every marker
    /// ([`Markers::read`]).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub(crate) struct Marker {
        /// The attempt whose restore or start over started the agent.
        pub(crate) from: AttemptId,
        /// The agent's own attempt, when the journal gave it one.
        #[serde(default)]
        pub(crate) to: Option<AttemptId>,
        /// Round 6: the pane the agent was to be started in, for the log
        /// only: a pane id is no launch's identity (round 7).
        #[serde(default)]
        pub(crate) pane: Option<String>,
        /// Round 7: the launch nonce drawn before the spawn, which the
        /// agent's launch record carries
        /// ([`crate::launch_records::LaunchRecord::launch_nonce`]).
        #[serde(default)]
        pub(crate) launch_nonce: Option<String>,
        /// The agent's session leader, named by pid and start time as it was
        /// spawned, when those were read.
        #[serde(default)]
        pub(crate) pid: Option<u32>,
        #[serde(default)]
        pub(crate) pid_start: Option<u64>,
        /// PRD #2828: on Windows the job that holds the agent, when its spawn
        /// failed and left no launch record to find it by.
        #[cfg(windows)]
        #[serde(default)]
        pub(crate) job: Option<String>,
        /// PRD #2828: the start of the computer the agent was started in
        /// ([`crate::launch_records::LaunchRecord::boot`]): nothing of it is
        /// left after another one, whatever else is not known of it.
        #[cfg(windows)]
        #[serde(default)]
        pub(crate) boot: Option<String>,
        /// The conversations it may be writing to.
        #[serde(default)]
        pub(crate) sessions: Vec<String>,
        /// Whether the one it is in is not known: then every conversation of
        /// agents of `kind` is fenced (`kind` not known: of every kind).
        #[serde(default)]
        pub(crate) unknown: bool,
        #[serde(default)]
        pub(crate) kind: Option<AgentType>,
    }

    impl Marker {
        /// Whether this marker fences `session`, a conversation of an agent
        /// of `kind`, the way a journal fence does
        /// ([`super::Sessions::fenced`]).
        fn covers(&self, session: &str, kind: Option<&AgentType>) -> bool {
            let same_kind = match (&self.kind, kind) {
                (Some(theirs), Some(ours)) => theirs == ours,
                _ => true,
            };
            self.sessions.iter().any(|fenced| fenced == session) || (self.unknown && same_kind)
        }
    }

    /// Round 6: a marker this daemon placed, by its file's name.
    #[derive(Debug)]
    pub(crate) struct Placed {
        name: String,
    }

    /// Write `marker` durably as the file `name` of `dir`, replacing what
    /// it held: written to a temporary name, synced, renamed over it, and
    /// the directory synced. A write that fails leaves `name` as it was.
    fn write_as(dir: &TrustedDir, name: &str, marker: &Marker) -> std::io::Result<()> {
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).map_err(std::io::Error::other)?;
        let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
        let tmp = format!("{MARKER_PREFIX}{id}.tmp");
        let body = serde_json::to_vec(marker).map_err(std::io::Error::other)?;
        let written = (|| {
            let mut file = dir.create_new_owner_only(&tmp)?;
            file.write_all(&body)?;
            file.sync_all()?;
            dir.rename(&tmp, name)?;
            dir.sync()
        })();
        if written.is_err() {
            let _ = dir.remove_file(&tmp);
        }
        written
    }

    /// Place `marker` in the claims directory of `state_dir` under a name
    /// of its own, durably.
    pub(crate) fn place_marker(state_dir: &Path, marker: &Marker) -> std::io::Result<Placed> {
        let dir = claims_dir(state_dir, true)?;
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).map_err(std::io::Error::other)?;
        let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
        let name = format!("{MARKER_PREFIX}{id}{MARKER_SUFFIX}");
        write_as(&dir, &name, marker)?;
        Ok(Placed { name })
    }

    impl Placed {
        /// Replace the placed marker with `marker`, durably. The caller
        /// passes a marker that fences no less than the one placed: one
        /// that also names the agent's leader, or the conversations it
        /// turned out to be in. A replacement that fails keeps the one
        /// placed.
        pub(crate) fn narrow(&self, state_dir: &Path, marker: &Marker) -> std::io::Result<()> {
            write_as(&claims_dir(state_dir, false)?, &self.name, marker)
        }

        /// Remove the placed marker, durably.
        pub(crate) fn lift(self, state_dir: &Path) -> std::io::Result<()> {
            let dir = claims_dir(state_dir, false)?;
            dir.remove_file(&self.name)?;
            dir.sync()
        }
    }

    /// One marker as read: what it says, or that it could not be read.
    #[derive(Debug)]
    enum Read {
        Marker(String, Box<Marker>),
        /// A marker that cannot be read, or a claims directory that cannot
        /// be listed: it fences every conversation (it fails closed).
        Unreadable,
    }

    /// Log the marker `name` refusing a restore: what it waits for.
    fn waiting_on(name: &str, marker: &Marker) {
        tracing::info!(
            file = %format!("{CLAIMS_DIR}/{name}"),
            from = %marker.from,
            pane = ?marker.pane,
            pid = ?marker.pid,
            "restore: refused while an agent a restore or start over started may still run; \
             the fence lifts once it is gone"
        );
    }

    /// Round 5: every fence marker of a state directory, as one read found
    /// them.
    #[derive(Debug, Default)]
    pub(crate) struct Markers {
        read: Vec<Read>,
    }

    impl Markers {
        /// Read every marker of `state_dir`. No claims directory: none. A
        /// directory that cannot be opened or listed, or a marker that
        /// cannot be opened, read or parsed, reads as one that fences every
        /// conversation, and is logged.
        pub(crate) fn read(state_dir: &Path) -> Self {
            let unreadable = |what: &str, error: &dyn std::fmt::Display| {
                tracing::warn!(%error, what, "restore: a fence marker could not be read; every restore is refused until it can");
                Markers {
                    read: vec![Read::Unreadable],
                }
            };
            let dir = match claims_dir(state_dir, false) {
                Ok(dir) => dir,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Markers::default(),
                Err(e) => return unreadable("the claims directory", &e),
            };
            let mut stream = match dir.stream() {
                Ok(stream) => stream,
                Err(e) => return unreadable("the claims directory", &e),
            };
            let mut out = Markers::default();
            while let Some(name) = stream.next_name() {
                let name = match name {
                    Ok(name) => name,
                    Err(e) => return unreadable("the claims directory", &e),
                };
                let Some(name) = name.to_str() else { continue };
                if !(name.starts_with(MARKER_PREFIX) && name.ends_with(MARKER_SUFFIX)) {
                    continue;
                }
                let parsed = dir.open_regular(name).and_then(|file| {
                    let mut body = Vec::new();
                    file.take(MARKER_MAX_BYTES + 1).read_to_end(&mut body)?;
                    if body.len() as u64 > MARKER_MAX_BYTES {
                        return Err(std::io::Error::other("too long"));
                    }
                    serde_json::from_slice::<Marker>(&body).map_err(std::io::Error::other)
                });
                match parsed {
                    Ok(marker) => out
                        .read
                        .push(Read::Marker(name.to_string(), Box::new(marker))),
                    // Lifted between the listing and the open.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        tracing::warn!(%e, name, "restore: a fence marker could not be read; every restore is refused until it can");
                        out.read.push(Read::Unreadable);
                    }
                }
            }
            out
        }

        /// Whether a marker could not be read (or the directory listed):
        /// every restore and start over is refused while one cannot.
        pub(crate) fn unreadable(&self) -> bool {
            self.read
                .iter()
                .any(|read| matches!(read, Read::Unreadable))
        }

        /// Whether a marker fences `session`, a conversation of an agent of
        /// `kind`, and the agent it names is not proven gone (`gone`).
        pub(crate) fn fenced(
            &self,
            session: &str,
            kind: Option<&AgentType>,
            gone: &dyn Fn(&Marker) -> bool,
        ) -> bool {
            self.read.iter().any(|read| match read {
                Read::Unreadable => true,
                Read::Marker(name, marker) => {
                    let fences = marker.covers(session, kind) && !gone(marker);
                    if fences {
                        waiting_on(name, marker);
                    }
                    fences
                }
            })
        }

        /// Whether a marker names an agent a failed start of `from` started
        /// that is not proven gone (`gone`): what the journal's
        /// `restore_failed` `to` says when it could be written (audit F4).
        /// An unreadable marker counts.
        pub(crate) fn left_by(&self, from: &AttemptId, gone: &dyn Fn(&Marker) -> bool) -> bool {
            self.read.iter().any(|read| match read {
                Read::Unreadable => true,
                Read::Marker(name, marker) => {
                    let left = marker.from == *from && !gone(marker);
                    if left {
                        waiting_on(name, marker);
                    }
                    left
                }
            })
        }

        /// Remove, from `state_dir`, every marker this read found whose
        /// agent is proven gone (`gone`). Answers how many were removed.
        pub(crate) fn lift_gone(&self, state_dir: &Path, gone: &dyn Fn(&Marker) -> bool) -> usize {
            let Ok(dir) = claims_dir(state_dir, false) else {
                return 0;
            };
            let mut lifted = 0;
            for read in &self.read {
                if let Read::Marker(name, marker) = read
                    && gone(marker)
                    && dir.remove_file(name).is_ok()
                {
                    lifted += 1;
                }
            }
            if lifted > 0 {
                let _ = dir.sync();
            }
            lifted
        }
    }
}

/// What was asked of an agent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Want {
    Resume,
    StartOver,
}

/// One agent the checks passed, ready to start.
struct Target {
    attempt: AttemptId,
    record: LaunchRecord,
    /// The agent the record runs, as the checks read it.
    agent_type: Option<AgentType>,
    /// The conversation to resume into (a restore).
    session: Option<String>,
    /// The conversation the old agent was last in, for a start over to be
    /// told apart from (audit F3); `None` when the deck holds none.
    old_session: Option<String>,
    /// The program the shim resumes (a restore).
    program: Option<&'static str>,
    /// A dispatched unit's start over: its saved task is read from the held
    /// folder and posted first ([`start`]).
    wants_task: bool,
    /// Issue #3025: the dispatch [`Self::wants_task`]'s task is filed under.
    unit: Option<WorkId>,
    /// Issue #2863: a start over of a team's worker that owes no task and
    /// whose command gives it none
    /// ([`crate::team_restore::start_over_repeats_no_task`]), as this
    /// request's read found it: it has no task to do again beside an open
    /// pull request.
    between_tasks: bool,
}

/// What the journal checks found for a request.
struct Prepared {
    journal: WorkJournal,
    /// The item, as this request's own read found it.
    item: InterruptedItem,
    /// The item's works, root first, which a success closes.
    works: Vec<WorkId>,
    targets: Vec<Result<Target, RestoreRefused>>,
}

/// What a request's read says of every attempt's conversation: each
/// attempt's latest session, which attempts ended, and what restores before
/// it left behind.
struct Sessions<'a> {
    latest: HashMap<&'a AttemptId, crate::work_journal::SessionReport<'a>>,
    ended: HashSet<&'a AttemptId>,
    /// Audit F4: for each attempt, the agents its failed restores started,
    /// and (PR #2646 review Q7) the one the daemon started it over as.
    successors: HashMap<&'a AttemptId, Vec<&'a AttemptId>>,
    /// Audit B1: each restore's successor and the conversation it was
    /// confirmed in (`attempt_restored`'s `session`), the successor's
    /// ownership of that conversation that does not wait for its own
    /// `attempt_session`.
    edges: Vec<(&'a AttemptId, &'a str)>,
    /// Audit B2: each failed restore's successor whose stop could not be
    /// proven, the conversations it may be writing to (`restore_failed`'s
    /// `sessions`), and whether the one it is in is not known
    /// (`unknown_session`, round-4 B2).
    fences: Vec<(&'a AttemptId, &'a [String], bool)>,
    /// PRD #1790 (§1.4): each restored agent (`attempt_restored`'s `to`) and
    /// the attempt it took the place of (`from`), so an agent brought back
    /// beside its sibling of the same run, or of the same team and first run
    /// ([`Sessions::origin`]), does not count as newer work in that folder
    /// ([`Sessions::folder_in_use`]).
    restored_from: HashMap<&'a AttemptId, &'a AttemptId>,
    /// How long to wait for another agent that may be ending ([`launch_gone`]).
    wait: Duration,
}

impl<'a> Sessions<'a> {
    fn of(read: &'a crate::work_journal::JournalRead) -> Self {
        let mut ended = HashSet::new();
        let mut successors: HashMap<&AttemptId, Vec<&AttemptId>> = HashMap::new();
        let mut edges = Vec::new();
        let mut fences = Vec::new();
        let mut restored_from = HashMap::new();
        for line in &read.lines {
            match &line.event {
                Event::AttemptEnded { attempt, .. } => {
                    ended.insert(attempt);
                }
                Event::RestoreFailed {
                    attempt,
                    to: Some(to),
                    sessions,
                    unknown_session,
                    ..
                } => {
                    successors.entry(attempt).or_default().push(to);
                    if !sessions.is_empty() || *unknown_session {
                        fences.push((to, sessions.as_slice(), *unknown_session));
                    }
                }
                Event::AttemptRestored {
                    from,
                    to,
                    session,
                    how,
                    auto,
                    ..
                } => {
                    // PR #2646 review Q7: a unit started over on its own, whose
                    // agent exited, can be started over again: what that
                    // agent left must be gone first, as a failed one's must.
                    if *auto && *how == RestoredHow::StartedOver {
                        successors.entry(from).or_default().push(to);
                    }
                    restored_from.insert(to, from);
                    if let Some(session) = session {
                        edges.push((to, session.as_str()));
                    }
                }
                _ => {}
            }
        }
        Sessions {
            latest: crate::work_journal::latest_sessions(&read.lines),
            ended,
            successors,
            edges,
            fences,
            restored_from,
            wait: ENDING_FOR,
        }
    }

    /// For who does not restore anything now.
    fn without_waiting(self) -> Self {
        Self {
            wait: Duration::ZERO,
            ..self
        }
    }

    /// Whether an attempt other than `attempt`, not ended and of a run that
    /// is live, is in `session` now: an agent the deck runs (a copy restored
    /// before, say) that a resume would write beside. A restored agent is in
    /// the conversation its restore confirmed (audit B1) until it reports
    /// another one itself while it runs. Once it ended or its run is gone, it
    /// still holds that conversation until its launch is proven gone
    /// ([`launch_gone`] over its one record in `launches`; none, or more
    /// than one, holds it): a child it left in its session, outside the
    /// process group a stop or shutdown signals, may still write there (the
    /// same standard as [`Sessions::fenced`], review Greptile P1).
    fn in_use(
        &self,
        attempt: &AttemptId,
        session: &str,
        live: &dyn Fn(&str) -> bool,
        launches: &[LaunchRecord],
    ) -> bool {
        self.in_use_beside(attempt, session, live, launches, &|_| false)
    }

    /// [`Self::in_use`], with the agents `going` stops before the restore
    /// would run left out: a restart's forecast (PR #2646 audit A6), where
    /// `live` names the runs that stay live through it.
    fn in_use_beside(
        &self,
        attempt: &AttemptId,
        session: &str,
        live: &dyn Fn(&str) -> bool,
        launches: &[LaunchRecord],
        going: &dyn Fn(&AttemptId) -> bool,
    ) -> bool {
        let running = |other: &AttemptId| {
            other != attempt && !self.ended.contains(other) && !going(other) && live(other.run())
        };
        let left_behind = |to: &AttemptId| {
            if to == attempt || going(to) {
                return false;
            }
            let mut records = launches.iter().filter(|r| r.attempt == *to);
            match (records.next(), records.next()) {
                (Some(record), None) => launch_gone(record, self.wait).is_err(),
                _ => true,
            }
        };
        self.latest
            .iter()
            .any(|(other, report)| report.session == session && running(other))
            || self.edges.iter().any(|(to, confirmed)| {
                *confirmed == session
                    && if running(to) {
                        self.latest
                            .get(to)
                            .is_none_or(|report| report.session == session)
                    } else {
                        left_behind(to)
                    }
            })
    }

    /// Audit B2: whether an agent a failed restore started, and could not be
    /// proven to have stopped, may still be writing to `session`, a
    /// conversation of an agent of `kind`: its launch record names a
    /// process, or a session member, that is not proven gone
    /// ([`launch_gone`]), or there is no single record to check. It may be
    /// when its failure named `session`, or named no conversation it is
    /// known to be in (round-4 B2) and it is of `kind` (or either kind is not
    /// known). Its attempt having ended in the journal does not count: what
    /// it left running is what matters.
    fn fenced(&self, session: &str, kind: Option<&AgentType>, launches: &[LaunchRecord]) -> bool {
        self.fences.iter().any(|(to, sessions, unknown)| {
            let mut records = launches.iter().filter(|r| r.attempt == **to);
            let record = match (records.next(), records.next()) {
                (Some(record), None) => Some(record),
                _ => None,
            };
            let same_kind = match (record.and_then(|r| r.agent_type.as_ref()), kind) {
                (Some(theirs), Some(ours)) => theirs == ours,
                _ => true,
            };
            (sessions.iter().any(|fenced| fenced == session) || (*unknown && same_kind))
                && record.is_none_or(|record| launch_gone(record, self.wait).is_err())
        })
    }

    /// The attempt `attempt` was first restored from, following
    /// `restored_from` back: itself when it was not restored from another.
    /// `None` when that cannot be told: the walk ran [`MAX_RESTORE_CHAIN`]
    /// steps and still found a further predecessor, which is where every
    /// cycle in the links ends up (audit fix14).
    fn origin<'b>(&'b self, attempt: &'b AttemptId) -> Option<&'b AttemptId> {
        let mut at = attempt;
        for _ in 0..MAX_RESTORE_CHAIN {
            match self.restored_from.get(at) {
                Some(from) => at = from,
                None => return Some(at),
            }
        }
        (!self.restored_from.contains_key(at)).then_some(at)
    }

    /// Review R#3, audit S1/F7: whether a launch other than `attempt`'s,
    /// not ended and of a live run, started in the directory `cwd` names:
    /// newer work in the agent's folder that a restore or start over would
    /// run beside. Directories are compared by what they are
    /// ([`DirKey`]: the canonical path, or the device and inode), so a
    /// symlink to the folder or a spelling with `..` in it is the same
    /// folder; a live launch whose folder cannot be read, or that has none
    /// recorded (its prepared folder moved, say), counts as in it (round-4
    /// S1). Blocking.
    ///
    /// Issue #2880: a launch whose process, and every process left in its
    /// session, is proven gone ([`launch_gone`]) is no work running in the
    /// folder, whether or not its end has reached the journal yet: a
    /// restore's start that the restore stopped, proven, is recorded as ended
    /// only once its pane's reader sees the exit, and the next agent of the
    /// same restore is checked meanwhile. A launch whose process cannot be
    /// checked still counts.
    ///
    /// PRD #1790 (§1.4): a live launch that took the place of an attempt of
    /// the same run as `attempt` (an `attempt_restored` whose `from` ran
    /// beside it) does not count: the two agents worked side by side in
    /// that folder before the restart, so bringing back the second is not
    /// running beside newer work. Only when that `from` has exactly one
    /// launch record and it names the folder in the same string as
    /// `attempt`'s own one record (audit fix15): a mitigation against a
    /// symlink retargeted since, not proof that the two shared a directory.
    /// Nor, since PR #2660's review, does one
    /// brought back from another attempt of the run `attempt` was first
    /// restored from ([`Sessions::origin`]), when both launch records name
    /// the same team ([`team_of`]): one daemon run can start several teams,
    /// so a shared first run alone is no evidence of one (audit fix14), and
    /// when the live launch's record names the folder in the same string as
    /// `attempt`'s (audit fix16), the same mitigation as fix15's. Where
    /// both records keep the identity of the directory that string named at
    /// launch, the identities must match too (PR #2660 fix20,
    /// [`same_recorded_folder`]). An
    /// agent's own live successor, a first run that cannot be told, and
    /// anything else live in the folder still count.
    fn folder_in_use(
        &self,
        attempt: &AttemptId,
        cwd: &str,
        launches: &[LaunchRecord],
        live: &dyn Fn(&str) -> bool,
    ) -> bool {
        let target = DirKey::of(Path::new(cwd));
        // PR #2660 review (Qodo): or of the same team by where each came
        // from first. A stop between a team's starts leaves the members not
        // begun to the next start, which brings them back from the run they
        // first ran in beside the ones the stopped run brought back from it.
        let own = self.origin(attempt);
        // PR #2660 review (Qodo): each attempt's records are found once per
        // check, not by a scan of every launch for every predecessor.
        let index = LaunchIndex::of(launches);
        let only_record = |of: &AttemptId| index.only(of).record();
        let own_record = only_record(attempt);
        let own_team = own_record.and_then(team_of);
        // PR #2660 audit fix15: the same run grants the exemption only when
        // the predecessor's one launch record names its folder in the same
        // string as this attempt's. A retargeted symlink can make two
        // spellings that named two folders in that run name one now, and
        // the predecessor then never worked beside this attempt. This is a
        // mitigation, not proof: one string can still have named another
        // directory at another time.
        // PR #2660 fix20: and, when both records keep the identity of the
        // directory that string named at launch, the same identity: a string
        // that named two directories at two launches names no shared folder.
        let same_folder = |from: &AttemptId| {
            own_record
                .zip(only_record(from))
                .is_some_and(|(own, other)| same_recorded_folder(own, other))
        };
        let sibling = |other: &LaunchRecord| {
            self.restored_from.get(&other.attempt).is_some_and(|from| {
                let same_team = || own_team.is_some() && team_of(other) == own_team;
                let first_run = || match (own, self.origin(from)) {
                    (Some(own), Some(first)) => first.run() == own.run() && first != own,
                    // Audit fix14: a cycle, or a chain past the bound, tells
                    // no first run, and so grants nothing.
                    _ => false,
                };
                // Audit fix16: the team rule also needs the live member's own
                // record to name the folder in the same string as this
                // attempt's, for the reason fix15 gives the same-run rule.
                // The live record, not the first run's, which a prune can
                // remove.
                let same_string = || own_record.is_some_and(|own| same_recorded_folder(own, other));
                (from.run() == attempt.run() && *from != attempt && same_folder(from))
                    || (first_run() && same_team() && same_string())
            })
        };
        launches.iter().any(|other| {
            if other.attempt == *attempt
                || self.ended.contains(&other.attempt)
                || !live(other.attempt.run())
                || sibling(other)
            {
                return false;
            }
            // Round-4 S1: nothing says it is somewhere else.
            let in_folder = match other.cwd.as_deref() {
                None => true,
                Some(other_cwd) if other_cwd == cwd => true,
                Some(other_cwd) => match (&target, DirKey::of(Path::new(other_cwd))) {
                    (Some(target), Some(other)) => target.same(&other),
                    // The agent's own folder that cannot be read is refused
                    // later (`folder-missing`, `folder-unsafe`); another's is
                    // taken to be this one.
                    (None, _) => false,
                    (Some(_), None) => true,
                },
            };
            // Issue #2880: and still running, unless that cannot be told.
            in_folder && launch_gone(other, self.wait).is_err()
        })
    }
}

/// PR #2660 audit fix15/16, fix20: whether two launch records name their
/// folder in the same string and, where both keep the identity of the
/// directory it named at launch ([`LaunchRecord::cwd_identity`]), the same
/// directory. A record without the identity, written by an older deck, is
/// compared by its string alone.
///
/// PR #2660 fix52, fix53: the two records can lie on either side of a reboot
/// that renumbered the device, and neither is the later reading, so the
/// identities are compared with the symmetric
/// [`crate::launch_records::FolderIdentity::same_recorded_directory_across_boots`]:
/// on one device exactly `same_directory`; on two, the same inode number and
/// either neither record kept a birth time or a generation, or they share
/// one and every one both kept agrees. One record keeping a field the other
/// lacks entirely names no shared folder. A folder deleted and created again
/// at the path stays another directory wherever the filesystem records one of
/// those fields (fix22).
fn same_recorded_folder(a: &LaunchRecord, b: &LaunchRecord) -> bool {
    a.cwd.is_some()
        && a.cwd == b.cwd
        && match (a.cwd_identity, b.cwd_identity) {
            (Some(a), Some(b)) => a.same_recorded_directory_across_boots(&b),
            _ => true,
        }
}

/// What a launch-record index holds for one attempt: no record, exactly
/// one, or more than one. Only [`OnlyRecord::One`] is a record to go by;
/// the other two grant nothing (audit fix15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnlyRecord<'a> {
    None,
    One(&'a LaunchRecord),
    Ambiguous,
}

impl<'a> OnlyRecord<'a> {
    /// The record, when there is exactly one.
    fn record(self) -> Option<&'a LaunchRecord> {
        match self {
            OnlyRecord::One(record) => Some(record),
            OnlyRecord::None | OnlyRecord::Ambiguous => None,
        }
    }
}

/// PR #2660 review (Qodo): the launch records of one read, by attempt,
/// built once so that finding an attempt's records does not scan every
/// launch again.
struct LaunchIndex<'a> {
    by_attempt: HashMap<&'a AttemptId, OnlyRecord<'a>>,
}

impl<'a> LaunchIndex<'a> {
    fn of(launches: &'a [LaunchRecord]) -> Self {
        let mut by_attempt: HashMap<&'a AttemptId, OnlyRecord<'a>> = HashMap::new();
        for record in launches {
            by_attempt
                .entry(&record.attempt)
                .and_modify(|slot| *slot = OnlyRecord::Ambiguous)
                .or_insert(OnlyRecord::One(record));
        }
        LaunchIndex { by_attempt }
    }

    /// What the read holds for `attempt`.
    fn only(&self, attempt: &AttemptId) -> OnlyRecord<'a> {
        self.by_attempt
            .get(attempt)
            .copied()
            .unwrap_or(OnlyRecord::None)
    }
}

/// PR #2660 audit fix14: the team a launch served, as its launch record
/// keeps it through every restore (a restore spawns the role with the
/// membership its record names): the orchestration instance and the folder
/// the team was started for. `None` for a launch that is no role, or whose
/// record names neither.
fn team_of(launch: &LaunchRecord) -> Option<(&str, &str)> {
    Some((
        launch.orchestration_id.as_deref()?,
        launch.seat.as_ref()?.orchestration_cwd.as_deref()?,
    ))
}

/// How far [`Sessions::origin`] follows an agent's restores back.
const MAX_RESTORE_CHAIN: usize = 256;

/// Audit S1/F7: what a directory is, for telling whether two spellings name
/// one: its canonical path and its identity on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DirKey {
    canonical: std::path::PathBuf,
    inode: Option<(u64, u64)>,
}

impl DirKey {
    /// `path`'s key, or `None` when it cannot be read or is not a
    /// directory (round-4 S1).
    fn of(path: &Path) -> Option<Self> {
        let canonical = std::fs::canonicalize(path).ok()?;
        let meta = std::fs::metadata(&canonical).ok()?;
        if !meta.is_dir() {
            return None;
        }
        #[cfg(unix)]
        let inode = {
            use std::os::unix::fs::MetadataExt as _;
            Some((meta.dev(), meta.ino()))
        };
        #[cfg(not(unix))]
        let inode = crate::launch_records::FolderIdentity::of_path(&canonical)
            .map(|folder| (folder.dev, folder.ino));
        Some(DirKey { canonical, inode })
    }

    fn same(&self, other: &DirKey) -> bool {
        self.canonical == other.canonical || (self.inode.is_some() && self.inode == other.inode)
    }
}

/// Audit F5: the request's selectors, bounded before anything is read: at
/// most `most` agents ([`MAX_ITEM_AGENTS`] for a client's request).
fn check_selection(id: &str, attempts: &[String], most: usize) -> Result<(), RestoreRefusal> {
    if id.len() > MAX_ITEM_ID_BYTES
        || attempts.len() > most
        || attempts.iter().any(|a| a.len() > MAX_SELECTOR_BYTES)
    {
        return Err(RestoreRefusal::BadSelection);
    }
    let mut seen = HashSet::new();
    if !attempts.iter().all(|a| seen.insert(a.as_str())) {
        return Err(RestoreRefusal::BadSelection);
    }
    Ok(())
}

/// The journal checks of a request: 1–4, 6, 7 and 11 of the module docs (8
/// and 5 in [`start`], 10 in [`restore`] and [`start_over`]). Blocking.
fn prepare(
    journal: WorkJournal,
    retained: Option<&crate::retained_store::RetainedStore>,
    id: &str,
    attempts: &[String],
    want: Want,
) -> Result<Prepared, RestoreRefused> {
    let refuse = |reason| RestoreRefused::new(None, reason);
    let snap = crate::interrupted_work_daemon::snapshot(&journal, retained)
        .map_err(|_| refuse(RestoreRefusal::Unreadable))?;
    if snap.read.stats.truncated || snap.list.incomplete {
        return Err(refuse(RestoreRefusal::IncompleteRead));
    }
    let item: InterruptedItem = match resolve(&snap.list, id) {
        Resolved::One(item) => item.clone(),
        Resolved::NotListed => return Err(refuse(RestoreRefusal::NotListed)),
        Resolved::Ambiguous => return Err(refuse(RestoreRefusal::Ambiguous)),
    };
    if !still_interrupted(&snap.read, &item.id, |run| journal.run_is_live(run)) {
        return Err(refuse(RestoreRefusal::NotListed));
    }
    let Some(state_dir) = journal.state_dir() else {
        return Err(refuse(RestoreRefusal::IncompleteRead));
    };
    // Audit suggestion: this read is the authoritative one, so a record it
    // skipped refuses, as the snapshot's does.
    let launches = match crate::launch_records::read_to_restore(state_dir) {
        Ok(read) if !read.truncated && read.skipped == 0 => read.records,
        _ => return Err(refuse(RestoreRefusal::IncompleteRead)),
    };
    // Round 5 (R1, R2): the fences the journal could not hold.
    let markers = claim::Markers::read(state_dir);
    let works = CloseSets::build(&snap.read).works_under(&item.id);
    let waiting = waiting_successors();
    let mut sessions = Sessions::of(&snap.read);
    // Issue #3029: an agent waiting at its own question took the place of the
    // one it was started for, as its successor link will say, so a teammate
    // that worked beside that one is not refused for it.
    for (to, from) in &waiting {
        sessions.restored_from.entry(to).or_insert(from);
    }
    let live = |run: &str| journal.run_is_live(run);
    // Issue #2751: a request naming no agent restores the ones a reply of
    // the item shows, its first [`MAX_ITEM_AGENTS`], the interrupted ones
    // first ([`crate::interrupted_work::fit_agents`]); one naming agents finds
    // them among all of the item's.
    let chosen: Vec<Result<&crate::interrupted_work::ItemAgent, RestoreRefused>> = if attempts
        .is_empty()
    {
        let offered: Vec<_> = item
            .agents
            .iter()
            .take(MAX_ITEM_AGENTS)
            .filter(|agent| offers(agent.restore, want))
            .map(Ok)
            .collect();
        if offered.is_empty() {
            return Err(refuse(RestoreRefusal::NotRestorable));
        }
        offered
    } else {
        attempts
            .iter()
            .map(|wanted| {
                item.agents
                    .iter()
                    .find(|agent| agent.attempt.as_str() == wanted)
                    .ok_or_else(|| {
                        RestoreRefused::new(AttemptId::parse(wanted), RestoreRefusal::NotAnAgent)
                    })
            })
            .collect()
    };
    let targets = chosen
        .into_iter()
        .map(|agent| {
            let agent = agent?;
            // Issue #3029: its new agent waits for the person's answer.
            if waiting.iter().any(|(_, from)| *from == agent.attempt) {
                return Err(RestoreRefused::new(
                    Some(agent.attempt.clone()),
                    RestoreRefusal::AlreadyRestoring,
                ));
            }
            let mut target = check_agent(
                &sessions, &markers, &live, &launches, &works, &item, agent, want,
            )
            .map_err(|reason| RestoreRefused::new(Some(agent.attempt.clone()), reason))?;
            if target.wants_task {
                target.unit = crate::interrupted_work::dispatch_of(&snap.read, &target.record.work);
            }
            target.between_tasks = want == Want::StartOver
                && crate::team_restore::start_over_repeats_no_task(
                    &snap.read.lines,
                    &target.record,
                    target.agent_type.as_ref(),
                );
            Ok(target)
        })
        .collect();
    drop(sessions);
    Ok(Prepared {
        journal,
        item,
        works,
        targets,
    })
}

/// Whether a verdict offers what was asked: a restore needs
/// [`RestoreVerdict::Resume`]; a start over is offered to an agent that can
/// be resumed or started over.
fn offers(verdict: RestoreVerdict, want: Want) -> bool {
    match want {
        Want::Resume => verdict == RestoreVerdict::Resume,
        Want::StartOver => matches!(
            verdict,
            RestoreVerdict::Resume | RestoreVerdict::StartOver { .. }
        ),
    }
}

/// Whether the process a launch `record` names, and every process left in
/// its session, is gone ([`crate::launch_records::process_gone`],
/// [`old_session_left`]). On Windows the first answers for the whole tree.
/// Blocking, there for up to `wait`: a restore waits for processes that are
/// ending ([`ENDING_FOR`]), and who asks for another reason does not, since an
/// agent that runs takes all of it.
fn launch_gone(record: &LaunchRecord, wait: Duration) -> Result<(), ProcessNotGone> {
    crate::launch_records::process_gone_within(record, wait).and_then(|()| match record.pid {
        _ if cfg!(windows) => Ok(()),
        Some(pid) => old_session_left(pid),
        None => Err(ProcessNotGone::OldProcessUnknown),
    })
}

/// PRD #1790 round-4 F1: whether the agent each attempt names, a successor
/// a restore's safety evidence names, is proven gone ([`launch_gone`]), for
/// journal compaction to let that evidence go
/// ([`crate::work_journal::WorkJournal::compact`]). The launch records in
/// `state_dir` are read once; a read that fails, stops at its budget or
/// skips a record, an attempt without exactly one record, or a process that
/// cannot be checked answers no. Blocking.
pub(crate) fn successor_gone_check(state_dir: &Path) -> impl Fn(&AttemptId) -> bool + use<> {
    let records = match crate::launch_records::read_to_restore(state_dir) {
        Ok(read) if !read.truncated && read.skipped == 0 => read.records,
        _ => Vec::new(),
    };
    move |attempt: &AttemptId| {
        let mut found = records.iter().filter(|r| r.attempt == *attempt);
        match (found.next(), found.next()) {
            (Some(record), None) => launch_gone(record, Duration::ZERO).is_ok(),
            _ => false,
        }
    }
}

/// Round 5, round 6 (B1), round 7: whether the agent a fence `marker` names
/// is proven gone ([`launch_gone`]): by the session leader it names (on
/// Windows by the job it names), or else by its launch record in `launches`: the one record of its attempt when
/// the marker names one, and otherwise the one record carrying its launch
/// nonce. A pane id does not identify the record: one can repeat across
/// daemons. None of these known, or no single such record: never.
fn marker_gone(marker: &claim::Marker, launches: &[LaunchRecord]) -> bool {
    marker_gone_within(marker, launches, ENDING_FOR)
}

/// [`marker_gone`], with how long to wait as in [`launch_gone`].
fn marker_gone_within(marker: &claim::Marker, launches: &[LaunchRecord], wait: Duration) -> bool {
    #[cfg(unix)]
    if let (Some(pid), Some(start)) = (marker.pid, marker.pid_start) {
        return leader_gone(pid, start).is_ok();
    }
    // A changed boot proves the agent gone, with a job or without one, as in
    // `launch_records::process_gone`.
    #[cfg(windows)]
    if crate::launch_records::started_again_since(marker.boot.as_deref()) {
        return true;
    }
    #[cfg(windows)]
    if let Some(job) = &marker.job {
        let first = marker.pid.zip(marker.pid_start);
        return crate::launch_records::job_gone(job, first, wait).is_ok();
    }
    let mut records = launches
        .iter()
        .filter(|r| match (&marker.to, &marker.launch_nonce) {
            (Some(to), _) => r.attempt == *to,
            (None, Some(nonce)) => r.launch_nonce.as_ref() == Some(nonce),
            (None, None) => false,
        });
    match (records.next(), records.next()) {
        (Some(record), None) => launch_gone(record, wait).is_ok(),
        _ => false,
    }
}

/// [`launch_gone`] for a session leader named by `pid` and its start time
/// `start` rather than by a launch record.
#[cfg(unix)]
fn leader_gone(pid: u32, start: u64) -> Result<(), ProcessNotGone> {
    use crate::platform::proc::{ProcessProbe, probe_process};
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        return Err(ProcessNotGone::OldProcessUnknown);
    }
    if i32::try_from(pid).is_err() {
        return Ok(());
    }
    match probe_process(pid) {
        ProcessProbe::Started(now) if now == start => return Err(ProcessNotGone::StillRunning),
        ProcessProbe::Started(_) | ProcessProbe::Absent | ProcessProbe::Exited => {}
        ProcessProbe::Unknown => return Err(ProcessNotGone::OldProcessUnknown),
    }
    old_session_left(pid)
}

/// The checks of one agent of the item.
#[allow(clippy::too_many_arguments)]
fn check_agent(
    sessions: &Sessions<'_>,
    markers: &claim::Markers,
    live: &dyn Fn(&str) -> bool,
    launches: &[LaunchRecord],
    works: &[WorkId],
    item: &InterruptedItem,
    agent: &crate::interrupted_work::ItemAgent,
    want: Want,
) -> Result<Target, RestoreRefusal> {
    // Review R#2: a record without the old process's identity is listed as
    // Start over; a restore of it is refused for that reason.
    if want == Want::Resume
        && agent.restore
            == (RestoreVerdict::StartOver {
                reason: RestoreReason::OldProcessUnknown,
            })
    {
        return Err(RestoreRefusal::OldProcessUnknown);
    }
    if !offers(agent.restore, want) {
        return Err(RestoreRefusal::NotRestorable);
    }
    // Round 5: a fence marker that cannot be read fails closed.
    if markers.unreadable() {
        return Err(RestoreRefusal::IncompleteRead);
    }
    let gone = |marker: &claim::Marker| marker_gone(marker, launches);
    let mut records = launches.iter().filter(|r| r.attempt == agent.attempt);
    let record = match (records.next(), records.next()) {
        (None, _) => return Err(RestoreRefusal::NoLaunchRecord),
        (Some(_), Some(_)) => return Err(RestoreRefusal::AmbiguousRecord),
        (Some(record), None) => record.clone(),
    };
    if !works.contains(&record.work) {
        return Err(RestoreRefusal::AmbiguousRecord);
    }
    let cwd = match (&record.cwd, &record.cwd_moved_from) {
        (Some(cwd), _) => cwd.clone(),
        (None, Some(_)) => return Err(RestoreRefusal::FolderMoved),
        (None, None) => return Err(RestoreRefusal::FolderUnknown),
    };
    let report = sessions.latest.get(&agent.attempt);
    let agent_type = record.restore_agent_type(report.map(|report| report.agent));
    let (session, program) = match want {
        Want::StartOver => {
            // Audit F3: a command that reopens a conversation is no fresh
            // start.
            // An early refusal only: the shim's check at the real arguments
            // is what holds a start over to a fresh start (audit B3).
            let reopens = record.command.as_deref().is_some_and(|command| {
                crate::agent_registry::ALL
                    .iter()
                    .filter_map(|spec| spec.fresh_start)
                    .any(|fresh| fresh.command_reopens(command))
            });
            if reopens {
                return Err(RestoreRefusal::CommandReopens);
            }
            (None, None)
        }
        Want::Resume => {
            let Some(report) = report else {
                return Err(RestoreRefusal::NoSessionId);
            };
            let session = report.session;
            let Some(resume) = agent_type
                .as_ref()
                .and_then(|agent| crate::agent_registry::spec(agent).resume)
            else {
                return Err(RestoreRefusal::NotRestorable);
            };
            // Issue #2495: an id an older daemon recorded for an agent whose
            // own id it did not record.
            if !report.own
                && agent_type
                    .as_ref()
                    .is_some_and(crate::agent_registry::needs_own_session)
            {
                return Err(RestoreRefusal::NoSessionId);
            }
            if !resume.valid_session_id(session) {
                return Err(RestoreRefusal::SessionIdInvalid);
            }
            if sessions.in_use(&agent.attempt, session, live, launches)
                || sessions.fenced(session, agent_type.as_ref(), launches)
                || markers.fenced(session, agent_type.as_ref(), &gone)
            {
                return Err(RestoreRefusal::SessionInUse);
            }
            (Some(session.to_string()), Some(resume.program))
        }
    };
    if sessions.folder_in_use(&agent.attempt, &cwd, launches, live) {
        return Err(RestoreRefusal::DirectoryInUse);
    }
    match launch_gone(&record, ENDING_FOR) {
        Ok(()) => {}
        Err(ProcessNotGone::StillRunning) => return Err(RestoreRefusal::StillRunning),
        // A start over writes to no old conversation; a resume would.
        Err(ProcessNotGone::OldProcessUnknown) if want == Want::Resume => {
            return Err(RestoreRefusal::OldProcessUnknown);
        }
        Err(ProcessNotGone::OldProcessUnknown) => {}
    }
    // Audit F4: an agent an earlier failed restore started must be gone too,
    // whatever is asked: it was started in this folder, and for a restore
    // into this conversation.
    for successor in sessions
        .successors
        .get(&agent.attempt)
        .into_iter()
        .flatten()
    {
        let mut records = launches.iter().filter(|r| r.attempt == **successor);
        let Some(started) = records.next() else {
            return Err(RestoreRefusal::OldProcessUnknown);
        };
        match launch_gone(started, ENDING_FOR) {
            Ok(()) => {}
            Err(ProcessNotGone::StillRunning) => return Err(RestoreRefusal::StillRunning),
            Err(ProcessNotGone::OldProcessUnknown) => {
                return Err(RestoreRefusal::OldProcessUnknown);
            }
        }
    }
    // Round 5: the same for one whose failure only a marker holds.
    if markers.left_by(&agent.attempt, &gone) {
        return Err(RestoreRefusal::StillRunning);
    }
    // Issue #3025: a team's worker is given its work by its lead.
    let wants_task = want == Want::StartOver
        && item.kind == ItemKind::Unit
        && crate::team_restore::reads_reports(&record);
    Ok(Target {
        attempt: agent.attempt.clone(),
        record,
        agent_type,
        session,
        old_session: report.map(|report| report.session.to_string()),
        program,
        wants_task,
        unit: None,
        between_tasks: false,
    })
}

/// Whether the session the old agent `pid` led is empty: a child it left
/// behind there could still write to its conversation or worktree (audit
/// "later slices" 2). Asked once [`crate::launch_records::process_gone`]
/// found `pid` itself gone. `Ok` when no process is in that session;
/// `still-running` when one is; `old-process-unknown` when the OS would not
/// say ([`crate::platform::proc::session_has_members`]: Linux and macOS
/// list their processes; elsewhere nothing can be said).
///
/// A `pid` now held by another process (it started at another time): on
/// Linux the kernel hands out no pid that is still a session's id, so the
/// old session emptied before; elsewhere the scan still runs, and a new
/// process that leads a session of that id refuses (the safe side).
fn old_session_left(pid: u32) -> Result<(), ProcessNotGone> {
    use crate::platform::proc::{ProcessProbe, probe_process, session_has_members};
    match probe_process(pid) {
        ProcessProbe::Started(_) if cfg!(target_os = "linux") => return Ok(()),
        // A zombie leader may still lead members: they are what is scanned.
        ProcessProbe::Started(_) | ProcessProbe::Absent | ProcessProbe::Exited => {}
        ProcessProbe::Unknown => return Err(ProcessNotGone::OldProcessUnknown),
    }
    match session_has_members(pid) {
        Some(false) => Ok(()),
        Some(true) => Err(ProcessNotGone::StillRunning),
        None => Err(ProcessNotGone::OldProcessUnknown),
    }
}

/// The `PATH` a restore spawn gets: the shim directory `shim` first, then
/// `current` (the daemon's own) without any entry that is `shim` already.
/// An absent or empty `current` gives `shim` alone, never `<shim>:`, whose
/// trailing empty entry would make the current directory searched (audit
/// "later slices" 5).
#[cfg(any(unix, test))]
fn restore_path(shim: &str, current: Option<&std::ffi::OsStr>) -> Option<String> {
    crate::telemetry::shim::path_behind(shim, current, ':')
}

/// The same with Windows' separator.
#[cfg(all(windows, not(test)))]
fn restore_path(shim: &str, current: Option<&std::ffi::OsStr>) -> Option<String> {
    crate::telemetry::shim::path_behind(shim, current, ';')
}

/// The folder check of the module docs' item 5, answering the held directory
/// the agent is started through. Blocking.
///
/// PR #2660 fix20: `expected` is the identity the launch record keeps for
/// the directory `cwd` named when the agent started there
/// ([`LaunchRecord::cwd_identity`]). The record keeps the spelling the start
/// used, a symlink included, so the path can lead elsewhere by now: to
/// another project its symlink was pointed at, or to a directory put where
/// the agent's own was. A directory other than `expected` is refused
/// `folder-moved` before anything is started in it. A record without the
/// identity, written by an older deck, is checked by its path alone.
#[cfg(unix)]
fn verified_folder(
    cwd: &str,
    expected: Option<crate::launch_records::FolderIdentity>,
) -> Result<crate::project_resolve::VerifiedProjectDir, RestoreRefusal> {
    use std::os::unix::fs::MetadataExt as _;
    let path = Path::new(cwd);
    if !path.is_absolute() {
        return Err(RestoreRefusal::FolderUnknown);
    }
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(RestoreRefusal::FolderMissing);
        }
        Err(_) => return Err(RestoreRefusal::FolderUnsafe),
    }
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    let resolved = crate::orchestrator_context::resolve_trusted_dir_path(
        path,
        euid,
        &crate::platform::paths::effective_private_group,
    )
    .map_err(|_| RestoreRefusal::FolderUnsafe)?;
    let dir = crate::project_resolve::VerifiedProjectDir::open(&resolved).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            RestoreRefusal::FolderMissing
        } else {
            RestoreRefusal::FolderUnsafe
        }
    })?;
    let meta = std::fs::symlink_metadata(&resolved).map_err(|_| RestoreRefusal::FolderUnsafe)?;
    if crate::prep_token::inode_identity(&meta) != Some(dir.identity()) {
        return Err(RestoreRefusal::FolderUnsafe);
    }
    // The held directory, not the path: what the agent would be started in.
    // PR #2660 fix22, fix24: with its birth time and generation where the
    // filesystem reports them, so a directory created at the path after the
    // agent's own was deleted is refused even when it reuses its inode, as
    // long as every one of them both identities carry differs
    // ([`crate::launch_records::FolderIdentity::same_directory`]).
    // PR #2660 fix52: a restart of the computer can renumber the device of an
    // unmoved folder (btrfs subvolumes, device-mapper, overlay), so the
    // record is compared as one from an earlier boot: another device number
    // is accepted where the inode number and every birth time and generation
    // the record kept still match. A recreated folder stays refused where the
    // filesystem records a birth time or a generation; where it records
    // neither, a recreated folder that reuses the inode number is accepted
    // (the numbers-only residual), as is a btrfs snapshot that replaced the
    // folder, whose root keeps its source's birth time and generation.
    if expected
        .is_some_and(|expected| !expected.same_directory_across_boots(&dir.folder_identity()))
    {
        return Err(RestoreRefusal::FolderMoved);
    }
    let private = if meta.mode() & 0o020 != 0 {
        crate::platform::paths::effective_private_group()
    } else {
        None
    };
    if crate::orchestrator_context::project_root_refusal(
        meta.uid(),
        meta.gid(),
        meta.mode() & 0o7777,
        euid,
        private,
    )
    .is_some()
    {
        return Err(RestoreRefusal::FolderUnsafe);
    }
    Ok(dir)
}

/// The Windows half. Who may change the project is not judged here, as it is not
/// when a person starts a team ([`crate::orchestrator_context`]): a folder under
/// `C:\\` is open to every user of the computer until somebody closes it. A start
/// nobody asked for does judge it ([`folder_open_to_others`]). The folder and
/// those above it stay where they are for as long as the answer lives.
#[cfg(windows)]
fn verified_folder(
    cwd: &str,
    expected: Option<crate::launch_records::FolderIdentity>,
) -> Result<crate::project_resolve::VerifiedProjectDir, RestoreRefusal> {
    let path = Path::new(cwd);
    if !path.is_absolute() {
        return Err(RestoreRefusal::FolderUnknown);
    }
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => RestoreRefusal::FolderMissing,
        _ => RestoreRefusal::FolderUnsafe,
    };
    let resolved = std::fs::canonicalize(path).map_err(failed)?;
    if crate::platform::fsperm::is_on_network(&resolved) {
        return Err(RestoreRefusal::FolderOnNetwork);
    }
    if let Some(why) = crate::orchestrator_context::unsuitable_project(&resolved) {
        tracing::warn!(?why, "restore: no agent can be started in the folder");
        return Err(RestoreRefusal::FolderUnsafe);
    }
    let dir = crate::project_resolve::VerifiedProjectDir::open(&resolved).map_err(failed)?;
    if expected
        .is_some_and(|expected| !expected.same_directory_across_boots(&dir.folder_identity()))
    {
        return Err(RestoreRefusal::FolderMoved);
    }
    Ok(dir)
}

/// Why the deck does not bring an agent back in the folder `dir` on its own
/// when somebody besides this user could change what the agent reads and runs
/// there, as the sentence a client shows, which names the folder; `None` when
/// nobody could.
/// What is started there without anybody asking would do what they wrote, such
/// as the hooks of the project. On Unix [`verified_folder`] refuses such a
/// folder for everybody. Blocking.
///
/// Codex's own sandbox leaves an entry on the folder that looks like another
/// account's and is not (issue #3108). It is told from one by the record in the
/// Codex home the daemon's agents use; an agent started with another home stays
/// a person's to restore.
fn folder_open_to_others(dir: &crate::project_resolve::VerifiedProjectDir) -> Option<String> {
    #[cfg(windows)]
    {
        folder_open_with(
            dir,
            crate::codex_hooks_manage::active_codex_home().as_deref(),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}

/// [`folder_open_to_others`], with Codex's home at `codex_home`.
#[cfg(windows)]
fn folder_open_with(
    dir: &crate::project_resolve::VerifiedProjectDir,
    codex_home: Option<&Path>,
) -> Option<String> {
    let path = dir.path().to_string_lossy();
    let path = crate::platform::paths::without_verbatim_prefix(&path);
    if matches!(dir.keeps_permissions(), Ok(false)) {
        return Some(crate::interrupted_work::folder_unprotected_sentence(&path));
    }
    crate::platform::fsperm::untrusted_folder_writer(Path::new(&*path), codex_home)
        .map(|who| crate::interrupted_work::folder_open_sentence(&who))
}

/// `work`'s saved task in the verified folder `dir`
/// ([`crate::dispatch_task::read_saved`]). Blocking.
fn saved_task(
    dir: &crate::project_resolve::VerifiedProjectDir,
    work: &WorkId,
) -> Result<String, crate::dispatch_task::SavedTaskError> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd as _;
        crate::dispatch_task::read_saved_in(dir.as_fd(), work)
    }
    #[cfg(windows)]
    {
        crate::dispatch_task::read_saved(dir.path(), work)
    }
}

/// Issue #3025: the orchestration the lead `record` starts, as its folder `dir`
/// has it now, for [`LeadBrief`]; or why it cannot be used, logged. It has to be
/// approved, as for every team the deck starts (PRD #1885): its text is what
/// the lead is told as its role. Blocking.
fn approved_team(
    record: &LaunchRecord,
    dir: &Path,
) -> Result<crate::project_config::OrchestrationConfig, String> {
    let name = record.orchestration.as_deref().unwrap_or_default();
    let config = crate::project_config::load_project_config(dir)
        .map_err(|error| error.to_string())
        .and_then(|config| {
            config
                .and_then(|mut config| {
                    let at = config.orchestration_index_named(name, dir)?;
                    Some(config.orchestrations.swap_remove(at))
                })
                .ok_or_else(|| {
                    format!(
                        "no orchestration '{name}' is in the .dot-agent-deck.toml of {}",
                        crate::project_trust::plain(dir)
                    )
                })
        })
        .inspect_err(|why| tracing::warn!(why, "restore: the lead's team could not be read"))?;
    let store = crate::project_trust::TrustStore::default_location();
    let check = crate::project_trust::check_blocking(&store, dir, &config);
    match check.restore_refusal(&config.name) {
        Some(refusal) => {
            crate::project_trust::log_refusal("restore", &check);
            Err(refusal)
        }
        None => Ok(config),
    }
}

/// The file a started-over lead reads its role, its team and its task from,
/// written as a dispatch writes it: the task alone would leave it working by
/// itself, with no word of the team it leads (issue #1065). Withdrawn when it
/// is dropped, unless the start succeeded ([`Self::keep`]).
struct LeadBrief(Option<crate::orchestrator_context::PublishedContext>);

impl LeadBrief {
    /// Write it into the folder `dir`, answering with the message that names it.
    /// The lead is started in `held`, so the file has to be in that folder: a
    /// link on the way to `dir` can lead elsewhere since it was opened (Qodo on
    /// PR #2945). Blocking.
    fn write(
        config: &crate::project_config::OrchestrationConfig,
        dir: &Path,
        held: &crate::project_resolve::VerifiedProjectDir,
        task: &str,
    ) -> Result<(Self, String), String> {
        let prepared = crate::orchestrator_context::prepare_orchestrator_context(
            config,
            dir,
            Some(task),
            crate::orchestrator_context::Attendance::Unattended,
        )
        .map_err(|error| error.detail())?;
        let published = prepared.published();
        let name = published.path.file_name().and_then(|name| name.to_str());
        let there = published.identity.is_some()
            && name.and_then(|name| held.coordination_file(name)) == published.identity;
        let brief = Self(Some(published));
        if !there {
            return Err("the agent's folder was replaced while it was being started".to_string());
        }
        Ok((brief, prepared.prompt))
    }

    fn keep(mut self) -> Option<std::path::PathBuf> {
        self.0.take().map(|published| published.path)
    }
}

impl Drop for LeadBrief {
    fn drop(&mut self) {
        if let Some(published) = &self.0 {
            crate::orchestrator_context::withdraw_published_context(published);
        }
    }
}

/// PR #2646 review G1: of the running agents a forecast says come back
/// (`back`, each with its place in the forecast), the ones a restore after a
/// restart would refuse for what can be seen now, and why: a fence marker that
/// cannot be read, a conversation another agent is, or may be, in, or a folder
/// [`verified_folder`] refuses. Whether an agent's old process is gone, and
/// what Git and GitHub then say of its branch, is not known before the
/// restart. Blocking.
pub(crate) fn forecast_refusals(
    state_dir: &Path,
    read: &crate::work_journal::JournalRead,
    launches: &[LaunchRecord],
    back: &[(usize, &AttemptId)],
    staying: &Staying<'_>,
) -> Vec<(usize, RestoreReason)> {
    let markers = claim::Markers::read(state_dir);
    let sessions = Sessions::of(read).without_waiting();
    let record_of = |attempt: &AttemptId| launches.iter().find(|r| r.attempt == *attempt);
    let resumed = |attempt: &AttemptId| {
        let record = record_of(attempt)?;
        let report = sessions.latest.get(attempt)?;
        let agent = record
            .agent_type
            .clone()
            .unwrap_or_else(|| report.agent.clone());
        crate::agent_registry::spec(&agent)
            .resume
            .map(|_| (report.session, agent))
    };
    // The first of two agents brought back into one conversation keeps the
    // other out; which of them is first is not known now.
    let mut agents_in: HashMap<&str, usize> = HashMap::new();
    for (session, _) in back.iter().filter_map(|(_, attempt)| resumed(attempt)) {
        *agents_in.entry(session).or_default() += 1;
    }
    let mut refused = Vec::new();
    for (at, attempt) in back {
        // Its own agent is stopped by the restart, so what it left is not
        // judged here.
        let gone = |marker: &claim::Marker| {
            marker_names(marker, attempt) || marker_gone_within(marker, launches, Duration::ZERO)
        };
        let in_use = resumed(attempt).is_some_and(|(session, agent)| {
            agents_in.get(session).is_some_and(|n| *n > 1)
                // Audit A6: an agent another live run keeps in it.
                || sessions.in_use_beside(attempt, session, staying.live, launches, staying.going)
                || (sessions.fences.iter().all(|(to, _, _)| to != attempt)
                    && sessions.fenced(session, Some(&agent), launches))
                || markers.fenced(session, Some(&agent), &gone)
        });
        if markers.unreadable() {
            refused.push((*at, RestoreReason::IncompleteRead));
        } else if in_use {
            refused.push((*at, RestoreReason::SessionInUse));
        } else if let Some(reason) = record_of(attempt).and_then(|record| {
            let of_a_team = record.orchestration.is_some();
            folder_refusal(record.cwd.as_deref()?, record.cwd_identity, of_a_team)
        }) {
            refused.push((*at, reason));
        }
    }
    refused
}

/// PR #2646 audit A6: what a restart's forecast leaves running, for
/// [`forecast_refusals`]: the runs that stay `live` through it, and the
/// agents it stops (`going`), which hold no conversation once it ran.
pub(crate) struct Staying<'a> {
    pub live: &'a dyn Fn(&str) -> bool,
    pub going: &'a dyn Fn(&AttemptId) -> bool,
}

fn marker_names(marker: &claim::Marker, attempt: &AttemptId) -> bool {
    marker.to.as_ref() == Some(attempt)
}

/// The folder `cwd` an agent is started in, held open, or why it is not, with
/// the sentence that names the folder where there is one: [`verified_folder`],
/// for an agent `of_a_team` also what every start of a team asks (PRD #2828),
/// and for the deck's own restore (`auto`) [`folder_open_to_others`]. Blocking.
fn folder_to_start_in(
    cwd: &str,
    expected: Option<crate::launch_records::FolderIdentity>,
    of_a_team: bool,
    auto: bool,
) -> Result<crate::project_resolve::VerifiedProjectDir, (RestoreRefusal, Option<String>)> {
    let dir = verified_folder(cwd, expected).map_err(|reason| (reason, None))?;
    if let Some(why) = of_a_team
        .then(|| crate::orchestrator_context::team_folder_refusal(Path::new(cwd)))
        .flatten()
    {
        return Err((RestoreRefusal::TeamFolder, Some(format!("Refused: {why}"))));
    }
    if let Some(why) = auto.then(|| folder_open_to_others(&dir)).flatten() {
        return Err((RestoreRefusal::FolderOpen, Some(why)));
    }
    Ok(dir)
}

/// PRD #2828: why nobody brings an agent back in the folder `cwd`, neither with
/// its conversation nor started over, where the folder's disk is the reason:
/// what a person's restore ([`folder_to_start_in`]) refuses it for. `None` for a
/// folder refused for another reason, which may be gone when it is asked.
/// Blocking, though a path that names the network is told without asking it.
pub(crate) fn folder_nobody_restores_in(cwd: &str, of_a_team: bool) -> Option<RestoreReason> {
    #[cfg(windows)]
    if crate::platform::fsperm::is_on_network(Path::new(cwd)) {
        return Some(RestoreReason::FolderOnNetwork);
    }
    match folder_to_start_in(cwd, None, of_a_team, false) {
        Err((RestoreRefusal::TeamFolder, _)) => Some(RestoreReason::TeamFolder),
        Err((RestoreRefusal::FolderOnNetwork, _)) => Some(RestoreReason::FolderOnNetwork),
        _ => None,
    }
}

/// Why the deck's own restore would refuse the folder `cwd`
/// ([`folder_to_start_in`]), as the forecast says it.
fn folder_refusal(
    cwd: &str,
    expected: Option<crate::launch_records::FolderIdentity>,
    of_a_team: bool,
) -> Option<RestoreReason> {
    match folder_to_start_in(cwd, expected, of_a_team, true).map_err(|(reason, _)| reason) {
        Ok(_) => None,
        Err(RestoreRefusal::FolderOpen) => Some(RestoreReason::FolderOpen),
        Err(RestoreRefusal::TeamFolder) => Some(RestoreReason::TeamFolder),
        Err(RestoreRefusal::FolderMoved) => Some(RestoreReason::FolderMoved),
        Err(RestoreRefusal::FolderMissing) => Some(RestoreReason::FolderMissing),
        Err(RestoreRefusal::FolderUnknown) => Some(RestoreReason::FolderUnknown),
        Err(RestoreRefusal::FolderOnNetwork) => Some(RestoreReason::FolderOnNetwork),
        Err(_) => Some(RestoreReason::FolderUnsafe),
    }
}

/// The pane id a restored or started-over agent runs in: `restored-`, its
/// name and six random hex characters, through
/// [`crate::spawn::next_pane_id_keeping`], which shortens a long name rather
/// than the random part (round 7). The daemon's pane counter starts again in
/// each daemon, so without the random part a restore would reuse the pane id
/// the agent it brings back had under the daemon before. A pane id names no
/// launch for a fence: the launch nonce does ([`launch_nonce`]).
fn restored_pane_id(name: Option<&str>) -> String {
    let mut bytes = [0u8; 3];
    let _ = getrandom::fill(&mut bytes);
    let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    crate::spawn::next_pane_id_keeping(
        &format!("restored-{}", name.unwrap_or("agent")),
        &format!("-{suffix}"),
        None,
    )
}

/// Round 7: a fresh launch nonce, 128 random bits as hex, that the fence
/// placed before a spawn and the launch record of the agent it starts both
/// carry ([`crate::launch_records::LaunchRecord::launch_nonce`]). `None` when
/// no randomness could be had: the fence then lifts only by the leader or
/// attempt it is narrowed to.
fn launch_nonce() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The handles a restore needs beyond the registry, to stop an agent the way
/// `StopAgent` would.
pub struct Daemon<'a> {
    pub registry: &'a Arc<AgentPtyRegistry>,
    pub state: &'a crate::state::SharedState,
    pub event_tx: &'a broadcast::Sender<BroadcastMsg>,
}

/// Run the journal checks on the blocking pool.
async fn prepared(
    registry: &AgentPtyRegistry,
    id: String,
    attempts: Vec<String>,
    want: Want,
) -> Result<Prepared, RestoreRefused> {
    let (journal, retained) = crate::interrupted_work_daemon::sources(registry)
        .map_err(|_| RestoreRefused::new(None, RestoreRefusal::Unreadable))?;
    tokio::task::spawn_blocking(move || prepare(journal, retained.as_deref(), &id, &attempts, want))
        .await
        .unwrap_or_else(|_| Err(RestoreRefused::new(None, RestoreRefusal::Unreadable)))
}

/// Audit F1: every check of [`prepare`] again for one agent, from a fresh
/// read, with its claims held: the answer a start acts on. A conversation
/// that is no longer the one claimed refuses (`session-in-use`).
async fn revalidate(
    registry: &AgentPtyRegistry,
    item: &WorkId,
    held: &Target,
    want: Want,
) -> Result<(Target, Vec<WorkId>, InterruptedItem), RestoreRefusal> {
    let refused = |refused: RestoreRefused| refused.reason;
    let Prepared {
        works,
        mut targets,
        item: fresh_item,
        ..
    } = prepared(
        registry,
        item.to_string(),
        vec![held.attempt.to_string()],
        want,
    )
    .await
    .map_err(refused)?;
    let fresh = match targets.pop() {
        Some(Ok(fresh)) => fresh,
        Some(Err(refusal)) => return Err(refusal.reason),
        None => return Err(RestoreRefusal::NotListed),
    };
    if fresh.session != held.session {
        return Err(RestoreRefusal::SessionInUse);
    }
    Ok((fresh, works, fresh_item))
}

/// Act-time Git facts (review R#3): a refusal of `want` when the worktree is
/// gone, or, for a start over, when the branch has an open pull request,
/// beside which the new agent would do its task again. Issue #2863: not for
/// a start over that repeats no task (`repeats_no_task`): the automatic
/// restore's start over of a team's worker between tasks, sent nothing when
/// it starts.
fn git_refusal(git: &GitFacts, want: Want, repeats_no_task: bool) -> Option<RestoreRefusal> {
    if git.worktree_exists == Some(false) {
        return Some(RestoreRefusal::FolderMissing);
    }
    (want == Want::StartOver && git.pr == PrFact::Open && !repeats_no_task)
        .then_some(RestoreRefusal::PrOpen)
}

/// Restore the item `id`'s agents `attempts` (empty: every agent of it a
/// restore is offered for) with their conversations, each posted `mode`'s
/// restart note once confirmed. With `dry_run`, run every check and start
/// nothing. Answers once each agent confirmed or was stopped.
pub async fn restore(
    daemon: Daemon<'_>,
    id: String,
    attempts: Vec<String>,
    mode: RestoreMode,
    dry_run: bool,
    from_agent: bool,
) -> RestoreOutcome {
    // Any claim, well formed or not, or a sender in a pane: see the module
    // docs' item 9.
    if from_agent {
        let mut outcome = RestoreOutcome {
            dry_run,
            ..RestoreOutcome::default()
        };
        outcome
            .refused
            .push(RestoreRefused::new(None, RestoreRefusal::AgentCaller));
        return outcome;
    }
    restore_as(daemon, id, attempts, mode, dry_run, false, None).await
}

/// PRD #1790: [`restore`] for the daemon's own automatic restore after its
/// start ([`crate::auto_restore`]), never reachable from the wire: Restore
/// only, acting, and recorded as automatic (`attempt_restored.auto`). Every
/// check after the caller check runs unchanged.
pub(crate) async fn restore_automatically(
    daemon: Daemon<'_>,
    id: String,
    attempts: Vec<String>,
    late: &Late,
) -> RestoreOutcome {
    restore_as(
        daemon,
        id,
        attempts,
        RestoreMode::Only,
        false,
        true,
        Some(late),
    )
    .await
}

/// [`restore`] past its caller check; `auto` for the daemon's own restore.
async fn restore_as(
    daemon: Daemon<'_>,
    id: String,
    attempts: Vec<String>,
    mode: RestoreMode,
    dry_run: bool,
    auto: bool,
    late: Option<&Late>,
) -> RestoreOutcome {
    let mut outcome = RestoreOutcome {
        dry_run,
        ..RestoreOutcome::default()
    };
    let whole = |mut outcome: RestoreOutcome, reason| {
        outcome.refused.push(RestoreRefused::new(None, reason));
        outcome
    };
    // PRD #2662 M9a: a cluster deck's agents outlive a restart of the deck
    // and the next daemon process adopts them, so none is restored from the
    // journal; their hosts keep no launch record to restore one from.
    if daemon.registry.deck_kind().is_cluster() {
        return whole(outcome, RestoreRefusal::Unsupported);
    }
    // Issue #2751: the daemon's own restore brings an item's agents back in
    // one request, as many as its plan claims ([`MAX_AUTO_RESTORE`]); a
    // client names at most the agents a reply of the item lists.
    let most = if auto {
        crate::auto_restore::MAX_AUTO_RESTORE
    } else {
        MAX_ITEM_AGENTS
    };
    if let Err(reason) = check_selection(&id, &attempts, most) {
        return whole(outcome, reason);
    }
    let Ok(_permit) = REQUESTS.try_acquire() else {
        return whole(outcome, RestoreRefusal::TooManyPending);
    };
    let prepared = match prepared(daemon.registry, id, attempts, Want::Resume).await {
        Ok(prepared) => prepared,
        Err(refused) => {
            outcome.refused.push(refused);
            return outcome;
        }
    };
    let Prepared {
        journal,
        item,
        works: _,
        targets,
    } = prepared;
    outcome.item = Some(item.id.to_string());
    // Round 5 (R1, R2): a restore that acts holds the state directory's one
    // restore lock from here to its answer; one is refused whole while
    // another holds it. A dry run does not take it.
    let _lock = if dry_run {
        None
    } else {
        match acting_lock(&journal).await {
            Ok(lock) => Some(lock),
            Err(reason) => return whole(outcome, reason),
        }
    };
    // §4 item 10 and review R#3: what Git and GitHub say of the item. A dry
    // run carries it, an open pull request above all, so the question can
    // show it; it refuses a restore only when the worktree is gone, since a
    // resume continues the work that pull request is about. A restore that
    // acts reads it again in `start`, with its claims held (audit S5), and
    // does not carry it.
    let git_refused = if dry_run {
        let git = crate::interrupted_work_daemon::item_git_facts(&item).await;
        let refused = git_refusal(&git, Want::Resume, false);
        outcome.git = Some(git);
        refused
    } else {
        None
    };
    let mut closing: Option<Closing> = None;
    for target in targets {
        let target = match target {
            Ok(target) => target,
            Err(refused) => {
                outcome.refused.push(refused);
                continue;
            }
        };
        if let Some(reason) = git_refused {
            outcome
                .refused
                .push(RestoreRefused::new(Some(target.attempt), reason));
            continue;
        }
        // PR #2660 review (Qodo): the daemon's own restore marks each agent's
        // start under way as it begins, not the batch's, and begins none once
        // a graceful stop was recorded: this agent and the ones after it are
        // then left to the next start ([`crate::auto_restore::RunFile::unstarted`]),
        // with no outcome here.
        if auto
            && !daemon
                .registry
                .auto_restore()
                .begin_starts(std::slice::from_ref(&target.attempt.to_string()))
        {
            break;
        }
        match start_or_wait(
            &daemon,
            &journal,
            &item.id,
            target,
            Some(mode),
            dry_run,
            auto,
            true,
        )
        .await
        {
            Started::Would(attempt) => outcome.would_restore.push(attempt),
            Started::Waiting(agent, end) => {
                // e2e only: as for one that is back, below.
                #[cfg(feature = "e2e")]
                if auto {
                    crate::task_completion::e2e_seams::pause("auto-restore-member-started").await;
                }
                if let Some(late) = late {
                    late.push(agent.attempt.clone(), end);
                }
                outcome.waiting.push(agent);
            }
            Started::Done(agent, done) => {
                outcome.restored.push(agent);
                // e2e only: one agent of the batch is back, the next not begun.
                #[cfg(feature = "e2e")]
                if auto {
                    crate::task_completion::e2e_seams::pause("auto-restore-member-started").await;
                }
                closing = Some(match closing {
                    None => done,
                    Some(mut both) => {
                        for work in done.works {
                            if !both.works.contains(&work) {
                                both.works.push(work);
                            }
                        }
                        both
                    }
                });
            }
            Started::Refused(refused) => outcome.refused.push(refused),
        }
    }
    // Review (Qodo #5): every selected agent was handled; the item closes
    // once, for all of them, when every interrupted agent of it is back. One
    // refused, or not selected, keeps it listed, the ones restored reading
    // as brought back ([`RestoreReason::Restored`]).
    if let Some(closing) = closing {
        let recorded = settle_item(&journal, &item.id, closing).await;
        for agent in &mut outcome.restored {
            agent.recorded = recorded;
        }
    }
    // PRD #1790 Stage 4: the restored agents' tasks and units are theirs
    // again, with whichever of their team is already back.
    if !outcome.restored.is_empty() {
        crate::team_restore::relink(&daemon, &journal).await;
    }
    outcome
}

/// Start the item `id`'s agent `attempt` over, without its conversation, in
/// the folder it ran in, posting a dispatched unit's saved task first. With
/// `dry_run`, run every check and start nothing.
pub async fn start_over(
    daemon: Daemon<'_>,
    id: String,
    attempt: String,
    dry_run: bool,
    from_agent: bool,
) -> StartOverOutcome {
    if from_agent {
        return StartOverOutcome {
            dry_run,
            refused: Some(RestoreRefused::new(None, RestoreRefusal::AgentCaller)),
            ..StartOverOutcome::default()
        };
    }
    start_over_as(daemon, id, attempt, dry_run, false, None).await
}

/// PRD #1790: [`start_over`] for the daemon's own automatic restore, never
/// reachable from the wire: acting, recorded as automatic, and posting
/// nothing, a dispatched unit's saved task included (decision 8). The task
/// stays on disk until a person sends it ([`send_saved_task`]).
pub(crate) async fn start_over_automatically(
    daemon: Daemon<'_>,
    id: String,
    attempt: String,
    late: &Late,
) -> StartOverOutcome {
    start_over_as(daemon, id, attempt, false, true, Some(late)).await
}

/// [`start_over`] past its caller check; `auto` for the daemon's own start.
async fn start_over_as(
    daemon: Daemon<'_>,
    id: String,
    attempt: String,
    dry_run: bool,
    auto: bool,
    late: Option<&Late>,
) -> StartOverOutcome {
    let refused = |refused: RestoreRefused, item: Option<String>| StartOverOutcome {
        dry_run,
        refused: Some(refused),
        item,
        ..StartOverOutcome::default()
    };
    let whole = |reason| refused(RestoreRefused::new(None, reason), None);
    if daemon.registry.deck_kind().is_cluster() {
        return whole(RestoreRefusal::Unsupported);
    }
    if attempt.is_empty() {
        return whole(RestoreRefusal::BadRequest);
    }
    let attempts = vec![attempt];
    if let Err(reason) = check_selection(&id, &attempts, MAX_ITEM_AGENTS) {
        return whole(reason);
    }
    let Ok(_permit) = REQUESTS.try_acquire() else {
        return whole(RestoreRefusal::TooManyPending);
    };
    let Prepared {
        journal,
        item,
        works: _,
        mut targets,
    } = match prepared(daemon.registry, id, attempts, Want::StartOver).await {
        Ok(prepared) => prepared,
        Err(refusal) => return refused(refusal, None),
    };
    let item_id = Some(item.id.to_string());
    // A dry run's Git facts, for the question; a start over that acts reads
    // them again in `start`, with its claims held (audit S5).
    let git = if dry_run {
        Some(crate::interrupted_work_daemon::item_git_facts(&item).await)
    } else {
        None
    };
    let target = match targets.pop() {
        Some(Ok(target)) => target,
        Some(Err(refusal)) => return refused(refusal, item_id),
        None => {
            return refused(
                RestoreRefused::new(None, RestoreRefusal::BadRequest),
                item_id,
            );
        }
    };
    // PRD #1790 audit A4: a start over nobody chose needs the same proof a
    // resume does that the old process is gone; the weaker exception
    // (`old-process-unknown` accepted) is a person's, for the manual action.
    if auto
        && matches!(
            launch_gone(&target.record, ENDING_FOR),
            Err(ProcessNotGone::OldProcessUnknown)
        )
    {
        return refused(
            RestoreRefused::new(Some(target.attempt), RestoreRefusal::OldProcessUnknown),
            item_id,
        );
    }
    // Issue #2863: as `start` reads it.
    let repeats_no_task = auto && target.between_tasks;
    if let Some(reason) = git
        .as_ref()
        .and_then(|git| git_refusal(git, Want::StartOver, repeats_no_task))
    {
        return refused(RestoreRefused::new(Some(target.attempt), reason), item_id);
    }
    // Round 5 (R1, R2): as a restore, a start over that acts holds the
    // restore lock to its answer.
    let _lock = if dry_run {
        None
    } else {
        #[cfg(feature = "e2e")]
        test_barrier("DOT_AGENT_DECK_TEST_RESTORE_BARRIER").await;
        match acting_lock(&journal).await {
            Ok(lock) => Some(lock),
            Err(reason) => return refused(RestoreRefused::new(None, reason), item_id),
        }
    };
    // PRD #1790 Stage 4: a team's worker started over between tasks is not
    // waiting for the unit's saved task; its one agent or its lead is.
    let held = auto && target.wants_task;
    let started = start_or_wait(
        &daemon, &journal, &item.id, target, None, dry_run, auto, !held,
    )
    .await;
    // PRD #1790 Stage 4: as after a restore.
    if matches!(started, Started::Done(..)) {
        crate::team_restore::relink(&daemon, &journal).await;
    }
    match started {
        Started::Would(_) => StartOverOutcome {
            dry_run,
            would_start: true,
            git,
            item: item_id,
            ..StartOverOutcome::default()
        },
        Started::Waiting(agent, end) => {
            if let Some(late) = late {
                late.push(agent.attempt.clone(), end);
            }
            StartOverOutcome {
                dry_run,
                waiting: Some(agent),
                item: item_id,
                ..StartOverOutcome::default()
            }
        }
        // PR #2646 review Q7: a dispatched unit started over on its own was
        // not sent its saved task, so it is closed only once a person sends
        // it ([`send_saved_task`]): should its agent exit first, the unit is
        // listed again ([`crate::interrupted_work`]). The successor link
        // keeps it off the list meanwhile.
        Started::Done(mut agent, _) if held => {
            agent.recorded = true;
            StartOverOutcome {
                dry_run,
                started: Some(agent),
                item: item_id,
                ..StartOverOutcome::default()
            }
        }
        Started::Done(mut agent, closing) => {
            agent.recorded = settle_item(&journal, &item.id, closing).await;
            StartOverOutcome {
                dry_run,
                started: Some(agent),
                item: item_id,
                ..StartOverOutcome::default()
            }
        }
        Started::Refused(refusal) => refused(refusal, item_id),
    }
}

/// PRD #1790 decision D4: send a started-over unit its saved task, once, at
/// a person's request ([`crate::daemon_protocol::AttachRequest::SendSavedTask`]).
/// The automatic restore held it ([`crate::auto_restore::AutoRestore`]); it
/// is read again through the verified folder, as a start over reads it, and
/// posted as the agent's first message (reason `saved task`). Answers the
/// sentence to show, or the refusal's. A task already sent, or an agent the
/// automatic restore did not start over, is refused. So is an agent that
/// exited, whose task is no longer offered: the unit is listed in Interrupted
/// work again, to be started over with it. Sending closes the unit's work.
pub(crate) async fn send_saved_task(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    agent_id: &str,
) -> Result<&'static str, String> {
    registry.auto_restore().drop_exited_offers(registry);
    let Some(held) = registry.auto_restore().take_saved_task(agent_id) else {
        return Err(crate::interrupted_work::SAVED_TASK_NONE.to_string());
    };
    // PR #3027 review: a lead's teammate may be coming back meanwhile, and
    // whether one is left decides what the send records, so both take the
    // restore lock. A unit's one agent has no teammate to wait for.
    let _lock = match (&held.lead, registry.work().journal()) {
        (Some(_), Some(journal)) => match acting_lock(journal).await {
            Ok(lock) => Some(lock),
            Err(reason) => {
                registry.auto_restore().hold_saved_task(agent_id, held);
                return Err(crate::interrupted_work::restore_refusal_sentence(reason).to_string());
            }
        },
        _ => None,
    };
    let cwd = held.cwd.clone();
    let expected = held.cwd_identity;
    let work = held.work.clone();
    let lead = held.lead.clone();
    let read = tokio::task::spawn_blocking(move || {
        let failed = crate::interrupted_work::SAVED_TASK_FAILED;
        let dir = verified_folder(&cwd, expected).map_err(|_| failed.to_string())?;
        let task = saved_task(&dir, &work).map_err(|_| failed.to_string())?;
        let Some(record) = lead else {
            return Ok((task, None));
        };
        let cwd = Path::new(&cwd);
        let team = approved_team(&record, cwd)
            .map_err(|why| RestoreRefused::team_not_approved(None, &why).message)?;
        let (brief, line) = LeadBrief::write(&team, cwd, &dir, &task).map_err(|why| {
            tracing::warn!(why, "saved task: the lead's context was not written");
            failed.to_string()
        })?;
        Ok((line, Some(brief)))
    })
    .await
    .unwrap_or_else(|_| Err(crate::interrupted_work::SAVED_TASK_FAILED.to_string()));
    let (task, brief) = match read {
        Ok((task, brief)) => (Ok(task), brief),
        Err(refusal) => (Err(refusal), None),
    };
    let attempt = |journal: &WorkJournal| journal.attempt_id(agent_id.parse::<u64>().ok()?);
    let delivered = match task {
        Ok(task) if crate::spawn::admit_seed(registry, SAVED_TASK_REASON, &task).is_ok() => {
            let journal = registry.work().journal().cloned();
            let to = journal.as_ref().and_then(attempt);
            deliver_saved_task(journal.as_ref(), &held.item, to.as_ref(), || {
                crate::spawn::post_seed(registry, &held.pane_id, agent_id, SAVED_TASK_REASON, &task)
                    .is_ok()
            })
            .await
            .map_err(str::to_string)
        }
        Ok(_) => Err(crate::interrupted_work::SAVED_TASK_FAILED.to_string()),
        Err(refusal) => Err(refusal),
    };
    match delivered {
        Ok(()) => {
            registry.auto_restore().saved_task_sent(agent_id);
            if let Some(brief) = brief {
                // Checked under the guard a stop unregisters under, as in
                // `start`: a stopped lead's cleanup has run already, so its
                // file is removed here.
                let mut state = state.write().await;
                if registry.agent_is_live_on_pane(agent_id, &held.pane_id)
                    && let Some(path) = brief.keep()
                    && let Some(identity) = held.lead.as_ref().and_then(team_identity)
                {
                    state.record_orchestration_context(&identity, path);
                }
            }
            Ok(crate::interrupted_work::SAVED_TASK_SENT)
        }
        Err(sentence) => {
            // Not sent: the person may try again, with a new context file.
            drop(brief);
            registry.auto_restore().hold_saved_task(agent_id, held);
            Err(sentence)
        }
    }
}

/// PR #2646 audit N2: post a started-over unit's saved task with `post`, at
/// most once across crashes and restarts. The send is recorded first: the
/// unit `item` is closed `started_over` in `journal`, durably, before
/// anything is posted, so no restart lists it again to be sent its task a
/// second time. A record that fails posts nothing and answers
/// [`crate::interrupted_work::SAVED_TASK_NOT_RECORDED`]; a post that fails
/// after it writes [`CloseHow::Reopened`], which lists the unit again once no
/// agent holds its task. A reopen that cannot be written answers
/// [`crate::interrupted_work::SAVED_TASK_NOT_REOPENED`]. A crash between the
/// record and the post leaves the task not sent and the unit closed: its
/// saved task file stays.
///
/// Issue #3025: while a teammate of the lead `to` is still interrupted, the
/// unit has to stay listed for it, so what is recorded is that `to` no longer
/// waits for the task ([`send_record`]), and the last teammate brought back
/// closes the unit.
async fn deliver_saved_task(
    journal: Option<&WorkJournal>,
    item: &WorkId,
    to: Option<&AttemptId>,
    post: impl FnOnce() -> bool,
) -> Result<(), &'static str> {
    let Some(journal) = journal else {
        return Err(crate::interrupted_work::SAVED_TASK_NOT_RECORDED);
    };
    let record = send_record(journal, item, to).await;
    let wanted = record.len();
    let undo = record_each(journal, record).await;
    let recorded = undo.len() == wanted;
    // Whether everything written was withdrawn.
    let reopen = |undo: Vec<Event>| async move {
        let wanted = undo.len();
        let undo = undo.into_iter().map(|event| (event, ())).collect();
        let reopened = record_each(journal, undo).await.len() == wanted;
        if !reopened {
            // PR #2646 re-check B1: the unit stays closed with its task not
            // sent until a later send's reopen, which withdraws every
            // earlier close too, or its post succeeds. This daemon holds the
            // task again, so the person may send it from here.
            tracing::warn!("saved task: the unit could not be reopened");
        }
        reopened
    };
    if !recorded {
        tracing::warn!("saved task: the send could not be recorded; nothing was sent");
        if !reopen(undo).await {
            return Err(crate::interrupted_work::SAVED_TASK_NOT_REOPENED);
        }
        return Err(crate::interrupted_work::SAVED_TASK_NOT_RECORDED);
    }
    if !post() {
        if !reopen(undo).await {
            return Err(crate::interrupted_work::SAVED_TASK_NOT_REOPENED);
        }
        return Err(crate::interrupted_work::SAVED_TASK_FAILED);
    }
    Ok(())
}

/// Write each event of `events`, answering what came with the ones written,
/// in order. Blocking on the journal.
async fn record_each<T: Send + 'static>(journal: &WorkJournal, events: Vec<(Event, T)>) -> Vec<T> {
    let journal = journal.clone();
    tokio::task::spawn_blocking(move || {
        events
            .into_iter()
            .filter_map(|(event, with)| {
                journal
                    .try_record(event)
                    .map_err(|error| tracing::warn!(?error, "saved task: could not record"))
                    .is_ok()
                    .then_some(with)
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// What a send of the saved task of the unit `item` to its agent `to`
/// records, each event with the one that withdraws it: the close of each of
/// the unit's works ([`crate::interrupted_work::works_under`]; `item` alone
/// when the journal cannot be read), or, issue #3025, while a teammate is
/// still to be brought back, the successor link of `to` without its held task.
async fn send_record(
    journal: &WorkJournal,
    item: &WorkId,
    to: Option<&AttemptId>,
) -> Vec<(Event, Event)> {
    let (reader, root, to) = (journal.clone(), item.clone(), to.cloned());
    let close = |work: WorkId| {
        let closed = |how| Event::Closed {
            work: work.clone(),
            how,
        };
        (closed(CloseHow::StartedOver), closed(CloseHow::Reopened))
    };
    tokio::task::spawn_blocking(move || {
        let read = reader.read().ok()?;
        let live = |run: &str| reader.run_is_live(run);
        if !crate::interrupted_work::nobody_left_but_the_task(&read, &root, live)
            && let Some(held) = read.lines.iter().rev().map(|line| &line.event).find(|event| {
                matches!(event, Event::AttemptRestored { to: at, auto: true, .. } if Some(at) == to.as_ref())
            })
        {
            let mut sent = held.clone();
            if let Event::AttemptRestored { auto, task_held, .. } = &mut sent {
                (*auto, *task_held) = (false, false);
            }
            return Some(vec![(sent, held.clone())]);
        }
        let works = crate::interrupted_work::works_under(&read, &root);
        Some(works.into_iter().map(close).collect())
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_else(|| vec![close(item.clone())])
}

/// The orchestration instance `record`'s agent holds a role of.
fn team_identity(record: &LaunchRecord) -> Option<crate::state::OrchestrationIdentity> {
    match record.tab_membership()? {
        crate::agent_pty::TabMembership::Orchestration {
            name,
            orchestration_id: Some(id),
            ..
        } => Some(crate::state::OrchestrationIdentity { id, name }),
        _ => None,
    }
}

/// Round 5 (R1, R2): the state directory's restore lock for a request that
/// acts ([`claim::restore_lock`]), taken without waiting; once it is held,
/// the fence markers whose agent is proven gone are lifted. Refused
/// `restore-busy` while another request, in this daemon or another one on
/// the state directory, holds it.
async fn acting_lock(journal: &WorkJournal) -> Result<claim::RestoreLock, RestoreRefusal> {
    let Some(state_dir) = journal.state_dir().map(Path::to_path_buf) else {
        return Err(RestoreRefusal::IncompleteRead);
    };
    let lock = tokio::task::spawn_blocking(move || {
        let lock = claim::restore_lock(&state_dir)?;
        let launches = match crate::launch_records::read_to_restore(&state_dir) {
            Ok(read) if !read.truncated && read.skipped == 0 => read.records,
            _ => Vec::new(),
        };
        let lifted = claim::Markers::read(&state_dir).lift_gone(&state_dir, &|marker| {
            marker_gone_within(marker, &launches, Duration::ZERO)
        });
        if lifted > 0 {
            tracing::info!(
                lifted,
                "restore: lifted fences whose agents are proven gone"
            );
        }
        Ok(lock)
    })
    .await
    .unwrap_or(Err(RestoreRefusal::SpawnFailed))?;
    #[cfg(feature = "e2e")]
    test_barrier("DOT_AGENT_DECK_TEST_RESTORE_LOCK_BARRIER").await;
    Ok(lock)
}

/// What starting one agent came to.
enum Started {
    Would(AttemptId),
    Done(RestoredAgent, Closing),
    /// Issue #3029: the agent waits at a question of its own. The start goes
    /// on in the background, and what it comes to is sent there.
    Waiting(WaitingAgent, tokio::sync::oneshot::Receiver<Ended>),
    Refused(RestoreRefused),
}

/// Issue #3029: what a start whose agent waited at a question of its own came
/// to.
pub(crate) enum Ended {
    Back(RestoredAgent),
    Refused(RestoreRefused),
}

/// Issue #3029: the starts of an automatic restore that wait at a question
/// of their agent's own, each with where its end is sent.
#[derive(Default)]
pub(crate) struct Late(Mutex<HashMap<AttemptId, tokio::sync::oneshot::Receiver<Ended>>>);

impl Late {
    fn push(&self, attempt: AttemptId, end: tokio::sync::oneshot::Receiver<Ended>) {
        let mut late = self.0.lock().unwrap_or_else(|e| e.into_inner());
        late.insert(attempt, end);
    }

    /// Where the end of `attempt`'s start is sent.
    pub(crate) fn take(
        &self,
        attempt: &AttemptId,
    ) -> Option<tokio::sync::oneshot::Receiver<Ended>> {
        let mut late = self.0.lock().unwrap_or_else(|e| e.into_inner());
        late.remove(attempt)
    }
}

/// Issue #3029: [`start`], answered [`Started::Waiting`] as soon as the new
/// agent is seen at a question it asks before its session starts. The start
/// then goes on by itself, for as long as nobody answers, holding its claims
/// and its fence but not the caller's restore lock, which it takes again to
/// finish. When it ends confirmed it does what its caller does for any other:
/// close the item (with `settle`) and join the agent to its team.
#[allow(clippy::too_many_arguments)]
async fn start_or_wait(
    daemon: &Daemon<'_>,
    journal: &WorkJournal,
    item: &WorkId,
    target: Target,
    mode: Option<RestoreMode>,
    dry_run: bool,
    auto: bool,
    settle: bool,
) -> Started {
    let (asked, waiting) = tokio::sync::oneshot::channel();
    let park = Park::new(asked);
    if dry_run {
        return start(daemon, journal, item, target, mode, true, auto, &park).await;
    }
    let (ended, end) = tokio::sync::oneshot::channel();
    let registry = Arc::clone(daemon.registry);
    let state = daemon.state.clone();
    let event_tx = daemon.event_tx.clone();
    let journal = journal.clone();
    let item = item.clone();
    let mut task = tokio::spawn(async move {
        let daemon = Daemon {
            registry: &registry,
            state: &state,
            event_tx: &event_tx,
        };
        let started = start(&daemon, &journal, &item, target, mode, false, auto, &park).await;
        if !park.waited() {
            return Some(started);
        }
        let end = match started {
            Started::Done(mut agent, closing) => {
                agent.recorded = !settle || settle_item(&journal, &item, closing).await;
                crate::team_restore::relink(&daemon, &journal).await;
                tracing::info!(
                    attempt = %agent.attempt,
                    agent_id = %agent.agent_id,
                    "restore: the agent that waited for an answer is back"
                );
                Ended::Back(agent)
            }
            Started::Refused(refused) => {
                tracing::info!(
                    attempt = ?refused.attempt,
                    reason = ?refused.reason,
                    "restore: the agent that waited for an answer did not come back"
                );
                Ended::Refused(refused)
            }
            // Neither is an acting start's answer.
            Started::Would(_) | Started::Waiting(..) => {
                Ended::Refused(RestoreRefused::new(None, RestoreRefusal::Unknown))
            }
        };
        // The restore lock `start` took again goes only now.
        drop(park);
        let _ = ended.send(end);
        None
    });
    let refused = tokio::select! {
        biased;
        Ok(agent) = waiting => return Started::Waiting(agent, end),
        done = &mut task => match done {
            Ok(Some(started)) => return started,
            Ok(None) => RestoreRefusal::Unknown,
            Err(error) => match error.try_into_panic() {
                Ok(panic) => std::panic::resume_unwind(panic),
                Err(_) => RestoreRefusal::ShuttingDown,
            },
        },
    };
    Started::Refused(RestoreRefused::new(None, refused))
}

/// Issue #3029: how a start lets its caller go when its agent waits at a
/// question of its own.
struct Park {
    asked: Mutex<Option<tokio::sync::oneshot::Sender<WaitingAgent>>>,
    /// The restore lock, taken again to finish a start that waited.
    lock: Mutex<Option<claim::RestoreLock>>,
}

impl Park {
    fn new(asked: tokio::sync::oneshot::Sender<WaitingAgent>) -> Self {
        Park {
            asked: Mutex::new(Some(asked)),
            lock: Mutex::new(None),
        }
    }

    /// Whether its caller was let go.
    fn waited(&self) -> bool {
        self.asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
    }

    /// Take the restore lock again for a start that waited, however long
    /// other restores hold it. Nothing for one that did not, whose caller
    /// holds the lock, nor for one that took it again already.
    async fn relock(
        &self,
        registry: &AgentPtyRegistry,
        journal: &WorkJournal,
    ) -> Result<(), RestoreRefusal> {
        let held = || self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if !self.waited() || held().is_some() {
            return Ok(());
        }
        loop {
            if registry.is_shutting_down() {
                return Err(RestoreRefusal::ShuttingDown);
            }
            match acting_lock(journal).await {
                Err(RestoreRefusal::RestoreBusy) => tokio::time::sleep(CONFIRM_POLL).await,
                Err(reason) => return Err(reason),
                Ok(lock) => {
                    *held() = Some(lock);
                    return Ok(());
                }
            }
        }
    }
}

/// Start `target`, an agent of the item `item`: resumed when `mode` is set,
/// started over otherwise. A start that acts runs with the request's restore
/// lock held by its caller ([`acting_lock`]); its claims are taken first and
/// every check runs again with them held ([`revalidate`]), Git and GitHub
/// among them for a start that acts (audit S5); the folder is checked here,
/// last before the spawn, and a dispatched unit's saved task is read through
/// the held folder. An agent seen at a question of its own lets the caller go
/// through `park` ([`start_or_wait`]).
#[allow(clippy::too_many_arguments)]
async fn start(
    daemon: &Daemon<'_>,
    journal: &WorkJournal,
    item: &WorkId,
    target: Target,
    mode: Option<RestoreMode>,
    dry_run: bool,
    auto: bool,
    park: &Park,
) -> Started {
    let want = if mode.is_some() {
        Want::Resume
    } else {
        Want::StartOver
    };
    let attempt = target.attempt.clone();
    let refuse = |reason| Started::Refused(RestoreRefused::new(Some(attempt.clone()), reason));
    let held = match InFlight::take(&target.attempt, target.session.as_deref()) {
        Ok(held) => held,
        Err(reason) => return refuse(reason),
    };
    let Some(state_dir) = journal.state_dir() else {
        return refuse(RestoreRefusal::IncompleteRead);
    };
    let claims = match claim::take(state_dir, &target.attempt, target.session.as_deref()) {
        Ok(claims) => claims,
        Err(reason) => return refuse(reason),
    };
    let (target, works, fresh_item) = match revalidate(daemon.registry, item, &target, want).await {
        Ok(fresh) => fresh,
        Err(reason) => return refuse(reason),
    };
    // PRD #1790 review N7: an automatic start over's proof that the old
    // process is gone, for the launch record this start uses, read again with
    // the claims and the lock held: the check before them ([`start_over_as`])
    // read an earlier one.
    if auto
        && want == Want::StartOver
        && let Err(gone) = launch_gone(&target.record, ENDING_FOR)
    {
        return refuse(match gone {
            ProcessNotGone::OldProcessUnknown => RestoreRefusal::OldProcessUnknown,
            ProcessNotGone::StillRunning => RestoreRefusal::StillRunning,
        });
    }
    // Review K1/N3: nor is a command that gives the agent a task run again by
    // a start nobody chose; what the recorded command does not show, the shim
    // checks on the real arguments.
    if auto
        && target.agent_type.as_ref().is_some_and(|agent| {
            crate::agent_registry::command_prompts(agent, target.record.command.as_deref())
        })
    {
        return refuse(RestoreRefusal::CommandPrompt);
    }
    // Audit S5: Git and GitHub read for the item as this fresh read found
    // it, with the claims held, close to the spawn. A dry run read them
    // before, for the question.
    // PRD #1790 decision 8: an automatic start over sends nothing, the saved
    // task included; a person sends it ([`send_saved_task`]).
    let wants_task = target.wants_task && !auto;
    if !dry_run {
        let git = crate::interrupted_work_daemon::item_git_facts(&fresh_item).await;
        // Issue #2863: from this fresh read, with the claims held. Only for a
        // start nobody chose, which sends nothing and whose real arguments
        // the shim checks for a task the recorded command does not show
        // (PR #2873 review): a person's Start over has neither guard.
        let repeats_no_task = auto && target.between_tasks && !wants_task;
        if let Some(reason) = git_refusal(&git, want, repeats_no_task) {
            return refuse(reason);
        }
    }
    let cwd = target.record.cwd.clone().unwrap_or_default();
    let expected = target.record.cwd_identity;
    let work = target
        .unit
        .clone()
        .unwrap_or_else(|| target.record.work.clone());
    let of_a_team = target.record.orchestration.is_some();
    let lead = (wants_task && target.record.is_role()).then(|| target.record.clone());
    let folder = tokio::task::spawn_blocking(move || {
        let dir = match folder_to_start_in(&cwd, expected, of_a_team, auto) {
            Ok(dir) => dir,
            Err((reason, Some(why))) => return Ok(Err((reason, why))),
            Err((reason, None)) => return Err(reason),
        };
        let task = if wants_task {
            match saved_task(&dir, &work) {
                Ok(task) => Some(task),
                Err(crate::dispatch_task::SavedTaskError::NotSaved) => {
                    return Err(RestoreRefusal::NoSavedTask);
                }
                Err(crate::dispatch_task::SavedTaskError::Unsafe) => {
                    return Err(RestoreRefusal::TaskUnsafe);
                }
            }
        } else {
            None
        };
        // Issue #3025: the task alone would leave a lead working by itself,
        // with no word of its role or its team.
        let team = lead.map(|record| approved_team(&record, Path::new(&cwd)));
        Ok(Ok((dir, task, team)))
    })
    .await;
    let (mut dir, task, team) = match folder {
        Ok(Ok(Ok(found))) => found,
        Ok(Ok(Err((reason, message)))) => {
            return Started::Refused(RestoreRefused {
                message,
                ..RestoreRefused::new(Some(attempt), reason)
            });
        }
        Ok(Err(reason)) => return refuse(reason),
        Err(_) => return refuse(RestoreRefusal::FolderUnsafe),
    };
    let team = match team.transpose() {
        Ok(team) => team,
        Err(why) => {
            return Started::Refused(RestoreRefused::team_not_approved(Some(attempt), &why));
        }
    };
    if let Some(task) = task.as_deref()
        && team.is_none()
        && crate::spawn::admit_seed(daemon.registry, SAVED_TASK_REASON, task).is_err()
    {
        return refuse(RestoreRefusal::TaskUnsafe);
    }
    // The pane the agent comes back in, named before its note is written:
    // a restored role or unit is told it.
    let pane_id = restored_pane_id(target.record.name.as_deref());
    // PRD #1790 decision D8: reports a restored orchestrator or dispatcher
    // had not read are not delivered again; its note gives their count. A
    // restored role or unit is also told its new pane, its role, who it
    // reports to and what it still owes.
    let note = match mode {
        Some(mode) => {
            let (kept, facts) = note_extras(daemon, journal, &target.record, &pane_id, auto).await;
            let mut note = format!(
                "{}{}",
                mode.note(),
                crate::team_restore::kept_reports_sentence(kept)
            );
            if let Some(facts) = facts {
                note.push_str("\n\n");
                note.push_str(&facts);
            }
            Some(note)
        }
        None => None,
    };
    // Review R#4: the restart note is admitted before anything is started,
    // so an inbox that cannot take it costs no agent.
    if let Some(note) = note.as_deref()
        && crate::spawn::admit_seed(daemon.registry, RESTART_NOTE_REASON, note).is_err()
    {
        return refuse(RestoreRefusal::NoteRefused);
    }
    // Audit B3: the program a start over's fresh-start request is for, by
    // the agent's type. An agent with no `FreshSpec` (the default shell,
    // Antigravity) has none, and is started unchecked.
    let fresh_spec = match want {
        Want::StartOver => target
            .agent_type
            .as_ref()
            .and_then(|agent| crate::agent_registry::spec(agent).fresh_start),
        Want::Resume => None,
    };
    // The shim this restore or start over goes through, as this daemon
    // installed it, and the directory it acknowledges in, held.
    let shim_program = target.program.or(fresh_spec.map(|fresh| fresh.program));
    let shim = match shim_program {
        Some(program) => {
            let Some(shim_dir) = crate::telemetry::shim::installed_dir() else {
                return refuse(RestoreRefusal::Unsupported);
            };
            if !shim_dir
                .join(crate::telemetry::shim::file_name(program))
                .is_file()
                || shim_dir.to_str().is_none()
            {
                return refuse(RestoreRefusal::Unsupported);
            }
            let Ok(acks) = crate::telemetry::shim::open_acks(&shim_dir, true) else {
                return refuse(RestoreRefusal::Unsupported);
            };
            // Audit S3: retire what expired, then refuse rather than add to
            // a directory at its bound.
            let left = crate::telemetry::shim::retire_expired(&acks, now_secs());
            if left >= crate::telemetry::shim::MAX_ACK_ENTRIES {
                return refuse(RestoreRefusal::TooManyPending);
            }
            Some((shim_dir, acks))
        }
        None => None,
    };
    if dry_run {
        return Started::Would(target.attempt);
    }
    if daemon.registry.is_shutting_down() || daemon.registry.is_admission_frozen() {
        return refuse(RestoreRefusal::ShuttingDown);
    }

    let record = &target.record;
    let mut brief = None;
    let task = match (task, team) {
        (Some(task), Some(config)) => {
            let cwd = record.cwd.clone().unwrap_or_default();
            let written = tokio::task::spawn_blocking(move || {
                let written = LeadBrief::write(&config, Path::new(&cwd), &dir, &task);
                (written, dir)
            })
            .await;
            let (written, held) = match written {
                Ok(done) => done,
                Err(why) => {
                    return Started::Refused(RestoreRefused::team_brief(
                        Some(attempt),
                        &why.to_string(),
                    ));
                }
            };
            dir = held;
            let (written, told) = match written {
                Ok(written) => written,
                Err(why) => {
                    return Started::Refused(RestoreRefused::team_brief(Some(attempt), &why));
                }
            };
            brief = Some(written);
            if crate::spawn::admit_seed(daemon.registry, SAVED_TASK_REASON, &told).is_err() {
                return refuse(RestoreRefusal::TaskUnsafe);
            }
            Some(told)
        }
        (task, _) => task,
    };
    let mut env = vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane_id.clone())];
    // Round 7: the launch this start makes, named before it exists, in the
    // fence below and in the agent's launch record (the daemon takes it out
    // of the environment the agent sees).
    let nonce = launch_nonce();
    if let Some(nonce) = &nonce {
        env.push((
            crate::launch_records::ENV_LAUNCH_NONCE.to_string(),
            nonce.clone(),
        ));
    }
    env.push((
        crate::launch_records::ENV_RESTORE_OF.to_string(),
        target.attempt.to_string(),
    ));
    if let Some(shell) = &record.shell {
        env.push(("SHELL".to_string(), shell.clone()));
    }
    let mut token = None;
    // Audit B3: the new conversation id a start over of Claude Code is
    // started under, which its first report must name.
    let mut new_session = None;
    if let (Some(program), Some((shim_dir, _))) = (shim_program, &shim) {
        // Bound to this attempt's confirmation: a shim reached after it ends
        // claims nothing (audit "later slices" 6, S3).
        let lifetime = confirm_timeout().as_secs().saturating_add(TOKEN_SLACK_SECS);
        let Some(minted) = crate::telemetry::shim::mint_token(now_secs(), lifetime) else {
            return refuse(RestoreRefusal::SpawnFailed);
        };
        let Some(path) = shim_dir
            .to_str()
            .and_then(|shim| restore_path(shim, std::env::var_os("PATH").as_deref()))
        else {
            return refuse(RestoreRefusal::Unsupported);
        };
        env.push(("PATH".to_string(), path));
        let [agent_key, session_key, token_key] = match want {
            Want::Resume => crate::telemetry::shim::RESUME_ENV_KEYS,
            Want::StartOver => crate::telemetry::shim::FRESH_ENV_KEYS,
        };
        env.push((agent_key.to_string(), program.to_string()));
        let session = match (&target.session, fresh_spec) {
            (Some(session), _) => Some(session.clone()),
            (None, Some(fresh)) if fresh.new_id_option.is_some() => {
                let Some(id) = new_conversation_id() else {
                    return refuse(RestoreRefusal::SpawnFailed);
                };
                new_session = Some(id.clone());
                Some(id)
            }
            (None, _) => None,
        };
        if let Some(session) = session {
            env.push((session_key.to_string(), session));
        }
        env.push((token_key.to_string(), minted.clone()));
        // PRD #1790 review R1/K1: the daemon's own restore or start over,
        // which nobody chose, tells the shim so; it then refuses, and runs
        // nothing, when the agent's real arguments give it a task or the
        // request cannot be checked or applied (N1).
        if auto {
            env.push((
                crate::telemetry::shim::RESUME_AUTOMATIC_ENV.to_string(),
                "1".to_string(),
            ));
        }
        token = Some(minted);
    }
    // Every start through the shim watches for the conversation the agent
    // reports first: a restore and a Claude Code start over are confirmed by
    // it, and any failure keeps it as evidence of where the agent is
    // (round-4 B2).
    if target.session.is_some() || token.is_some() {
        daemon.registry.watch_restore_session(&pane_id);
    }
    // PRD #1790 Stage 4: a role comes back in its seat, so its record, its
    // token's seat and every client place it in its orchestration again.
    let tab_membership = record.tab_membership();
    let origin = tab_membership.as_ref().map(|_| {
        if fresh_item.kind == crate::interrupted_work::ItemKind::Unit {
            crate::hook_provenance::InstanceOrigin::Dispatched
        } else {
            crate::hook_provenance::InstanceOrigin::Direct
        }
    });
    let opts = SpawnOptions {
        repository: None,
        size: None,
        command: record.command.as_deref(),
        cwd: record.cwd.as_deref(),
        display_name: record.name.as_deref(),
        rows: 24,
        cols: 80,
        env,
        tab_membership: tab_membership.clone(),
        agent_type: record.agent_type.clone(),
        origin,
        // A fresh pane work: the agent comes back as a dashboard pane of its
        // own, which every client shows through the ordinary events.
        work_id: None,
        // PRD #1886 (design 2.3): the kind the pane was spawned with, or, for
        // a record an older daemon wrote without one, the kind its frozen
        // spawn-time fields give; the new launch record keeps it.
        pane_kind: Some(record.pane_kind.unwrap_or_else(|| {
            migrated_pane_kind(
                record,
                tab_membership.as_ref(),
                fresh_item.kind,
                fresh_item.launcher.as_deref(),
            )
        })),
        // Issue #2781: a pane whose conversation comes back is the authoring
        // agent it was started as (a dispatcher, a schedule agent, an add-deck
        // agent): that conversation holds the seed that made it one. A start
        // over begins a new conversation that never saw the seed, so, like a
        // respawn, it comes back with no kind.
        authoring_kind: match want {
            Want::Resume => record.authoring_kind,
            Want::StartOver => None,
        },
    };
    // Round 6 (B1): the fence goes on disk before the agent can exist, as
    // wide as this start could need: the conversations it is asked into or
    // leaves, and, for an agent of a kind a restore exists for (or of a kind
    // not known), every conversation of its kind, since where it ends up is
    // not known yet. It names the launch nonce, which the agent's launch
    // record will carry, so a later daemon can find that agent and lift the
    // fence once it is gone (round 7). Later writes only narrow it.
    let kind = target.agent_type.clone();
    let planned = match want {
        Want::Resume => Fence::new(target.session.iter().cloned()),
        Want::StartOver => Fence::new(
            target
                .old_session
                .iter()
                .cloned()
                .chain(new_session.iter().cloned()),
        ),
    }
    .unknown_unless(false)
    .of(kind.as_ref());
    let mut marker = claim::Marker {
        from: target.attempt.clone(),
        to: None,
        pane: Some(pane_id.clone()),
        launch_nonce: nonce,
        pid: None,
        pid_start: None,
        #[cfg(windows)]
        job: None,
        #[cfg(windows)]
        boot: crate::launch_records::this_boot(),
        sessions: planned.sessions,
        unknown: planned.unknown,
        kind: kind.clone(),
    };
    // PRD #1790 review R4/N4: a client that attaches while this agent waits
    // for its confirmation can tell it is the automatic restore's: the
    // registry records it as it publishes the agent in this pane.
    if auto {
        daemon.registry.auto_restore().expect(&pane_id);
    }
    // Issue #2879: what the agent writes once started is told from what was
    // there before by this time.
    let spawned_at = std::time::SystemTime::now();
    let fenced = fenced_spawn(state_dir, &marker, || {
        let watch = crate::agent_pty::ForkWatch::arm();
        let spawned = daemon.registry.spawn_agent_in(opts, &dir);
        (spawned, watch.forked())
    });
    drop(dir);
    daemon.registry.auto_restore().unexpect(&pane_id);
    let (placed, agent_id) = match fenced {
        Ok((placed, (Ok(id), _))) => (placed, id),
        Ok((placed, (Err(error), forked))) => {
            daemon.registry.unwatch_restore_session(&pane_id);
            tracing::warn!(%error, attempt = %target.attempt, "restore: the agent could not be started");
            // Round 7 (B2): an error is no proof that nothing was left
            // running. A spawn refused after its fork killed the child it
            // started, but not what that child moved out of its process
            // group: the fence lifts only when no child was started, or when
            // the session the child led is seen empty; otherwise it stays,
            // narrowed to that leader so it lifts once the session is gone.
            if failed_spawn_left_nothing(forked.clone()).await {
                lift_marker(placed, state_dir, &target.attempt);
                return refuse(RestoreRefusal::SpawnFailed);
            }
            #[cfg(unix)]
            if let crate::agent_pty::Forked::Child(Some(leader)) = forked {
                marker.pid = Some(leader.pid);
                marker.pid_start = Some(leader.start);
                narrow_marker(&placed, state_dir, &marker);
            }
            #[cfg(windows)]
            if let crate::agent_pty::Forked::Held { job, first } = forked {
                marker.job = Some(job);
                // The job's name goes when its processes are told to end, which
                // this one may not have done yet.
                (marker.pid, marker.pid_start) = (Some(first.0), Some(first.1));
                narrow_marker(&placed, state_dir, &marker);
            }
            return refuse(RestoreRefusal::NotStopped);
        }
        Err(reason) => {
            daemon.registry.unwatch_restore_session(&pane_id);
            return refuse(reason);
        }
    };
    let started = crate::spawn::SpawnedAgent {
        id: agent_id.clone(),
        pane_id: pane_id.clone(),
        role_name: None,
    };
    // Issue #2835: a plain pane whose conversation comes back from a launch
    // record with no kind may have been started as an authoring agent by a
    // daemon that recorded none (before issue #2781). Its kind is not known,
    // so the deck's record of the units it dispatched decides it. A unit's
    // agent and an orchestration role were never started as one, and a
    // start over is a new conversation, whose kind is known: none.
    if want == Want::Resume
        && record.authoring_kind.is_none()
        && fresh_item.kind == crate::interrupted_work::ItemKind::Agent
        && tab_membership.is_none()
    {
        daemon
            .registry
            .note_authoring_kind_unrecorded_off_runtime(&agent_id)
            .await;
    }
    // Audit F4, F4a, round-4 F5: the new agent's session leader, named by
    // the pid and start time the registry read as it spawned it, before
    // anything could reap it, so a stop is proven against that process's
    // session only ([`sweep_session`]). No start time read then: no leader,
    // and no stop can be proven. Round 6 (B2): in the same read, every
    // numeric signal the registry sends that child goes under an authority
    // the stop holds across its sweep and then retires ([`stop_proven`]).
    // On Windows the job that holds the agent and all it starts
    // ([`Stoppable`]).
    let stoppable = Stoppable::of(daemon.registry, &agent_id);
    let new_attempt = agent_id
        .parse::<u64>()
        .ok()
        .and_then(|agent| journal.attempt_id(agent));
    // Round 6 (B1): the fence names the agent's leader and attempt as soon
    // as they are known, so it lifts once that leader is gone. One that
    // cannot be rewritten stays as placed, and its agent is found by the
    // launch nonce it carries (round 7, B1), never by its pane.
    // On Windows the record of that launch says which job holds it.
    marker.to = new_attempt.clone();
    let named = stoppable.name_in(&mut marker);
    if named || new_attempt.is_some() {
        narrow_marker(&placed, state_dir, &marker);
    }
    // Every attached client is told of the new dashboard pane, titled with
    // its name, as an attach start announces its pane (PRD #1223): a TUI that
    // asked the restore question otherwise drew the agent only from its own
    // hooks, under its agent type rather than its name. A start that is then
    // not confirmed is closed through `close_started_agents`, which announces
    // the removal.
    if let Some(started_record) = daemon.registry.agent_record_any(&agent_id) {
        crate::spawn::surface_attach_started_agent(
            daemon.event_tx,
            &started_record,
            record.command.as_deref(),
            Some(daemon.registry.inbox()),
        );
    }
    // A failed start: stop the agent, proven. Record the failure with the
    // agent it started when `failure` is given, or when the stop could not
    // be proven, then with the conversations `fence` says it may be writing
    // to, which no restore enters until that agent is proven gone (audit
    // B2); when the deck does not know which conversation it is in, no
    // restore of an agent of its kind starts until then (round-4 B2). The
    // fence placed before the spawn is lifted once the stop is proven, and
    // otherwise narrowed to `fence`, the same fence the record carries; a
    // marker that cannot be narrowed stays as placed, wider (round 6, B1).
    // Both are written with the restore lock held, so no restore that acts
    // is between its checks and its spawn meanwhile.
    let placed = Mutex::new(Some(placed));
    let fail = |failure: Option<(RestoreFailure, Option<ShimOutcome>)>, fence: Fence, reason| {
        let started = &started;
        let attempt = &target.attempt;
        let work = &record.work;
        let new_attempt = new_attempt.clone();
        let placed = &placed;
        let kind = kind.clone();
        let marker = marker.clone();
        let stoppable = stoppable.clone();
        async move {
            let stopped = stop_proven(daemon, started, stoppable).await;
            // Issue #3029: a start that waited gave the lock up. A daemon
            // that is stopping, or a lock that cannot be taken, does not keep
            // the failure from being recorded.
            if let Err(reason) = park.relock(daemon.registry, journal).await {
                tracing::warn!(%attempt, ?reason, "restore: recording a failed start without the restore lock");
            }
            let fence = fence.of(kind.as_ref());
            let failure = match (failure, stopped) {
                (Some(failure), _) => Some(failure),
                (None, false) => Some((RestoreFailure::Unknown, None)),
                (None, true) => None,
            };
            if let Some((failure, shim)) = failure
                && (failure_refused_for_test()
                    || !record_blocking(
                        journal,
                        vec![Event::RestoreFailed {
                            work: work.clone(),
                            attempt: attempt.clone(),
                            failure,
                            shim,
                            to: new_attempt.clone(),
                            sessions: if stopped {
                                Vec::new()
                            } else {
                                fence.sessions.clone()
                            },
                            unknown_session: !stopped && fence.unknown,
                        }],
                    )
                    .await)
            {
                tracing::warn!(%attempt, "restore: the failure could not be recorded in the work journal");
            }
            if let Some(placed) = placed.lock().unwrap_or_else(|e| e.into_inner()).take() {
                if stopped {
                    lift_marker(placed, state_dir, attempt);
                } else {
                    let marker = claim::Marker {
                        sessions: fence.sessions.clone(),
                        unknown: fence.unknown,
                        ..marker
                    };
                    narrow_marker(&placed, state_dir, &marker);
                }
            }
            Started::Refused(RestoreRefused::new(
                Some(attempt.clone()),
                if stopped {
                    reason
                } else {
                    RestoreRefusal::NotStopped
                },
            ))
        }
    };

    // Issue #3029: the agent asks something before its session starts. Its
    // caller is let go, and with it the restore lock. The shim gave it the
    // conversation it was started for, so its fence narrows to that one (and,
    // for a start over, the one it leaves): a fence of its whole kind would
    // refuse every other restore of that kind until someone answered.
    let mut at_question = || {
        let Some(asked) = park.asked.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        if let Some(placed) = placed.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let marker = claim::Marker {
                unknown: false,
                ..marker.clone()
            };
            narrow_marker(placed, state_dir, &marker);
        }
        let agent = WaitingAgent {
            attempt: target.attempt.clone(),
            agent_id: agent_id.clone(),
            pane_id: pane_id.clone(),
            name: record.name.clone(),
        };
        tracing::info!(
            attempt = %agent.attempt,
            agent_id = %agent.agent_id,
            "restore: the agent waits at a question of its own; going on without it until it is answered"
        );
        held.wait(Waiting {
            agent: agent.clone(),
            to: new_attempt.clone(),
        });
        let _ = asked.send(agent);
    };

    // The conversation the new agent is confirmed in, for the durable edge.
    let (how, close, first, confirmed_session) = match (&target.session, mode) {
        (Some(session), Some(mode)) => {
            let confirmed = confirm(
                daemon.registry,
                daemon.state,
                &pane_id,
                &agent_id,
                session,
                shim.as_ref().map(|(_, acks)| acks).zip(token.as_deref()),
                target
                    .agent_type
                    .as_ref()
                    .and_then(|agent| crate::agent_registry::spec(agent).resume)
                    .and_then(|resume| resume.witness),
                spawned_at,
                confirm_timeout(),
                &mut at_question,
            )
            .await;
            daemon.registry.unwatch_restore_session(&pane_id);
            if let Err(Unconfirmed {
                failure,
                shim: shim_outcome,
                seen,
                at_question,
            }) = confirmed
            {
                tracing::info!(
                    attempt = %target.attempt,
                    ?failure,
                    shim = ?shim_outcome,
                    requested = %session,
                    seen = ?seen,
                    at_question,
                    "restore: the agent did not come back into its conversation; stopping it"
                );
                // Round-4 B2: where it went when it reported, else unknown.
                let fence = Fence::new(std::iter::once(session.clone()).chain(seen.clone()))
                    .unknown_unless(seen.is_some());
                // Issue #3023: an agent that waited at its own question did
                // not fail to resume. No failure is recorded, so its
                // conversation stays offered for Restore.
                if at_question {
                    return fail(None, fence, RestoreRefusal::StartupQuestion).await;
                }
                // Review R1: the shim refused an automatic restore's request,
                // and ran nothing, because the agent's command gives it a
                // task.
                let refusal = match shim_outcome {
                    Some(ShimOutcome::CommandPrompt) => RestoreRefusal::CommandPrompt,
                    // PRD #2828: its program never ran.
                    Some(ShimOutcome::ProgramNotStarted) => RestoreRefusal::ProgramNotStarted,
                    _ => RestoreRefusal::NotResumed,
                };
                return fail(Some((failure, shim_outcome)), fence, refusal).await;
            }
            if let Err(reason) = park.relock(daemon.registry, journal).await {
                return fail(None, Fence::new([session.clone()]), reason).await;
            }
            (
                RestoredHow::Resumed,
                CloseHow::Restored,
                Some((
                    RESTART_NOTE_REASON,
                    note.clone().unwrap_or_else(|| mode.note().to_string()),
                )),
                Some(session.clone()),
            )
        }
        _ => {
            let mut confirmed_session = None;
            if let (Some(fresh), Some((_, acks)), Some(token)) =
                (fresh_spec, shim.as_ref(), token.as_deref())
            {
                // Review (Qodo #4): an agent started without a new id, of a
                // kind that reports its conversation before its prompt, is
                // checked against the old one when the deck knows it.
                let old_session = target.old_session.as_deref().filter(|_| {
                    new_session.is_none()
                        && target.agent_type.as_ref().is_some_and(|agent| {
                            crate::agent_registry::spec(agent).first_hook
                                == crate::agent_registry::FirstHook::BeforePrompt
                        })
                });
                let checked = confirm_fresh(
                    daemon.registry,
                    daemon.state,
                    &pane_id,
                    &agent_id,
                    (acks, token),
                    new_session.as_deref(),
                    old_session,
                    confirm_timeout(),
                    &mut at_question,
                )
                .await;
                daemon.registry.unwatch_restore_session(&pane_id);
                match checked {
                    Ok(seen) => confirmed_session = seen,
                    Err(Unfresh { reason, seen }) => {
                        tracing::info!(
                            attempt = %target.attempt,
                            program = fresh.program,
                            ?reason,
                            seen = ?seen,
                            "restore: the started-over agent was not started fresh; stopping it"
                        );
                        // Only an unproven stop is recorded: the item stays
                        // as it was, its verdict unchanged.
                        let fence =
                            Fence::new(target.old_session.iter().cloned().chain(seen.clone()))
                                .unknown_unless(seen.is_some());
                        return fail(None, fence, reason).await;
                    }
                }
                if let Err(reason) = park.relock(daemon.registry, journal).await {
                    let known = confirmed_session.is_some();
                    let fence = Fence::new(confirmed_session).unknown_unless(known);
                    return fail(None, fence, reason).await;
                }
            }
            (
                RestoredHow::StartedOver,
                CloseHow::StartedOver,
                task.map(|task| (SAVED_TASK_REASON, task)),
                confirmed_session,
            )
        }
    };
    let first_message_posted = match &first {
        Some((reason, body)) => {
            !seed_post_refused_for_test(reason)
                && crate::spawn::post_seed(daemon.registry, &pane_id, &agent_id, reason, body)
                    .is_ok()
        }
        None => true,
    };
    // Review R#4: a restored agent that did not get its restart note does not
    // know the deck restarted. It is stopped again, and the item stays listed
    // as it was, for the person to try again. Review (Qodo #2): the same for
    // a started-over unit that did not get its saved task: it would sit
    // there with nothing to do while its work was closed as started over.
    if !first_message_posted {
        let refusal = match how {
            RestoredHow::Resumed => RestoreRefusal::NoteNotDelivered,
            RestoredHow::StartedOver => RestoreRefusal::TaskNotDelivered,
        };
        tracing::warn!(
            attempt = %target.attempt,
            ?refusal,
            "restore: the first message could not be posted; stopping the started agent"
        );
        let known = confirmed_session.is_some();
        let fence = Fence::new(confirmed_session).unknown_unless(known);
        return fail(None, fence, refusal).await;
    }
    // The new agent's own record of that conversation, for the restart after
    // this one: Codex and Antigravity report none before their first prompt.
    // On disk before the link: one that cannot be written would be lost at
    // the next restart, so it is a failure of the restore as a link that
    // cannot be written is.
    let session_kept = match (&confirmed_session, &target.agent_type) {
        (Some(session), Some(agent)) => {
            daemon
                .registry
                .session_confirmed(&agent_id, session, agent, SESSION_HANDOFF)
                .await
        }
        _ => true,
    };
    // Audit B1: the successor link, with the conversation it was confirmed
    // in, is written and waited for before the closing events and before
    // the claims are released: every later check, in any daemon, finds the
    // new agent in that conversation from it. One that cannot be written is
    // a safety failure, not a handoff: the agent is stopped again.
    let edge_written = match &new_attempt {
        Some(to) if session_kept && !edge_refused_for_test() => {
            record_blocking(
                journal,
                vec![Event::AttemptRestored {
                    work: record.work.clone(),
                    from: target.attempt.clone(),
                    to: to.clone(),
                    how,
                    session: confirmed_session.clone(),
                    auto,
                    task_held: auto && target.wants_task,
                }],
            )
            .await
        }
        _ => false,
    };
    if !edge_written {
        tracing::warn!(
            attempt = %target.attempt,
            session_kept,
            "restore: the restored agent's conversation or successor link could not be \
             recorded; stopping it"
        );
        let known = confirmed_session.is_some();
        let fence = Fence::new(confirmed_session).unknown_unless(known);
        return fail(None, fence, RestoreRefusal::NotRecorded).await;
    }
    // Round 6 (B1): the successor link now holds the agent in its
    // conversation, so the fence placed before the spawn is lifted. One that
    // cannot be removed stays until the agent is gone, fail-closed.
    if let Some(placed) = placed.lock().unwrap_or_else(|e| e.into_inner()).take() {
        lift_marker(placed, state_dir, &target.attempt);
    }
    // PRD #1790 Stage 4: the role is held again, so its orchestrator can
    // delegate to it and its reports find their way, as a role a client
    // starts is registered once its spawn is published.
    if let Some(crate::agent_pty::TabMembership::Orchestration {
        name,
        role_name,
        is_start_role,
        orchestration_cwd,
        display_title,
        orchestration_id: Some(instance),
        ..
    }) = &tab_membership
        && daemon.registry.agent_is_live(&agent_id)
    {
        let identity = crate::state::OrchestrationIdentity {
            id: instance.clone(),
            name: name.clone(),
        };
        // e2e only: the agent is published and its role not registered yet.
        #[cfg(feature = "e2e")]
        if auto {
            crate::task_completion::e2e_seams::pause_for(
                "auto-restore-role-registration",
                role_name,
            )
            .await;
        }
        // Issue #929 (review R1): an on-demand instance is taken as the
        // instance it was under the guard it is registered under, so a
        // report or follow-up that reaches it before anything lists the
        // orchestration's instances already finds it one.
        let instance_names = crate::state::on_demand::instance_role_names_for(
            orchestration_cwd.as_deref().or(record.cwd.as_deref()),
            name,
            role_name,
        )
        .await;
        let mut state = daemon.state.write().await;
        // Review (PR #2778, F4): the liveness check above ran before the
        // config read and the e2e pause, so a stop could have taken the agent
        // down since — and a stop's own unregistration found nothing to
        // remove then. Checked again under the guard a stop unregisters
        // under, so a stopped agent's role and instance are not put back.
        if !daemon.registry.agent_is_live_on_pane(&agent_id, &pane_id) {
            tracing::info!(
                agent_id = %agent_id,
                "restore: the restored agent stopped before its role was registered; not \
                 registering it"
            );
        } else {
            state.record_orchestration_title(
                &identity,
                display_title.as_deref(),
                orchestration_cwd
                    .as_deref()
                    .or(record.cwd.as_deref())
                    .unwrap_or_default(),
            );
            state.register_orchestration_role(
                &pane_id,
                role_name,
                *is_start_role,
                identity.clone(),
                record.cwd.as_deref(),
            );
            // As a dispatch records it (issue #1395).
            if let Some(path) = brief.take().and_then(LeadBrief::keep) {
                state.record_orchestration_context(&identity, path);
            }
            if let Some(names) = instance_names {
                state.adopt_restored_instances(&identity, &names);
            }
        }
    }
    // A live lead was told of the file, so it stays. For one that stopped, no
    // cleanup would remove it, and dropping it does.
    if daemon.registry.agent_is_live_on_pane(&agent_id, &pane_id) {
        brief.and_then(LeadBrief::keep);
    }
    // Review (Qodo #5): the item's works are closed by the caller once every
    // agent the request selected was handled ([`settle_item`]): closing them
    // here would leave the next selected agent of the same item refused as
    // no longer listed. The successor link written above already holds this
    // agent's conversation, and the request's restore lock keeps any other
    // request from acting meanwhile.
    drop((held, claims));
    Started::Done(
        RestoredAgent {
            attempt: target.attempt,
            agent_id,
            pane_id,
            name: record.name.clone(),
            first_message_posted,
            recorded: false,
        },
        Closing { works, how: close },
    )
}

/// What a restart note adds for the agent `record` restores into `pane`:
/// PRD #1790 decision D8's count of the reports kept for an orchestrator or
/// dispatcher ([`crate::team_restore::kept_reports_for`]), and a restored
/// role's or unit's place ([`crate::team_restore::restart_facts`]). Nothing
/// when the journal cannot be read; no count when the store cannot be.
async fn note_extras(
    daemon: &Daemon<'_>,
    journal: &WorkJournal,
    record: &LaunchRecord,
    pane: &str,
    auto: bool,
) -> (usize, Option<String>) {
    let store = crate::team_restore::reads_reports(record)
        .then(|| daemon.registry.inbox().retained_store())
        .flatten();
    let journal = journal.clone();
    let record = record.clone();
    let pane = pane.to_string();
    tokio::task::spawn_blocking(move || {
        journal.flush();
        let Ok(read) = journal.read() else {
            return (0, None);
        };
        let kept = store.map_or(0, |store| {
            let kept = store.kept_reports();
            crate::team_restore::kept_reports_for(&read.lines, &kept.reports, &record.work)
        });
        let state_dir = journal.state_dir();
        let record_of = |attempt: &AttemptId| {
            crate::launch_records::read_attempt(state_dir?, attempt)
                .ok()
                .flatten()
        };
        let mut facts = crate::team_restore::restart_facts(&read.lines, &record, &pane, &record_of);
        // Issue #2951: a restored orchestrator remembers its idle instances as
        // open, and the restart left them stopped. Only the automatic restore
        // says so: a person restoring by hand may be bringing them back too.
        if auto
            && let (Some(facts), Some(state_dir), Some(true)) = (
                facts.as_mut(),
                state_dir,
                record.seat.as_ref().map(|seat| seat.is_start_role),
            )
        {
            facts.push_str(&crate::team_restore::idle_left_sentence(
                crate::auto_restore::idle_teammates_left(state_dir, &read.lines, &record),
            ));
        }
        (kept, facts)
    })
    .await
    .unwrap_or((0, None))
}

/// What a start that succeeded leaves its caller to close: the item's works,
/// as the start's own fresh read found them, and how.
struct Closing {
    works: Vec<WorkId>,
    how: CloseHow,
}

/// Review (Qodo #5): once every agent a request selected was handled, close
/// the item `item` ([`close_item`]) when a fresh read finds every
/// interrupted attempt of it brought back, and leave it listed otherwise.
/// Answers [`RestoredAgent::recorded`]: whether the close was written, or,
/// with an agent of the item still interrupted, `true` (the successor links
/// already written are what the list reads); `false` when the journal could
/// not be read to tell.
async fn settle_item(journal: &WorkJournal, item: &WorkId, closing: Closing) -> bool {
    let reader = journal.clone();
    let root = item.clone();
    let back = tokio::task::spawn_blocking(move || {
        let read = reader.read().ok()?;
        if read.stats.truncated {
            return None;
        }
        Some(crate::interrupted_work::every_interrupted_attempt_restored(
            &read,
            &root,
            |run| reader.run_is_live(run),
        ))
    })
    .await
    .ok()
    .flatten();
    match back {
        Some(true) => close_item(journal, &closing.works, closing.how).await,
        Some(false) => true,
        None => false,
    }
}

/// Write `closed` with `how` on each of `works`, the item's: answers whether
/// it was recorded, so the item leaves the list. Blocking on the journal.
async fn close_item(journal: &WorkJournal, works: &[WorkId], how: CloseHow) -> bool {
    let events: Vec<Event> = works
        .iter()
        .map(|work| Event::Closed {
            work: work.clone(),
            how,
        })
        .collect();
    record_blocking(journal, events).await
}

/// Round-4 B2: the conversations an agent a failed start could not be
/// proven to have stopped may be writing to: the one asked for, and the one
/// it reported or was confirmed in, when it did; and whether the one it is
/// in is not known.
#[derive(Debug, Clone, Default)]
struct Fence {
    sessions: Vec<String>,
    unknown: bool,
}

impl Fence {
    fn new(sessions: impl IntoIterator<Item = String>) -> Self {
        let mut out: Vec<String> = Vec::new();
        for session in sessions {
            if !out.contains(&session) {
                out.push(session);
            }
        }
        Fence {
            sessions: out,
            unknown: false,
        }
    }

    /// Unknown, unless the agent reported or was confirmed in a
    /// conversation.
    fn unknown_unless(mut self, known: bool) -> Self {
        self.unknown = !known;
        self
    }

    /// The fence an agent of `kind` needs: one whose conversation is not
    /// known fences every conversation of its kind only when a restore of
    /// that kind exists (no restore of another kind can enter one of its
    /// conversations); of a kind not known, it does.
    fn of(mut self, kind: Option<&AgentType>) -> Self {
        let restorable = kind.is_none_or(|kind| crate::agent_registry::spec(kind).resume.is_some());
        self.unknown &= restorable;
        self
    }
}

/// Round 7 (B2): whether a spawn that returned an error left nothing
/// running: it started no child (`forked`), or the session the child it
/// started led is seen empty ([`sweep_session`], which signals nothing once
/// that leader is gone, as it is after a refused spawn reaped it). A child
/// whose pid or start time was not read proves nothing. On Windows the job the
/// child was put in says it.
async fn failed_spawn_left_nothing(forked: crate::agent_pty::Forked) -> bool {
    tokio::task::spawn_blocking(move || {
        #[cfg(unix)]
        {
            spawn_left_nothing(&OsView, forked, STOP_PROOF_BOUND, CONFIRM_POLL)
        }
        #[cfg(windows)]
        match forked {
            crate::agent_pty::Forked::Nothing => true,
            crate::agent_pty::Forked::Child(_) => false,
            crate::agent_pty::Forked::Held { job, first } => {
                crate::platform::proc::end_job(&job, Some(first), STOP_PROOF_BOUND)
            }
        }
    })
    .await
    .unwrap_or(false)
}

/// [`failed_spawn_left_nothing`] through `view`, blocking.
#[cfg(unix)]
fn spawn_left_nothing<V: ProcessView>(
    view: &V,
    forked: crate::agent_pty::Forked,
    bound: Duration,
    poll: Duration,
) -> bool {
    match forked {
        crate::agent_pty::Forked::Nothing => true,
        crate::agent_pty::Forked::Child(None) => false,
        crate::agent_pty::Forked::Child(Some(leader)) => sweep_session(view, leader, bound, poll),
    }
}

/// Round 6 (B1): place `marker` in the claims directory of `state_dir`,
/// durably, and only then `spawn`. A marker that cannot be placed starts
/// nothing: refused `spawn-failed`, so no restore or start over starts an
/// agent without its fence on disk.
fn fenced_spawn<T>(
    state_dir: &Path,
    marker: &claim::Marker,
    spawn: impl FnOnce() -> T,
) -> Result<(claim::Placed, T), RestoreRefusal> {
    match claim::place_marker(state_dir, marker) {
        Ok(placed) => Ok((placed, spawn())),
        Err(error) => {
            tracing::warn!(
                %error,
                attempt = %marker.from,
                "restore: the fence for the agent could not be written to the state directory; \
                 nothing was started"
            );
            Err(RestoreRefusal::SpawnFailed)
        }
    }
}

/// Round 6 (B1): narrow a placed fence marker to `marker`; one that cannot
/// be rewritten stays as it was, which fences no less.
fn narrow_marker(placed: &claim::Placed, state_dir: &Path, marker: &claim::Marker) {
    let narrowed = if narrow_refused_for_test() {
        Err(std::io::Error::other("refused for a test"))
    } else {
        placed.narrow(state_dir, marker)
    };
    if let Err(error) = narrowed {
        tracing::warn!(
            %error,
            attempt = %marker.from,
            pane = ?marker.pane,
            "restore: a fence marker could not be narrowed; it stays as wide as it was placed"
        );
    }
}

/// Round 6 (B1): lift a placed fence marker once its start left no agent
/// behind. One that cannot be removed stays until the agent it names is
/// proven gone, and is logged.
fn lift_marker(placed: claim::Placed, state_dir: &Path, attempt: &AttemptId) {
    if let Err(error) = placed.lift(state_dir) {
        tracing::warn!(
            %error,
            %attempt,
            "restore: a fence marker could not be removed; it stays until the agent it names is gone"
        );
    }
}

/// Whether narrowing a placed fence marker fails on purpose: in an e2e
/// build only, when `DOT_AGENT_DECK_TEST_RESTORE_REFUSE_NARROW` is `1`, so
/// lane 1 can reach a fence that only its pre-spawn marker holds (round 6,
/// B1).
fn narrow_refused_for_test() -> bool {
    cfg!(feature = "e2e")
        && std::env::var("DOT_AGENT_DECK_TEST_RESTORE_REFUSE_NARROW").as_deref() == Ok("1")
}

/// Whether the failure record's write fails on purpose: in an e2e build
/// only, when `DOT_AGENT_DECK_TEST_RESTORE_REFUSE_FAILURE` is `1`, so lane 1
/// can reach the path an unproven stop whose `restore_failed` cannot be
/// written takes (round-4 B2).
fn failure_refused_for_test() -> bool {
    cfg!(feature = "e2e")
        && std::env::var("DOT_AGENT_DECK_TEST_RESTORE_REFUSE_FAILURE").as_deref() == Ok("1")
}

/// Whether the successor link's write fails on purpose: in an e2e build
/// only, when `DOT_AGENT_DECK_TEST_RESTORE_REFUSE_EDGE` is `1`, so lane 1
/// can reach the path a journal that cannot take it takes (audit B1).
fn edge_refused_for_test() -> bool {
    cfg!(feature = "e2e")
        && std::env::var("DOT_AGENT_DECK_TEST_RESTORE_REFUSE_EDGE").as_deref() == Ok("1")
}

/// A new conversation id for a start over that names one (audit B3): a
/// random version-4 UUID in canonical lowercase form, `None` without OS
/// randomness.
fn new_conversation_id() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// What the stop of an agent a restore or start over just started can be proven
/// by ([`stop_proven`]): its session's leader and the authority over the
/// signals sent to it, or on Windows the job that holds it.
#[derive(Clone)]
struct Stoppable {
    #[cfg(unix)]
    by: Option<(crate::platform::proc::SessionMember, Arc<SignalAuthority>)>,
    /// The job, and the agent's first process by pid and start time.
    #[cfg(windows)]
    by: Option<(String, (u32, u64))>,
}

impl Stoppable {
    #[cfg(unix)]
    fn of(registry: &AgentPtyRegistry, agent_id: &str) -> Self {
        let by =
            registry
                .put_signals_under_authority(agent_id)
                .and_then(|(pid, start, authority)| {
                    let start = start?;
                    Some((
                        crate::platform::proc::SessionMember { pid, start },
                        authority,
                    ))
                });
        Self { by }
    }

    #[cfg(windows)]
    fn of(registry: &AgentPtyRegistry, agent_id: &str) -> Self {
        Self {
            by: registry.job_of(agent_id),
        }
    }

    /// Name the agent in `marker`, where that says more than its attempt does.
    fn name_in(&self, marker: &mut claim::Marker) -> bool {
        #[cfg(unix)]
        {
            let leader = self.by.as_ref().map(|(leader, _)| *leader);
            marker.pid = leader.map(|leader| leader.pid);
            marker.pid_start = leader.map(|leader| leader.start);
            leader.is_some()
        }
        #[cfg(windows)]
        {
            let _ = marker;
            false
        }
    }
}

/// Audit F4, round-4 F5: stop an agent a restore or start over just
/// started. The processes in the session its `leader` leads are killed
/// first, while that leader is there to show the session is still the
/// launch's ([`sweep_session`]), then the agent is retired as `StopAgent`
/// would close it ([`crate::spawn::close_started_agents`]). Round 6 (B2): the
/// sweep runs with the child's signal `authority` held and retires it before
/// letting go ([`sweep_then_retire`]), so from the moment the sweep begins
/// none of the registry's teardowns sends that child a signal by number,
/// whether it is in the registry or a concurrent close or shutdown has
/// already taken it out. The authority orders those signals against the
/// sweep: a teardown signals before the sweep takes it, or finds the signals
/// retired after. It does not check the identity of a signal sent before
/// the sweep, which goes to the child's pid as the registry holds it, as an
/// ordinary close's does. `true` only when that session
/// was seen with no process left that can run; `false` when the leader was
/// not known, the session could not be read, a process in it could not be
/// signalled or attributed to the launch, or one stayed in it past
/// [`STOP_PROOF_BOUND`]. Without a known leader there is no sweep, and the
/// close is the stop.
///
/// On Windows every process of the job that holds the agent is ended, and the
/// answer is whether none of them runs any more.
async fn stop_proven(
    daemon: &Daemon<'_>,
    started: &crate::spawn::SpawnedAgent,
    stoppable: Stoppable,
) -> bool {
    let close = || {
        crate::spawn::close_started_agents(
            daemon.registry,
            Some(daemon.state),
            Some(daemon.event_tx),
            std::slice::from_ref(started),
        )
    };
    let Some(by) = stoppable.by else {
        close().await;
        return false;
    };
    // In an e2e build only: `DOT_AGENT_DECK_TEST_RESTORE_SKIP_SWEEP=1` leaves
    // what the close did not stop running and answers unproven, so lane 1
    // can reach an unproven stop deterministically (audit B2).
    #[cfg(feature = "e2e")]
    if std::env::var("DOT_AGENT_DECK_TEST_RESTORE_SKIP_SWEEP").as_deref() == Ok("1") {
        close().await;
        return false;
    }
    #[cfg(unix)]
    let swept = {
        let (leader, authority) = by;
        let held = Arc::clone(&authority);
        let swept = tokio::task::spawn_blocking(move || {
            sweep_then_retire(&OsView, leader, STOP_PROOF_BOUND, CONFIRM_POLL, &held)
        })
        .await
        .unwrap_or(false);
        // A sweep task that panicked retired nothing: nothing is signalled after
        // it either.
        authority.retire_after(|| ());
        swept
    };
    #[cfg(windows)]
    let swept = {
        let (job, first) = by;
        tokio::task::spawn_blocking(move || {
            crate::platform::proc::end_job(&job, Some(first), STOP_PROOF_BOUND)
        })
        .await
        .unwrap_or(false)
    };
    close().await;
    swept
}

/// Round 5 (N1), round 6 (B2): the stop of an agent whose session `leader`
/// is known: [`sweep_session`] with the child's signal `authority` held,
/// then that authority retired before it is let go
/// ([`SignalAuthority::retire_after`]), whether the sweep proved the stop or
/// not (an unproven one stays unproven: `not-stopped` and a fence). Answers
/// the sweep's answer.
#[cfg(unix)]
fn sweep_then_retire<V: ProcessView>(
    view: &V,
    leader: crate::platform::proc::SessionMember,
    bound: Duration,
    poll: Duration,
    authority: &SignalAuthority,
) -> bool {
    authority.retire_after(|| sweep_session(view, leader, bound, poll))
}

/// Audit F4a: what [`sweep_session`] reads of processes and how it signals
/// one, so a test can stand in for the OS.
#[cfg(unix)]
trait ProcessView {
    type Handle;
    /// The session this daemon is in.
    fn own_session(&self) -> Option<u32>;
    /// What holds `pid` now, named by its start time whether it runs, is
    /// stopped, or exited and waits to be reaped (it holds the pid until
    /// then).
    fn probe(&self, pid: u32) -> crate::platform::proc::ProcessProbe;
    /// Whether a pid that is a session's id can be handed to another process
    /// only once that session is empty (Linux).
    fn reissue_proves_empty(&self) -> bool;
    /// The session's members that can still run, each named by pid and
    /// start time.
    fn members(&self, sid: u32) -> Option<Vec<crate::platform::proc::SessionMember>>;
    /// A handle on whichever process holds `pid` now
    /// ([`crate::platform::proc::Opened`]).
    fn open(&self, pid: u32) -> crate::platform::proc::Opened<Self::Handle>;
    /// The start time and session of the process `handle` names, read after
    /// it was opened.
    fn identity(&self, handle: &Self::Handle) -> Option<(u64, u32)>;
    /// `SIGSTOP` through `handle`.
    fn stop(&self, handle: &Self::Handle);
    /// `SIGKILL` through `handle`.
    fn kill(&self, handle: &Self::Handle);
}

/// The OS, as [`sweep_session`] sees it.
#[cfg(unix)]
struct OsView;

#[cfg(unix)]
impl ProcessView for OsView {
    type Handle = crate::platform::proc::ProcessHandle;

    fn own_session(&self) -> Option<u32> {
        crate::platform::proc::session_of(std::process::id())
    }

    fn probe(&self, pid: u32) -> crate::platform::proc::ProcessProbe {
        crate::platform::proc::probe_process_held(pid)
    }

    fn reissue_proves_empty(&self) -> bool {
        cfg!(target_os = "linux")
    }

    fn members(&self, sid: u32) -> Option<Vec<crate::platform::proc::SessionMember>> {
        crate::platform::proc::session_members(sid)
    }

    fn open(&self, pid: u32) -> crate::platform::proc::Opened<Self::Handle> {
        crate::platform::proc::ProcessHandle::open(pid)
    }

    fn identity(&self, handle: &Self::Handle) -> Option<(u64, u32)> {
        let pid = handle.pid();
        Some((
            crate::platform::proc::process_start_of(pid)?,
            crate::platform::proc::session_of(pid)?,
        ))
    }

    fn stop(&self, handle: &Self::Handle) {
        handle.stop();
    }

    fn kill(&self, handle: &Self::Handle) {
        handle.kill();
    }
}

/// Audit F4, F4a, round-4 F5: kill every process in the session `leader`
/// leads, `leader` last, until no process in it can run or `bound` passes;
/// `true` when it was seen so.
///
/// **The launch's own generation of that session is what is signalled**,
/// outside the bare-pid window below. A
/// listing of the session's members counts only when the leader, by pid and
/// start time, was there both before and after it (running, stopped, or
/// exited and not yet reaped): a session id is not handed out again while
/// the process it names holds it, so every member listed then is the
/// launch's. The leader is stopped (`SIGSTOP`) first, so it neither starts
/// more processes nor exits and is reaped while the others are killed, and
/// it is killed once it is the only member left. A member is signalled only
/// through a handle opened on it whose process still has the start time it
/// was listed with and is still in the session; on Linux that handle is a
/// pidfd, and a member no pidfd could be opened on (other than a kernel
/// without the call) is not signalled at all, so the session is not seen
/// empty. With no pidfd (macOS, a kernel before 5.3) the signal goes to the
/// pid, and a pid reissued in the short window after that check is the
/// residual `docs/develop/agent-restore.md` names.
///
/// **Once the leader is seen gone, nothing more is signalled**: members still listed
/// under its number cannot be told from a later session that reused it, so
/// the sweep only waits for the session to be seen empty, and otherwise
/// answers unproven. On Linux, the leader's pid held by a process with
/// another start time means the session emptied before (the kernel hands out
/// no pid that is still a session's id), which answers stopped without a
/// signal; elsewhere it answers unproven. A member that started before the
/// leader cannot be of this launch, and is never signalled. The daemon's own
/// session is never swept, and a session seen empty is not swept again.
#[cfg(unix)]
fn sweep_session<V: ProcessView>(
    view: &V,
    leader: crate::platform::proc::SessionMember,
    bound: Duration,
    poll: Duration,
) -> bool {
    use crate::platform::proc::{Opened, ProcessProbe};
    let sid = leader.pid;
    if view.own_session() == Some(sid) {
        return false;
    }
    let deadline = Instant::now() + bound;
    let present =
        || matches!(view.probe(sid), ProcessProbe::Started(start) if start == leader.start);
    // The leader, stopped, once a handle on it could be had.
    let mut held: Option<V::Handle> = None;
    let mut first = true;
    loop {
        if !first {
            if Instant::now() >= deadline {
                // The stopped leader is not left behind, while it is still
                // the one that was stopped.
                if let Some(handle) = &held
                    && present()
                {
                    view.kill(handle);
                }
                return false;
            }
            std::thread::sleep(poll);
        }
        first = false;
        match view.probe(sid) {
            ProcessProbe::Started(start) if start == leader.start => {}
            ProcessProbe::Started(_) => return view.reissue_proves_empty(),
            // Gone: what is listed under its number is not attributable.
            ProcessProbe::Absent | ProcessProbe::Exited => {
                if view.members(sid).is_some_and(|members| members.is_empty()) {
                    return true;
                }
                continue;
            }
            ProcessProbe::Unknown => continue,
        }
        if held.is_none()
            && let Opened::Handle(handle) = view.open(sid)
            && view.identity(&handle) == Some((leader.start, sid))
        {
            view.stop(&handle);
            held = Some(handle);
        }
        let listed = view.members(sid);
        if !present() {
            continue;
        }
        let Some(listed) = listed else {
            continue;
        };
        if listed.is_empty() {
            return true;
        }
        let others: Vec<_> = listed.iter().filter(|m| m.pid != sid).collect();
        if others.is_empty() {
            match &held {
                Some(handle) => view.kill(handle),
                None => {
                    if let Opened::Handle(handle) = view.open(sid)
                        && view.identity(&handle) == Some((leader.start, sid))
                    {
                        view.kill(&handle);
                    }
                }
            }
            continue;
        }
        for member in others {
            if member.start < leader.start {
                continue;
            }
            if let Opened::Handle(handle) = view.open(member.pid)
                && view.identity(&handle) == Some((member.start, sid))
            {
                view.kill(&handle);
            }
        }
    }
}

/// Write `events`, waiting for each, on the blocking pool; `true` when all
/// were written.
async fn record_blocking(journal: &WorkJournal, events: Vec<Event>) -> bool {
    let journal = journal.clone();
    tokio::task::spawn_blocking(move || {
        let mut all = true;
        for event in events {
            if let Err(error) = journal.try_record(event) {
                tracing::warn!(?error, "restore: could not record");
                all = false;
            }
        }
        all
    })
    .await
    .unwrap_or(false)
}

/// Why [`confirm`] gave up: the failure the journal records, what the shim
/// had done with the request then ([`crate::telemetry::shim::ack_outcome`],
/// `None` without a request), and for a different conversation the one the
/// agent reported.
#[derive(Debug)]
struct Unconfirmed {
    failure: RestoreFailure,
    shim: Option<ShimOutcome>,
    seen: Option<String>,
    /// Issue #3023: the agent exited, or its time ran out, after the shim
    /// had resumed it and it was seen at a question of its own
    /// ([`Clock::asked`]), which says nothing of its conversation.
    at_question: bool,
}

/// Issue #3029: how often the confirmation looks at an agent that waits at a
/// question of its own, for as long as nobody answers it.
const QUESTION_POLL: Duration = Duration::from_millis(250);

/// The time an agent has to confirm its start, and whether it waits at a
/// question it asks before its session starts, such as whether to trust its
/// folder (PRD #2905). Issue #3029: time at the question does not count, and
/// the whole bound runs again once it is answered.
struct Clock<'a> {
    state: &'a crate::state::SharedState,
    pane: &'a str,
    agent_id: &'a str,
    bound: Duration,
    deadline: Instant,
    /// It was seen at a question once the shim had applied its request. Kept
    /// once seen: whatever ends the start after that, short of the agent
    /// reporting another conversation or saying it lacks this one, may be the
    /// person's answer (declining, say) and says nothing of the conversation
    /// (issue #3023). A restore tried again asks nothing the person answered,
    /// and then fails for its own reason.
    asked: bool,
}

impl<'a> Clock<'a> {
    fn new(
        state: &'a crate::state::SharedState,
        pane: &'a str,
        agent_id: &'a str,
        bound: Duration,
    ) -> Self {
        Self {
            state,
            pane,
            agent_id,
            bound,
            deadline: Instant::now() + bound,
            asked: false,
        }
    }

    /// Whether the agent waits at its question now; `applied` once the shim
    /// applied its request, before which a question is not waited at.
    async fn asking(&mut self, applied: bool) -> bool {
        let asking = applied
            && self
                .state
                .read()
                .await
                .startup_question_session(self.pane, self.agent_id)
                .is_some();
        if asking {
            self.asked = true;
            self.deadline = Instant::now() + self.bound;
        }
        asking
    }

    fn ran_out(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

/// Wait at most `bound` for the agent `agent_id` in `pane` to report its
/// first attested session, and answer whether it is `session`. Gives up
/// early on a refused acknowledgement from the shim (`ack`: the held
/// directory and the request's token, read with
/// [`crate::telemetry::shim::ack_state`]) and on the agent exiting. An
/// acknowledgement only says the shim gave the arguments; the session the
/// agent attests is what confirms.
///
/// #2492: for an agent with a store `witness` (Codex and Antigravity,
/// which report nothing before their first prompt), a line the agent
/// appends to the witness file after the shim applied the resume confirms
/// too ([`crate::resume_witness`]): the file and its length at the agent's
/// start are the ones the applied acknowledgement names. #2629: a line there
/// saying the agent does not have the conversation gives up at once
/// ([`RestoreFailure::ConversationNotFound`]). An attested session that
/// comes first still decides, a different one failing as before.
///
/// Issue #2879: for a witness whose agent also keeps a writer lock on the
/// conversation ([`crate::agent_registry::StoreWitness::writer_lock`], Codex
/// 0.169.0 and later, which write no line before a prompt), that lock
/// written at or after `spawned_at`, when the agent was started, confirms
/// too ([`crate::resume_witness::WriterLock`]).
///
/// Issue #3029: an agent seen at a question it asks before its session starts
/// is waited for until it is answered ([`Clock`]); `at_question` is called
/// each time it is seen there. One that ends after that is told apart
/// ([`Unconfirmed::at_question`], issue #3023).
#[allow(clippy::too_many_arguments)]
async fn confirm(
    registry: &AgentPtyRegistry,
    state: &crate::state::SharedState,
    pane: &str,
    agent_id: &str,
    session: &str,
    ack: Option<(&crate::platform::trusted_dir::TrustedDir, &str)>,
    witness: Option<&'static crate::agent_registry::StoreWitness>,
    spawned_at: std::time::SystemTime,
    bound: Duration,
    at_question: &mut (dyn FnMut() + Send),
) -> Result<(), Unconfirmed> {
    use crate::telemetry::shim::{AckState, ack_outcome, ack_state, ack_witness};
    // `asked`: the shim had applied the request then, and its files may have
    // been retired since ([`crate::telemetry::shim::retire_expired`]).
    let give_up = |asked: bool, failure, seen| Unconfirmed {
        failure,
        shim: if asked {
            Some(ShimOutcome::Resumed)
        } else {
            ack.map(|(acks, token)| ack_outcome(acks, token))
        },
        seen,
        at_question: false,
    };
    let mut clock = Clock::new(state, pane, agent_id, bound);
    // Opened once, from the applied acknowledgement; `Some(None)` when it
    // named no file that could be watched.
    let mut watch: Option<Option<crate::resume_witness::WitnessWatch>> = None;
    // Issue #2879: the conversation's writer lock, found from the same file.
    let mut lock: Option<crate::resume_witness::WriterLock> = None;
    loop {
        if let Some((generation, seen)) = registry.restore_session_seen(pane)
            && generation == agent_id
        {
            return if seen == session {
                Ok(())
            } else {
                Err(give_up(
                    clock.asked,
                    RestoreFailure::SessionMismatch,
                    Some(seen),
                ))
            };
        }
        if let Some((acks, token)) = ack
            && ack_state(acks, token) == AckState::Refused
        {
            return Err(give_up(clock.asked, RestoreFailure::Refused, None));
        }
        if registry.agent_record_any(agent_id).is_none() || registry.pane_occupant_has_exited(pane)
        {
            return Err(Unconfirmed {
                at_question: clock.asked,
                ..give_up(clock.asked, RestoreFailure::Exited, None)
            });
        }
        if let (Some(witness), Some((acks, token))) = (witness, ack) {
            if watch.is_none() && ack_state(acks, token) == AckState::Resumed {
                // The file work runs on the blocking pool: the agent's store
                // may be on a slow disk (PR #2634 review).
                let opened = match ack_witness(acks, token) {
                    None => {
                        tracing::info!(
                            requested = %session,
                            "restore: the shim found no conversation file to confirm the resume from; only a hook can confirm it"
                        );
                        None
                    }
                    Some((path, mark)) => {
                        lock = crate::resume_witness::WriterLock::of(
                            witness, &path, session, spawned_at,
                        );
                        let id = session.to_string();
                        let shown = path.display().to_string();
                        let opened = tokio::task::spawn_blocking(move || {
                            crate::resume_witness::WitnessWatch::open(witness, &path, mark, &id)
                        })
                        .await
                        .ok()
                        .flatten();
                        if opened.is_none() {
                            tracing::info!(
                                requested = %session,
                                file = %shown,
                                mark = mark.len,
                                "restore: the conversation file the shim named cannot be read for the resume; only a hook can confirm it"
                            );
                        }
                        opened
                    }
                };
                watch = Some(opened);
            }
            if let Some(slot) = watch.as_mut()
                && let Some(mut reading) = slot.take()
            {
                let id = session.to_string();
                let polled = tokio::task::spawn_blocking(move || {
                    let said = reading.poll(witness, &id);
                    (reading, said)
                })
                .await;
                if let Ok((reading, said)) = polled {
                    match said {
                        crate::resume_witness::Witnessed::Opened => return Ok(()),
                        crate::resume_witness::Witnessed::Lacks => {
                            return Err(give_up(
                                clock.asked,
                                RestoreFailure::ConversationNotFound,
                                None,
                            ));
                        }
                        crate::resume_witness::Witnessed::Nothing => *slot = Some(reading),
                    }
                }
            }
            if let Some(held) = lock.clone()
                && tokio::task::spawn_blocking(move || held.taken())
                    .await
                    .unwrap_or(false)
            {
                return Ok(());
            }
        }
        let applied = clock.asked
            || ack.is_some_and(|(acks, token)| ack_state(acks, token) == AckState::Resumed);
        if clock.asking(applied).await {
            at_question();
            tokio::time::sleep(QUESTION_POLL).await;
            continue;
        }
        if clock.ran_out() {
            return Err(Unconfirmed {
                at_question: clock.asked,
                ..give_up(
                    clock.asked,
                    if applied {
                        RestoreFailure::TimedOut
                    } else {
                        RestoreFailure::ShimNotReached
                    },
                    None,
                )
            });
        }
        tokio::time::sleep(CONFIRM_POLL).await;
    }
}

/// How long a restore waits for room in the journal's queue for the
/// conversation it confirmed.
const SESSION_HANDOFF: Duration = Duration::from_secs(10);

/// How long after an applied request the shim may still say that the system
/// refused to start the program. It says so right after the failed start.
///
/// The limit: Windows can take longer than this to refuse, for example while an
/// antivirus program scans the file. The start over is then reported as done
/// although nothing runs.
const START_REFUSED_WITHIN: Duration = Duration::from_secs(1);

/// Why [`confirm_fresh`] gave up: the refusal to answer, and the
/// conversation the agent reported, when it reported one.
#[derive(Debug)]
struct Unfresh {
    reason: RestoreRefusal,
    seen: Option<String>,
}

/// Audit B3: wait at most `bound` for the launch shim to settle a start
/// over's fresh-start request (`ack`: the held directory and the token), and
/// for an agent started under `new_session` (Claude Code) to report that
/// conversation as its first. `Ok` with the conversation confirmed, if any.
/// `command-reopens` when the shim refused because the agent's real
/// arguments select an existing conversation; `not-fresh` when the shim was
/// not reached (the agent reported a conversation first, or nothing came in
/// time), refused the new id, the agent exited, or it reported another
/// conversation than the new one; `startup-question` when it exited or its
/// time ran out after it was seen at a question it asks before its session
/// starts (issue #3023), which is waited for as [`confirm`] does (issue
/// #3029).
///
/// Review (Qodo #4): for an agent started without a new id, `old_session`
/// is the conversation the interrupted agent was last in, given when the
/// deck knows it and the agent reports a conversation before its prompt
/// ([`crate::agent_registry::FirstHook::BeforePrompt`]). The agent's first
/// report is then waited for, up to `bound`: one naming `old_session` (a
/// launcher that chose it after the shim's check) is `not-fresh`, and one
/// naming another conversation is the one confirmed. When none comes in
/// time, the shim's acknowledgement settles it, as it does without
/// `old_session`.
///
/// PRD #2828: with nothing else to wait for, the acknowledgement is believed
/// only once it has stood for [`START_REFUSED_WITHIN`]: the shim writes it
/// before it starts the program, and takes it back when the system refuses.
///
/// Issue #3029: Codex is started without a new id and reports no conversation
/// before its first prompt, so its acknowledgement settles it only once it is
/// past its startup questions, or, for a Codex that does not say so, when
/// `bound` runs out.
#[allow(clippy::too_many_arguments)]
async fn confirm_fresh(
    registry: &AgentPtyRegistry,
    state: &crate::state::SharedState,
    pane: &str,
    agent_id: &str,
    ack: (&crate::platform::trusted_dir::TrustedDir, &str),
    new_session: Option<&str>,
    old_session: Option<&str>,
    bound: Duration,
    at_question: &mut (dyn FnMut() + Send),
) -> Result<Option<String>, Unfresh> {
    use crate::telemetry::shim::{AckState, ack_outcome, ack_state};
    let (acks, token) = ack;
    let not_fresh = |seen| Unfresh {
        reason: RestoreRefusal::NotFresh,
        seen,
    };
    let mut applied_at: Option<Instant> = None;
    let mut reads_questions = false;
    let mut clock = Clock::new(state, pane, agent_id, bound);
    loop {
        // As in [`confirm`], what it was when the question was seen.
        let state = if clock.asked {
            AckState::Resumed
        } else {
            ack_state(acks, token)
        };
        // Round-4 B2: read before any answer, so a refusal keeps where the
        // agent went.
        let seen = registry
            .restore_session_seen(pane)
            .filter(|(generation, _)| generation == agent_id)
            .map(|(_, seen)| seen);
        if state == AckState::Refused {
            let reason = match ack_outcome(acks, token) {
                ShimOutcome::SessionIdInvalid => RestoreRefusal::NotFresh,
                ShimOutcome::CommandPrompt => RestoreRefusal::CommandPrompt,
                ShimOutcome::ProgramNotStarted => RestoreRefusal::ProgramNotStarted,
                _ => RestoreRefusal::CommandReopens,
            };
            return Err(Unfresh { reason, seen });
        }
        match (state, new_session, seen) {
            (AckState::Resumed, None, Some(seen)) => {
                return if old_session == Some(seen.as_str()) {
                    Err(not_fresh(Some(seen)))
                } else {
                    Ok(Some(seen))
                };
            }
            // Nothing to tell it from the old conversation by: the
            // acknowledgement is the check, once it has stood for a while
            // and an agent whose startup questions the deck reads (Codex) is
            // past them (issue #3029). One that never says so settles on it
            // when its time runs out.
            (AckState::Resumed, None, None) if old_session.is_none() => {
                let applied = *applied_at.get_or_insert_with(Instant::now);
                let over = registry.startup_questions_over(agent_id);
                reads_questions |= over.is_some();
                if applied.elapsed() >= START_REFUSED_WITHIN
                    && over.is_none_or(|over| over && !registry.pane_occupant_has_exited(pane))
                {
                    return Ok(None);
                }
            }
            (AckState::Resumed, Some(new), Some(seen)) => {
                return if seen == new {
                    Ok(Some(seen))
                } else {
                    Err(not_fresh(Some(seen)))
                };
            }
            // A conversation reported before the shim checked anything: the
            // launch did not go through it.
            (AckState::Unclaimed | AckState::Pending, _, Some(seen)) => {
                return Err(not_fresh(Some(seen)));
            }
            _ => {}
        }
        if registry.agent_record_any(agent_id).is_none() || registry.pane_occupant_has_exited(pane)
        {
            // Read again: the shim says that the program did not start right
            // before it ends, which can be after `state` was read.
            if ack_outcome(acks, token) == ShimOutcome::ProgramNotStarted {
                return Err(Unfresh {
                    reason: RestoreRefusal::ProgramNotStarted,
                    seen: None,
                });
            }
            if clock.asked {
                return Err(Unfresh {
                    reason: RestoreRefusal::StartupQuestion,
                    seen: None,
                });
            }
            // It did start, and has ended since: a fresh start all the same.
            // Not for an agent whose startup questions the deck reads (Codex):
            // it ended before this confirmed it, at a question the deck didn't
            // see or in the first moment after them.
            if applied_at.is_some() && !reads_questions {
                return Ok(None);
            }
            return Err(not_fresh(None));
        }
        if clock.asking(state == AckState::Resumed).await {
            at_question();
            tokio::time::sleep(QUESTION_POLL).await;
            continue;
        }
        if clock.ran_out() {
            // Review (Qodo #4): an acknowledged start of an agent with no new
            // id that sent no report in time settles on the acknowledgement,
            // as it does when the old conversation is not known: whether
            // those agents report before their prompt is not verified, so
            // silence is no evidence against a fresh start.
            if state == AckState::Resumed && new_session.is_none() {
                return Ok(None);
            }
            // Issue #3023: started under its new id, and never past its own
            // question to a session.
            if clock.asked {
                return Err(Unfresh {
                    reason: RestoreRefusal::StartupQuestion,
                    seen: None,
                });
            }
            return Err(not_fresh(None));
        }
        tokio::time::sleep(CONFIRM_POLL).await;
    }
}

/// Seconds since the Unix epoch, now.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The agent type the shim resumes as, for a test.
/// PRD #1886 (design 2.3): the kind of a pane whose launch record an older
/// daemon wrote with none, from the record's frozen spawn-time fields. A
/// dispatched unit, an orchestration, and any agent something launched (a
/// scheduled fire's pane carries its schedule as `launcher`) were started as
/// agents; only a client's own plain start can be a person's shell, and only
/// when neither its agent type nor its command names an agent (review
/// finding R6).
fn migrated_pane_kind(
    record: &LaunchRecord,
    tab_membership: Option<&crate::agent_pty::TabMembership>,
    kind: crate::interrupted_work::ItemKind,
    launcher: Option<&str>,
) -> crate::control_plane::PaneKind {
    crate::control_plane::PaneKind::migrate(
        record.agent_type.as_ref(),
        record.command.as_deref(),
        tab_membership,
        kind != crate::interrupted_work::ItemKind::Agent || launcher.is_some(),
    )
}

#[cfg(test)]
fn program_of(agent: &crate::event::AgentType) -> Option<&'static str> {
    crate::agent_registry::spec(agent).resume.map(|r| r.program)
}

#[cfg(all(test, windows))]
#[path = "agent_restore_windows_tests.rs"]
mod windows_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_resolve::folder_links::{link_folder, unlink_folder};

    /// Scenario: a team lead's folder was opened through a link, and the link
    /// leads to another folder by the time the lead's instructions are written.
    /// They are refused and left in neither folder; with the link back, they are
    /// written where the lead starts, and removed again unless they are kept.
    #[test]
    fn a_leads_instructions_are_only_written_where_it_starts() {
        let tmp = crate::test_temp::tempdir().unwrap();
        let (own, other) = (tmp.path().join("own"), tmp.path().join("other"));
        for folder in [&own, &other] {
            std::fs::create_dir_all(folder.join(".dot-agent-deck")).unwrap();
        }
        std::fs::write(
            own.join(".dot-agent-deck.toml"),
            "[[orchestrations]]\nname = \"t\"\n[[orchestrations.roles]]\nname = \"lead\"\n\
             command = \"cat\"\nstart = true\n",
        )
        .unwrap();
        let config = crate::project_config::load_project_config(&own)
            .unwrap()
            .unwrap()
            .orchestrations
            .remove(0);
        let held =
            crate::project_resolve::VerifiedProjectDir::open(&own.canonicalize().unwrap()).unwrap();
        let written = |folder: &Path| {
            std::fs::read_dir(folder.join(".dot-agent-deck"))
                .unwrap()
                .count()
        };
        let link = tmp.path().join("link");
        link_folder(&other, &link);
        assert!(LeadBrief::write(&config, &link, &held, "task").is_err());
        assert_eq!((written(&own), written(&other)), (0, 0));

        unlink_folder(&link);
        link_folder(&own, &link);
        let (brief, told) = LeadBrief::write(&config, &link, &held, "task").unwrap();
        assert!(told.starts_with("Read .dot-agent-deck/"), "{told}");
        assert_eq!((written(&own), written(&other)), (1, 0));
        drop(brief);
        assert_eq!(written(&own), 0);
    }

    /// R6: a kindless record of a scheduled fire's pane (a plain agent item
    /// with a launcher) comes back as an agent's pane, even when its command
    /// is a shell; a client's own plain shell stays the person's; a record
    /// naming its agent only by command is an agent's.
    #[test]
    fn a_kindless_record_of_a_launched_pane_migrates_to_an_agent() {
        use crate::control_plane::PaneKind;
        use crate::interrupted_work::ItemKind;
        let record = |command: &str| -> LaunchRecord {
            serde_json::from_value(serde_json::json!({
                "v": crate::launch_records::SCHEMA_VERSION,
                "work": "w-abcdefgh-0000000000000001",
                "attempt": "r-kind/1",
                "command": command, "shell": null, "agent_type": null,
                "cwd": "/w", "name": null, "role": null,
                "orchestration": null, "orchestration_id": null, "ts_ms": 1,
            }))
            .unwrap()
        };
        assert_eq!(
            migrated_pane_kind(&record("bash"), None, ItemKind::Agent, Some("nightly")),
            PaneKind::Agent
        );
        assert_eq!(
            migrated_pane_kind(&record("bash"), None, ItemKind::Agent, None),
            PaneKind::PersonShell
        );
        assert_eq!(
            migrated_pane_kind(&record("claude"), None, ItemKind::Agent, None),
            PaneKind::Agent
        );
        assert_eq!(
            migrated_pane_kind(&record("bash"), None, ItemKind::Unit, None),
            PaneKind::Agent
        );
    }

    mod folder_recovery {
        use super::*;
        use crate::launch_records::FolderIdentity;

        /// Make `path` a folder of this account alone, as a restore asks.
        fn create_own(path: &Path) {
            std::fs::create_dir(path).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }

        /// The folder `path`, held open.
        fn open(path: &Path) -> std::fs::File {
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt as _;
                use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
                options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
            }
            options.open(path).unwrap()
        }

        fn project() -> (tempfile::TempDir, std::path::PathBuf) {
            let root = crate::test_temp::tempdir().unwrap();
            let path = root.path().join("project");
            create_own(&path);
            (root, path.canonicalize().unwrap())
        }

        fn record(path: &Path) -> LaunchRecord {
            let mut record: LaunchRecord = serde_json::from_value(serde_json::json!({
                "v": crate::launch_records::SCHEMA_VERSION,
                "work": "w-abcdefgh-0000000000000001",
                "attempt": "r-folder-recovery/1",
                "command": "claude", "shell": null, "agent_type": null,
                "cwd": path.to_str().unwrap(), "name": null, "role": null,
                "orchestration": null, "orchestration_id": null, "ts_ms": 1,
            }))
            .unwrap();
            record.cwd_identity = Some(FolderIdentity::of_path(path).unwrap());
            record
        }

        fn forecast(state: &Path, record: &LaunchRecord) -> Vec<(usize, RestoreReason)> {
            forecast_refusals(
                state,
                &crate::work_journal::JournalRead::default(),
                std::slice::from_ref(record),
                &[(0, &record.attempt)],
                &Staying {
                    live: &|_| false,
                    going: &|_| false,
                },
            )
        }

        fn renumber_device(record: &mut LaunchRecord) {
            let identity = record.cwd_identity.as_mut().unwrap();
            identity.dev = identity.dev.wrapping_add(1);
        }

        fn recreate(path: &Path) -> std::fs::File {
            // Hold the deleted inode so the filesystem cannot immediately reuse it.
            let original = open(path);
            let before = FolderIdentity::of_open_dir(&original).unwrap();
            std::fs::remove_dir(path).unwrap();
            create_own(path);
            assert_ne!(before.ino, FolderIdentity::of_path(path).unwrap().ino);
            original
        }

        /// Scenario: Keep an agent's project at the same real path and inode, but give its launch record a different device number to model a reboot. The stop forecast must allow the agent to come back through the folder check shared by Restore, Start over and Send saved task.
        #[test]
        fn a_renumbered_device_at_the_launch_path_does_not_refuse_restore() {
            let (root, path) = project();
            let mut launch = record(&path);
            assert_eq!(forecast(root.path(), &launch), vec![]);
            renumber_device(&mut launch);
            assert_eq!(
                forecast(root.path(), &launch),
                vec![],
                "an unchanged real launch folder must not be refused as folder-moved after a reboot"
            );
        }

        /// Scenario: Delete an agent's project and create a new folder at the same real path, which gets a different inode. The stop forecast must still refuse the agent as folder-moved, so another project at the old path never receives the old agent's conversation or saved task (PR #2660 fix22).
        #[test]
        fn a_recreated_folder_at_the_launch_path_still_refuses_restore() {
            let (root, path) = project();
            let launch = record(&path);
            assert_eq!(forecast(root.path(), &launch), vec![]);
            let _original = recreate(&path);
            assert_eq!(
                forecast(root.path(), &launch),
                vec![(0, RestoreReason::FolderMoved)],
                "a folder created again at the launch path is not the agent's folder"
            );
        }

        /// Scenario: Delete an agent's project, create a new folder at the same real path, and give the launch record a different device number as a reboot would. The stop forecast must still refuse the agent as folder-moved through the across-a-reboot comparison, not only the same-device one.
        #[test]
        fn a_recreated_folder_on_a_renumbered_device_still_refuses_restore() {
            let (root, path) = project();
            let mut launch = record(&path);
            renumber_device(&mut launch);
            assert_eq!(forecast(root.path(), &launch), vec![]);
            let _original = recreate(&path);
            assert_eq!(
                forecast(root.path(), &launch),
                vec![(0, RestoreReason::FolderMoved)],
                "a folder created again at the launch path is not the agent's folder, whatever the device"
            );
        }

        /// Scenario: Compare two team members' launch records for the same real project across a device renumber. They must still share a folder so restoring the second member can run beside the first restored member.
        #[test]
        fn a_renumbered_device_keeps_the_recorded_team_folder_shared() {
            let (_root, path) = project();
            let original = record(&path);
            let mut later = original.clone();
            renumber_device(&mut later);
            assert!(
                same_recorded_folder(&original, &later),
                "a device renumber must not lose the shared launch folder of restored team members"
            );
        }

        /// Scenario: Compare a team member's launch record with one made after its project was deleted and a new folder created at the same real path. They must not count as a shared team folder, because the new folder is another directory (PR #2660 fix22).
        #[test]
        fn a_recreated_folder_is_not_the_recorded_team_folder() {
            let (_root, path) = project();
            let original = record(&path);
            let _held = recreate(&path);
            let later = record(&path);
            assert!(
                !same_recorded_folder(&original, &later),
                "a folder created again at the launch path is not the recorded team folder"
            );
        }

        /// Scenario: Compare a team member's launch record, given a different device number as a reboot would, with one made after its project was deleted and a new folder created at the same real path. They must not count as a shared team folder in either order, because the new folder is another directory.
        #[test]
        fn a_recreated_folder_on_a_renumbered_device_is_not_the_recorded_team_folder() {
            let (_root, path) = project();
            let mut original = record(&path);
            renumber_device(&mut original);
            let _held = recreate(&path);
            let later = record(&path);
            assert!(
                !same_recorded_folder(&original, &later),
                "a folder created again at the launch path is not the recorded team folder"
            );
            assert!(!same_recorded_folder(&later, &original));
        }

        /// Scenario: Compare two launch records for one folder string whose identities sit on different devices with the same inode number, as two records on either side of a reboot would. They share the folder only when both kept no birth time or generation, or they share one of those and every one both kept agrees; one record keeping a field the other lacks entirely refuses, in either order.
        #[test]
        fn records_on_two_devices_share_a_folder_only_on_agreeing_kept_fields() {
            let (_root, path) = project();
            let with = |dev: u64, born: Option<(i64, u32)>, generation: Option<u64>| {
                let mut record = record(&path);
                record.cwd_identity = Some(FolderIdentity {
                    dev,
                    ino: 42,
                    born,
                    generation,
                });
                record
            };
            let shared = |a: &LaunchRecord, b: &LaunchRecord| {
                (same_recorded_folder(a, b), same_recorded_folder(b, a))
            };
            assert_eq!(
                shared(&with(7, Some((1, 2)), None), &with(8, None, None)),
                (false, false),
                "a birth time on one side and nothing on the other is no evidence of one folder"
            );
            assert_eq!(
                shared(&with(7, None, Some(3)), &with(8, None, None)),
                (false, false),
                "a generation on one side and nothing on the other is no evidence of one folder"
            );
            assert_eq!(
                shared(
                    &with(7, Some((1, 2)), None),
                    &with(8, Some((1, 2)), Some(3))
                ),
                (true, true),
                "a birth time both kept agrees: the unlistable-folder fallback against a full reading"
            );
            assert_eq!(
                shared(&with(7, None, None), &with(8, None, None)),
                (true, true),
                "the documented residual: neither kept a field, so the inode number decides"
            );
            assert_eq!(
                shared(
                    &with(7, Some((1, 2)), Some(3)),
                    &with(8, Some((1, 3)), Some(3))
                ),
                (false, false),
                "a field both kept that differs is another directory"
            );
            assert_eq!(
                shared(&with(7, Some((1, 2)), None), &with(8, None, Some(3))),
                (false, false),
                "no field both kept: nothing to compare"
            );
        }

        /// Scenario: Record an agent launched through a symlink to project A, then retarget the symlink to project B. The stop forecast must refuse folder-moved, and the two launch records must not count as a shared team folder.
        #[test]
        fn a_retargeted_symlink_still_refuses_restore() {
            let (root, path) = project();
            let other = root.path().join("other-project");
            create_own(&other);
            let alias = root.path().join("alias");
            link_folder(&path, &alias);
            let launch = record(&alias);
            assert_eq!(forecast(root.path(), &launch), vec![]);
            unlink_folder(&alias);
            link_folder(&other, &alias);
            assert_eq!(
                forecast(root.path(), &launch),
                vec![(0, RestoreReason::FolderMoved)]
            );
            assert!(!same_recorded_folder(&launch, &record(&alias)));
        }

        /// Scenario: Remove an agent's recorded project without putting it back. The stop forecast must keep reporting folder-missing so the person knows to restore the missing folder first.
        #[test]
        fn a_missing_folder_still_refuses_restore() {
            let (root, path) = project();
            let launch = record(&path);
            assert_eq!(forecast(root.path(), &launch), vec![]);
            std::fs::remove_dir(&path).unwrap();
            assert_eq!(
                forecast(root.path(), &launch),
                vec![(0, RestoreReason::FolderMissing)]
            );
        }

        /// Scenario: an agent of a team and an agent on its own ran in a folder on a disk that suits no team. The forecast says of the team's agent that it does not come back there, and a restore of it is refused with the disk's own reason, for the deck and for a person. The other agent comes back.
        #[test]
        fn a_teams_agent_on_a_disk_that_suits_no_team_is_refused() {
            use crate::orchestrator_context::TEAM_FOLDER_REFUSAL;
            let (root, path) = project();
            let single = record(&path);
            let mut of_a_team = single.clone();
            of_a_team.orchestration = Some("team".into());
            let start = |record: &LaunchRecord, auto: bool| {
                folder_to_start_in(
                    record.cwd.as_deref().unwrap(),
                    record.cwd_identity,
                    record.orchestration.is_some(),
                    auto,
                )
                .map(|_| ())
            };
            assert_eq!(forecast(root.path(), &of_a_team), vec![]);
            assert_eq!(start(&of_a_team, true), Ok(()));

            let why = "move the project to an NTFS disk: it is on a FAT one";
            TEAM_FOLDER_REFUSAL.with(|refusal| *refusal.borrow_mut() = Some(why.into()));
            assert_eq!(
                forecast(root.path(), &of_a_team),
                vec![(0, RestoreReason::TeamFolder)]
            );
            for auto in [true, false] {
                assert_eq!(
                    start(&of_a_team, auto),
                    Err((RestoreRefusal::TeamFolder, Some(format!("Refused: {why}"))))
                );
                assert_eq!(start(&single, auto), Ok(()));
            }
            assert_eq!(forecast(root.path(), &single), vec![]);
            let cwd = single.cwd.as_deref().unwrap();
            assert_eq!(
                folder_nobody_restores_in(cwd, true),
                Some(RestoreReason::TeamFolder)
            );
            assert_eq!(folder_nobody_restores_in(cwd, false), None);
            TEAM_FOLDER_REFUSAL.with(|refusal| *refusal.borrow_mut() = None);
        }

        /// Scenario: Give an agent's launch record a different device number and a different birth time while its project keeps its inode, as another directory with the same inode number on another device would look after a reboot. The stop forecast must refuse it as folder-moved, and the record must not share a folder with one taken now.
        #[test]
        fn a_renumbered_device_with_another_birth_time_still_refuses_restore() {
            let (root, path) = project();
            let mut launch = record(&path);
            assert_eq!(forecast(root.path(), &launch), vec![]);
            renumber_device(&mut launch);
            let identity = launch.cwd_identity.as_mut().unwrap();
            identity.born = Some(
                identity
                    .born
                    .map_or((1, 0), |(secs, nanos)| (secs - 1, nanos)),
            );
            assert_eq!(
                forecast(root.path(), &launch),
                vec![(0, RestoreReason::FolderMoved)],
                "a recorded birth time that differs is another directory, whatever the device"
            );
            assert!(!same_recorded_folder(&launch, &record(&path)));
        }

        /// Scenario: Give an agent's launch record a different device number and drop the birth time and generation it kept, as a record from a filesystem that reports neither looks after a reboot. The stop forecast must let the agent come back, matched by its inode number alone; the record shares a folder with another record that also kept neither, but not with one taken now that kept them (PR #2660 fix53).
        #[test]
        fn a_renumbered_device_without_kept_fields_is_matched_by_the_inode() {
            let (root, path) = project();
            let mut launch = record(&path);
            renumber_device(&mut launch);
            let identity = launch.cwd_identity.as_mut().unwrap();
            identity.born = None;
            identity.generation = None;
            assert_eq!(
                forecast(root.path(), &launch),
                vec![],
                "the documented residual: the inode number alone decides when the record kept nothing else"
            );
            let mut bare_now = record(&path);
            let identity = bare_now.cwd_identity.as_mut().unwrap();
            identity.born = None;
            identity.generation = None;
            assert!(
                same_recorded_folder(&launch, &bare_now),
                "two records that both kept neither field: the residual"
            );
            let now = record(&path);
            if now
                .cwd_identity
                .is_some_and(|id| id.born.is_some() || id.generation.is_some())
            {
                assert!(
                    !same_recorded_folder(&launch, &now) && !same_recorded_folder(&now, &launch),
                    "one record kept fields the other lacks entirely: no shared folder"
                );
            }
        }
    }

    /// PR #2660 fix20: two records name one folder for the fix15/16 sibling
    /// rules when their strings match and, where both keep it, so does the
    /// identity of the directory the string named at launch.
    #[test]
    fn a_shared_folder_string_with_two_identities_is_no_shared_folder() {
        let record = |cwd: Option<&str>, identity: Option<(u64, u64)>| {
            let mut record: LaunchRecord = serde_json::from_value(serde_json::json!({
                "v": crate::launch_records::SCHEMA_VERSION,
                "work": WorkId::mint(&crate::deck_identity::DeckId::parse("abcdefgh").unwrap())
                    .unwrap(),
                "attempt": "0123abcd/1",
                "command": null, "shell": null, "agent_type": null,
                "cwd": cwd, "name": null, "role": null, "orchestration": null,
                "orchestration_id": null, "ts_ms": 1,
            }))
            .unwrap();
            record.cwd_identity = identity
                .map(|(dev, ino)| crate::launch_records::FolderIdentity::of_inode(dev, ino));
            record
        };
        let a = |identity| record(Some("/p/alias/repo"), identity);
        assert!(same_recorded_folder(&a(Some((1, 2))), &a(Some((1, 2)))));
        assert!(
            !same_recorded_folder(&a(Some((1, 2))), &a(Some((1, 3)))),
            "one string that named two directories"
        );
        assert!(
            same_recorded_folder(&a(None), &a(Some((1, 3)))),
            "an older record"
        );
        assert!(!same_recorded_folder(
            &a(None),
            &record(Some("/p/b/repo"), None)
        ));
        assert!(!same_recorded_folder(
            &record(None, None),
            &record(None, None)
        ));
    }
    use spec::spec;

    /// PRD #1790 stage 3 (audit "later slices" 5): the shim leads the
    /// restore's `PATH` once, and an absent or empty `PATH` never becomes
    /// `<shim>:`, which would search the current directory.
    #[test]
    fn the_restore_path_leads_with_the_shim_once_and_adds_no_empty_entry() {
        use std::ffi::OsStr;
        let shim = "/state/telemetry/bin";
        assert_eq!(restore_path(shim, None).as_deref(), Some(shim));
        assert_eq!(
            restore_path(shim, Some(OsStr::new(""))).as_deref(),
            Some(shim)
        );
        assert_eq!(
            restore_path(shim, Some(OsStr::new("/usr/bin:/bin"))).as_deref(),
            Some("/state/telemetry/bin:/usr/bin:/bin")
        );
        assert_eq!(
            restore_path(shim, Some(OsStr::new("/state/telemetry/bin:/usr/bin"))).as_deref(),
            Some("/state/telemetry/bin:/usr/bin"),
            "deduplicated"
        );
        assert_eq!(
            restore_path(shim, Some(OsStr::new("/state/telemetry/bin"))).as_deref(),
            Some(shim)
        );
        assert_eq!(
            restore_path(shim, Some(OsStr::new("/usr/bin::/bin"))).as_deref(),
            Some("/state/telemetry/bin:/usr/bin::/bin"),
            "an empty entry the daemon's own PATH had is kept as it was"
        );
    }

    #[test]
    fn a_restored_pane_id_is_valid_fresh_and_not_a_role_pane() {
        let first = restored_pane_id(Some("unit 014"));
        let second = restored_pane_id(Some("unit 014"));
        assert_ne!(first, second);
        for id in [&first, &second] {
            assert!(crate::agent_pty::is_valid_pane_id_env(id), "{id}");
            assert!(id.contains("restored-unit-014-"), "{id}");
            assert!(!crate::spawn::is_orchestration_role_pane_id(id), "{id}");
        }
    }

    #[test]
    fn restore_needs_a_resume_verdict_and_start_over_takes_either() {
        let start_over = RestoreVerdict::StartOver {
            reason: crate::interrupted_work::RestoreReason::NotResumed,
        };
        let none = RestoreVerdict::NotRestorable {
            reason: crate::interrupted_work::RestoreReason::OrchestrationLater,
        };
        assert!(offers(RestoreVerdict::Resume, Want::Resume));
        assert!(!offers(start_over, Want::Resume));
        assert!(offers(start_over, Want::StartOver));
        assert!(offers(RestoreVerdict::Resume, Want::StartOver));
        assert!(!offers(none, Want::StartOver));
        assert_eq!(
            program_of(&crate::event::AgentType::ClaudeCode),
            Some("claude")
        );
    }

    #[test]
    fn one_attempt_is_held_against_a_second_restore_until_released() {
        let attempt = AttemptId::parse("r-held-test/7").expect("an attempt id");
        let first = InFlight::take(&attempt, None).expect("free");
        assert_eq!(
            InFlight::take(&attempt, None).err(),
            Some(RestoreRefusal::AlreadyRestoring)
        );
        drop(first);
        assert!(InFlight::take(&attempt, None).is_ok());
    }

    /// PRD #1790 stage 3 (audit "later slices" 3): two different attempts
    /// resuming into one conversation are not restored at once.
    #[test]
    fn two_attempts_into_one_conversation_are_not_restored_at_once() {
        const SESSION: &str = "fedcba98-7654-4321-8fab-0123456789ab";
        let one = AttemptId::parse("r-session-test/1").expect("an attempt id");
        let two = AttemptId::parse("r-session-test/2").expect("an attempt id");
        let first = InFlight::take(&one, Some(SESSION)).expect("free");
        assert_eq!(
            InFlight::take(&two, Some(SESSION)).err(),
            Some(RestoreRefusal::SessionInUse)
        );
        drop(first);
        assert!(InFlight::take(&two, Some(SESSION)).is_ok());
    }

    /// PRD #1790 stage 3 (audit "later slices" 3): an attempt the deck runs
    /// now in the same conversation makes it in use; one that ended, or whose
    /// run is gone, does not.
    #[test]
    fn a_live_attempt_in_the_same_conversation_makes_it_in_use() {
        use crate::work_journal::{EndHow, JournalRead, Line};
        const SESSION: &str = "fedcba98-7654-4321-8fab-0123456789ab";
        let work = WorkId::parse("w-abcdefgh-0000000000000001").expect("a work id");
        let target = AttemptId::parse("r-old/1").expect("an attempt id");
        let live_copy = AttemptId::parse("r-live/3").expect("an attempt id");
        let ended = AttemptId::parse("r-live/4").expect("an attempt id");
        let line = |run: &str, seq: u64, event: Event| Line {
            v: 1,
            ts_ms: seq,
            run: run.to_string(),
            seq,
            event,
        };
        let session = |attempt: &AttemptId| Event::AttemptSession {
            work: work.clone(),
            attempt: attempt.clone(),
            session: SESSION.to_string(),
            agent: crate::event::AgentType::ClaudeCode,
            own: true,
        };
        let mut read = JournalRead {
            lines: vec![
                line("r-old", 1, session(&target)),
                line("r-live", 2, session(&ended)),
                line(
                    "r-live",
                    3,
                    Event::AttemptEnded {
                        work: work.clone(),
                        attempt: ended.clone(),
                        how: EndHow::Exited,
                        code: None,
                        cause: None,
                    },
                ),
            ],
            ..JournalRead::default()
        };
        let live = |run: &str| run == "r-live";
        assert!(!Sessions::of(&read).in_use(&target, SESSION, &live, &[]));
        read.lines.push(line("r-live", 4, session(&live_copy)));
        assert!(Sessions::of(&read).in_use(&target, SESSION, &live, &[]));
        assert!(!Sessions::of(&read).in_use(&target, SESSION, &|_: &str| false, &[]));
    }

    /// PRD #1790 stage 3 (audit F5): a selection is bounded before anything
    /// is read: an agent named twice, more agents than an item lists, or an
    /// id longer than the deck's own refuses the whole request. Issue #2751:
    /// the daemon's own restore names up to as many as its plan claims.
    #[test]
    fn a_repeated_or_oversized_selection_is_refused_before_anything_is_read() {
        let ok = |n: usize| (0..n).map(|n| format!("r-select/{n}")).collect::<Vec<_>>();
        let auto = crate::auto_restore::MAX_AUTO_RESTORE;
        assert_eq!(check_selection("w-item", &[], MAX_ITEM_AGENTS), Ok(()));
        assert_eq!(
            check_selection("w-item", &ok(MAX_ITEM_AGENTS), MAX_ITEM_AGENTS),
            Ok(())
        );
        assert_eq!(check_selection("w-item", &ok(auto), auto), Ok(()));
        assert_eq!(
            check_selection("w-item", &ok(auto + 1), auto),
            Err(RestoreRefusal::BadSelection)
        );
        for (id, attempts) in [
            ("w-item", ok(MAX_ITEM_AGENTS + 1)),
            (
                "w-item",
                vec!["r-a/1".into(), "r-b/1".into(), "r-a/1".into()],
            ),
            ("w-item", vec!["x".repeat(MAX_SELECTOR_BYTES + 1)]),
            (&*"w".repeat(MAX_ITEM_ID_BYTES + 1), ok(1)),
        ] {
            assert_eq!(
                check_selection(id, &attempts, MAX_ITEM_AGENTS),
                Err(RestoreRefusal::BadSelection),
                "{} agents",
                attempts.len()
            );
        }
    }

    /// PRD #1790 stage 3 (review R#3): at act time a gone worktree refuses
    /// either action, and an open pull request refuses a start over only.
    #[test]
    fn act_time_git_facts_refuse_a_gone_worktree_and_an_open_pr_start_over() {
        let facts = |worktree_exists, pr| GitFacts {
            worktree_exists,
            pr,
            ..GitFacts::default()
        };
        for want in [Want::Resume, Want::StartOver] {
            for between in [false, true] {
                assert_eq!(
                    git_refusal(&facts(Some(false), PrFact::None), want, between),
                    Some(RestoreRefusal::FolderMissing),
                    "a gone worktree refuses whoever starts"
                );
                assert_eq!(
                    git_refusal(&facts(Some(true), PrFact::None), want, between),
                    None
                );
                assert_eq!(
                    git_refusal(&facts(None, PrFact::Unknown), want, between),
                    None
                );
            }
        }
        assert_eq!(
            git_refusal(&facts(Some(true), PrFact::Open), Want::StartOver, false),
            Some(RestoreRefusal::PrOpen),
            "a unit's own agent, or a worker mid-task, would repeat its task"
        );
        assert_eq!(
            git_refusal(&facts(Some(true), PrFact::Open), Want::Resume, false),
            None,
            "a restore only notes the pull request"
        );
        // Issue #2863.
        assert_eq!(
            git_refusal(&facts(Some(true), PrFact::Open), Want::StartOver, true),
            None,
            "a worker between tasks has no task to repeat beside the pull request"
        );
    }

    /// PRD #1790 stage 3 (audit F2): an attempt, and a conversation, are
    /// claimed once across every claimer of one state directory, and a
    /// released claim leaves no file behind and can be taken again.
    #[test]
    fn a_claim_holds_its_attempt_and_conversation_against_a_second_claimer() {
        const SESSION: &str = "fedcba98-7654-4321-8fab-0123456789ab";
        let state = crate::test_temp::tempdir().unwrap();
        let one = AttemptId::parse("r-claim/1").unwrap();
        let two = AttemptId::parse("r-claim/2").unwrap();
        let first = claim::take(state.path(), &one, Some(SESSION)).expect("free");
        assert_eq!(
            claim::take(state.path(), &one, None).err(),
            Some(RestoreRefusal::AlreadyRestoring)
        );
        assert_eq!(
            claim::take(state.path(), &two, Some(SESSION)).err(),
            Some(RestoreRefusal::SessionInUse)
        );
        // The refused claim of `two` released `two`'s attempt again.
        drop(claim::take(state.path(), &two, None).expect("two's attempt is free"));
        drop(first);
        let dir = state.path().join(claim::CLAIMS_DIR);
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "a released claim leaves nothing behind"
        );
        assert!(claim::take(state.path(), &two, Some(SESSION)).is_ok());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        #[cfg(windows)]
        crate::project_resolve::folder_links::windows_folders::assert_owner_only(&dir);
    }

    /// PRD #1790 stage 3 (audit F2): a claim file opened before its holder
    /// released it, and locked after, is not the claim any more: the name
    /// was removed, so locking the old file claims nothing.
    #[test]
    fn a_claim_file_released_after_it_was_opened_claims_nothing() {
        let state = crate::test_temp::tempdir().unwrap();
        let attempt = AttemptId::parse("r-claim/3").unwrap();
        let held = claim::take(state.path(), &attempt, None).expect("free");
        let path = state
            .path()
            .join(claim::CLAIMS_DIR)
            .join(claim::attempt_name(&attempt));
        let stale = std::fs::File::open(&path).unwrap();
        drop(held);
        assert!(crate::platform::lock::try_lock_file(&stale).unwrap());
        assert!(!path.exists(), "the released name is gone");
        // A new claimer creates the name afresh, and is not refused by the
        // stale descriptor's lock on the removed file.
        assert!(claim::take(state.path(), &attempt, None).is_ok());
    }

    /// One row of [`FakeView`]'s table: start time, session, zombie.
    #[cfg(unix)]
    type Row = (u64, u32, bool);

    /// A process table a test controls: what each pid holds now (its start
    /// time, its session, and whether it exited and waits to be reaped),
    /// and every signal the sweep sent. Never a real process.
    #[cfg(unix)]
    struct FakeView {
        own: u32,
        reissue_proves_empty: bool,
        /// pid -> (start, session, zombie), as the table reads now.
        table: std::cell::RefCell<HashMap<u32, Row>>,
        /// What `members` answers, in turn, instead of the table's running
        /// members, while any is left.
        listings: std::cell::RefCell<Vec<Vec<crate::platform::proc::SessionMember>>>,
        /// Applied to the table as the first listing is taken: what changes
        /// while the sweep lists (`None` removes the pid).
        on_list: std::cell::RefCell<Vec<(u32, Option<Row>)>>,
        /// Applied to the table after a handle is opened, before its
        /// identity is read: a pid reissued in that window.
        on_open: std::cell::RefCell<HashMap<u32, Row>>,
        /// Pids no pinned handle can be opened on (a full descriptor table).
        unusable: HashSet<u32>,
        stopped: std::cell::RefCell<Vec<u32>>,
        killed: std::cell::RefCell<Vec<(u32, u64)>>,
    }

    #[cfg(unix)]
    impl FakeView {
        fn new(table: &[(u32, u64, u32)]) -> Self {
            FakeView {
                own: 1,
                reissue_proves_empty: true,
                table: std::cell::RefCell::new(
                    table
                        .iter()
                        .map(|&(p, st, sid)| (p, (st, sid, false)))
                        .collect(),
                ),
                listings: std::cell::RefCell::new(Vec::new()),
                on_list: std::cell::RefCell::new(Vec::new()),
                on_open: std::cell::RefCell::new(HashMap::new()),
                unusable: HashSet::new(),
                stopped: std::cell::RefCell::new(Vec::new()),
                killed: std::cell::RefCell::new(Vec::new()),
            }
        }

        fn listing(self, members: &[(u32, u64)]) -> Self {
            self.listings.borrow_mut().push(
                members
                    .iter()
                    .map(|&(pid, start)| crate::platform::proc::SessionMember { pid, start })
                    .collect(),
            );
            self
        }

        fn zombie(self, pid: u32) -> Self {
            if let Some(entry) = self.table.borrow_mut().get_mut(&pid) {
                entry.2 = true;
            }
            self
        }

        fn signalled(&self) -> bool {
            !self.killed.borrow().is_empty() || !self.stopped.borrow().is_empty()
        }
    }

    #[cfg(unix)]
    impl ProcessView for FakeView {
        type Handle = u32;

        fn own_session(&self) -> Option<u32> {
            Some(self.own)
        }

        fn probe(&self, pid: u32) -> crate::platform::proc::ProcessProbe {
            match self.table.borrow().get(&pid) {
                Some((start, _, _)) => crate::platform::proc::ProcessProbe::Started(*start),
                None => crate::platform::proc::ProcessProbe::Absent,
            }
        }

        fn reissue_proves_empty(&self) -> bool {
            self.reissue_proves_empty
        }

        fn members(&self, sid: u32) -> Option<Vec<crate::platform::proc::SessionMember>> {
            for (pid, now) in self.on_list.borrow_mut().drain(..) {
                match now {
                    Some(now) => self.table.borrow_mut().insert(pid, now),
                    None => self.table.borrow_mut().remove(&pid),
                };
            }
            let mut listings = self.listings.borrow_mut();
            if !listings.is_empty() {
                return Some(listings.remove(0));
            }
            let mut members: Vec<_> = self
                .table
                .borrow()
                .iter()
                .filter(|(_, (_, s, zombie))| *s == sid && !zombie)
                .map(|(&pid, &(start, _, _))| crate::platform::proc::SessionMember { pid, start })
                .collect();
            members.sort_by_key(|m| m.pid);
            Some(members)
        }

        fn open(&self, pid: u32) -> crate::platform::proc::Opened<u32> {
            use crate::platform::proc::Opened;
            if let Some(now) = self.on_open.borrow_mut().remove(&pid) {
                self.table.borrow_mut().insert(pid, now);
            }
            if self.unusable.contains(&pid) {
                return Opened::Unusable;
            }
            if self.table.borrow().contains_key(&pid) {
                Opened::Handle(pid)
            } else {
                Opened::Absent
            }
        }

        fn identity(&self, pid: &u32) -> Option<(u64, u32)> {
            self.table
                .borrow()
                .get(pid)
                .map(|&(start, sid, _)| (start, sid))
        }

        fn stop(&self, pid: &u32) {
            self.stopped.borrow_mut().push(*pid);
        }

        fn kill(&self, pid: &u32) {
            // Killed and reaped at once.
            let start = self
                .table
                .borrow_mut()
                .remove(pid)
                .map(|(start, _, _)| start);
            self.killed.borrow_mut().push((*pid, start.unwrap_or(0)));
        }
    }

    #[cfg(unix)]
    fn leader(pid: u32, start: u64) -> crate::platform::proc::SessionMember {
        crate::platform::proc::SessionMember { pid, start }
    }

    #[cfg(unix)]
    const TICK: Duration = Duration::from_millis(1);

    #[cfg(unix)]
    const LONG: Duration = Duration::from_secs(5);

    /// PRD #1790 stage 3 (audit F4): the sweep never signals the daemon's
    /// own session, and answers an empty session as stopped.
    #[cfg(unix)]
    #[test]
    fn the_sweep_spares_the_daemons_own_session_and_answers_an_empty_one() {
        let own = FakeView::new(&[(1, 10, 1)]);
        assert!(!sweep_session(&own, leader(1, 10), TICK, TICK));
        assert!(!own.signalled());
        let empty = FakeView::new(&[]);
        assert!(sweep_session(&empty, leader(50, 100), TICK, TICK));
        let real = crate::platform::proc::session_of(std::process::id()).expect("a session");
        let start = crate::platform::proc::process_start_of(real).unwrap_or(0);
        assert!(!sweep_session(&OsView, leader(real, start), TICK, TICK));
    }

    /// PRD #1790 stage 3 (audit F4a, round-4 F5): with its leader there, the
    /// sweep stops the leader first, kills the launch's other members, then
    /// the leader, and answers stopped once nothing in the session can run.
    /// A leader that exited and waits to be reaped still names the session:
    /// its members are killed.
    #[cfg(unix)]
    #[test]
    fn the_sweep_stops_the_leader_and_kills_it_last() {
        let view = FakeView::new(&[(50, 100, 50), (60, 120, 50), (61, 130, 50)]);
        assert!(sweep_session(&view, leader(50, 100), LONG, TICK));
        assert_eq!(*view.stopped.borrow(), vec![50]);
        assert_eq!(
            *view.killed.borrow(),
            vec![(60, 120), (61, 130), (50, 100)],
            "the leader last"
        );

        let reaping = FakeView::new(&[(50, 100, 50), (60, 120, 50)]).zombie(50);
        assert!(sweep_session(&reaping, leader(50, 100), LONG, TICK));
        assert_eq!(*reaping.killed.borrow(), vec![(60, 120)]);
    }

    /// Issue #2977: the sweep kills a program whose main thread exited while
    /// another thread runs, and answers stopped, well inside its bound, only
    /// once that thread has ended.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_whose_main_thread_exited_is_killed_before_its_stop_is_proven() {
        let program = crate::platform::proc::test_program::MainThreadExited::start();
        let pid = program.pid();
        let start = crate::platform::proc::process_start_of(pid).expect("a start time");
        assert!(sweep_session(
            &OsView,
            leader(pid, start),
            STOP_PROOF_BOUND,
            CONFIRM_POLL
        ));
        assert!(program.has_ended(), "proven stopped while a thread runs");
    }

    /// Issue #2977: the old-process check refuses a program whose main thread
    /// exited while another thread runs, and passes it once it has ended.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_whose_main_thread_exited_is_an_old_process_still_running() {
        let program = crate::platform::proc::test_program::MainThreadExited::start();
        let pid = program.pid();
        let start = crate::platform::proc::process_start_of(pid).expect("a start time");
        assert_eq!(leader_gone(pid, start), Err(ProcessNotGone::StillRunning));
        program.kill_and_leave_unreaped();
        assert_eq!(leader_gone(pid, start), Ok(()));
    }

    /// PRD #1790 stage 3 (audit F4a, S2, round-4 F5): the sweep signals the
    /// launch's own generation of the session and nothing that merely
    /// carries its numbers.
    #[cfg(unix)]
    #[test]
    fn the_sweep_signals_only_the_launchs_own_processes() {
        // The reviewer's counterexample: leader 50 (start 100) is gone, and
        // 61 (start 950) is in a session numbered 50 again. Not signalled,
        // and not proven stopped.
        let recycled = FakeView::new(&[(61, 950, 50)]);
        assert!(!sweep_session(&recycled, leader(50, 100), TICK, TICK));
        assert!(!recycled.signalled(), "{:?}", recycled.killed);

        // Pid 50 is held by another leader (start 900), running or exited
        // and not reaped: the launch's session emptied before (Linux), so
        // nothing is signalled and it is stopped.
        for zombie in [false, true] {
            let mut reissued = FakeView::new(&[(50, 900, 50), (61, 950, 50)]);
            if zombie {
                reissued = reissued.zombie(50);
            }
            assert!(sweep_session(&reissued, leader(50, 100), TICK, TICK));
            assert!(!reissued.signalled());
            // Where a reissue proves nothing, it is not proven stopped either.
            let mut elsewhere = FakeView::new(&[(50, 900, 50), (61, 950, 50)]);
            elsewhere.reissue_proves_empty = false;
            assert!(!sweep_session(&elsewhere, leader(50, 100), TICK, TICK));
            assert!(!elsewhere.signalled());
        }

        // The leader is reaped and its number reused while the members are
        // listed: that listing is not the launch's, and nothing is signalled.
        let vanishing = FakeView::new(&[(50, 100, 50), (60, 120, 50)]);
        vanishing.on_list.borrow_mut().extend([
            (50, None),
            (60, None),
            (61, Some((950, 50, false))),
        ]);
        assert!(!sweep_session(&vanishing, leader(50, 100), TICK, TICK));
        assert!(
            vanishing.killed.borrow().is_empty(),
            "{:?}",
            vanishing.killed
        );

        // Member 60 exits after the listing and its pid is handed to an
        // unrelated process (start 5000, another session) before the handle
        // is opened: the identity check refuses it.
        let racing = FakeView::new(&[(50, 100, 50)]).listing(&[(50, 100), (60, 120)]);
        racing.on_open.borrow_mut().insert(60, (5000, 7, false));
        assert!(sweep_session(&racing, leader(50, 100), LONG, TICK));
        assert_eq!(*racing.killed.borrow(), vec![(50, 100)], "never 60");
        // Same start, another session: refused too.
        let moved = FakeView::new(&[(50, 100, 50), (60, 120, 77)]).listing(&[(50, 100), (60, 120)]);
        assert!(sweep_session(&moved, leader(50, 100), LONG, TICK));
        assert_eq!(*moved.killed.borrow(), vec![(50, 100)], "never 60");

        // A listed member that started before the leader is not the
        // launch's: never signalled, so the stop is not proven; the leader is
        // killed when the bound passes.
        let older = FakeView::new(&[(50, 100, 50), (40, 90, 50)]);
        assert!(!sweep_session(&older, leader(50, 100), TICK, TICK));
        assert_eq!(*older.killed.borrow(), vec![(50, 100)], "never 40");

        // Seen empty once (the leader exited, not reaped), then the number
        // shows members again: not swept.
        let late = FakeView::new(&[(50, 100, 50)])
            .zombie(50)
            .listing(&[])
            .listing(&[(70, 3000)]);
        assert!(sweep_session(&late, leader(50, 100), LONG, TICK));
        assert!(late.killed.borrow().is_empty());
    }

    /// PRD #1790 stage 3 (round-4 F5): a member no pinned handle can be
    /// opened on (a full descriptor table, a refused call) is never
    /// signalled by its pid: the stop is not proven, and only the stopped
    /// leader is killed once the bound passes.
    #[cfg(unix)]
    #[test]
    fn a_member_with_no_pinned_handle_is_not_signalled() {
        let mut view = FakeView::new(&[(50, 100, 50), (60, 120, 50)]);
        view.unusable.insert(60);
        assert!(!sweep_session(&view, leader(50, 100), TICK, TICK));
        assert_eq!(*view.stopped.borrow(), vec![50]);
        assert_eq!(*view.killed.borrow(), vec![(50, 100)], "never 60");
        // A leader no handle can be had on is not stopped, and the session is
        // still swept while it is there to name it.
        let mut leaderless = FakeView::new(&[(50, 100, 50), (60, 120, 50)]);
        leaderless.unusable.insert(50);
        assert!(!sweep_session(&leaderless, leader(50, 100), TICK, TICK));
        assert!(leaderless.stopped.borrow().is_empty());
        assert_eq!(*leaderless.killed.borrow(), vec![(60, 120)]);
    }

    /// What a [`RecordingChild`] was asked: its pid (what a signal by number
    /// starts from) and its own `kill`.
    #[cfg(unix)]
    #[derive(Debug, Default)]
    struct Asked {
        pid: std::sync::atomic::AtomicUsize,
        kill: std::sync::atomic::AtomicUsize,
    }

    #[cfg(unix)]
    impl Asked {
        fn counts(&self) -> (usize, usize) {
            use std::sync::atomic::Ordering::SeqCst;
            (self.pid.load(SeqCst), self.kill.load(SeqCst))
        }
    }

    /// A registry child that records every pid lookup and `kill` and has
    /// already exited. Its pid is one no process can hold (above every
    /// `pid_max`), standing in for the leader number, so even a regression
    /// that signalled it would reach no process.
    #[cfg(unix)]
    #[derive(Debug)]
    struct RecordingChild(Arc<Asked>);

    #[cfg(unix)]
    impl portable_pty::ChildKiller for RecordingChild {
        fn kill(&mut self) -> std::io::Result<()> {
            self.0
                .kill
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
            Box::new(RecordingChild(self.0.clone()))
        }
    }

    #[cfg(unix)]
    impl portable_pty::Child for RecordingChild {
        fn try_wait(&mut self) -> std::io::Result<Option<portable_pty::ExitStatus>> {
            Ok(Some(portable_pty::ExitStatus::with_exit_code(0)))
        }

        fn wait(&mut self) -> std::io::Result<portable_pty::ExitStatus> {
            Ok(portable_pty::ExitStatus::with_exit_code(0))
        }

        fn process_id(&self) -> Option<u32> {
            self.0.pid.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(i32::MAX as u32)
        }
    }

    /// A registry child a restore started, recording every pid lookup and
    /// `kill`, with its numeric signals put under a restore's authority.
    #[cfg(unix)]
    fn restored_child(
        registry: &AgentPtyRegistry,
        name: &str,
    ) -> (String, Arc<Asked>, Arc<SignalAuthority>) {
        let asked = Arc::new(Asked::default());
        let id = registry.insert_test_member_for_test(
            Box::new(RecordingChild(asked.clone())),
            &format!("restored-{name}"),
            name,
            true,
        );
        let (_, _, authority) = registry
            .put_signals_under_authority(&id)
            .expect("a running agent");
        (id, asked, authority)
    }

    /// PRD #1790 stage 3 (round 5, N1; round 6, B2): the whole stop of a
    /// restored agent, its sweep with the signal authority held and then its
    /// close (the one `StopAgent` runs), records no signal to a leader
    /// number that passed to another process: neither when the launch's
    /// leader (50, start 100) was already replaced by an unrelated leader
    /// (50, start 900) before the sweep, nor when the sweep killed the
    /// launch's leader and its number was reused before the close. The
    /// sweep's own kills are the only signals; an ordinary close, with no
    /// authority retired, does ask for the pid it signals.
    #[cfg(unix)]
    #[test]
    fn the_whole_stop_signals_nothing_after_its_sweep() {
        // Replaced before the sweep.
        let view = FakeView::new(&[(50, 900, 50), (61, 950, 50)]);
        let registry = AgentPtyRegistry::new();
        let (id, asked, authority) = restored_child(&registry, "stop-1");
        let before = asked.counts();
        assert!(sweep_then_retire(
            &view,
            leader(50, 100),
            TICK,
            TICK,
            &authority
        ));
        registry.close_agent(&id).expect("closed");
        assert!(!view.signalled(), "{:?}", view.killed);
        assert_eq!(asked.counts(), before, "nothing aimed at pid 50 by number");

        // Replaced between the sweep and the close.
        let view = FakeView::new(&[(50, 100, 50), (60, 120, 50)]);
        let (id, asked, authority) = restored_child(&registry, "stop-2");
        let before = asked.counts();
        assert!(sweep_then_retire(
            &view,
            leader(50, 100),
            LONG,
            TICK,
            &authority
        ));
        // The launch's leader was reaped and its number reused.
        view.table.borrow_mut().insert(50, (900, 50, false));
        registry.close_agent(&id).expect("closed");
        assert_eq!(
            *view.killed.borrow(),
            vec![(60, 120), (50, 100)],
            "the sweep's kills, and nothing of (50, 900)"
        );
        assert_eq!(asked.counts(), before, "nothing aimed at pid 50 by number");
        // Without the retirement the close would have asked for the pid.
        let (id, unretired, _authority) = restored_child(&registry, "stop-3");
        let before = unretired.counts();
        registry.close_agent(&id).expect("closed");
        assert!(
            unretired.counts().0 > before.0,
            "premise: an ordinary close signals by the child's pid"
        );
    }

    /// PRD #1790 stage 3 (round 6, B2): a close that took the restored
    /// child out of the registry before the restore's sweep began (a person
    /// closing the pane, held after its removal and before it signals) sends
    /// that child nothing once the sweep has run, even though the launch's
    /// leader number now belongs to another process: the authority went
    /// with the child it took. Released before the retirement instead, the
    /// same held close does signal it, by its pid.
    #[cfg(unix)]
    #[test]
    fn a_close_that_holds_the_child_signals_nothing_after_the_sweep() {
        let registry = AgentPtyRegistry::new();
        let view = FakeView::new(&[(50, 100, 50), (60, 120, 50)]);
        let (id, asked, authority) = restored_child(&registry, "held-1");
        let (reached, release) = registry.hold_close_before_reap_for_test(&id);
        std::thread::scope(|scope| {
            let closing = scope.spawn(|| registry.close_agent(&id));
            reached.recv().expect("the close took the child");
            assert!(
                registry.child_identity(&id).is_none(),
                "premise: the child is out of the registry"
            );
            let before = asked.counts();
            assert!(sweep_then_retire(
                &view,
                leader(50, 100),
                LONG,
                TICK,
                &authority
            ));
            // The launch's leader was reaped and its number reused.
            view.table.borrow_mut().insert(50, (900, 50, false));
            release.send(()).unwrap();
            closing.join().unwrap().expect("closed");
            assert_eq!(asked.counts(), before, "nothing aimed at pid 50 by number");
        });
        assert_eq!(*view.killed.borrow(), vec![(60, 120), (50, 100)]);

        // Premise: a held close let go before any sweep signals by the pid.
        let (id, asked, _authority) = restored_child(&registry, "held-2");
        let (reached, release) = registry.hold_close_before_reap_for_test(&id);
        std::thread::scope(|scope| {
            let closing = scope.spawn(|| registry.close_agent(&id));
            reached.recv().expect("the close took the child");
            let before = asked.counts();
            release.send(()).unwrap();
            closing.join().unwrap().expect("closed");
            assert!(asked.counts().0 > before.0, "it asked for the pid");
        });
    }

    /// PRD #1790 stage 3 (audit B1): a restored agent is in the conversation
    /// its restore confirmed, from the durable successor link alone, before
    /// its own session report exists; it stops being so once it reports
    /// another conversation while it runs, or, once it ended or its run is
    /// gone, only once its launch is proven gone (review Greptile P1).
    #[test]
    fn a_confirmed_successor_owns_its_conversation_before_its_own_report() {
        use crate::work_journal::{EndHow, JournalRead, Line};
        const SESSION: &str = "fedcba98-7654-4321-8fab-0123456789ab";
        const OTHER: &str = "abcdef01-7654-4321-8fab-0123456789ab";
        let work = WorkId::parse("w-abcdefgh-0000000000000001").expect("a work id");
        let a = AttemptId::parse("r-old/1").unwrap();
        let b = AttemptId::parse("r-old/2").unwrap();
        let successor = AttemptId::parse("r-live/1").unwrap();
        let line = |run: &str, seq: u64, event: Event| Line {
            v: 1,
            ts_ms: seq,
            run: run.to_string(),
            seq,
            event,
        };
        let edge = Event::AttemptRestored {
            work: work.clone(),
            from: a.clone(),
            to: successor.clone(),
            how: RestoredHow::Resumed,
            session: Some(SESSION.into()),
            auto: false,
            task_held: false,
        };
        let live = |run: &str| run == "r-live";
        let mut read = JournalRead {
            lines: vec![line("r-live", 1, edge)],
            ..JournalRead::default()
        };
        let record = |pid: Option<u32>, pid_start: Option<u64>| LaunchRecord {
            pane_kind: None,
            authoring_kind: None,
            v: crate::launch_records::SCHEMA_VERSION,
            work: work.clone(),
            attempt: successor.clone(),
            command: None,
            shell: None,
            agent_type: None,
            cwd: Some("/w".into()),
            cwd_moved_from: None,
            cwd_identity: None,
            name: None,
            role: None,
            orchestration: None,
            orchestration_id: None,
            ts_ms: 1,
            pid,
            pid_start,
            job: None,
            boot: None,
            elevated: None,
            launch_nonce: None,
            restore_of: None,
            outside_launcher: false,
            seat: None,
        };
        assert!(Sessions::of(&read).in_use(&b, SESSION, &live, &[]));
        assert!(!Sessions::of(&read).in_use(&b, OTHER, &live, &[]));
        assert!(
            !Sessions::of(&read).in_use(&successor, SESSION, &|_: &str| false, &[]),
            "its own conversation is not in use by itself"
        );
        // Its run is gone: it holds the conversation until its launch is
        // proven gone.
        let dead = |_: &str| false;
        assert!(
            Sessions::of(&read).in_use(&b, SESSION, &dead, &[]),
            "no record to check"
        );
        assert!(
            Sessions::of(&read).in_use(&b, SESSION, &dead, &[record(None, None)]),
            "a process it cannot check"
        );
        #[cfg(target_os = "linux")]
        {
            let me = std::process::id();
            let start = crate::platform::proc::process_start_of(me);
            assert!(
                Sessions::of(&read).in_use(&b, SESSION, &dead, &[record(Some(me), start)]),
                "a process of its launch still running"
            );
            assert!(
                !Sessions::of(&read).in_use(
                    &b,
                    SESSION,
                    &dead,
                    &[record(Some(i32::MAX as u32), Some(1))]
                ),
                "a launch proven gone lets it go"
            );
        }
        // It reports another conversation: it left this one.
        read.lines.push(line(
            "r-live",
            2,
            Event::AttemptSession {
                work: work.clone(),
                attempt: successor.clone(),
                session: OTHER.into(),
                agent: crate::event::AgentType::ClaudeCode,
                own: true,
            },
        ));
        assert!(!Sessions::of(&read).in_use(&b, SESSION, &live, &[]));
        assert!(Sessions::of(&read).in_use(&b, OTHER, &live, &[]));
        read.lines.push(line(
            "r-live",
            3,
            Event::AttemptEnded {
                work: work.clone(),
                attempt: successor.clone(),
                how: EndHow::Exited,
                code: None,
                cause: None,
            },
        ));
        assert!(!Sessions::of(&read).in_use(&b, OTHER, &live, &[]));
        // Ended: what it left behind may still be in the conversation its
        // restore confirmed.
        assert!(Sessions::of(&read).in_use(&b, SESSION, &live, &[]));
        #[cfg(target_os = "linux")]
        assert!(!Sessions::of(&read).in_use(
            &b,
            SESSION,
            &live,
            &[record(Some(i32::MAX as u32), Some(1))]
        ));
    }

    /// PRD #1790 stage 3 (audit B2): an agent a failed restore could not be
    /// proven to stop fences the conversations it may be writing to, from
    /// every item, until its launch is proven gone; its attempt ending in
    /// the journal does not lift that.
    #[test]
    fn an_unproven_stop_fences_its_conversation_until_its_launch_is_gone() {
        use crate::work_journal::{EndHow, JournalRead, Line};
        const SESSION: &str = "fedcba98-7654-4321-8fab-0123456789ab";
        let work = WorkId::parse("w-abcdefgh-0000000000000001").expect("a work id");
        let a = AttemptId::parse("r-old/1").unwrap();
        let successor = AttemptId::parse("r-live/1").unwrap();
        let line = |seq: u64, event: Event| Line {
            v: 1,
            ts_ms: seq,
            run: "r-live".into(),
            seq,
            event,
        };
        let read = JournalRead {
            lines: vec![
                line(
                    1,
                    Event::RestoreFailed {
                        work: work.clone(),
                        attempt: a,
                        failure: RestoreFailure::Unknown,
                        shim: None,
                        to: Some(successor.clone()),
                        sessions: vec![SESSION.into()],
                        unknown_session: false,
                    },
                ),
                line(
                    2,
                    Event::AttemptEnded {
                        work: work.clone(),
                        attempt: successor.clone(),
                        how: EndHow::Exited,
                        code: None,
                        cause: None,
                    },
                ),
            ],
            ..JournalRead::default()
        };
        let sessions = Sessions::of(&read);
        let record = |pid: Option<u32>, pid_start: Option<u64>| LaunchRecord {
            pane_kind: None,
            authoring_kind: None,
            v: crate::launch_records::SCHEMA_VERSION,
            work: work.clone(),
            attempt: successor.clone(),
            command: None,
            shell: None,
            agent_type: None,
            cwd: Some("/w".into()),
            cwd_moved_from: None,
            cwd_identity: None,
            name: None,
            role: None,
            orchestration: None,
            orchestration_id: None,
            ts_ms: 1,
            pid,
            pid_start,
            job: None,
            boot: None,
            elevated: None,
            launch_nonce: None,
            restore_of: None,
            outside_launcher: false,
            seat: None,
        };
        assert!(
            sessions.fenced(SESSION, None, &[]),
            "no record to check: fenced"
        );
        assert!(
            sessions.fenced(SESSION, None, &[record(None, None)]),
            "a process it cannot check: fenced"
        );
        assert!(!sessions.fenced("another", None, &[record(None, None)]));
        #[cfg(target_os = "linux")]
        {
            let me = std::process::id();
            let start = crate::platform::proc::process_start_of(me);
            assert!(
                sessions.fenced(SESSION, None, &[record(Some(me), start)]),
                "a process still running: fenced"
            );
            assert!(
                !sessions.fenced(SESSION, None, &[record(Some(i32::MAX as u32), Some(1))]),
                "a launch proven gone lifts it"
            );
        }
    }

    /// PRD #1790 stage 3 (round-4 B2): an agent a failed restore could not
    /// be proven to stop, and whose conversation the deck does not know,
    /// fences every conversation of agents of its kind, and only of its kind
    /// (both kinds known), until its launch is proven gone.
    #[test]
    fn a_survivor_in_an_unknown_conversation_fences_its_whole_kind() {
        use crate::event::AgentType;
        use crate::work_journal::{JournalRead, Line};
        let work = WorkId::parse("w-abcdefgh-0000000000000001").expect("a work id");
        let successor = AttemptId::parse("r-live/1").unwrap();
        let read = JournalRead {
            lines: vec![Line {
                v: 1,
                ts_ms: 1,
                run: "r-live".into(),
                seq: 1,
                event: Event::RestoreFailed {
                    work: work.clone(),
                    attempt: AttemptId::parse("r-old/1").unwrap(),
                    failure: RestoreFailure::Refused,
                    shim: None,
                    to: Some(successor.clone()),
                    sessions: vec!["asked-for".into()],
                    unknown_session: true,
                },
            }],
            ..JournalRead::default()
        };
        let sessions = Sessions::of(&read);
        let record = |agent_type: Option<AgentType>| LaunchRecord {
            pane_kind: None,
            authoring_kind: None,
            v: crate::launch_records::SCHEMA_VERSION,
            work: work.clone(),
            attempt: successor.clone(),
            command: None,
            shell: None,
            agent_type,
            cwd: Some("/w".into()),
            cwd_moved_from: None,
            cwd_identity: None,
            name: None,
            role: None,
            orchestration: None,
            orchestration_id: None,
            ts_ms: 1,
            pid: None,
            pid_start: None,
            job: None,
            boot: None,
            elevated: None,
            launch_nonce: None,
            restore_of: None,
            outside_launcher: false,
            seat: None,
        };
        let claude = Some(&AgentType::ClaudeCode);
        let claude_record = [record(Some(AgentType::ClaudeCode))];
        assert!(sessions.fenced("any-other", claude, &claude_record));
        assert!(
            !sessions.fenced("any-other", Some(&AgentType::Codex), &claude_record),
            "another kind's conversation is not its"
        );
        assert!(
            sessions.fenced("asked-for", Some(&AgentType::Codex), &claude_record),
            "a conversation it named is fenced whatever the kind"
        );
        assert!(
            sessions.fenced("any-other", claude, &[record(None)]),
            "its kind unknown"
        );
        assert!(
            sessions.fenced("any-other", None, &claude_record),
            "ours unknown"
        );
        assert!(
            sessions.fenced("any-other", claude, &[]),
            "no record to check"
        );
        #[cfg(target_os = "linux")]
        {
            let mut gone = record(Some(AgentType::ClaudeCode));
            gone.pid = Some(i32::MAX as u32);
            gone.pid_start = Some(1);
            assert!(
                !sessions.fenced("any-other", claude, &[gone]),
                "proven gone"
            );
        }
    }

    /// PRD #1790 stage 3 (round-4 B2): what a failed start fences: the
    /// conversations it named, and its kind only when where it went is not
    /// known and a restore of that kind exists.
    #[test]
    fn a_fence_covers_its_kind_only_when_its_conversation_is_unknown() {
        use crate::event::AgentType;
        let known = Fence::new(["s".to_string(), "u".to_string(), "s".to_string()])
            .unknown_unless(true)
            .of(Some(&AgentType::ClaudeCode));
        assert_eq!(known.sessions, ["s", "u"]);
        assert!(!known.unknown);
        let lost = Fence::new(["s".to_string()]).unknown_unless(false);
        assert!(lost.clone().of(Some(&AgentType::ClaudeCode)).unknown);
        assert!(lost.clone().of(None).unknown, "a kind not known");
        let _cannot_resume =
            crate::agent_registry::without_resume_for_test::stand_in(AgentType::OpenCode);
        assert!(
            !lost.of(Some(&AgentType::OpenCode)).unknown,
            "no restore of its kind exists to fence"
        );
    }

    /// What a fence marker or a launch record names an agent by: its first
    /// process and, on Windows, the job that holds whatever it started.
    #[derive(Clone)]
    struct Named {
        pid: u32,
        start: Option<u64>,
        job: Option<String>,
    }

    /// An agent of which nothing is left: no process holds this pid, and no
    /// job has this name.
    fn gone_agent() -> Named {
        Named {
            pid: i32::MAX as u32,
            start: Some(1),
            job: cfg!(windows).then(|| format!(r"Global\dot-agent-deck-agent-{}", "0".repeat(32))),
        }
    }

    /// An agent that runs until this is dropped: the test's own process, and
    /// on Windows, where the job has to hold it, one of its own.
    struct RunningAgent {
        named: Named,
        #[cfg(windows)]
        child: std::process::Child,
        #[cfg(windows)]
        _job: crate::platform::proc::AgentProcessGroup,
    }

    impl RunningAgent {
        #[cfg(unix)]
        fn start() -> Self {
            let pid = std::process::id();
            let start = crate::platform::proc::process_start_of(pid);
            Self {
                named: Named {
                    pid,
                    start,
                    job: None,
                },
            }
        }

        #[cfg(windows)]
        fn start() -> Self {
            let child = std::process::Command::new("ping.exe")
                .args(["-n", "61", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .expect("start ping");
            let pid = child.id();
            let job = crate::platform::proc::AgentProcessGroup::adopt(Some(pid));
            Self {
                named: Named {
                    pid,
                    start: crate::platform::proc::process_start_of(pid),
                    job: Some(job.held_by().expect("the job has a name").to_string()),
                },
                child,
                _job: job,
            }
        }
    }

    #[cfg(windows)]
    impl Drop for RunningAgent {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// A fence marker that names `agent`, or no agent.
    fn fence_marker(
        from: &AttemptId,
        sessions: &[&str],
        unknown: bool,
        agent: Option<&Named>,
    ) -> claim::Marker {
        claim::Marker {
            from: from.clone(),
            to: None,
            pane: None,
            launch_nonce: None,
            pid: agent.map(|agent| agent.pid),
            pid_start: agent.and_then(|agent| agent.start),
            #[cfg(windows)]
            job: agent.and_then(|agent| agent.job.clone()),
            #[cfg(windows)]
            boot: None,
            sessions: sessions.iter().map(|s| s.to_string()).collect(),
            unknown,
            kind: Some(AgentType::Pi),
        }
    }

    /// PRD #1790 stage 3 (round 5, R1/R2): the state directory's restore
    /// lock is held by one request at a time, from this daemon or another
    /// (a second descriptor stands in for the other daemon), and is free
    /// again once dropped; its file stays.
    #[test]
    fn one_restore_acts_at_a_time_per_state_directory() {
        let state = crate::test_temp::tempdir().unwrap();
        let first = claim::restore_lock(state.path()).expect("free");
        assert_eq!(
            claim::restore_lock(state.path()).err(),
            Some(RestoreRefusal::RestoreBusy)
        );
        let other = crate::test_temp::tempdir().unwrap();
        assert!(
            claim::restore_lock(other.path()).is_ok(),
            "another state directory has its own"
        );
        drop(first);
        let again = claim::restore_lock(state.path()).expect("free again");
        assert!(
            state
                .path()
                .join(claim::CLAIMS_DIR)
                .join(claim::RESTORE_LOCK)
                .is_file()
        );
        drop(again);
    }

    /// PRD #1790 stage 3 (round 5, R1): a fence marker is placed even while
    /// another request (a dry run in another daemon, say) holds the claim on
    /// the conversation it fences:
    /// the marker is a file of its own, not a claim. Every later read fences
    /// that conversation, and, for a survivor whose conversation is not
    /// known, every conversation of its kind; the claim being released does
    /// not lift it, nor does a claim on the conversation being free.
    #[test]
    fn a_fence_marker_is_written_while_another_request_holds_its_conversation() {
        const U: &str = "a7000000-89ab-4cde-8fab-0123456789ab";
        let state = crate::test_temp::tempdir().unwrap();
        let from = AttemptId::parse("r-fence/1").unwrap();
        let dry_run = AttemptId::parse("r-fence/2").unwrap();
        // The other request's claim on U, held across the failure.
        let held = claim::take(state.path(), &dry_run, Some(U)).expect("free");
        let survivor = RunningAgent::start();
        let marker = fence_marker(&from, &[U], true, Some(&survivor.named));
        claim::place_marker(state.path(), &marker).expect("placed beside the claim");
        let running = |_: &claim::Marker| false;
        let markers = claim::Markers::read(state.path());
        assert!(!markers.unreadable());
        assert!(markers.fenced(U, Some(&AgentType::Codex), &running));
        assert!(
            markers.fenced("elsewhere", Some(&AgentType::Pi), &running),
            "its kind, its conversation not known"
        );
        assert!(!markers.fenced("elsewhere", Some(&AgentType::Codex), &running));
        assert!(markers.left_by(&from, &running));
        assert!(!markers.left_by(&dry_run, &running));
        drop(held);
        assert!(claim::take(state.path(), &dry_run, Some(U)).is_ok());
        let markers = claim::Markers::read(state.path());
        assert!(
            markers.fenced(U, Some(&AgentType::Codex), &running),
            "the claim's release does not lift it"
        );
        // The survivor still runs: not gone.
        let read = claim::Markers::read(state.path());
        assert!(read.fenced(U, None, &|m| marker_gone(m, &[])));
        assert_eq!(read.lift_gone(state.path(), &|m| marker_gone(m, &[])), 0);
    }

    /// PRD #1790 stage 3 (round 5, R1): a marker outlives the daemon that
    /// wrote it, and is lifted only once the agent it names is proven gone;
    /// one that cannot be read fails closed.
    #[test]
    fn a_fence_marker_lifts_only_once_its_agent_is_gone_and_an_unreadable_one_fences() {
        const U: &str = "a8000000-89ab-4cde-8fab-0123456789ab";
        let state = crate::test_temp::tempdir().unwrap();
        let from = AttemptId::parse("r-lift/1").unwrap();
        let gone = fence_marker(&from, &[U], false, Some(&gone_agent()));
        claim::place_marker(state.path(), &gone).unwrap();
        let unknown = fence_marker(&from, &[U], false, None);
        claim::place_marker(state.path(), &unknown).unwrap();
        let read = claim::Markers::read(state.path());
        let check = |m: &claim::Marker| marker_gone(m, &[]);
        assert!(
            read.fenced(U, None, &check),
            "an agent never named stays fenced"
        );
        assert_eq!(read.lift_gone(state.path(), &check), 1, "only the gone one");
        let dir = state.path().join(claim::CLAIMS_DIR);
        let names = || {
            std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("fence-"))
                .collect::<Vec<_>>()
        };
        assert_eq!(names().len(), 1);
        std::fs::remove_file(dir.join(&names()[0])).unwrap();
        assert!(!claim::Markers::read(state.path()).fenced(U, None, &check));
        // A marker that cannot be parsed fences everything.
        std::fs::write(dir.join("fence-0000000000000000.json"), b"{not json").unwrap();
        let read = claim::Markers::read(state.path());
        assert!(read.unreadable());
        assert!(read.fenced("anything", None, &|_| true));
    }

    /// PRD #1790 stage 3 (round 5, R1): a request's checks refuse a
    /// conversation a marker fences (`session-in-use`) and a restore or
    /// start over of the attempt whose failure the marker holds
    /// (`still-running`), as they do for the journal's own fence.
    #[test]
    fn a_fence_marker_refuses_like_a_recorded_failure() {
        let from = AttemptId::parse("r-mark/1").unwrap();
        let state = crate::test_temp::tempdir().unwrap();
        claim::place_marker(state.path(), &fence_marker(&from, &["u"], false, None)).unwrap();
        let markers = claim::Markers::read(state.path());
        let running = |_: &claim::Marker| false;
        let proven = |_: &claim::Marker| true;
        assert!(markers.left_by(&from, &running));
        assert!(!markers.left_by(&from, &proven));
        assert!(markers.fenced("u", None, &running));
        assert!(!markers.fenced("u", None, &proven));
        assert!(!markers.fenced("v", None, &running), "known: only its own");
    }

    /// PRD #1790 stage 3 (round 6, B1): a start's fence is on disk before
    /// its spawn runs, and a fence that cannot be written starts nothing:
    /// the request is refused `spawn-failed` and the spawn is never called.
    #[test]
    fn a_fence_that_cannot_be_written_before_the_spawn_starts_nothing() {
        let from = AttemptId::parse("r-pre/1").unwrap();
        let marker = claim::Marker {
            pane: Some("restored-pre-1".to_string()),
            ..fence_marker(&from, &["u"], true, None)
        };
        // A state directory that is a file: nothing can be written in it.
        let root = crate::test_temp::tempdir().unwrap();
        let blocked = root.path().join("state");
        std::fs::write(&blocked, b"").unwrap();
        let mut spawned = false;
        let refused = fenced_spawn(&blocked, &marker, || spawned = true);
        assert_eq!(refused.err(), Some(RestoreRefusal::SpawnFailed));
        assert!(!spawned, "nothing was started");

        let state = crate::test_temp::tempdir().unwrap();
        let (placed, seen) = fenced_spawn(state.path(), &marker, || {
            claim::Markers::read(state.path()).fenced("u", None, &|_| false)
        })
        .expect("written");
        assert!(seen, "the fence was on disk when the spawn ran");
        lift_marker(placed, state.path(), &from);
        assert!(!claim::Markers::read(state.path()).fenced("u", None, &|_| false));
    }

    /// A launch record for the marker tests: attempt `attempt` of `agent`,
    /// carrying the launch nonce `nonce`.
    fn nonce_record(attempt: &str, nonce: Option<&str>, agent: &Named) -> LaunchRecord {
        LaunchRecord {
            pane_kind: None,
            authoring_kind: None,
            v: crate::launch_records::SCHEMA_VERSION,
            work: WorkId::parse("w-abcdefgh-0000000000000001").expect("a work id"),
            attempt: AttemptId::parse(attempt).unwrap(),
            command: None,
            shell: None,
            agent_type: None,
            cwd: None,
            cwd_moved_from: None,
            cwd_identity: None,
            name: None,
            role: None,
            orchestration: None,
            orchestration_id: None,
            ts_ms: 0,
            pid: Some(agent.pid),
            pid_start: agent.start,
            job: agent.job.clone(),
            boot: None,
            elevated: None,
            launch_nonce: nonce.map(str::to_string),
            restore_of: None,
            outside_launcher: false,
            seat: None,
        }
    }

    /// PRD #1790 stage 3 (round 6, B1; round 7): a placed marker is narrowed
    /// in place (one file, its new content), and a marker that names only
    /// the launch nonce drawn for its start lifts by that agent's launch
    /// record: the one record carrying the nonce, proven gone. A record
    /// still running, no record, a record of another nonce, or two records
    /// of the nonce keep it.
    #[test]
    fn a_pre_spawn_marker_narrows_in_place_and_lifts_by_its_launch_nonce() {
        const NONCE: &str = "00112233445566778899aabbccddeeff";
        let state = crate::test_temp::tempdir().unwrap();
        let from = AttemptId::parse("r-pane/1").unwrap();
        let wide = claim::Marker {
            pane: Some("restored-pane-1".to_string()),
            launch_nonce: Some(NONCE.to_string()),
            ..fence_marker(&from, &["u"], true, None)
        };
        let placed = claim::place_marker(state.path(), &wide).unwrap();
        let narrow = claim::Marker {
            unknown: false,
            ..wide.clone()
        };
        placed.narrow(state.path(), &narrow).unwrap();
        let read = claim::Markers::read(state.path());
        let running = |_: &claim::Marker| false;
        assert!(read.fenced("u", Some(&AgentType::Pi), &running));
        assert!(
            !read.fenced("elsewhere", Some(&AgentType::Pi), &running),
            "narrowed"
        );
        let files = std::fs::read_dir(state.path().join(claim::CLAIMS_DIR))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("fence-"))
            .count();
        assert_eq!(files, 1, "narrowed in place");

        let running_agent = RunningAgent::start();
        let gone = nonce_record("r-later/7", Some(NONCE), &gone_agent());
        let alive = nonce_record("r-later/7", Some(NONCE), &running_agent.named);
        let other = nonce_record("r-later/7", Some("ff"), &gone_agent());
        assert!(marker_gone(&narrow, std::slice::from_ref(&gone)));
        assert!(!marker_gone(&narrow, std::slice::from_ref(&alive)));
        assert!(!marker_gone(&narrow, std::slice::from_ref(&other)));
        assert!(!marker_gone(&narrow, &[]));
        assert!(!marker_gone(&narrow, &[gone.clone(), gone.clone()]));
        let no_nonce = claim::Marker {
            launch_nonce: None,
            ..narrow.clone()
        };
        assert!(
            !marker_gone(&no_nonce, std::slice::from_ref(&gone)),
            "no nonce, no attempt, no leader: never"
        );
        assert_eq!(
            claim::Markers::read(state.path()).lift_gone(state.path(), &|m| marker_gone(
                m,
                std::slice::from_ref(&gone)
            )),
            1
        );
    }

    /// PRD #1790 stage 3 (round 7, B1): pane ids repeat across daemons (the
    /// counter starts again in each, and a long name used to cut off the
    /// random part), so a retained launch record of an older, finished
    /// launch in the same pane does not lift a new launch's marker; only the
    /// record carrying the new launch's nonce does. Once the marker names
    /// its attempt, the lookup is by that attempt alone, and a gone record
    /// sharing the pane or the nonce makes it neither ambiguous nor lifts
    /// it.
    #[test]
    fn an_older_launch_in_the_same_pane_does_not_lift_a_new_marker() {
        const PANE: &str = "sched-restored-a-long-name-0";
        const NEW: &str = "0123456789abcdef0123456789abcdef";
        let from = AttemptId::parse("r-old/3").unwrap();
        let marker = claim::Marker {
            pane: Some(PANE.to_string()),
            launch_nonce: Some(NEW.to_string()),
            ..fence_marker(&from, &["u"], true, None)
        };
        let running_agent = RunningAgent::start();
        // The older launch in this pane: written before nonces, finished.
        let older = nonce_record("r-old/3", None, &gone_agent());
        assert!(
            !marker_gone(&marker, std::slice::from_ref(&older)),
            "an older launch in the same pane proves nothing"
        );
        // The new launch's record: running keeps it, gone lifts it.
        let new_running = nonce_record("r-new/1", Some(NEW), &running_agent.named);
        let new_gone = nonce_record("r-new/1", Some(NEW), &gone_agent());
        assert!(!marker_gone(&marker, &[older.clone(), new_running.clone()]));
        assert!(marker_gone(&marker, &[older.clone(), new_gone.clone()]));
        // Narrowed to its attempt: that attempt's record alone decides.
        let to = claim::Marker {
            to: Some(AttemptId::parse("r-new/1").unwrap()),
            ..marker.clone()
        };
        assert!(!marker_gone(&to, &[older.clone(), new_running.clone()]));
        assert!(marker_gone(&to, &[older.clone(), new_gone.clone()]));
        let unrelated = nonce_record("r-other/2", Some(NEW), &gone_agent());
        assert!(
            !marker_gone(&to, &[unrelated.clone(), new_running]),
            "a gone record of another attempt does not lift it"
        );
        assert!(
            marker_gone(&to, &[unrelated, new_gone]),
            "nor makes the attempt's own record ambiguous"
        );

        // The pane id a restore draws keeps its random part, whatever the
        // name's length.
        let long = "n".repeat(120);
        let ids: Vec<_> = (0..2).map(|_| restored_pane_id(Some(&long))).collect();
        for id in &ids {
            assert!(crate::agent_pty::is_valid_pane_id_env(id), "{id}");
            let random = id
                .rsplit('-')
                .nth(1)
                .expect("a random part before the counter");
            assert_eq!(random.len(), 6, "{id}");
            assert!(random.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
        }
    }

    /// PRD #2828: a start over with no conversation to compare believes the
    /// shim's acknowledgement only once it has stood for a moment: the system
    /// can still refuse the program, and the shim then takes it back. One that
    /// stands is a fresh start.
    #[tokio::test]
    async fn a_start_over_is_not_confirmed_when_its_program_is_then_refused() {
        use crate::telemetry::shim::{REFUSED_PROGRAM_NOT_STARTED, REFUSED_SUFFIX, open_acks};
        let registry = Arc::new(AgentPtyRegistry::new());
        let waits = if cfg!(windows) {
            "ping -n 31 127.0.0.1"
        } else {
            "sleep 30"
        };
        let agent = registry
            .spawn_agent(SpawnOptions {
                command: Some(waits),
                ..SpawnOptions::default()
            })
            .unwrap();
        let dir = crate::test_temp::tempdir().unwrap();
        let acks = open_acks(&dir.path().join("bin"), true).unwrap();
        let write = |name: String, body: &str| {
            use std::io::Write as _;
            let mut file = acks.create_new_owner_only(&name).unwrap();
            file.write_all(body.as_bytes()).unwrap();
        };
        let state: crate::state::SharedState = Default::default();
        let confirm = async |token: &'static str| {
            confirm_fresh(
                &registry,
                &state,
                "no-pane",
                &agent,
                (&acks, token),
                None,
                None,
                Duration::from_secs(10),
                &mut || {},
            )
            .await
        };

        write("refused-token".into(), "codex");
        let (refused, ()) = tokio::join!(confirm("refused-token"), async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            write(
                format!("refused-token{REFUSED_SUFFIX}"),
                REFUSED_PROGRAM_NOT_STARTED,
            );
        });
        assert_eq!(
            refused.expect_err("nothing was started").reason,
            RestoreRefusal::ProgramNotStarted
        );

        write("applied-token".into(), "codex");
        assert_eq!(confirm("applied-token").await.unwrap(), None);
        registry.shutdown_all();
    }

    /// PRD #1790 stage 3 (round 7, B2): a spawn refused after its fork (the
    /// race a shutdown or an admission freeze wins, injected here) returns
    /// an error, and the fork watch armed around it reports the child it
    /// started, by pid and start time. A spawn that fails before its fork
    /// reports nothing started.
    #[test]
    fn a_spawn_refused_after_its_fork_reports_the_child_it_started() {
        use crate::agent_pty::{FAULT_SPAWN_BEFORE_PUBLISH, ForkWatch, Forked, TestFault};
        let registry = Arc::new(AgentPtyRegistry::new());
        registry.inject_fault_for_test(FAULT_SPAWN_BEFORE_PUBLISH, TestFault::Fail);
        let watch = ForkWatch::arm();
        let waits = if cfg!(windows) {
            "ping -n 31 127.0.0.1"
        } else {
            "sleep 30"
        };
        let spawned = registry.spawn_agent(SpawnOptions {
            command: Some(waits),
            ..SpawnOptions::default()
        });
        let forked = watch.forked();
        assert!(spawned.is_err(), "refused after its fork");
        let pid = match &forked {
            Forked::Child(Some(leader)) if cfg!(unix) => leader.pid,
            #[cfg(windows)]
            Forked::Held { first, .. } => first.0,
            _ => panic!("the child it started is reported: {forked:?}"),
        };
        assert!(pid > 0);
        assert!(registry.agent_ids().is_empty(), "nothing published");

        let watch = ForkWatch::arm();
        let spawned = registry.spawn_agent(SpawnOptions {
            command: Some(waits),
            cwd: Some("/nonexistent/dot-agent-deck-round-7"),
            ..SpawnOptions::default()
        });
        assert!(spawned.is_err(), "refused before its fork");
        assert_eq!(watch.forked(), Forked::Nothing);
    }

    /// PRD #1790 stage 3 (round 7, B2): a failed spawn's fence lifts only
    /// when the spawn is known to have left nothing running: it started no
    /// child, or the session the child led is seen empty. A child of the
    /// launch left in that session after the leader was reaped keeps it,
    /// and is not signalled; a child whose identity was not read keeps it.
    #[cfg(unix)]
    #[test]
    fn a_failed_spawn_lifts_its_marker_only_once_nothing_was_left_running() {
        use crate::agent_pty::Forked;
        let nobody = FakeView::new(&[]);
        assert!(spawn_left_nothing(&nobody, Forked::Nothing, TICK, TICK));
        assert!(!spawn_left_nothing(
            &nobody,
            Forked::Child(None),
            TICK,
            TICK
        ));
        // The leader was reaped by the refused spawn; its session is empty.
        assert!(spawn_left_nothing(
            &nobody,
            Forked::Child(Some(leader(50, 100))),
            LONG,
            TICK
        ));
        // A same-session child in another process group survived.
        let survivor = FakeView::new(&[(61, 130, 50)]);
        assert!(!spawn_left_nothing(
            &survivor,
            Forked::Child(Some(leader(50, 100))),
            TICK,
            TICK
        ));
        assert!(
            !survivor.signalled(),
            "nothing signalled once the leader is gone"
        );
    }

    /// PRD #2828: on Windows a failed spawn's fence lifts once the job its
    /// child was put in is empty, and what still runs in it is ended first. A
    /// child that was put in none, or in one the deck did not name, keeps it.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_failed_spawn_lifts_its_marker_only_once_its_job_is_empty() {
        use crate::agent_pty::Forked;
        use crate::platform::proc::SessionMember;
        assert!(failed_spawn_left_nothing(Forked::Nothing).await);
        assert!(!failed_spawn_left_nothing(Forked::Child(None)).await);

        let mut agent = RunningAgent::start();
        let pid = agent.named.pid;
        let start = agent.named.start.expect("it runs");
        let alone = Forked::Child(Some(SessionMember { pid, start }));
        assert!(!failed_spawn_left_nothing(alone).await);
        let held = |job: &str| Forked::Held {
            job: job.to_string(),
            first: (pid, start),
        };
        assert!(!failed_spawn_left_nothing(held("some-other-job")).await);
        assert!(
            agent.child.try_wait().unwrap().is_none(),
            "ended without its job"
        );

        let job = agent.named.job.clone().expect("it has one");
        assert!(failed_spawn_left_nothing(held(&job)).await);
        assert!(agent.child.try_wait().unwrap().is_some(), "still running");
    }

    /// PRD #1790 stage 3 (round-4 F1): journal retention keeps a restore's
    /// safety evidence while the successor it names is not proven gone.
    /// Small limits and a compaction of the sealed segment between the first
    /// restore and a second request: a confirmed successor's link (the
    /// `journal/restore/026` shape, its own session report withheld) and an
    /// unproven stop's fence (the `/027` shape, the successor's attempt ended
    /// in the journal) survive with the work that started the successor, and
    /// the second request's read still finds the conversation in use. Once
    /// the successor is proven gone, they go like any finished work.
    #[test]
    fn compaction_keeps_restore_evidence_while_its_successor_may_run() {
        use crate::deck_identity::DeckId;
        use crate::work_journal::{
            EndHow, JournalOptions, Launch, Line, Refs, Retention, WorkJournal,
        };
        const SESSION: &str = "c0000000-89ab-4cde-8fab-0123456789ab";
        const OTHER: &str = "c1000000-89ab-4cde-8fab-0123456789ab";
        const NOW: u64 = 1_800_000_000_000;
        let old = NOW - 40 * 24 * 60 * 60 * 1000;
        let state = crate::test_temp::tempdir().unwrap();
        let home = std::path::PathBuf::from("/home/someone");
        let work = |n: u64| WorkId::parse(&format!("w-abcdefgh-{n:016x}")).unwrap();
        let attempt = |n: u64| AttemptId::new("r-dead", n).unwrap();
        let mut events = Vec::new();
        let opened = |w: WorkId| Event::Opened {
            work: w,
            launch: Launch::Pane,
            parent: None,
            refs: Box::new(Refs::default()),
            workspace: None,
        };
        let started = |w: WorkId, n: u64| Event::AttemptStarted {
            work: w,
            attempt: attempt(n),
            pane: "3".into(),
            agent: n,
            role: None,
        };
        let ended = |w: WorkId, n: u64| Event::AttemptEnded {
            work: w,
            attempt: attempt(n),
            how: EndHow::Exited,
            code: None,
            cause: None,
        };
        // The /026 shape: work 1's attempt 1 was restored as attempt 2, in
        // work 2, which still runs and has reported no session.
        events.extend([
            opened(work(1)),
            started(work(1), 1),
            ended(work(1), 1),
            Event::AttemptRestored {
                work: work(1),
                from: attempt(1),
                to: attempt(2),
                how: RestoredHow::Resumed,
                session: Some(SESSION.into()),
                auto: false,
                task_held: false,
            },
            Event::Closed {
                work: work(1),
                how: CloseHow::Restored,
            },
            opened(work(2)),
            started(work(2), 2),
        ]);
        // The /027 shape: work 3's attempt 3 failed to restore as attempt 4,
        // in work 4, whose stop was not proven; attempt 4 ended.
        events.extend([
            opened(work(3)),
            started(work(3), 3),
            ended(work(3), 3),
            Event::RestoreFailed {
                work: work(3),
                attempt: attempt(3),
                failure: RestoreFailure::SessionMismatch,
                shim: None,
                to: Some(attempt(4)),
                sessions: vec![OTHER.into()],
                unknown_session: false,
            },
            opened(work(4)),
            started(work(4), 4),
            ended(work(4), 4),
        ]);
        // An unrelated finished work, which these limits let go.
        events.extend([
            opened(work(5)),
            Event::Closed {
                work: work(5),
                how: CloseHow::PaneClosed,
            },
        ]);
        let dir = crate::work_journal::make_dir_for_test(state.path());
        let mut text = String::new();
        for (seq, event) in events.into_iter().enumerate() {
            let seq = seq as u64 + 1;
            let line = Line {
                v: 1,
                ts_ms: old + seq,
                run: "r-dead".into(),
                seq,
                event,
            };
            text.push_str(
                std::str::from_utf8(
                    &crate::work_journal::encode_line_with_home(&line, &home).unwrap(),
                )
                .unwrap(),
            );
            text.push('\n');
        }
        std::fs::write(dir.join("run-r-dead.jsonl"), text).unwrap();
        let journal = WorkJournal::try_open_with(
            state.path(),
            "r-now",
            &DeckId::parse("abcdefgh").unwrap(),
            JournalOptions {
                home,
                ..JournalOptions::default()
            },
        )
        .unwrap();
        let small = Retention {
            max_age: Duration::from_secs(1),
            max_finished_works: 0,
        };
        let kept = |state: &Path| {
            let read = crate::work_journal::read_journal(state).unwrap();
            let mut works: Vec<WorkId> =
                read.lines.iter().map(|l| l.event.work().clone()).collect();
            works.sort();
            works.dedup();
            (read, works)
        };

        let report = journal
            .compact_guarded(NOW, small, &|_: &AttemptId| false)
            .unwrap();
        assert!(
            report.consumed_files > 0,
            "the sealed segment was folded: {report:?}"
        );
        let (read, works) = kept(state.path());
        assert_eq!(
            works,
            vec![work(1), work(2), work(3), work(4)],
            "only the unrelated finished work went"
        );
        let sessions = Sessions::of(&read);
        let second = AttemptId::parse("r-dead/9").unwrap();
        assert!(
            sessions.in_use(&second, SESSION, &|_: &str| true, &[]),
            "the confirmed successor still owns its conversation"
        );
        assert!(
            sessions.fenced(OTHER, Some(&crate::event::AgentType::ClaudeCode), &[]),
            "the unproven stop still fences its conversation"
        );

        // Proven gone: the evidence goes with its finished works. Work 2
        // still runs, so it stays.
        journal
            .compact_guarded(NOW, small, &|_: &AttemptId| true)
            .unwrap();
        let (_, works) = kept(state.path());
        assert_eq!(works, vec![work(2)]);
    }

    /// A team member's launch record for [`journal_restore_253_a_shared_first_run_is_no_team`]
    /// and [`journal_restore_254_an_unknown_first_run_grants_no_exemption`]:
    /// a role of orchestration instance `instance`, started for the team
    /// folder `team`, working in `cwd`.
    fn team_record(attempt: &AttemptId, cwd: &str, instance: &str, team: &str) -> LaunchRecord {
        LaunchRecord {
            pane_kind: None,
            authoring_kind: None,
            v: crate::launch_records::SCHEMA_VERSION,
            work: WorkId::parse("w-abcdefgh-0000000000000001").expect("a work id"),
            attempt: attempt.clone(),
            command: None,
            shell: None,
            agent_type: None,
            cwd: Some(cwd.into()),
            cwd_moved_from: None,
            cwd_identity: None,
            name: None,
            role: Some("coder".into()),
            orchestration: Some("team".into()),
            orchestration_id: Some(instance.into()),
            ts_ms: 1,
            pid: None,
            pid_start: None,
            job: None,
            boot: None,
            elevated: None,
            launch_nonce: None,
            restore_of: None,
            outside_launcher: false,
            seat: Some(crate::launch_records::RoleSeat {
                role_index: 1,
                is_start_role: false,
                orchestration_cwd: Some(team.into()),
                display_title: None,
            }),
        }
    }

    /// A journal holding one `attempt_restored` per `(to, from)` pair.
    fn restored(pairs: &[(&str, &str)]) -> crate::work_journal::JournalRead {
        use crate::work_journal::{JournalRead, Line};
        let attempt = |text: &str| AttemptId::parse(text).expect("an attempt id");
        JournalRead {
            lines: pairs
                .iter()
                .enumerate()
                .map(|(seq, (to, from))| Line {
                    v: 1,
                    ts_ms: 1,
                    run: attempt(to).run().into(),
                    seq: seq as u64 + 1,
                    event: Event::AttemptRestored {
                        work: WorkId::parse("w-abcdefgh-0000000000000001").expect("a work id"),
                        from: attempt(from),
                        to: attempt(to),
                        how: RestoredHow::Resumed,
                        session: None,
                        auto: true,
                        task_held: false,
                    },
                })
                .collect(),
            ..crate::work_journal::JournalRead::default()
        }
    }

    /// Scenario: Build a journal in which one daemon run started two different teams, A and B, each restored since, B three times, and put B's latest agent, live, in the folder of A's interrupted agent. Restoring A's agent there is refused `directory-in-use`, because a shared first run is no evidence that B is A's team; B's agent of the same team instance and team folder is not refused, and A's own live successor still is.
    #[spec("journal/restore/253")]
    #[test]
    fn journal_restore_253_a_shared_first_run_is_no_team() {
        let root = crate::test_temp::tempdir().unwrap();
        let w = root.path().to_str().unwrap().to_string();
        let attempt = |text: &str| AttemptId::parse(text).expect("an attempt id");
        // A0 = r-zero/1 -> A1 = r-one/1 (interrupted target);
        // B0 = r-zero/2 -> B1 = r-one/2 -> B2 = r-two/1 -> B3 = r-three/1 (live).
        let read = restored(&[
            ("r-one/1", "r-zero/1"),
            ("r-one/2", "r-zero/2"),
            ("r-two/1", "r-one/2"),
            ("r-three/1", "r-two/1"),
        ]);
        let sessions = Sessions::of(&read);
        let live = |run: &str| run == "r-three";
        let target = attempt("r-one/1");
        let b3 = attempt("r-three/1");
        let a = team_record(&target, &w, "orch-a", "/work/a");
        assert!(
            sessions.folder_in_use(
                &target,
                &w,
                &[a.clone(), team_record(&b3, &w, "orch-b", "/work/b")],
                &live
            ),
            "another team's agent that shares only a first run is newer work in the folder"
        );
        assert!(
            sessions.folder_in_use(
                &target,
                &w,
                &[a.clone(), team_record(&b3, &w, "orch-a", "/work/b")],
                &live
            ),
            "the same instance recorded for another team folder is not the same team"
        );
        assert!(
            sessions.folder_in_use(
                &target,
                &w,
                &[a.clone(), team_record(&b3, &w, "orch-b", "/work/a")],
                &live
            ),
            "another instance in the same team folder is not the same team"
        );
        let mut untold = team_record(&b3, &w, "orch-a", "/work/a");
        untold.orchestration_id = None;
        assert!(
            sessions.folder_in_use(&target, &w, &[a.clone(), untold], &live),
            "a live launch that records no team is no sibling"
        );
        assert!(
            !sessions.folder_in_use(
                &target,
                &w,
                &[a.clone(), team_record(&b3, &w, "orch-a", "/work/a")],
                &live
            ),
            "a member of the same team, brought back from the same first run, is a sibling"
        );
        // A's own successor, live, of the same team: still newer work.
        let read = restored(&[("r-one/1", "r-zero/1"), ("r-three/2", "r-one/1")]);
        let sessions = Sessions::of(&read);
        let a2 = attempt("r-three/2");
        assert!(
            sessions.folder_in_use(
                &target,
                &w,
                &[a.clone(), team_record(&a2, &w, "orch-a", "/work/a")],
                &live
            ),
            "the agent's own live successor is newer work in the folder"
        );
    }

    /// Scenario: Build a journal whose restore links loop back on themselves, or run longer than the walk follows, and put a live agent of the same team in the folder of the agent being restored. Its restore is refused `directory-in-use`, because the run either first ran in cannot be told; a chain within the walk's bound still finds the sibling.
    #[spec("journal/restore/254")]
    #[test]
    fn journal_restore_254_an_unknown_first_run_grants_no_exemption() {
        let root = crate::test_temp::tempdir().unwrap();
        let w = root.path().to_str().unwrap().to_string();
        let attempt = |text: &str| AttemptId::parse(text).expect("an attempt id");
        let live = |run: &str| run == "r-live";
        let target = attempt("r-target/1");
        let other = attempt("r-live/1");
        let launches = [
            team_record(&target, &w, "orch-a", "/work/a"),
            team_record(&other, &w, "orch-a", "/work/a"),
        ];
        // A cycle: r-origin/1 -> r-middle/1 -> r-origin/2 -> r-origin/1.
        let read = restored(&[
            ("r-origin/1", "r-middle/1"),
            ("r-middle/1", "r-origin/2"),
            ("r-origin/2", "r-origin/1"),
            ("r-target/1", "r-origin/1"),
            ("r-live/1", "r-middle/1"),
        ]);
        assert!(
            Sessions::of(&read).folder_in_use(&target, &w, &launches, &live),
            "a cycle in the restore links tells no first run"
        );
        // A chain from the target back to r-zero/1, `len` links long, and
        // the live agent restored from r-zero/1000.
        let chain = |len: usize| {
            let names: Vec<(String, String)> = (1..len)
                .map(|n| (format!("r-zero/{}", n + 1), format!("r-zero/{n}")))
                .chain([("r-target/1".to_string(), format!("r-zero/{len}"))])
                .chain([("r-live/1".to_string(), "r-zero/1000".to_string())])
                .collect();
            let pairs: Vec<(&str, &str)> = names
                .iter()
                .map(|(to, from)| (to.as_str(), from.as_str()))
                .collect();
            restored(&pairs)
        };
        assert!(
            Sessions::of(&chain(MAX_RESTORE_CHAIN + 44))
                .folder_in_use(&target, &w, &launches, &live),
            "a walk that ran out of its bound tells no first run"
        );
        assert!(
            !Sessions::of(&chain(MAX_RESTORE_CHAIN - 56))
                .folder_in_use(&target, &w, &launches, &live),
            "a chain within the bound still finds the sibling of the same first run"
        );
    }

    /// Scenario: An index is built over launch records in which one attempt has exactly one record, another has two and a third has none. The index gives the record for the first, says the second is ambiguous and the third has none, and neither of those two yields a record to go by.
    #[spec("journal/restore/259")]
    #[test]
    fn journal_restore_259_the_launch_index_tells_one_record_from_none_and_two() {
        let attempt = |text: &str| AttemptId::parse(text).expect("an attempt id");
        let (one, two, none) = (attempt("r-one/1"), attempt("r-one/2"), attempt("r-one/3"));
        let launches = [
            team_record(&one, "/work/one", "orch", "/work"),
            team_record(&two, "/work/two", "orch", "/work"),
            team_record(&two, "/work/elsewhere", "orch", "/work"),
        ];
        let index = LaunchIndex::of(&launches);
        assert_eq!(index.only(&one), OnlyRecord::One(&launches[0]));
        assert_eq!(index.only(&two), OnlyRecord::Ambiguous);
        assert_eq!(index.only(&none), OnlyRecord::None);
        assert_eq!(index.only(&one).record(), Some(&launches[0]));
        assert!(
            index.only(&two).record().is_none() && index.only(&none).record().is_none(),
            "two records, or none, grant nothing"
        );
        assert_eq!(
            LaunchIndex::of(&[]).only(&one),
            OnlyRecord::None,
            "an empty read holds no record"
        );
    }

    /// Scenario: A team member is being brought back after a restart, and the restore has just started a teammate in the same folder, failed to confirm it and stopped it, but the stopped start's end has not reached the journal yet (issue #2880's order of events). Its launch is still live and not ended; with its process proven gone the member is not refused `directory-in-use`, while the same launch still running, or one whose process cannot be checked, still refuses it.
    #[cfg(target_os = "linux")]
    #[spec("journal/restore/296")]
    #[test]
    fn journal_restore_296_a_stopped_start_not_yet_journalled_as_ended_frees_the_folder() {
        let root = crate::test_temp::tempdir().unwrap();
        let w = root.path().to_str().unwrap().to_string();
        let attempt = |text: &str| AttemptId::parse(text).expect("an attempt id");
        // reviewer-6 (r-old/36) is being restored; the teammate's failed
        // start r-new/6 took the place of nothing: a restore that fails
        // writes no successor link.
        let read = restored(&[("r-new/5", "r-old/34")]);
        let sessions = Sessions::of(&read);
        let live = |run: &str| run == "r-new";
        let target = attempt("r-old/36");
        let own = team_record(&target, &w, "orch-a", &w);
        let failed = |pid: Option<u32>, start: Option<u64>| {
            let mut record = team_record(&attempt("r-new/6"), &w, "orch-a", &w);
            record.pid = pid;
            record.pid_start = start;
            record
        };
        assert!(
            !sessions.folder_in_use(
                &target,
                &w,
                &[own.clone(), failed(Some(i32::MAX as u32), Some(1))],
                &live
            ),
            "a stopped start whose process is proven gone is no work in the folder"
        );
        let me = std::process::id();
        let start = crate::platform::proc::process_start_of(me);
        assert!(
            sessions.folder_in_use(&target, &w, &[own.clone(), failed(Some(me), start)], &live),
            "the same launch still running is newer work in the folder"
        );
        assert!(
            sessions.folder_in_use(&target, &w, &[own, failed(None, None)], &live),
            "a launch whose process cannot be checked still counts"
        );
    }

    /// Scenario: Two plain agents start in one daemon run, A in `a/repo` and B through `alias/repo` while `alias` points to `b`; the run stops, `alias` is retargeted to `a`, and B is brought back. Restoring A is refused `directory-in-use` beside live B, because B's predecessor recorded its folder in another spelling; one that recorded the same string is still a sibling, and one without exactly one launch record is not.
    #[spec("journal/restore/255")]
    #[test]
    fn journal_restore_255_a_same_run_sibling_must_have_recorded_the_same_folder() {
        let root = crate::test_temp::tempdir().unwrap();
        let path = |name: &str| root.path().join(name).to_str().unwrap().to_string();
        std::fs::create_dir_all(root.path().join("a/repo")).unwrap();
        std::fs::create_dir_all(root.path().join("b/repo")).unwrap();
        let alias = root.path().join("alias");
        link_folder(&root.path().join("b"), &alias);
        let (a_cwd, b_cwd) = (path("a/repo"), path("alias/repo"));
        let attempt = |text: &str| AttemptId::parse(text).expect("an attempt id");
        let plain = |attempt: &AttemptId, cwd: &str| {
            let mut record = team_record(attempt, cwd, "unused", "unused");
            record.role = None;
            record.orchestration = None;
            record.orchestration_id = None;
            record.seat = None;
            record
        };
        // A = r-one/1 (target) and B = r-one/2 started in one run; B came
        // back as r-two/1, live, after `alias` was retargeted to `a`.
        let (target, b, b1) = (attempt("r-one/1"), attempt("r-one/2"), attempt("r-two/1"));
        assert!(
            !DirKey::of(Path::new(&a_cwd))
                .unwrap()
                .same(&DirKey::of(Path::new(&b_cwd)).unwrap()),
            "premise: B's folder was another before the retarget"
        );
        unlink_folder(&alias);
        link_folder(&root.path().join("a"), &alias);
        let read = restored(&[("r-two/1", "r-one/2")]);
        let sessions = Sessions::of(&read);
        let live = |run: &str| run == "r-two";
        assert!(
            sessions.folder_in_use(
                &target,
                &a_cwd,
                &[
                    plain(&target, &a_cwd),
                    plain(&b, &b_cwd),
                    plain(&b1, &b_cwd)
                ],
                &live
            ),
            "a predecessor of the same run that recorded another spelling is no sibling"
        );
        assert!(
            !sessions.folder_in_use(
                &target,
                &a_cwd,
                &[
                    plain(&target, &a_cwd),
                    plain(&b, &a_cwd),
                    plain(&b1, &a_cwd)
                ],
                &live
            ),
            "a predecessor of the same run that recorded the same folder string is a sibling"
        );
        assert!(
            sessions.folder_in_use(
                &target,
                &a_cwd,
                &[plain(&target, &a_cwd), plain(&b1, &a_cwd)],
                &live
            ),
            "a predecessor with no launch record proves no shared folder"
        );
        assert!(
            sessions.folder_in_use(
                &target,
                &a_cwd,
                &[
                    plain(&target, &a_cwd),
                    plain(&b, &a_cwd),
                    plain(&b, &a_cwd),
                    plain(&b1, &a_cwd)
                ],
                &live
            ),
            "a predecessor with two launch records proves no shared folder"
        );
    }

    /// Scenario: Two members of one team start in one daemon run, A in `a/repo` and B through `alias/repo` while `alias` points to `b`; the run stops, `alias` is retargeted to `a`, and B is brought back. Restoring A is refused `directory-in-use` beside live B, because B's record spells its folder differently from A's, although both first ran in that run as members of one team; a member that recorded the same string is still a sibling, whether it shares A's run or only its first run, and a target record without a folder grants nothing.
    #[spec("journal/restore/256")]
    #[test]
    fn journal_restore_256_a_team_sibling_must_have_recorded_the_same_folder() {
        let root = crate::test_temp::tempdir().unwrap();
        let path = |name: &str| root.path().join(name).to_str().unwrap().to_string();
        std::fs::create_dir_all(root.path().join("a/repo")).unwrap();
        std::fs::create_dir_all(root.path().join("b/repo")).unwrap();
        let alias = root.path().join("alias");
        link_folder(&root.path().join("b"), &alias);
        let (a_cwd, b_cwd) = (path("a/repo"), path("alias/repo"));
        let attempt = |text: &str| AttemptId::parse(text).expect("an attempt id");
        let member =
            |attempt: &AttemptId, cwd: &str| team_record(attempt, cwd, "orch-a", "/work/a");
        assert!(
            !DirKey::of(Path::new(&a_cwd))
                .unwrap()
                .same(&DirKey::of(Path::new(&b_cwd)).unwrap()),
            "premise: B's folder was another before the retarget"
        );
        unlink_folder(&alias);
        link_folder(&root.path().join("a"), &alias);
        let live = |run: &str| run == "r-two";

        // The auditor's case: A = r-one/1 (target) and B = r-one/2 of one
        // team started in one run; B came back as r-two/1, live.
        let (target, b, b1) = (attempt("r-one/1"), attempt("r-one/2"), attempt("r-two/1"));
        let read = restored(&[("r-two/1", "r-one/2")]);
        let sessions = Sessions::of(&read);
        assert!(
            sessions.folder_in_use(
                &target,
                &a_cwd,
                &[
                    member(&target, &a_cwd),
                    member(&b, &b_cwd),
                    member(&b1, &b_cwd)
                ],
                &live
            ),
            "a member of the same team and first run that recorded another spelling is no sibling"
        );
        assert!(
            !sessions.folder_in_use(
                &target,
                &a_cwd,
                &[
                    member(&target, &a_cwd),
                    member(&b, &a_cwd),
                    member(&b1, &a_cwd)
                ],
                &live
            ),
            "a member of the same team and first run that recorded the same string is a sibling"
        );

        // Only the team rule applies: A1 = r-one/1 came back from r-zero/1,
        // B1 = r-two/1 from r-zero/2, and the first run's records are pruned.
        let read = restored(&[("r-one/1", "r-zero/1"), ("r-two/1", "r-zero/2")]);
        let sessions = Sessions::of(&read);
        assert!(
            sessions.folder_in_use(
                &target,
                &a_cwd,
                &[member(&target, &a_cwd), member(&b1, &b_cwd)],
                &live
            ),
            "a carried team member that recorded another spelling is no sibling"
        );
        assert!(
            !sessions.folder_in_use(
                &target,
                &a_cwd,
                &[member(&target, &a_cwd), member(&b1, &a_cwd)],
                &live
            ),
            "a carried team member that recorded the same string is a sibling"
        );
        let mut untold = member(&target, &a_cwd);
        untold.cwd = None;
        assert!(
            sessions.folder_in_use(&target, &a_cwd, &[untold, member(&b1, &a_cwd)], &live),
            "a target whose record names no folder proves no shared folder"
        );
    }

    /// PRD #1790 stage 3 (review R#3, audit S1/F7): a launch of a live run,
    /// not ended, in the same folder is newer work there, whichever spelling
    /// names that folder: the same path, a symlink to it, a path through
    /// `..`. One that ended, of a run that is gone, or in another folder is
    /// not; a live launch whose folder cannot be read counts as in it.
    #[test]
    fn newer_live_work_in_the_same_folder_makes_it_in_use() {
        use crate::work_journal::{EndHow, JournalRead, Line};
        let root = crate::test_temp::tempdir().unwrap();
        let dir = root.path().join("w");
        let other_dir = root.path().join("other");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();
        let w = dir.to_str().unwrap().to_string();
        let work = WorkId::parse("w-abcdefgh-0000000000000001").expect("a work id");
        let target = AttemptId::parse("r-old/1").expect("an attempt id");
        let newer = AttemptId::parse("r-live/2").expect("an attempt id");
        let ended = AttemptId::parse("r-live/3").expect("an attempt id");
        let record = |attempt: &AttemptId, cwd: &str| LaunchRecord {
            pane_kind: None,
            authoring_kind: None,
            v: crate::launch_records::SCHEMA_VERSION,
            work: work.clone(),
            attempt: attempt.clone(),
            command: None,
            shell: None,
            agent_type: None,
            cwd: Some(cwd.into()),
            cwd_moved_from: None,
            cwd_identity: None,
            name: None,
            role: None,
            orchestration: None,
            orchestration_id: None,
            ts_ms: 1,
            pid: None,
            pid_start: None,
            job: None,
            boot: None,
            elevated: None,
            launch_nonce: None,
            restore_of: None,
            outside_launcher: false,
            seat: None,
        };
        let read = JournalRead {
            lines: vec![Line {
                v: 1,
                ts_ms: 1,
                run: "r-live".into(),
                seq: 1,
                event: Event::AttemptEnded {
                    work: work.clone(),
                    attempt: ended.clone(),
                    how: EndHow::Exited,
                    code: None,
                    cause: None,
                },
            }],
            ..JournalRead::default()
        };
        let sessions = Sessions::of(&read);
        let live = |run: &str| run == "r-live";
        let base = vec![record(&target, &w), record(&ended, &w)];
        assert!(!sessions.folder_in_use(&target, &w, &base, &live));
        let with = |cwd: &str| {
            let mut launches = base.clone();
            launches.push(record(&newer, cwd));
            launches
        };
        assert!(!sessions.folder_in_use(&target, &w, &with(other_dir.to_str().unwrap()), &live));
        assert!(sessions.folder_in_use(&target, &w, &with(&w), &live));
        assert!(!sessions.folder_in_use(&target, &w, &with(&w), &|_: &str| false));
        let dotted = format!("{w}/sub/..");
        assert!(
            sessions.folder_in_use(&target, &w, &with(&dotted), &live),
            "a `..` spelling"
        );
        let link = root.path().join("link");
        link_folder(&dir, &link);
        assert!(
            sessions.folder_in_use(&target, &w, &with(link.to_str().unwrap()), &live),
            "a link to the folder"
        );
        let gone = root.path().join("gone");
        assert!(
            sessions.folder_in_use(&target, &w, &with(gone.to_str().unwrap()), &live),
            "a live launch's unreadable folder counts as this one"
        );
        // Round-4 S1: a file is no folder to tell this one apart from.
        let file = root.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(
            sessions.folder_in_use(&target, &w, &with(file.to_str().unwrap()), &live),
            "a live launch whose recorded folder is not a directory counts as this one"
        );
        // Round-4 S1: a live launch with no folder recorded, its prepared
        // folder moved or never resolved, counts as in this one too.
        for moved in [None, Some("/somewhere/else".to_string())] {
            let mut launches = base.clone();
            let mut unknown = record(&newer, &w);
            unknown.cwd = None;
            unknown.cwd_moved_from = moved;
            launches.push(unknown);
            assert!(
                sessions.folder_in_use(&target, &w, &launches, &live),
                "a live launch with no recorded folder counts as this one"
            );
            assert!(!sessions.folder_in_use(&target, &w, &launches, &|_: &str| false));
        }
    }

    /// PRD #1790 stage 3 (audit "later slices" 2): a pid no process holds and
    /// no session is named after leaves nothing behind; this process's own
    /// session, led by nobody gone, is not asked about.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_empty_session_has_nothing_left() {
        assert_eq!(old_session_left(i32::MAX as u32), Ok(()));
    }

    /// PR #2646 audit N2: a journal holding a dispatched unit the daemon
    /// started over on its own (attempt `r-old/1` as `r-now/2`), its saved
    /// task not sent yet, and the unit's work.
    fn saved_task_journal(state: &Path) -> (WorkJournal, WorkId) {
        saved_task_journal_with(state, crate::work_journal::JournalOptions::default())
    }

    /// [`saved_task_journal`], its journal opened with `options`.
    fn saved_task_journal_with(
        state: &Path,
        options: crate::work_journal::JournalOptions,
    ) -> (WorkJournal, WorkId) {
        use crate::deck_identity::DeckId;
        use crate::work_journal::{EndHow, Launch, Refs, RestoredHow};
        let journal = WorkJournal::try_open_with(
            state,
            "r-now",
            &DeckId::parse("abcdefgh").unwrap(),
            options,
        )
        .unwrap();
        let unit = journal.mint_work_id().unwrap();
        let successor = journal.mint_work_id().unwrap();
        let (from, to) = (
            AttemptId::new("r-old", 1).unwrap(),
            AttemptId::new("r-now", 2).unwrap(),
        );
        let opened = |work: &WorkId, launch| Event::Opened {
            work: work.clone(),
            launch,
            parent: None,
            refs: Box::new(Refs::default()),
            workspace: None,
        };
        for event in [
            opened(&unit, Launch::Dispatch),
            Event::AttemptStarted {
                work: unit.clone(),
                attempt: from.clone(),
                pane: "3".into(),
                agent: 1,
                role: None,
            },
            Event::AttemptEnded {
                work: unit.clone(),
                attempt: from.clone(),
                how: EndHow::Interrupted,
                code: None,
                cause: None,
            },
            opened(&successor, Launch::Pane),
            Event::AttemptStarted {
                work: successor.clone(),
                attempt: to.clone(),
                pane: "4".into(),
                agent: 2,
                role: None,
            },
            Event::AttemptRestored {
                work: unit.clone(),
                from,
                to,
                how: RestoredHow::StartedOver,
                session: None,
                auto: true,
                task_held: false,
            },
        ] {
            journal.try_record(event).expect("written");
        }
        (journal, unit)
    }

    /// The works the interrupted work list shows from `journal` once no run
    /// is live: what a person sees after the daemon crashed, its successor
    /// agent with it.
    fn listed_after_a_crash(journal: &WorkJournal) -> Vec<WorkId> {
        let read = journal.read().expect("read");
        crate::interrupted_work::derive(
            &read,
            &crate::launch_records::LaunchRead::default(),
            |_| false,
            &[],
        )
        .items
        .into_iter()
        .map(|item| item.id)
        .collect()
    }

    /// PRD #2662. Scenario: On a cluster deck, whose agents outlive a restart of the deck and are adopted by the next daemon process instead of restored, the deck's own restore after its start and a person's start over of a listed agent are each refused as something this deck does not do, before its journal is read, and no agent starts on the deck's own machine.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_cluster_deck_restores_no_agent() {
        let dir = crate::test_temp::tempdir().unwrap();
        let registry = crate::agent_pty::cluster_registry_for_test(dir.path());
        let state = crate::state::SharedState::default();
        let (event_tx, _) = broadcast::channel(4);
        let daemon = || Daemon {
            registry: &registry,
            state: &state,
            event_tx: &event_tx,
        };
        let late = Late::default();
        let restored = restore_automatically(daemon(), "i".into(), vec!["a".into()], &late).await;
        let reasons: Vec<_> = restored.refused.iter().map(|r| r.reason).collect();
        assert_eq!(reasons, [RestoreRefusal::Unsupported]);
        let over = start_over_as(daemon(), "i".into(), "a".into(), false, true, None).await;
        assert_eq!(
            over.refused.map(|r| r.reason),
            Some(RestoreRefusal::Unsupported)
        );
        assert!(registry.agent_records().is_empty());
    }

    /// PR #2646 audit N2: a send whose record cannot be written posts
    /// nothing, and says why.
    #[tokio::test]
    async fn a_saved_task_whose_send_cannot_be_recorded_is_not_posted() {
        use crate::deck_identity::DeckId;
        let state = crate::test_temp::tempdir().unwrap();
        let (_, unit) = saved_task_journal(state.path());
        let broken = WorkJournal::disabled(
            state.path(),
            "r-now",
            &DeckId::parse("abcdefgh").unwrap(),
            "test: the writer is gone".into(),
        );
        let mut posted = false;
        let sent = deliver_saved_task(Some(&broken), &unit, None, || {
            posted = true;
            true
        })
        .await;
        assert!(!posted, "nothing is posted without the record");
        assert_eq!(sent, Err(crate::interrupted_work::SAVED_TASK_NOT_RECORDED));
    }

    /// PR #2646 audit N2: the send is recorded before the task is posted, so
    /// a daemon that crashes after posting it, before anything else is
    /// written, does not list the unit again to be sent its task a second
    /// time. Nor does a send that completed.
    #[tokio::test]
    async fn a_saved_task_posted_before_a_crash_is_not_listed_again() {
        let state = crate::test_temp::tempdir().unwrap();
        let (journal, unit) = saved_task_journal(state.path());
        assert_eq!(
            listed_after_a_crash(&journal),
            vec![unit.clone()],
            "precondition: unsent, the unit is listed once no agent holds its task"
        );
        let mut at_post = None;
        let sent = deliver_saved_task(Some(&journal), &unit, None, || {
            at_post = Some(listed_after_a_crash(&journal));
            true
        })
        .await;
        assert_eq!(sent, Ok(()));
        let at_post = at_post.expect("posted");
        assert!(
            !at_post.contains(&unit),
            "a crash right after the post must not list the unit again: {at_post:?}"
        );
        assert!(!listed_after_a_crash(&journal).contains(&unit));
    }

    /// PR #2646 audit N2: a post that fails after the send was recorded
    /// reopens the unit, so it is listed again once no agent holds its task.
    #[tokio::test]
    async fn a_saved_task_whose_post_fails_is_listed_again() {
        let state = crate::test_temp::tempdir().unwrap();
        let (journal, unit) = saved_task_journal(state.path());
        let sent = deliver_saved_task(Some(&journal), &unit, None, || false).await;
        assert_eq!(sent, Err(crate::interrupted_work::SAVED_TASK_FAILED));
        assert_eq!(listed_after_a_crash(&journal), vec![unit]);
    }

    /// PR #2646 re-check B1: a failed post whose reopen cannot be written
    /// either says so, and a later send whose post fails too reopens the
    /// unit, the first send's close included, so it is listed again although
    /// no post ever succeeded.
    #[tokio::test]
    async fn a_failed_reopen_is_said_and_repaired_by_a_later_one() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};
        let state = crate::test_temp::tempdir().unwrap();
        let faults = Arc::new(AtomicU64::new(0));
        let mut options = crate::work_journal::JournalOptions::default();
        options.hooks.write_fault = Some(Arc::clone(&faults));
        let (journal, unit) = saved_task_journal_with(state.path(), options);
        // The first send: its close is written, its post fails, and the
        // reopen's write fails as a full disk fails it.
        let sent = deliver_saved_task(Some(&journal), &unit, None, || {
            faults.store(1, Ordering::SeqCst);
            false
        })
        .await;
        assert_eq!(faults.load(Ordering::SeqCst), 0, "the reopen was tried");
        assert_eq!(
            sent,
            Err(crate::interrupted_work::SAVED_TASK_NOT_REOPENED),
            "the person is told the unit was not reopened"
        );
        let listed = listed_after_a_crash(&journal);
        assert!(
            !listed.contains(&unit),
            "precondition: the unreopened close hides the unit: {listed:?}"
        );
        // A retry once the disk has room: its close and its reopen are
        // written, and its post fails as well.
        let sent = deliver_saved_task(Some(&journal), &unit, None, || false).await;
        assert_eq!(sent, Err(crate::interrupted_work::SAVED_TASK_FAILED));
        let listed = listed_after_a_crash(&journal);
        assert!(
            listed.contains(&unit),
            "no post succeeded, so the unit is listed again: {listed:?}"
        );
    }
}
