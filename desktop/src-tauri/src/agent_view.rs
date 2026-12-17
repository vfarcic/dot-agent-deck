//! The agent list, maintained from the daemon's pushed events (PRD #741 M4(b)).
//!
//! M4(a) removed the per-refresh `Hello`. What it left is the other half of the
//! waste the PRD's performance section measured: the watcher re-fetched the
//! **whole** agent list on every daemon event, up to 6.667 times a second, at
//! ~644 B/agent with no delta anywhere. This module is what stops that — it
//! folds the events the desktop is already receiving into a local agent list and
//! re-fetches only when it must.
//!
//! # The fold is the daemon's own, not a second implementation
//!
//! [`AppState::apply_event`] is the function the daemon runs on every hook event
//! it ingests ([`dot_agent_deck::daemon`]'s hook path broadcasts the event and
//! then applies it to its own `AppState`), and
//! [`AppState::attach_live_sessions`] is the join the `ListAgents` handler runs
//! to put the result on the wire. This module calls both. There is no
//! client-side status machine, no parallel notion of what `Working` means, and
//! nothing here decides which of two sessions is the live one for a record.
//!
//! The TUI has done exactly this since PRD #76 M2.17 — `spawn_event_subscriber`
//! in `src/main.rs` routes each `BroadcastMsg::Event` into the TUI's own
//! `AppState` — so this is the established client pattern rather than a new one.
//!
//! **The one place the copy is not the original, stated because it is the thing
//! that can put a wrong row on screen.** The daemon's `apply_event` asks its
//! `AgentPtyRegistry` whether it owns the generation an event names
//! (`AppState::set_agent_ownership`); a client has no registry, so it falls back
//! to the historical pane-set rule — an event is admitted for a pane the state
//! has registered, and a `SessionStart` for an unregistered pane auto-registers
//! it. Every pane in the last full reply is registered here at install time, so
//! the two answers agree for every agent the desktop has heard of. They can
//! disagree for an agent it has not: a **paneless** agent's events (the event
//! carries no `pane_id`) are admitted by a client only while it manages no panes
//! at all, so with any paned agent present a paneless one's transitions wait for
//! the next reconcile. That is the TUI's behaviour too, it is bounded by
//! [`RECONCILE_INTERVAL`], and it is why the floor exists rather than being a
//! belt-and-braces extra.
//!
//! # Why a floor, and what it is actually for
//!
//! Two transitions cannot be served by events, and they are not symmetrical:
//!
//! * **A new agent's row cannot be completed from an event.** `SessionStart`
//!   says a session began and names its `agent_type` / `cwd` / `pane_id`, but
//!   `display_name`, `tab_membership`, `rows`/`cols` and `spawned_at_ms` are
//!   registry facts that appear in no `AgentEvent` field. So a `SessionStart`
//!   marks a fetch due immediately — this gap is closed by a *targeted* fetch,
//!   not by the floor.
//! * **A removal is signalled by nothing at all.** Enumerated rather than
//!   assumed: `AgentRecord`s come from `AgentPtyRegistry::agent_records()`,
//!   which filters on the `exited` flag the PTY reader sets at EOF, and no
//!   broadcast is sent from that path — the `BroadcastMsg` senders in `src/` are
//!   the hook-socket ingest (`daemon::ingest_event`), the delivery-notice sink
//!   (`daemon::install_delivery_notice_sink`), the card surface a daemon-spawned
//!   pane paints (`spawn::surface_spawned_pane`), the orchestration surface, the
//!   prompt-watch synthetics and `WorktreeKept`, and none of them fires on a
//!   child exiting. A cooperative agent's final `SessionEnd` retires its
//!   *session*, which is a different thing from its *record*. So **every**
//!   disappearance is silent, not merely a crash, and only a periodic re-read
//!   can catch one.
//!
//!   What a `SessionEnd` *does* buy is a head start, and the fold takes it:
//!   because the event says a session is over, it marks a fetch due the way a
//!   `SessionStart` does, so a **cooperative** exit is reconciled in one
//!   round trip instead of waiting out [`RECONCILE_INTERVAL`]. It is an
//!   optimisation and never a replacement — see [`FetchReason::SessionEnd`] for
//!   the millisecond-scale reason a fetch it triggers can still see the record
//!   present, which is why the floor stays exactly as wide as it was.
//!
//! [`AppState::apply_event`]: dot_agent_deck::state::AppState::apply_event
//! [`AppState::attach_live_sessions`]: dot_agent_deck::state::AppState::attach_live_sessions

use std::time::Duration;

use dot_agent_deck::daemon_client::{AgentListing, AgentRecord, Incarnation};
use dot_agent_deck::event::{BroadcastMsg, EventType};
use dot_agent_deck::state::AppState;
use tokio::time::Instant;

/// How often the cached list is reconciled against a real `ListAgents`.
///
/// **Five seconds, and the number is a correctness/load trade rather than a
/// tuning knob.** What it bounds is how long a silently-removed agent stays on
/// screen, because — see the module docs — nothing signals a removal.
///
/// * **What it costs.** 0.2 connections/s and, at fifteen agents and the
///   measured ~644 B/agent, ~1.9 KB/s. Against the pre-M4(b) ceiling of 6.667
///   connections/s and ~64 KB/s that is a 97% reduction in both. Over an ssh hop
///   — the case PRD #741 exists for — it is one round trip every five seconds
///   instead of up to 13.33 a second.
/// * **What it buys, and it is not only a reduction.** Today's removal latency
///   is *unbounded* in the quiet case: the watcher refreshes only when an event
///   arrives, so an agent that is `SIGKILL`ed while it is the only one running
///   emits nothing further, no refresh is triggered, and its row stays until the
///   user acts. Five seconds replaces "never" with a bound there.
/// * **What it costs the other way, stated plainly.** On a *busy* fleet today's
///   removal latency is ~150 ms — the next agent's next event forces a full
///   listing. It becomes ≤5 s. That is the regression this number buys the rest
///   with, and the mitigation is not the floor: an agent the user is actually
///   watching has a PTY stream, and its `KIND_STREAM_END` reaches that tile
///   immediately and independently of this list.
/// * **Why not longer.** It is a sixth of the daemon's 30 s
///   `DEFAULT_IDLE_SHUTDOWN_SECS`, so several reconciles land inside any window
///   in which the daemon would itself conclude it is unused; and it is the
///   backstop for the admission-control divergence named in the module docs, so
///   a minute-scale floor would leave a paneless agent's status wrong for a
///   minute.
/// * **Why not shorter.** Below about a second the floor starts competing with
///   the 150 ms coalesce interval for the same refreshes and the milestone stops
///   being worth its complexity.
pub(crate) const RECONCILE_INTERVAL: Duration = Duration::from_secs(5);

/// Why the next refresh has to fetch rather than answer from the fold.
///
/// Carried rather than collapsed to a `bool` so the measurement can say *which*
/// gap cost a connection, and so a test can assert that a given transition took
/// the route it was supposed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FetchReason {
    /// Nothing has been fetched yet.
    Initial,
    /// The event subscription was (re)established, so the fold has a hole in it
    /// of unknown size. See [`AgentView::resubscribed`].
    Resubscribed,
    /// A `SessionStart`: a row exists that events cannot complete.
    SessionStart,
    /// A `SessionEnd`: a session retired, and its *record* may be about to go
    /// with it.
    ///
    /// The symmetric counterpart of [`Self::SessionStart`] and equally cheap —
    /// once per agent lifetime — but it buys something weaker, and the
    /// difference is worth keeping straight. A `SessionEnd` does not remove a
    /// record; the record goes when the PTY reader sets `exited` at EOF, which
    /// broadcasts nothing (see the module docs). The two are milliseconds
    /// apart in a cooperative exit and in that order, so **the fetch this
    /// reason triggers may well still see the record present** and the removal
    /// is then caught by the next reconcile anyway.
    ///
    /// So it is an optimisation on the common case, not a signal to lean on:
    /// it closes a cooperative removal well inside the floor, and the floor
    /// keeps covering the case it was sized for — a crash, where no
    /// `SessionEnd` is emitted at all. Nothing about this reason justifies
    /// widening [`RECONCILE_INTERVAL`].
    SessionEnd,
    /// An orchestration was spawned while attached — same metadata gap as
    /// `SessionStart`, plus tab membership.
    OrchestrationSurface,
    /// A dispatched worktree was left on disk, which is emitted *after* the
    /// close that reaped its agents. The registry has certainly changed.
    WorktreeKept,
    /// The daemon's hook-binary notices changed (issue #1637). They live on
    /// the `Hello` reply, so the refresh that answers this re-reads it as well
    /// as the list ([`AgentView::take_handshake_due`]).
    HookBinaryNotice,
    /// The daemon's pending in-deck approval requests changed (issue #2330).
    /// Like the hook-binary notices they ride the `Hello` reply, so the refresh
    /// that answers this re-reads it ([`AgentView::take_handshake_due`]).
    TrustRequests,
    /// The deck's one-time "Let agents stop the deck?" question changed (PRD
    /// #1886 part B). It rides the `Hello` reply, so the refresh re-reads it.
    AgentPermissions,
    /// A broadcast whose `kind` this build does not know (PRD #741 M8, issue
    /// #801 item 3).
    ///
    /// Its own reason rather than folded into [`Self::Reconcile`], because the
    /// two say different things to anyone reading the code or a trace: a
    /// reconcile is the floor doing its job on a quiet stream, and this is a
    /// *newer daemon* pushing something this client is too old to read. Seeing
    /// it at all is the signal that the peer is ahead, which is exactly the
    /// pairing issue #801 is about.
    UnknownBroadcast,
    /// PRD #1666 §2.8: a message in an agent's inbox changed state. The
    /// counts a tile draws its `✉N` / `delivered` line from ride the record
    /// (`AgentRecord::inbox`), which no event updates, so the next refresh
    /// re-reads them — one `ListAgents` per coalescing window at most, as for
    /// any other mark.
    Inbox,
    /// PRD #1666 part 3 (Q35-20e): what a pane's card shows of the typing the
    /// deck holds for it changed. That rides the record
    /// (`AgentRecord::input_held`, `AgentRecord::input_discarded`), as the
    /// inbox counts do, so the next refresh re-reads it.
    InputHeld,
    /// Issue #1965: an orchestration role's agent exited. Its record has left
    /// the live list and joined `ended_roles`, which the next refresh reads,
    /// so the tile becomes the role's exited row without waiting for the
    /// periodic reconcile.
    RoleEnded,
    /// PRD #1790 PR C: the daemon decided whether an agent will come back
    /// after a restart. The decision rides the record
    /// (`AgentRecord::restore_warning`), as the inbox counts do, so the next
    /// refresh re-reads it.
    RestoreWarning,
    /// PRD #2662 M2: an agent's placement changed (a Substrate agent's link
    /// connected, dropped or failed). The badge rides the record
    /// (`AgentRecord::placement`), as the inbox counts do, so the next refresh
    /// re-reads it.
    Placement,
    /// The periodic reconciliation, which is the only thing that catches a
    /// silent removal.
    Reconcile,
}

/// The desktop's view of the agent list: the last full reply, plus the daemon's
/// own fold over every event since.
pub(crate) struct AgentView {
    /// Registry facts as of the last full `ListAgents`. Their `live` field is
    /// the daemon's answer at that moment and is kept as the fallback for a
    /// record the local fold has no session for.
    records: Vec<AgentRecord>,
    /// Issue #887: the daemon's registered-schedule revision as of the same
    /// reply `records` came from, replayed on the cached path so the snapshot
    /// never pairs a fresh revision with a stale list. `None` from a daemon that
    /// reports none.
    schedule_revision: Option<u64>,
    /// Issue #1965: the orchestration roles whose agent exited, from the same
    /// reply as `records`, replayed on the cached path beside them. No event
    /// says a pane's command exited, so a role moves from `records` to here
    /// only on a full fetch.
    ended_roles: Vec<dot_agent_deck::ended_role::EndedRole>,
    /// Issue #929: the ids of the records that are on-demand instances, from
    /// the same reply, replayed on the cached path beside them.
    on_demand_instance_agents: Vec<String>,
    /// PRD #1666 part 2 (G-fix4): the daemon process the same reply came from,
    /// stamped on every row rendered from `records` so an action on one of
    /// them reaches that process or nothing. Rows an event fold changes keep
    /// it: a fold names no new process, and an event from a successor would
    /// only make an action on the row refuse, never retarget it.
    incarnation: Option<Incarnation>,
    /// PRD #2662 M9a: the daemon process the same reply named, which differs
    /// from `incarnation` only on a deck whose agent ids outlive its process
    /// ([`AgentListing::process`]).
    process: Option<Incarnation>,
    /// The daemon's `AppState`, run here over the same broadcast the daemon
    /// applies to its own.
    fold: AppState,
    /// Set when a refresh must fetch. Sticky until a fetch lands.
    due: Option<FetchReason>,
    /// Set when the next refresh must also re-read the daemon's `Hello` (issue
    /// #1637). Separate from [`Self::due`], which keeps only the first reason.
    handshake_due: bool,
    /// When the last full fetch landed.
    fetched_at: Option<Instant>,
    /// Full `ListAgents` replies installed. Test/measurement only.
    fetches: usize,
    /// Events folded. Test/measurement only.
    folded: usize,
    /// PRD #1258 M4: the daemon's last host-metrics answer and when it landed.
    /// Fetched beside each full `ListAgents` (so at most every
    /// [`RECONCILE_INTERVAL`] while the deck is quiet) and replayed on the
    /// cached path, so a burst of folded events costs no host-metrics
    /// connection. Cleared with the list on a new subscription.
    host_metrics: Option<(dot_agent_deck::daemon_client::HostMetricsReport, Instant)>,
    /// PRD #2374: the agent cards must be re-read — the subscription is new,
    /// a card's doorbell rang, or the reconciliation tick fired.
    cards_due: bool,
    /// PRD #2557: a fleet-view doorbell rang (a view stored, a request sent
    /// or gone unanswered, a delivery that changed), so the fleet views must
    /// be re-read whichever view the dashboard shows.
    fleet_views_due: bool,
    /// PRD #2557: the deck's fleet membership may have moved — the
    /// subscription is new, an agent started or ended, a role ended, an
    /// orchestration changed, or the reconciliation tick fired. The listing
    /// names every dispatcher and every agent that belongs to none, and the
    /// daemon's doorbells only cover dispatchers it already holds a slot for,
    /// so without these a dispatcher or unowned agent started while Fleet is
    /// open would never be listed (review of 2026-11-28, finding 2). Acted on
    /// only while Fleet is open ([`Self::take_fleet_views_due`]): on Table or
    /// Cards the daemon is not asked to recompute a listing nobody shows, and
    /// opening Fleet lists the views afresh anyway.
    fleet_membership_due: bool,
}

impl Default for AgentView {
    fn default() -> Self {
        Self {
            records: Vec::new(),
            schedule_revision: None,
            ended_roles: Vec::new(),
            on_demand_instance_agents: Vec::new(),
            incarnation: None,
            process: None,
            fold: AppState::default(),
            due: Some(FetchReason::Initial),
            handshake_due: false,
            fetched_at: None,
            fetches: 0,
            folded: 0,
            host_metrics: None,
            cards_due: true,
            fleet_views_due: false,
            fleet_membership_due: true,
        }
    }
}

impl AgentView {
    /// The event subscription was just established.
    ///
    /// **This is the correctness spine and it fails closed.** Between one
    /// subscription ending and the next beginning, events happened that this
    /// fold did not see, so everything it holds is suspect — not stale by a
    /// little, wrong by an unknown amount. The whole fold is therefore discarded
    /// rather than patched, and the cached records are refused as an answer
    /// until a fetch lands: [`Self::needs_fetch`] returns `Some` and
    /// [`Self::install`] is the only thing that clears it. A fetch that *fails*
    /// leaves the due marker set, so a failed reconnect cannot promote the old
    /// list back into a confident answer — the caller reports the transport
    /// failure, exactly as it did before this module existed.
    pub(crate) fn resubscribed(&mut self) {
        self.fold = AppState::default();
        self.records.clear();
        // Issue #887: the revision goes with the list it described. Keeping it
        // across a subscription gap would let the picker conclude "unchanged"
        // from a number this view is no longer entitled to report.
        self.schedule_revision = None;
        self.ended_roles.clear();
        self.on_demand_instance_agents.clear();
        self.incarnation = None;
        self.process = None;
        // PRD #1258 M4: a new subscription may be a different daemon process.
        self.host_metrics = None;
        self.due = Some(FetchReason::Resubscribed);
        self.cards_due = true;
        self.fleet_membership_due = true;
    }

    /// PRD #2374: whether the agent cards must be re-read, clearing it.
    pub(crate) fn take_cards_due(&mut self) -> bool {
        std::mem::take(&mut self.cards_due)
    }

    /// PRD #2557: whether the fleet views must be re-read, clearing both
    /// demands. A doorbell re-reads them whatever is on screen; a membership
    /// change or the reconciliation tick only while `fleet_open` (the webview
    /// says when Fleet opens and closes, `fleet_view_open`). A membership
    /// demand met while Fleet is closed is dropped, not kept for later:
    /// opening Fleet lists every deck's views itself.
    pub(crate) fn take_fleet_views_due(&mut self, fleet_open: bool) -> bool {
        let doorbell = std::mem::take(&mut self.fleet_views_due);
        let membership = std::mem::take(&mut self.fleet_membership_due);
        doorbell || (fleet_open && membership)
    }

    /// PRD #1258 M4: keep the host-metrics answer that came with the last fetch.
    /// `None` (the request failed) keeps the previous answer rather than
    /// discarding a reading because one refresh could not renew it.
    pub(crate) fn install_host_metrics(
        &mut self,
        report: Option<dot_agent_deck::daemon_client::HostMetricsReport>,
        now: Instant,
    ) {
        if let Some(report) = report {
            self.host_metrics = Some((report, now));
        }
    }

    /// PRD #1258 M4: the held host-metrics answer and when it landed.
    pub(crate) fn host_metrics(
        &self,
    ) -> Option<&(dot_agent_deck::daemon_client::HostMetricsReport, Instant)> {
        self.host_metrics.as_ref()
    }

    /// Fold one broadcast message, and note whether it opened a metadata gap a
    /// fetch has to close.
    pub(crate) fn apply(&mut self, msg: &BroadcastMsg) {
        match msg {
            BroadcastMsg::Event(event) => {
                // Unconditional rather than "only for an id we do not hold".
                // Both are once per agent lifetime (or per `/clear`), so the
                // saving from being clever is nil, and the conditional version
                // has to be right about what "the same agent" means across a
                // restart that mints a new registry id on the same pane. One
                // connection, rarely, buys not having to be right about that.
                match event.event_type {
                    EventType::SessionStart => {
                        self.mark(FetchReason::SessionStart);
                        self.fleet_membership_due = true;
                    }
                    EventType::SessionEnd => {
                        self.mark(FetchReason::SessionEnd);
                        self.fleet_membership_due = true;
                    }
                    // PRD #2374: a doorbell, not a payload — re-read the cards.
                    // PRD #2557: a fleet-view doorbell rides the same event
                    // type, marked by its metadata; it re-reads the fleet
                    // views, not the cards.
                    EventType::AgentCard
                        if dot_agent_deck::fleet_view_store::doorbell_dispatcher(event)
                            .is_some() =>
                    {
                        self.fleet_views_due = true
                    }
                    EventType::AgentCard => self.cards_due = true,
                    _ => {}
                }
                self.fold.apply_event(event.clone());
                self.folded += 1;
            }
            BroadcastMsg::OrchestrationSurface(_) => {
                self.mark(FetchReason::OrchestrationSurface);
                self.fleet_membership_due = true;
            }
            BroadcastMsg::WorktreeKept(_) => self.mark(FetchReason::WorktreeKept),
            // PRD #1666 §2.8: an inbox message changed state, and the counts
            // the tile shows ride the record; see `FetchReason::Inbox`.
            BroadcastMsg::Inbox(_) | BroadcastMsg::InboxHandover(_) => {
                self.mark(FetchReason::Inbox)
            }
            // PRD #1666 part 3 (Q35-20e): the held-typing row rides the
            // record; see `FetchReason::InputHeld`.
            BroadcastMsg::InputHeld(_) => self.mark(FetchReason::InputHeld),
            // Issue #1637: the notices ride the `Hello` reply, which the held
            // link captured once; re-read it, and the list with it.
            BroadcastMsg::HookBinaryNotice(_) => {
                self.handshake_due = true;
                self.mark(FetchReason::HookBinaryNotice);
            }
            // Issue #2330: the pending approval requests ride the `Hello`
            // reply too, so the review a deck asks for reaches the webview
            // through the same re-read.
            BroadcastMsg::TrustRequests(_) => {
                self.handshake_due = true;
                self.mark(FetchReason::TrustRequests);
            }
            // PRD #1886 part B: the one-time stop question rides the `Hello`
            // reply as well, so it reaches the webview through the same re-read.
            BroadcastMsg::AgentPermissions(_) => {
                self.handshake_due = true;
                self.mark(FetchReason::AgentPermissions);
            }
            // PRD #741 M8 (issue #801 item 3): a broadcast kind this build does
            // not know. It marks a fetch for the same reason the two above do —
            // this view is a FOLD, and a message it could not read is a hole in
            // it of unknown size. "Something happened that I cannot interpret"
            // is answered by re-reading the authoritative list, not by assuming
            // nothing happened.
            //
            // Cheap, and bounded by the same floor as everything else here: the
            // mark only makes the NEXT refresh fetch, and refreshes are already
            // coalesced at `SNAPSHOT_COALESCE_INTERVAL`. A newer daemon pushing
            // an unknown kind in a tight loop therefore costs one `ListAgents`
            // per coalescing window, which is what an equally busy known kind
            // costs.
            // Issue #1965: see `FetchReason::RoleEnded`.
            BroadcastMsg::RoleEnded(_) => {
                self.mark(FetchReason::RoleEnded);
                self.fleet_membership_due = true;
            }
            // PRD #1790 PR C: see `FetchReason::RestoreWarning`.
            BroadcastMsg::RestoreWarning(_) => self.mark(FetchReason::RestoreWarning),
            // PRD #2662 M2: see `FetchReason::Placement`.
            BroadcastMsg::Placement(_) => self.mark(FetchReason::Placement),
            // PR #2660 fix24: sent only to a subscription that asked for
            // labels, which the desktop's does not (its `ListAgents` reconcile
            // reads names). Were one sent anyway, a name changed: the next
            // refresh reads it, as for a kind it does not know.
            BroadcastMsg::AgentLabel(_) => self.mark(FetchReason::UnknownBroadcast),
            BroadcastMsg::Unknown => self.mark(FetchReason::UnknownBroadcast),
        }
    }

    /// Why the next refresh must fetch, or `None` if the fold can answer.
    ///
    /// The elapsed check is here as well as on the caller's timer because the
    /// two answer different questions: the timer is what wakes a watcher that is
    /// otherwise blocked on a silent event stream, and this is what keeps the
    /// bound honest if that timer is ever starved behind a long refresh.
    pub(crate) fn needs_fetch(&self, now: Instant) -> Option<FetchReason> {
        if let Some(reason) = self.due {
            return Some(reason);
        }
        match self.fetched_at {
            Some(at) if now.saturating_duration_since(at) < RECONCILE_INTERVAL => None,
            _ => Some(FetchReason::Reconcile),
        }
    }

    /// Whether the next refresh must re-read the daemon's `Hello` (issue
    /// #1637), clearing the demand. The caller drops its held handshake, so
    /// the refresh's own connection re-reads it.
    pub(crate) fn take_handshake_due(&mut self) -> bool {
        std::mem::take(&mut self.handshake_due)
    }

    /// Force the next refresh to fetch, without a specific transition behind it.
    pub(crate) fn mark_reconcile_due(&mut self) {
        self.mark(FetchReason::Reconcile);
        self.cards_due = true;
        // PRD #2557: the fleet listing's membership is reconciled on the same
        // tick while Fleet is open (see `fleet_membership_due`).
        self.fleet_membership_due = true;
    }

    /// A full `ListAgents` reply landed: it becomes the truth, and the fold is
    /// re-seeded from it.
    ///
    /// Seeding is not optional and the reason is a user-visible field. The fold
    /// only knows what it has watched, so a `tool_count` — a running tally the
    /// daemon has kept since the agent started — would restart from zero for
    /// every agent that was already running when the desktop connected. The
    /// daemon's own reconnect-side seeding function is used verbatim
    /// (`AppState::seed_hydrated_session`, the counterpart the TUI runs at
    /// hydration), which is also what mints the `agent_id` that lets a later
    /// `SessionStart` remap onto this session instead of forking a second one.
    ///
    /// # What a full fetch does to an event that straddles it
    ///
    /// The fold is **replaced**, not merged, because a reply is the daemon's
    /// whole answer and merging would let a session the daemon has retired
    /// survive in the client. The cost is a narrow race, named rather than
    /// engineered around — and it is worth stating precisely, because the
    /// obvious version of it is the wrong way round.
    ///
    /// **An event cannot be swallowed.** `daemon::ingest_event` takes the
    /// `AppState` write lock *before* the broadcast and holds it across both
    /// `event_tx.send(..)` and `state.apply_event(..)`, and the `ListAgents`
    /// handler's read lock therefore serialises after it. So every reply that
    /// could reach a client already contains every event that reached it first:
    /// there is no window in which the daemon has sent a transition and not yet
    /// applied it to the state a reply is built from.
    ///
    /// The residual is the **opposite sign — a double-apply.** The refresh loop
    /// drains the reader's channel before it issues the fetch, so an event that
    /// arrives *during* the request is folded on the next pass while the reply
    /// it is also reflected in has already been installed. For a status that is
    /// idempotent — which is every transition `apply_event` sets — applying it
    /// twice is invisible. For the one **monotonic** field, `tool_count`, it
    /// over-counts by one until the next reconcile re-seeds the fold from a
    /// fresh reply, which is bounded by [`RECONCILE_INTERVAL`].
    ///
    /// Issue #1678's background-work aggregate is the other field a replay
    /// could move, and it is NOT left to the reconcile: the daemon stamps every
    /// aggregate with a per-spawn revision, and the shared fold ignores one
    /// older than the revision it holds (the reply's, once installed). So an
    /// event drained after a reply that already reflects a later revision
    /// cannot bring finished background work back onto a tile.
    ///
    /// Closing it properly needs the reply to carry a position in the event
    /// stream — a sequence number on the wire — which is a `PROTOCOL_VERSION`
    /// change and out of M4(b) by its scope fence. A transient +1 on a tool
    /// tally does not buy a wire break.
    pub(crate) fn install(&mut self, listing: AgentListing, now: Instant) {
        let AgentListing {
            records,
            schedule_revision,
            ended_roles,
            on_demand_instance_agents,
            incarnation,
            process,
        } = listing;
        let mut fold = AppState::default();
        for record in &records {
            let Some(pane_id) = record.pane_id_env.clone() else {
                // A paneless record has no pane to register and no session key
                // to seed under — `insert_placeholder_session` is pane-keyed.
                // Its `live` stays whatever this reply carried and the fold adds
                // nothing to it, which is the honest outcome: see the module
                // docs on paneless admission.
                continue;
            };
            fold.register_pane(pane_id.clone());
            fold.seed_hydrated_session(
                pane_id,
                record.cwd.clone(),
                record.agent_type.clone(),
                Some(record.id.clone()),
                record.live.as_ref(),
            );
        }
        self.fold = fold;
        self.records = records;
        self.schedule_revision = schedule_revision;
        self.ended_roles = ended_roles;
        self.on_demand_instance_agents = on_demand_instance_agents;
        self.incarnation = incarnation;
        self.process = process;
        self.due = None;
        self.fetched_at = Some(now);
        self.fetches += 1;
    }

    /// The agent list to render: the cached registry facts with each record's
    /// `live` taken from the local fold.
    ///
    /// `or`, not an overwrite. [`AppState::attach_live_sessions`] writes `None`
    /// onto a record it holds no session for, which is right for the daemon (it
    /// is the authority and absence is an answer) and wrong here (absence means
    /// this fold has not seen that agent). Keeping the fetched value in that
    /// case is what stops a paneless agent's status from blanking between
    /// reconciles.
    ///
    /// [`AppState::attach_live_sessions`]: dot_agent_deck::state::AppState::attach_live_sessions
    pub(crate) fn records(&self) -> Vec<AgentRecord> {
        self.records
            .iter()
            .map(|record| {
                let mut record = record.clone();
                if let Some(live) = self
                    .fold
                    .live_session_for(&record.id, record.pane_id_env.as_deref())
                {
                    record.live = Some(live);
                }
                record
            })
            .collect()
    }

    /// Issue #887: the schedule revision from the reply that installed the
    /// current list, or `None` when there is none to report.
    pub(crate) fn schedule_revision(&self) -> Option<u64> {
        self.schedule_revision
    }

    /// Issue #1965: the exited orchestration roles from the reply that
    /// installed the current list.
    pub(crate) fn ended_roles(&self) -> &[dot_agent_deck::ended_role::EndedRole] {
        &self.ended_roles
    }

    /// Issue #929: which agents of the current list are on-demand instances.
    pub(crate) fn on_demand_instance_agents(&self) -> &[String] {
        &self.on_demand_instance_agents
    }

    /// PRD #1666 part 2 (G-fix4): the daemon process the reply that installed
    /// the current list came from — see the field.
    pub(crate) fn incarnation(&self) -> Option<&Incarnation> {
        self.incarnation.as_ref()
    }

    /// PRD #2662 M9a: the daemon process that reply named — see the field.
    pub(crate) fn process(&self) -> Option<&Incarnation> {
        self.process.as_ref()
    }

    fn mark(&mut self, reason: FetchReason) {
        if self.due.is_none() {
            self.due = Some(reason);
        }
    }

    /// Full `ListAgents` replies installed since this view was created.
    #[cfg(test)]
    pub(crate) fn fetch_count(&self) -> usize {
        self.fetches
    }

    /// Events folded since this view was created.
    #[cfg(test)]
    pub(crate) fn fold_count(&self) -> usize {
        self.folded
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot_agent_deck::event::{AgentEvent, AgentType, BackgroundWork};
    use dot_agent_deck::state::SessionStatus;
    use spec::spec;

    /// One `ListAgents` reply carrying just these records — the shape every
    /// test that is not about issue #887's revision field wants.
    fn listing(records: Vec<AgentRecord>) -> AgentListing {
        AgentListing {
            records,
            schedule_revision: None,
            ended_roles: Vec::new(),
            on_demand_instance_agents: Vec::new(),
            incarnation: None,
            process: None,
        }
    }

    fn record(id: &str, pane_id: &str) -> AgentRecord {
        AgentRecord {
            placement: None,
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
            id: id.into(),
            pane_id_env: Some(pane_id.into()),
            display_name: Some(format!("worker-{id}")),
            cwd: Some("/home/dev/project".into()),
            tab_membership: None,
            agent_type: Some(AgentType::ClaudeCode),
            rows: 40,
            cols: 120,
            live: None,
            spawned_at_ms: Some(1_700_000_000_000),
            cli_name: None,
            prompt_keys: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
        }
    }

    fn event(pane_id: &str, agent_id: &str, kind: EventType) -> AgentEvent {
        AgentEvent {
            session_id: format!("{pane_id}-session"),
            agent_type: AgentType::ClaudeCode,
            event_type: kind,
            tool_name: None,
            tool_detail: None,
            cwd: Some("/home/dev/project".into()),
            timestamp: chrono::Utc::now(),
            user_prompt: None,
            metadata: std::collections::HashMap::new(),
            pane_id: Some(pane_id.into()),
            agent_id: Some(agent_id.into()),
            agent_version: None,
            schema_version: None,
            live_target: None,
            background: None,
            background_revision: None,
        }
    }

    fn tool_start(pane_id: &str, agent_id: &str, tool: &str) -> AgentEvent {
        let mut event = event(pane_id, agent_id, EventType::ToolStart);
        event.tool_name = Some(tool.into());
        event
    }

    fn status_of(records: &[AgentRecord], id: &str) -> Option<SessionStatus> {
        records
            .iter()
            .find(|record| record.id == id)
            .and_then(|record| record.live.as_ref())
            .map(|live| live.status.clone())
    }

    /// Scenario: install one agent, then fold a `ToolStart` for it. The rendered
    /// record must carry `Working` without any fetch falling due — this is the
    /// high-frequency case and the whole point of the milestone.
    #[test]
    fn a_status_transition_is_served_from_the_fold_and_costs_no_fetch() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);

        view.apply(&BroadcastMsg::Event(tool_start("pane-7", "7", "Bash")));

        assert_eq!(
            view.needs_fetch(now),
            None,
            "a tool transition is exactly what the fold is for"
        );
        assert_eq!(
            status_of(&view.records(), "7"),
            Some(SessionStatus::Working),
            "the fold must have moved the rendered status"
        );
        assert_eq!(view.fetch_count(), 1, "only the install fetched");
    }

    /// Scenario: install one orchestration role, then receive the daemon's
    /// word that its agent exited (issue #1965). The word makes the next
    /// refresh fetch; installing the reply that fetch returns, with the role
    /// gone from the records and listed as ended, the view serves the ended
    /// role, and a resubscribe discards it with the list.
    #[test]
    fn an_ended_role_makes_the_list_that_carries_it_fetched() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        let ended = dot_agent_deck::ended_role::EndedRole {
            pane_id: "pane-7".into(),
            agent_id: "7".into(),
            role_index: 1,
            role_name: "reviewer".into(),
            orchestration_id: Some("orch-1".into()),
            orchestration_name: "mixed".into(),
            display_title: None,
            termination: None,
            last_output: Vec::new(),
            placement: None,
        };
        view.apply(&BroadcastMsg::RoleEnded(ended.clone()));
        assert_eq!(view.needs_fetch(now), Some(FetchReason::RoleEnded));

        view.install(
            AgentListing {
                records: Vec::new(),
                schedule_revision: None,
                ended_roles: vec![ended.clone()],
                on_demand_instance_agents: vec!["7".into()],
                incarnation: None,
                process: None,
            },
            now,
        );
        assert_eq!(view.ended_roles(), std::slice::from_ref(&ended));
        // Issue #929: the cached path replays which agents are instances too.
        assert_eq!(view.on_demand_instance_agents(), ["7".to_string()]);
        view.resubscribed();
        assert!(view.ended_roles().is_empty());
        assert!(view.on_demand_instance_agents().is_empty());
    }

    /// Scenario: install one agent that has sent no hook, then receive the
    /// daemon's word that its typing is held (PRD #1666 part 3, Q35-20e). The
    /// word makes the next refresh fetch; installing the record that fetch
    /// returns, the view serves it, and mapped for the webview it carries the
    /// hold's cause as the tile's `inputHeld` (R-E-U3-01).
    #[test]
    fn a_held_typing_update_makes_the_record_carrying_it_fetched() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        assert_eq!(view.needs_fetch(now), None);
        let held: dot_agent_deck::inbox_display::InputHeld =
            serde_json::from_value(serde_json::json!({
                "generation": 7, "cause": "checking", "held_ops": 1, "held_bytes": 2, "since_ms": 3
            }))
            .unwrap();
        view.apply(&BroadcastMsg::InputHeld(
            dot_agent_deck::event::InputHeldUpdate {
                pane_id: "pane-7".into(),
                agent_id: "7".into(),
                input_held: Some(held.clone()),
                input_discarded: None,
            },
        ));
        assert_eq!(view.needs_fetch(now), Some(FetchReason::InputHeld));

        let mut fetched = record("7", "pane-7");
        fetched.input_held = Some(held);
        view.install(listing(vec![fetched]), now);
        let served = view
            .records()
            .into_iter()
            .find(|record| record.id == "7")
            .expect("the fetched record is served");
        let tile = serde_json::to_value(crate::dto::map_agent(served)).unwrap();
        assert_eq!(tile["inputHeld"]["cause"], "checking", "{tile}");
    }

    /// Scenario: install a Substrate agent, then receive the daemon's placement notice that its network refused hosts (PRD #2662 M5a). The notice makes the next refresh fetch, and the record from that fetch gives the tile `blockedHosts` and the TUI card's line `Blocked: pypi.org (+1 more)`; a name that is not a host name is dropped and takes the line with it; a record with none gives the tile neither.
    #[spec("substrate/net/005")]
    #[test]
    fn net_005_blocked_hosts_reach_the_tile_through_the_next_fetch() {
        use dot_agent_deck::agent_pty::{BlockedView, LinkView, PlacementView};
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        let blocked = |hosts: &[&str]| PlacementView {
            link: LinkView::Connected,
            blocked: Some(
                hosts
                    .iter()
                    .enumerate()
                    .map(|(i, host)| BlockedView {
                        host: host.to_string(),
                        count: 3,
                        last: 100 - i as u64,
                    })
                    .collect(),
            ),
            ..PlacementView::default()
        };
        view.apply(&BroadcastMsg::Placement(
            dot_agent_deck::agent_pty::PlacementNotice {
                agent_id: "7".into(),
                pane_id: Some("pane-7".into()),
                placement: blocked(&["pypi.org", "docs.example.com"]),
            },
        ));
        assert_eq!(view.needs_fetch(now), Some(FetchReason::Placement));
        let tile_of = |placement: Option<PlacementView>| {
            let mut fetched = record("7", "pane-7");
            fetched.placement = placement;
            serde_json::to_value(crate::dto::map_agent(fetched)).unwrap()
        };
        let tile = tile_of(Some(blocked(&["pypi.org", "docs.example.com"])));
        assert_eq!(tile["placement"], "Substrate · blocked", "{tile}");
        assert_eq!(tile["blockedLine"], "Blocked: pypi.org (+1 more)", "{tile}");
        assert_eq!(tile["blockedHosts"][0]["host"], "pypi.org", "{tile}");
        assert_eq!(tile["blockedHosts"][0]["count"], 3, "{tile}");
        assert_eq!(
            tile["blockedHosts"][1]["host"], "docs.example.com",
            "{tile}"
        );

        let odd = tile_of(Some(blocked(&["pypi.org", "evil\u{202e}.com"])));
        assert_eq!(
            odd["blockedHosts"].as_array().map(Vec::len),
            Some(1),
            "{odd}"
        );
        assert!(odd.get("blockedLine").is_none(), "{odd}");

        let none = tile_of(Some(PlacementView {
            link: LinkView::Connected,
            ..PlacementView::default()
        }));
        assert!(
            none.get("blockedHosts").is_none() && none.get("blockedLine").is_none(),
            "{none}"
        );
        assert_eq!(none["placement"], "Substrate", "{none}");
    }

    /// Scenario: install one agent, then receive the daemon's decision that it was started outside the deck's launcher (PRD #1790 PR C). The notice makes the next refresh fetch, and the record from that fetch carries the reason to the tile as `restoreWarning`; a record without it gives the tile none.
    #[test]
    fn a_restore_warning_reaches_the_tile_through_the_next_fetch() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        assert_eq!(view.needs_fetch(now), None);
        let reason = dot_agent_deck::launch_mark::OUTSIDE_LAUNCHER_REASON;
        view.apply(&BroadcastMsg::RestoreWarning(
            dot_agent_deck::launch_mark::RestoreWarningNotice {
                pane_id: "pane-7".into(),
                agent_id: "7".into(),
                restore_warning: Some(reason.into()),
                revision: 0,
            },
        ));
        assert_eq!(view.needs_fetch(now), Some(FetchReason::RestoreWarning));

        let mut fetched = record("7", "pane-7");
        fetched.restore_warning = Some(reason.into());
        view.install(listing(vec![fetched]), now);
        let served = view
            .records()
            .into_iter()
            .find(|record| record.id == "7")
            .expect("the fetched record is served");
        let tile = serde_json::to_value(crate::dto::map_agent(served)).unwrap();
        assert_eq!(tile["restoreWarning"], reason, "{tile}");

        view.install(listing(vec![record("7", "pane-7")]), now);
        let served = view.records().into_iter().next().unwrap();
        let tile = serde_json::to_value(crate::dto::map_agent(served)).unwrap();
        assert!(tile.get("restoreWarning").is_none(), "{tile}");
    }

    /// Scenario: an untyped launcher pane's Pi was started outside the deck's launcher, so its tile carries the warning (PRD #1790 PR C, journal/restore/166). Devin then reports in that pane: the tile carries none while Devin is the latest reporter, including after a fetch whose record says Devin reports, and carries it again once Pi reports; sixty synthetic shell reports preserve that visibility both with and without a fetched reporter snapshot.
    #[spec("journal/restore/174")]
    #[test]
    fn a_non_resumable_reporter_hides_the_launch_warning_on_the_tile() {
        let now = Instant::now();
        let reason = dot_agent_deck::launch_mark::OUTSIDE_LAUNCHER_REASON;
        let reported = |agent: AgentType| {
            let mut report = event("pane-7", "7", EventType::Idle);
            report.agent_type = agent;
            report
        };
        let tile = |view: &AgentView| {
            let served = view.records().into_iter().next().unwrap();
            serde_json::to_value(crate::dto::map_agent(served)).unwrap()
        };
        let mut warned = record("7", "pane-7");
        warned.agent_type = None;
        warned.restore_warning = Some(reason.into());
        let mut view = AgentView::default();
        view.install(listing(vec![warned.clone()]), now);
        view.apply(&BroadcastMsg::Event(reported(AgentType::Pi)));
        assert_eq!(tile(&view)["restoreWarning"], reason, "control");

        view.apply(&BroadcastMsg::Event(reported(AgentType::Devin)));
        assert!(
            tile(&view).get("restoreWarning").is_none(),
            "{}",
            tile(&view)
        );

        let mut fetched = warned;
        fetched.live = view.records().into_iter().next().unwrap().live;
        assert_eq!(
            fetched
                .live
                .as_ref()
                .and_then(|live| live.reporting_agent_type.clone()),
            Some(AgentType::Devin)
        );
        view.install(listing(vec![fetched]), now);
        assert!(
            tile(&view).get("restoreWarning").is_none(),
            "{}",
            tile(&view)
        );

        view.apply(&BroadcastMsg::Event(reported(AgentType::Pi)));
        assert_eq!(tile(&view)["restoreWarning"], reason, "{}", tile(&view));

        let mut outcomes = Vec::new();
        let mut expected = Vec::new();
        for pinned in [false, true] {
            let mut warned = record("7", "pane-7");
            warned.agent_type = None;
            warned.restore_warning = Some(reason.into());
            let mut view = AgentView::default();
            view.install(listing(vec![warned.clone()]), now);
            view.apply(&BroadcastMsg::Event(reported(AgentType::Pi)));
            assert_eq!(
                tile(&view)["restoreWarning"],
                reason,
                "control: Pi is warned"
            );
            view.apply(&BroadcastMsg::Event(reported(AgentType::Devin)));
            assert!(
                tile(&view).get("restoreWarning").is_none(),
                "control: Devin hides it"
            );
            if pinned {
                warned.live = view.records().into_iter().next().unwrap().live;
                view.install(listing(vec![warned]), now);
                assert!(
                    tile(&view).get("restoreWarning").is_none(),
                    "control: fetched Devin hides it"
                );
                view.apply(&BroadcastMsg::Event(reported(AgentType::Pi)));
            }
            assert_eq!(
                tile(&view).get("restoreWarning").is_some(),
                pinned,
                "before churn"
            );
            for n in 0..60 {
                let mut activity = event(
                    "pane-7",
                    "7",
                    if n % 2 == 0 {
                        EventType::ShellBusy
                    } else {
                        EventType::ShellIdle
                    },
                );
                activity.agent_type = AgentType::None;
                view.apply(&BroadcastMsg::Event(activity));
            }
            outcomes.push((pinned, tile(&view).get("restoreWarning").is_some()));
            expected.push((pinned, pinned));
        }
        assert_eq!(
            outcomes, expected,
            "shell activity must preserve the tile's latest real reporter; (pinned, warning present)"
        );
    }

    /// Scenario: a warned agent's launch ends, or a new launch in its pane goes through the launcher, and the daemon broadcasts a notice with no reason (PRD #1790 PR C). The notice still makes the next refresh fetch, so the tile loses the warning from the record that fetch returns.
    #[test]
    fn a_cleared_restore_warning_reaches_the_tile_through_the_next_fetch() {
        let now = Instant::now();
        let mut view = AgentView::default();
        let mut warned = record("7", "pane-7");
        warned.restore_warning = Some(dot_agent_deck::launch_mark::OUTSIDE_LAUNCHER_REASON.into());
        view.install(listing(vec![warned]), now);
        assert_eq!(view.needs_fetch(now), None);
        view.apply(&BroadcastMsg::RestoreWarning(
            dot_agent_deck::launch_mark::RestoreWarningNotice {
                pane_id: "pane-7".into(),
                agent_id: "7".into(),
                restore_warning: None,
                revision: 0,
            },
        ));
        assert_eq!(view.needs_fetch(now), Some(FetchReason::RestoreWarning));
        view.install(listing(vec![record("7", "pane-7")]), now);
        let served = view.records().into_iter().next().unwrap();
        let tile = serde_json::to_value(crate::dto::map_agent(served)).unwrap();
        assert!(tile.get("restoreWarning").is_none(), "{tile}");
    }

    /// Scenario: install one agent, then receive the daemon's inbox notice
    /// that a second agent's Pi extension could not be refreshed, raised while
    /// it spawned and before this view holds any record of it (inbox/pi/021's
    /// desktop half). The notice makes the next refresh fetch, and the new
    /// agent's record from that fetch carries the warning to its tile.
    #[test]
    fn an_inbox_notice_before_the_agents_record_reaches_its_tile() {
        use dot_agent_deck::inbox_display::IntegrationNotice;
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        assert_eq!(view.needs_fetch(now), None);

        let notices = dot_agent_deck::inbox_hub::InboxCardNotices {
            integration: Some(IntegrationNotice::RefreshFailedPi),
            ..Default::default()
        };
        view.apply(&BroadcastMsg::Inbox(dot_agent_deck::event::InboxNotice {
            pane_id: "pane-8".into(),
            agent_id: Some("8".into()),
            message_id: String::new(),
            subject: String::new(),
            from_label: String::new(),
            state: dot_agent_deck::inbox::StateName::Queued,
            reason: None,
            returned: false,
            wake_stalled: false,
            wake_hold: None,
            hold_detail: None,
            wake_update: false,
            attention_update: true,
            requeued: false,
            provenance: None,
            termination: None,
            notices: notices.clone(),
        }));
        assert_eq!(view.needs_fetch(now), Some(FetchReason::Inbox));

        let mut spawned = record("8", "pane-8");
        spawned.inbox = Some(dot_agent_deck::inbox_hub::InboxSummary {
            queued: 0,
            fetched: 0,
            claimed: 0,
            undeliverable: 0,
            last_acked_at: None,
            wake: dot_agent_deck::inbox_hub::WakePath::Doorbell,
            component: None,
            wake_stalled: false,
            wake_hold: None,
            hold_detail: None,
            notices,
        });
        view.install(listing(vec![record("7", "pane-7"), spawned]), now);
        let shown = view
            .records()
            .into_iter()
            .find(|record| record.id == "8")
            .and_then(|record| record.inbox)
            .and_then(|inbox| inbox.notices.integration);
        assert_eq!(shown, Some(IntegrationNotice::RefreshFailedPi));
    }

    /// Scenario: install one working agent, then fold the daemon's PRD #1401
    /// pull request report for it, and later the report that it has none. The
    /// rendered record carries the pull request and then drops it, with no
    /// fetch falling due and no change to the status.
    #[test]
    fn a_pull_request_report_is_served_from_the_fold_and_costs_no_fetch() {
        use dot_agent_deck::pull_request_info::{
            PullRequestInfo, PullRequestReview, PullRequestState,
        };
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        view.apply(&BroadcastMsg::Event(tool_start("pane-7", "7", "Bash")));
        let info = PullRequestInfo {
            number: 1234,
            url: "https://github.com/o/r/pull/1234".into(),
            state: PullRequestState::Open,
            review: Some(PullRequestReview::ReviewRequired),
            checks: None,
        };
        let mut report = event("pane-7", "7", EventType::PullRequest);
        report.metadata.insert(
            dot_agent_deck::event::PULL_REQUEST_METADATA_KEY.into(),
            serde_json::to_string(&info).unwrap(),
        );
        view.apply(&BroadcastMsg::Event(report));

        let pull_request_of = |view: &AgentView| {
            view.records()
                .into_iter()
                .find(|record| record.id == "7")
                .and_then(|record| record.live)
                .and_then(|live| live.pull_request)
        };
        assert_eq!(pull_request_of(&view), Some(info));
        assert_eq!(
            status_of(&view.records(), "7"),
            Some(SessionStatus::Working)
        );
        assert_eq!(view.needs_fetch(now), None);

        view.apply(&BroadcastMsg::Event(event(
            "pane-7",
            "7",
            EventType::PullRequest,
        )));
        assert_eq!(
            pull_request_of(&view),
            None,
            "a report of none drops the badge"
        );
        assert_eq!(view.fetch_count(), 1, "only the install fetched");
    }

    /// Scenario: fold a burst of twenty tool events for one agent. Every one is
    /// applied and none of them makes a fetch fall due, which is the "burst of N
    /// events" figure the milestone reports.
    #[test]
    fn a_burst_of_events_costs_no_fetches_at_all() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);

        for n in 0..10 {
            view.apply(&BroadcastMsg::Event(tool_start(
                "pane-7",
                "7",
                &format!("Tool{n}"),
            )));
            view.apply(&BroadcastMsg::Event(event(
                "pane-7",
                "7",
                EventType::ToolEnd,
            )));
        }

        assert_eq!(view.fold_count(), 20);
        assert_eq!(view.fetch_count(), 1);
        assert_eq!(
            view.needs_fetch(now),
            None,
            "twenty events must still cost zero connections"
        );
    }

    /// Scenario: a `SessionStart` arrives for an agent the view has never seen.
    /// Its `display_name` / `rows` / `spawned_at_ms` are registry facts no event
    /// carries, so a fetch must fall due immediately rather than at the floor.
    #[test]
    fn a_session_start_makes_a_fetch_fall_due_at_once() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        assert_eq!(view.needs_fetch(now), None);

        view.apply(&BroadcastMsg::Event(event(
            "pane-9",
            "9",
            EventType::SessionStart,
        )));

        assert_eq!(
            view.needs_fetch(now),
            Some(FetchReason::SessionStart),
            "gap 1 is closed by a targeted fetch, not by waiting for the floor"
        );
    }

    /// Scenario: install one agent, fold a `SessionEnd` for it, and check that
    /// a fetch falls due at once rather than at the floor. A cooperative exit
    /// is the common removal and this is what reconciles it in one round trip;
    /// the record itself is still present, which is the point — the fetch is
    /// what finds out whether it has gone.
    #[test]
    fn a_session_end_makes_a_fetch_fall_due_at_once() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        assert_eq!(view.needs_fetch(now), None);

        view.apply(&BroadcastMsg::Event(event(
            "pane-7",
            "7",
            EventType::SessionEnd,
        )));

        assert_eq!(
            view.needs_fetch(now),
            Some(FetchReason::SessionEnd),
            "a cooperative exit must not wait out the floor"
        );
        assert_eq!(
            view.records().len(),
            1,
            "the record is still there: SessionEnd retires a session, not a record, \
             which is why this reason is an optimisation and not a removal signal"
        );
    }

    /// Scenario: nothing at all happens for the reconciliation interval. A fetch
    /// must fall due anyway — this is the only thing that catches an agent that
    /// disappeared without signalling, and the quiet fleet is exactly the case
    /// where no event will ever wake the watcher.
    #[test]
    fn the_floor_makes_a_fetch_fall_due_in_silence() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);

        assert_eq!(view.needs_fetch(now + RECONCILE_INTERVAL / 2), None);
        assert_eq!(
            view.needs_fetch(now + RECONCILE_INTERVAL),
            Some(FetchReason::Reconcile),
            "a silent removal is caught by the floor or by nothing"
        );
    }

    /// Scenario: the subscription is re-established after a break. The view must
    /// refuse to answer from what it held — the fold has a hole of unknown size
    /// — and must keep refusing until a fetch actually lands.
    #[test]
    fn a_resubscribe_refuses_the_cached_list_until_a_fetch_lands() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        view.apply(&BroadcastMsg::Event(tool_start("pane-7", "7", "Bash")));
        assert_eq!(view.needs_fetch(now), None);

        view.resubscribed();

        assert_eq!(view.needs_fetch(now), Some(FetchReason::Resubscribed));
        assert!(
            view.records().is_empty(),
            "a fold with an unknown hole in it must not render as a confident list"
        );
        // A failed fetch installs nothing, so the demand survives it.
        assert_eq!(
            view.needs_fetch(now + RECONCILE_INTERVAL * 10),
            Some(FetchReason::Resubscribed),
            "nothing but an installed reply may clear the demand"
        );

        view.install(listing(vec![record("7", "pane-7")]), now);
        assert_eq!(view.needs_fetch(now), None);
    }

    /// Scenario: a reply carries a `live` snapshot for an agent whose events the
    /// fold cannot admit (here, a record with no pane at all). The rendered row
    /// must keep the daemon's answer rather than blanking to "no live state".
    #[test]
    fn a_record_the_fold_cannot_hold_keeps_the_fetched_live_state() {
        let now = Instant::now();
        let mut paneless = record("3", "unused");
        paneless.pane_id_env = None;
        paneless.live = Some(dot_agent_deck::state::SessionSnapshot {
            reporting_agent_type: None,
            output_set_status: false,
            subagent_wait: None,
            status: SessionStatus::Working,
            agent_type: Some(AgentType::ClaudeCode),
            active_tool: None,
            tool_count: 9,
            first_prompts: Vec::new(),
            last_user_prompt: None,
            live_target: None,
            last_activity_ms: Some(1_700_000_000_000),
            blocked: None,
            hook_generation: None,
            delivery_notice: None,
            status_reason: None,
            pending_question: None,
            pull_request: None,
            pull_request_revision: None,
            background: None,
            background_revision: None,
            answer_settlements: Vec::new(),
            input_held: None,
        });

        let mut view = AgentView::default();
        view.install(listing(vec![paneless]), now);

        let rendered = view.records();
        assert_eq!(
            status_of(&rendered, "3"),
            Some(SessionStatus::Working),
            "an `or`, not an overwrite — the daemon's answer stands where the \
             fold has none"
        );
        assert_eq!(
            rendered[0].live.as_ref().map(|live| live.tool_count),
            Some(9)
        );
    }

    /// Scenario: install a reply whose record already carries a tool tally, then
    /// fold one more completed tool. The tally must be 10, not 1 — the fold is
    /// seeded from the reply rather than started from zero, which is what keeps
    /// a long-running agent's counters honest across a desktop restart.
    ///
    /// The tally moves on `ToolEnd` and not on `ToolStart`, which this test got
    /// wrong first time round and `AppState` corrected: that rule lives in the
    /// daemon's fold and this module does not get a vote on it.
    #[test]
    fn the_fold_is_seeded_from_the_reply_rather_than_started_at_zero() {
        let now = Instant::now();
        let mut seeded = record("7", "pane-7");
        seeded.live = Some(dot_agent_deck::state::SessionSnapshot {
            reporting_agent_type: None,
            output_set_status: false,
            subagent_wait: None,
            status: SessionStatus::Idle,
            agent_type: Some(AgentType::ClaudeCode),
            active_tool: None,
            tool_count: 9,
            first_prompts: Vec::new(),
            last_user_prompt: None,
            live_target: None,
            last_activity_ms: Some(1_700_000_000_000),
            blocked: None,
            hook_generation: None,
            delivery_notice: None,
            status_reason: None,
            pending_question: None,
            pull_request: None,
            pull_request_revision: None,
            background: None,
            background_revision: None,
            answer_settlements: Vec::new(),
            input_held: None,
        });

        let mut view = AgentView::default();
        view.install(listing(vec![seeded]), now);
        view.apply(&BroadcastMsg::Event(tool_start("pane-7", "7", "Bash")));
        view.apply(&BroadcastMsg::Event(event(
            "pane-7",
            "7",
            EventType::ToolEnd,
        )));

        assert_eq!(
            view.records()[0].live.as_ref().map(|live| live.tool_count),
            Some(10),
            "a tally that restarted at 1 would be a user-visible regression"
        );
    }

    /// Scenario: install a reply whose record says the agent last did something
    /// at a known instant, then read the list back. The rendered row must carry
    /// that instant. The fold is seeded from the reply, and seeding it at the
    /// install's own moment would report every idle agent as active "just now"
    /// after every reconcile (issue #804).
    #[test]
    fn a_fetched_last_activity_survives_the_fold() {
        let now = Instant::now();
        let mut quiet = record("7", "pane-7");
        quiet.live = Some(dot_agent_deck::state::SessionSnapshot {
            reporting_agent_type: None,
            output_set_status: false,
            subagent_wait: None,
            status: SessionStatus::Idle,
            agent_type: Some(AgentType::ClaudeCode),
            active_tool: None,
            tool_count: 9,
            first_prompts: Vec::new(),
            last_user_prompt: None,
            live_target: None,
            last_activity_ms: Some(1_700_000_000_000),
            blocked: None,
            hook_generation: None,
            delivery_notice: None,
            status_reason: None,
            pending_question: None,
            pull_request: None,
            pull_request_revision: None,
            background: None,
            background_revision: None,
            answer_settlements: Vec::new(),
            input_held: None,
        });

        let mut view = AgentView::default();
        view.install(listing(vec![quiet]), now);

        assert_eq!(
            view.records()[0]
                .live
                .as_ref()
                .and_then(|live| live.last_activity_ms),
            Some(1_700_000_000_000),
            "the row must report when the daemon last saw the agent, not when the reply landed"
        );
    }

    /// Scenario: the first refresh of a fresh view must fetch — there is nothing
    /// to answer from, and an empty list is not the same claim as "no agents".
    #[test]
    fn a_fresh_view_has_nothing_to_answer_with() {
        let view = AgentView::default();
        assert_eq!(view.needs_fetch(Instant::now()), Some(FetchReason::Initial));
        assert!(view.records().is_empty());
    }

    /// Scenario: an orchestration surface and a kept worktree each mark a fetch
    /// due. Both describe a registry change that carries no per-agent event.
    #[test]
    fn structural_pushes_mark_a_fetch_due() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);

        view.apply(&BroadcastMsg::WorktreeKept(
            dot_agent_deck::worktree::KeptWorktree {
                path: "/tmp/wt".into(),
                confirmed_dirty: true,
                on_request: false,
                nested_worktrees: Vec::new(),
            },
        ));
        assert_eq!(view.needs_fetch(now), Some(FetchReason::WorktreeKept));
    }

    /// Scenario: the daemon pushes changed hook-binary notices. The view marks
    /// a fetch due and asks for the handshake to be re-read once, because the
    /// notices live on the `Hello` reply (issue #1637).
    #[test]
    fn a_hook_binary_notice_marks_a_fetch_and_a_handshake_re_read() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        assert!(!view.take_handshake_due());

        view.apply(&BroadcastMsg::HookBinaryNotice(Default::default()));

        assert_eq!(view.needs_fetch(now), Some(FetchReason::HookBinaryNotice));
        assert!(view.take_handshake_due());
        assert!(!view.take_handshake_due(), "taken once");
    }

    /// Scenario: the daemon pushes a changed list of in-deck approval requests.
    /// The view marks a fetch due and asks for the handshake to be re-read
    /// once, because the list lives on the `Hello` reply (issue #2330).
    #[test]
    fn a_trust_request_list_marks_a_fetch_and_a_handshake_re_read() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        assert!(!view.take_handshake_due());

        view.apply(&BroadcastMsg::TrustRequests(Default::default()));

        assert_eq!(view.needs_fetch(now), Some(FetchReason::TrustRequests));
        assert!(view.take_handshake_due());
        assert!(!view.take_handshake_due(), "taken once");
    }

    /// Scenario: a newer daemon pushes a broadcast kind this build cannot read.
    /// The fold cannot interpret it, so it marks a fetch rather than assuming
    /// nothing happened (PRD #741 M8).
    ///
    /// The variant reaching this function at all is the other half of the point:
    /// before `BroadcastMsg`'s `#[serde(other)]`, such a frame failed its decode
    /// and took the whole subscription down, so `apply` never saw it and the
    /// watcher reconnected in a loop instead.
    #[test]
    fn an_unreadable_push_marks_a_fetch_rather_than_being_ignored() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);
        assert_eq!(view.needs_fetch(now), None, "the install settled the view");

        view.apply(&BroadcastMsg::Unknown);

        assert_eq!(
            view.needs_fetch(now),
            Some(FetchReason::UnknownBroadcast),
            "something changed that this build could not interpret, so re-read the list"
        );
    }

    /// Scenario: two agents share a pane id across a restart — the newer session
    /// must win the row. The pick is `AppState::live_session_for`'s, not this
    /// module's, and this test is here so a future refactor that reimplements it
    /// locally goes red.
    #[test]
    fn the_live_pick_is_the_daemons_and_the_newest_session_wins() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(listing(vec![record("7", "pane-7")]), now);

        let mut older = tool_start("pane-7", "7", "Read");
        older.timestamp = chrono::Utc::now() - chrono::Duration::seconds(60);
        let newer = event("pane-7", "7", EventType::Idle);

        view.apply(&BroadcastMsg::Event(older));
        view.apply(&BroadcastMsg::Event(newer));

        assert_eq!(
            status_of(&view.records(), "7"),
            Some(SessionStatus::Idle),
            "the newest activity must decide the row"
        );
    }

    /// Issue #887: the schedule revision belongs to the reply that installed the
    /// current list, and it is replayed between fetches rather than cleared.
    ///
    /// Both halves matter to the picker. Clearing it while the cached list stood
    /// would make the desktop's `projectsRevision` move on every cached refresh
    /// and re-list the daemon's projects on a timer; keeping it across a
    /// subscription gap would let the picker conclude "unchanged" from a number
    /// this view is no longer entitled to report — the same fail-closed rule the
    /// records themselves follow.
    #[test]
    fn the_schedule_revision_is_replayed_with_the_list_it_arrived_with() {
        let now = Instant::now();
        let mut view = AgentView::default();
        assert_eq!(view.schedule_revision(), None, "nothing fetched yet");

        view.install(
            AgentListing {
                records: vec![record("7", "pane-7")],
                schedule_revision: Some(4),
                ended_roles: Vec::new(),
                on_demand_instance_agents: Vec::new(),
                incarnation: None,
                process: None,
            },
            now,
        );
        assert_eq!(view.schedule_revision(), Some(4));

        // Folding an event answers from the cache, and the revision stays the
        // one the last reply carried.
        view.apply(&BroadcastMsg::Event(event("pane-7", "7", EventType::Idle)));
        assert_eq!(view.schedule_revision(), Some(4));

        // A resubscribe discards the fold, so the revision goes with it.
        view.resubscribed();
        assert_eq!(
            view.schedule_revision(),
            None,
            "a subscription gap leaves nothing this view may vouch for"
        );

        // A daemon that reports none installs none, rather than keeping the
        // previous reply's number.
        view.install(
            AgentListing {
                records: vec![record("7", "pane-7")],
                schedule_revision: Some(9),
                ended_roles: Vec::new(),
                on_demand_instance_agents: Vec::new(),
                incarnation: None,
                process: None,
            },
            now,
        );
        assert_eq!(view.schedule_revision(), Some(9));
        view.install(listing(vec![record("7", "pane-7")]), now);
        assert_eq!(view.schedule_revision(), None);
    }

    fn background(commands: u32, subagents: u32) -> BackgroundWork {
        BackgroundWork {
            commands,
            subagents,
            since_ms: Some(1_700_000_000_000),
            awaited: 0,
        }
    }

    /// A record whose live snapshot is an ended turn carrying the daemon's
    /// background aggregate at `revision`.
    fn record_with_background(
        id: &str,
        pane_id: &str,
        work: BackgroundWork,
        revision: u64,
    ) -> AgentRecord {
        let mut record = record(id, pane_id);
        record.live = Some(dot_agent_deck::state::SessionSnapshot {
            reporting_agent_type: None,
            output_set_status: false,
            subagent_wait: None,
            status: SessionStatus::Idle,
            agent_type: Some(AgentType::ClaudeCode),
            active_tool: None,
            tool_count: 3,
            first_prompts: Vec::new(),
            last_user_prompt: None,
            live_target: None,
            last_activity_ms: Some(1_700_000_000_000),
            blocked: None,
            hook_generation: None,
            delivery_notice: None,
            status_reason: None,
            pending_question: None,
            pull_request: None,
            pull_request_revision: None,
            background: (!work.is_empty()).then_some(work),
            background_revision: Some(revision),
            answer_settlements: Vec::new(),
            input_held: None,
        });
        record
    }

    fn carrying(mut event: AgentEvent, work: BackgroundWork, revision: u64) -> AgentEvent {
        event.background = Some(work);
        event.background_revision = Some(revision);
        event
    }

    fn background_of(records: &[AgentRecord], id: &str) -> Option<BackgroundWork> {
        records
            .iter()
            .find(|record| record.id == id)
            .and_then(|record| record.live.as_ref())
            .and_then(|live| live.background)
    }

    /// Scenario (issue #1678, the race the revision exists for): the daemon
    /// broadcast "1 command" at revision 4 and then cleared it at revision 5,
    /// and the desktop installed a reply already reflecting revision 5 before
    /// it drained the revision-4 event (`install`'s double-apply). The replayed
    /// older aggregate must not bring the finished command back onto the tile,
    /// and the agent stays Idle.
    #[test]
    fn an_older_background_revision_replayed_after_install_does_not_resurrect_work() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(
            listing(vec![record_with_background(
                "7",
                "pane-7",
                BackgroundWork::default(),
                5,
            )]),
            now,
        );
        assert_eq!(background_of(&view.records(), "7"), None);

        view.apply(&BroadcastMsg::Event(carrying(
            event("pane-7", "7", EventType::ShellBusy),
            background(1, 0),
            4,
        )));
        let rendered = view.records();
        assert_eq!(
            background_of(&rendered, "7"),
            None,
            "a replayed older revision must not resurrect finished work"
        );
        assert_eq!(status_of(&rendered, "7"), Some(SessionStatus::Idle));
    }

    /// Scenario: after an install, events carrying NEWER revisions move the
    /// tile's background work both ways — a subagent appears, then the daemon's
    /// explicit zero clears it — an equal revision is idempotent, and a legacy
    /// event carrying no aggregate leaves the copy alone rather than clearing it.
    #[test]
    fn newer_background_revisions_update_the_tile_and_a_legacy_event_does_not_clear_it() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(
            listing(vec![record_with_background(
                "7",
                "pane-7",
                background(1, 0),
                3,
            )]),
            now,
        );
        assert_eq!(background_of(&view.records(), "7"), Some(background(1, 0)));

        view.apply(&BroadcastMsg::Event(carrying(
            event("pane-7", "7", EventType::SubagentStart),
            background(1, 1),
            4,
        )));
        assert_eq!(background_of(&view.records(), "7"), Some(background(1, 1)));

        // The same revision again (a double-apply) changes nothing.
        view.apply(&BroadcastMsg::Event(carrying(
            event("pane-7", "7", EventType::SubagentStart),
            background(1, 1),
            4,
        )));
        assert_eq!(background_of(&view.records(), "7"), Some(background(1, 1)));

        // An event from no aggregate at all — absent is not a clear.
        view.apply(&BroadcastMsg::Event(event(
            "pane-7",
            "7",
            EventType::SubagentStop,
        )));
        assert_eq!(background_of(&view.records(), "7"), Some(background(1, 1)));

        // The daemon's explicit clear.
        view.apply(&BroadcastMsg::Event(carrying(
            event("pane-7", "7", EventType::ShellIdle),
            BackgroundWork::default(),
            5,
        )));
        let rendered = view.records();
        assert_eq!(background_of(&rendered, "7"), None);
        assert_eq!(
            rendered[0]
                .live
                .as_ref()
                .and_then(|live| live.background_revision),
            Some(5)
        );
    }

    /// Scenario: a shell frame from a daemon that tracks turn boundaries
    /// (it carries the aggregate) keeps an ended turn Idle in the desktop's
    /// fold, while one from an older daemon (no aggregate) promotes it to
    /// Working exactly as before — the client half of design D6's gate.
    #[test]
    fn the_fold_promotes_a_shell_frame_only_when_it_carries_no_aggregate() {
        let now = Instant::now();
        let mut view = AgentView::default();
        view.install(
            listing(vec![record_with_background(
                "7",
                "pane-7",
                BackgroundWork::default(),
                1,
            )]),
            now,
        );
        view.apply(&BroadcastMsg::Event(carrying(
            event("pane-7", "7", EventType::ShellBusy),
            background(1, 0),
            2,
        )));
        let rendered = view.records();
        assert_eq!(status_of(&rendered, "7"), Some(SessionStatus::Idle));
        assert_eq!(background_of(&rendered, "7"), Some(background(1, 0)));

        let mut legacy = AgentView::default();
        legacy.install(listing(vec![record("8", "pane-8")]), now);
        legacy.apply(&BroadcastMsg::Event(event("pane-8", "8", EventType::Idle)));
        legacy.apply(&BroadcastMsg::Event(event(
            "pane-8",
            "8",
            EventType::ShellBusy,
        )));
        let rendered = legacy.records();
        assert_eq!(status_of(&rendered, "8"), Some(SessionStatus::Working));
        assert_eq!(background_of(&rendered, "8"), None);
    }

    /// PRD #2557: a fleet-view doorbell rides `EventType::AgentCard` with its
    /// dispatcher in the metadata. It re-reads the fleet views and leaves the
    /// cards alone; a card's own doorbell does the reverse.
    #[test]
    fn a_fleet_view_doorbell_re_reads_the_fleet_views_not_the_cards() {
        let mut view = AgentView::default();
        // A new view owes both reads once.
        assert!(view.take_cards_due());
        assert!(view.take_fleet_views_due(true));
        view.apply(&BroadcastMsg::Event(
            dot_agent_deck::fleet_view_store::doorbell_event(
                "p-dispatcher",
                Some("a1"),
                dot_agent_deck::fleet_view_store::CHANGE_VIEW,
            ),
        ));
        assert!(
            view.take_fleet_views_due(true),
            "the fleet views are re-read"
        );
        assert!(!view.take_cards_due(), "the cards are not");
        view.apply(&BroadcastMsg::Event(event(
            "p1",
            "a1",
            EventType::AgentCard,
        )));
        assert!(
            view.take_cards_due(),
            "a card's doorbell re-reads the cards"
        );
        assert!(!view.take_fleet_views_due(true), "and not the fleet views");
        view.resubscribed();
        assert!(
            view.take_fleet_views_due(true),
            "a new subscription re-reads them"
        );
    }

    /// Review of 2026-11-28, finding 2: with Fleet open on a deck that has no
    /// dispatcher, a dispatcher or an agent that belongs to none can start.
    /// The daemon rings no fleet-view doorbell for a dispatcher it holds no
    /// slot for, so the fleet listing is re-read when an agent starts or ends,
    /// a role ends, an orchestration changes, and on the reconciliation tick.
    #[test]
    fn membership_changes_and_the_reconciliation_tick_re_read_the_fleet_views() {
        let mut view = AgentView::default();
        assert!(view.take_fleet_views_due(true));
        for (pane, kind) in [
            ("p-new-dispatcher", EventType::SessionStart),
            ("p-unowned", EventType::SessionEnd),
        ] {
            view.apply(&BroadcastMsg::Event(event(pane, "a9", kind.clone())));
            assert!(
                view.take_fleet_views_due(true),
                "{kind:?} re-reads the fleet listing"
            );
        }
        view.apply(&BroadcastMsg::Event(event(
            "p1",
            "a1",
            EventType::ToolStart,
        )));
        assert!(
            !view.take_fleet_views_due(true),
            "an ordinary event does not"
        );
        view.mark_reconcile_due();
        assert!(
            view.take_fleet_views_due(true),
            "the reconciliation tick does"
        );
    }

    /// Round-2 report, item 7: on Table or Cards (Fleet closed) the deck's
    /// membership moving and the reconciliation tick re-read no fleet
    /// listing — the PRD's "no cost for users who do not open Fleet" — while
    /// a fleet-view doorbell still does; with Fleet open they all do.
    #[test]
    fn membership_and_ticks_re_read_the_fleet_views_only_while_fleet_is_open() {
        let mut view = AgentView::default();
        assert!(
            !view.take_fleet_views_due(false),
            "a new subscription lists nothing while Fleet is closed"
        );
        let membership: [&dyn Fn(&mut AgentView); 5] = [
            &|v| {
                v.apply(&BroadcastMsg::Event(event(
                    "p-new",
                    "a9",
                    EventType::SessionStart,
                )))
            },
            &|v| {
                v.apply(&BroadcastMsg::Event(event(
                    "p-old",
                    "a8",
                    EventType::SessionEnd,
                )))
            },
            &|v| v.mark_reconcile_due(),
            &|v| v.mark_reconcile_due(),
            &|v| v.resubscribed(),
        ];
        for change in membership {
            change(&mut view);
            assert!(
                !view.take_fleet_views_due(false),
                "closed: no fleet listing is read"
            );
            // Dropped, not parked: opening Fleet lists on its own.
            assert!(!view.take_fleet_views_due(true));
        }
        for change in membership {
            change(&mut view);
            assert!(
                view.take_fleet_views_due(true),
                "open: the listing is re-read"
            );
        }
        view.apply(&BroadcastMsg::Event(
            dot_agent_deck::fleet_view_store::doorbell_event(
                "p-dispatcher",
                Some("a1"),
                dot_agent_deck::fleet_view_store::CHANGE_VIEW,
            ),
        ));
        assert!(
            view.take_fleet_views_due(false),
            "a doorbell re-reads the views whatever is on screen"
        );
    }
}
