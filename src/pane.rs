use std::any::Any;

use thiserror::Error;

use crate::agent_pty::TabMembership;
use crate::daemon_client::Incarnation;
use crate::event::AgentType;

#[derive(Debug, Error)]
pub enum PaneError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Command failed: {0}")]
    CommandFailed(String),
    /// PRD #1790 audit 7: creating the pane failed after the daemon accepted
    /// its start, or where the deck cannot tell whether it did (the start
    /// timed out, or its answer was lost). The agent's command may have run,
    /// so a caller that would start the same thing again later must not.
    /// Shown in the same words as [`PaneError::CommandFailed`].
    #[error("Command failed: {0}")]
    MayHaveStarted(String),
    #[error("Parse error: {0}")]
    ParseError(String),
    #[error("Pane control not available")]
    NotAvailable,
    /// PRD #1666 part 2 (G-fix7): the action was refused, and the card it was
    /// aimed at stays as it is. The message is the sentence to show.
    #[error("{0}")]
    Refused(String),
    /// PRD #2119: the shared daemon client's own error, shown in its own
    /// words with no controller wrapper, so a client that reports it says
    /// exactly what the desktop app says for the same cause.
    #[error("{0}")]
    Client(crate::daemon_client::ClientError),
    /// PRD #2662 M5b: the deck refused the stop of `agent` since its work
    /// did not come back; `message` is the stop's error, which says what the
    /// stop would lose ([`crate::daemon_protocol::unsaved_work_in`]).
    #[error("{message}")]
    UnsavedWork {
        agent: DiscardConsent,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneDirection {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone)]
pub struct PaneInfo {
    pub pane_id: String,
    pub title: String,
    pub is_focused: bool,
    pub command: Option<String>,
}

/// PRD #92 F4: per-pane result of a multi-pane close operation (a tab
/// teardown via [`crate::tab::TabManager::close_tab`]).
///
/// Pre-F4 the same operations returned `Result<Vec<String>, _>` and
/// silently dropped any [`PaneController::close_pane`] errors. That
/// produced the user-visible bug where pressing `Ctrl+W` on an
/// unhealthy tab destroyed the dashboard cards while the underlying
/// agent processes survived in the daemon registry — the TUI thought
/// they were gone.
///
/// Callers consume the outcome like this: `closed` is the set of pane
/// IDs whose `close_pane` returned `Ok(())` — the UI should remove
/// those sessions, cards, and pane metadata as before. `failed` is the
/// set of `(pane_id, rendered_error)` pairs — the UI keeps those
/// cards / sessions, restores the local pane state (the controller
/// already did this on its `Err` path), and surfaces the errors in
/// `ui.status_message` so the user can retry.
///
/// The error half is rendered to `String` rather than carried as
/// [`PaneError`] because [`PaneError::Io`] wraps [`std::io::Error`]
/// which is not `Clone`. The caller renders errors into the status
/// message anyway, so collecting strings is what we already want.
#[derive(Debug, Default)]
pub struct CloseTabOutcome {
    /// Pane IDs whose `close_pane` returned `Ok(())`.
    pub closed: Vec<String>,
    /// Pane IDs whose `close_pane` returned `Err`, paired with the
    /// rendered error message (`format!("{}", e)`).
    pub failed: Vec<(String, String)>,
    /// PRD #2662 M5b: of `failed`, the panes whose agent's stop the deck
    /// refused for work that did not come back ([`PaneError::UnsavedWork`]),
    /// each with that agent, for the question Stop anyway answers.
    pub refused_by: Vec<(String, DiscardConsent)>,
}

impl CloseTabOutcome {
    /// Record one pane's close result. `Ok(())` pushes to `closed`;
    /// `Err(e)` pushes `(pane_id, e.to_string())` to `failed`.
    pub fn record(&mut self, pane_id: String, result: Result<(), PaneError>) {
        match result {
            Ok(()) => self.closed.push(pane_id),
            Err(e) => {
                if let PaneError::UnsavedWork { agent, .. } = &e {
                    self.refused_by.push((pane_id.clone(), agent.clone()));
                }
                self.failed.push((pane_id, e.to_string()));
            }
        }
    }

    /// True iff every `close_pane` call in the outcome returned `Ok`.
    pub fn is_clean(&self) -> bool {
        self.failed.is_empty()
    }
}

/// PRD #241: close every pane of a multi-pane tab **concurrently** and report
/// the per-pane results in `pane_ids` order.
///
/// [`PaneController::close_pane`] is synchronous but far from cheap: the
/// stream-backed controller blocks on a `stop-agent` RPC, and its documented
/// worst case is two stop rounds plus the bounded slot-owner chase — tens of
/// seconds for a *single* pane, since PRD #2662 M5b gives a stop that may
/// save its agent's work 40 s (`SAVING_STOP_TIMEOUT` in `embedded_pane.rs`).
/// Closing a six-role orchestration tab one pane after another would have a
/// worst case of six times that, with the render thread blocked throughout
/// (~2 min 16 s when PRD #241 measured it, before those 40 s). Because
/// the closes are independent — separate panes, separate agents, separate
/// connections — running them on one scoped thread each collapses the tab's
/// worst case back down to a single pane's: the slowest close, not the sum.
///
/// Two deliberate properties:
///
/// * **Results are collected in input order**, never completion order, so
///   [`CloseTabOutcome::closed`] / `failed` stay deterministic and a caller can
///   still zip them against positional structures (an orchestration tab's
///   `role_pane_ids`).
/// * **A panicking close is a failure, not a silent success.** `join` errors
///   are recorded in `failed`, which keeps the "retain the tab on any
///   non-success" rule in [`crate::tab::TabManager::close_tab`] honest.
///
/// A zero- or one-pane list skips the threading entirely and runs inline.
pub fn close_panes_concurrently(
    controller: &dyn PaneController,
    pane_ids: &[String],
) -> CloseTabOutcome {
    close_panes_concurrently_with(controller, pane_ids, CloseHow::default())
}

/// What a person chose about a close, carried on every stop it sends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloseHow {
    /// Issue #1958: keep the dispatched worktree.
    pub keep_worktree: bool,
    /// PRD #2662 M5b: Stop anyway, for the agents in Substrate whose last
    /// work did not come back, which the person was told. A stop discards
    /// the work only of the agent it is sent to when that agent is one of
    /// these, on the daemon process it was learned on ([`Self::discards`]):
    /// another agent that took over the pane while the person was asked is
    /// stopped as if this were empty (audit AQ-1). A stop that does not
    /// discard may first bring the agent's work back, which takes as long as
    /// a save does.
    pub discard: Vec<DiscardConsent>,
}

impl CloseHow {
    /// Whether the stop of agent `agent_id` on daemon process `incarnation`
    /// (`None` when the controller names none) loses its work.
    pub fn discards(&self, agent_id: &str, incarnation: Option<&Incarnation>) -> bool {
        self.discard
            .iter()
            .any(|consent| consent.is(agent_id, incarnation))
    }
}

/// PRD #2662 M5b: an agent whose work a person agreed to lose: the one
/// whose loss the close dialog named, by its id and the daemon process it
/// runs under (audit AQ-1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscardConsent {
    pub agent_id: String,
    /// [`Incarnation::UNNAMED`] when the process is not known, which matches
    /// only a stop that names none either.
    pub incarnation: Incarnation,
}

impl DiscardConsent {
    pub fn new(agent_id: impl Into<String>, incarnation: Option<&Incarnation>) -> Self {
        Self {
            agent_id: agent_id.into(),
            incarnation: incarnation.cloned().unwrap_or_default(),
        }
    }

    /// Whether this is agent `agent_id` on process `incarnation`.
    pub fn is(&self, agent_id: &str, incarnation: Option<&Incarnation>) -> bool {
        self.agent_id == agent_id
            && Some(&self.incarnation).filter(|i| **i != Incarnation::UNNAMED)
                == incarnation.filter(|i| **i != Incarnation::UNNAMED)
    }
}

/// Issue #1958: [`close_panes_concurrently`], keeping the dispatched worktree
/// when `how` says so — every pane goes through
/// [`PaneController::close_pane_keeping_worktree`]: the daemon keeps the tree
/// at the first stop that carries the keep, so carrying it on every stop keeps
/// the tree whichever one the daemon handles first.
pub fn close_panes_concurrently_with(
    controller: &dyn PaneController,
    pane_ids: &[String],
    how: CloseHow,
) -> CloseTabOutcome {
    close_panes_concurrently_each(controller, pane_ids, &|_| how.clone())
}

/// [`close_panes_concurrently_with`], each pane closed as `how` says for it.
pub fn close_panes_concurrently_each(
    controller: &dyn PaneController,
    pane_ids: &[String],
    how: &(dyn Fn(&str) -> CloseHow + Sync),
) -> CloseTabOutcome {
    let close = move |id: &str| controller.close_pane_how(id, how(id));
    let mut outcome = CloseTabOutcome::default();
    match pane_ids {
        [] => {}
        [only] => outcome.record(only.clone(), close(only)),
        many => {
            let results = std::thread::scope(|scope| {
                let handles: Vec<_> = many
                    .iter()
                    .map(|id| scope.spawn(move || close(id)))
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| {
                        handle.join().unwrap_or_else(|_| {
                            Err(PaneError::CommandFailed(
                                "close panicked while tearing down the tab".to_string(),
                            ))
                        })
                    })
                    .collect::<Vec<_>>()
            });
            for (id, result) in many.iter().zip(results) {
                outcome.record(id.clone(), result);
            }
        }
    }
    outcome
}

/// Outcome of a [`PaneController::rename_pane`] call.
///
/// M2.11 fixup 5 — the rename path now returns what the controller
/// actually did with the user-supplied text, so callers (the dashboard
/// rename handler in particular) can mirror the EXACT label the
/// controller stored on `Pane.name` (and queued for the daemon) into
/// `ui.display_names` / `ui.pane_display_names`. Before this, the UI
/// inserted the raw `ui.rename_text` verbatim, which diverged from
/// the controller's trim + `is_valid_display_name` normalization (a
/// `"  newname  "` rename left the dashboard map padded while the
/// daemon stored `"newname"`, and a control-byte rename slipped
/// terminal escapes into the dashboard card title even though the
/// controller refused the change). This extends fixup 4's "single
/// source of truth" pattern from create to rename.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameOutcome {
    /// Controller accepted the rename; the included string is the
    /// canonical label now stored on local `Pane.name` (and, for
    /// stream-backed panes, queued for the daemon via
    /// `set_agent_label`). Callers must mirror this exact string
    /// into their UI display-name maps.
    ///
    /// **Invariant**: the inner `String` must be the trimmed value of
    /// the user's input and must satisfy
    /// [`crate::agent_pty::is_valid_display_name`]. The only correct
    /// way to construct this variant outside a context that has just
    /// validated the label itself (the production controller, or a
    /// test using a statically known-valid literal) is via
    /// [`RenameOutcome::applied`] — which trims, validates, and falls
    /// back to [`RenameOutcome::Cleared`] / [`RenameOutcome::Rejected`]
    /// for invalid input. Bypassing the constructor with raw user
    /// input would allow padded or control-byte labels into UI
    /// display-name maps and break the fixup-5 normalization
    /// guarantee (PRD #76 M2.11 fixup-5 auditor LOW).
    Applied(String),
    /// Controller treated the rename as a "clear" — empty or
    /// whitespace-only input. Local `Pane.name` is now empty and the
    /// daemon (if any) will be sent `display_name: None` so hydrate
    /// falls back to the agent_id on reconnect rather than restoring
    /// a stale label. Callers should remove the corresponding entry
    /// from their UI display-name maps.
    Cleared,
    /// Controller refused the rename because the trimmed value
    /// failed `is_valid_display_name` (control bytes, oversized,
    /// etc.). Neither local `Pane.name` nor the daemon was mutated;
    /// callers must leave their UI display-name maps unchanged so
    /// the previous label stays visible.
    Rejected,
}

impl RenameOutcome {
    /// Construct a [`RenameOutcome`] from raw user-supplied rename text,
    /// applying the same trim + validation rules the production
    /// controller (`EmbeddedPaneController::rename_pane`) uses. This is
    /// the single canonical way to derive a `RenameOutcome` from
    /// untrusted input: it guarantees the [`Applied`](Self::Applied)
    /// invariant by routing invalid bytes to [`Rejected`](Self::Rejected)
    /// and empty/whitespace-only input to [`Cleared`](Self::Cleared).
    ///
    /// Mock `PaneController::rename_pane` implementations should call
    /// this instead of constructing `Applied(name.to_string())` directly
    /// — otherwise a test driving invalid input through a mock would
    /// produce an `Applied` value that violates the documented variant
    /// invariant and could falsely prove the UI accepts unvalidated
    /// labels (PRD #76 M2.11 fixup-5 auditor LOW).
    ///
    /// Semantics, matching the production controller:
    /// - Trim the input.
    /// - Empty after trim → [`Cleared`](Self::Cleared).
    /// - Non-empty + [`crate::agent_pty::is_valid_display_name`] →
    ///   [`Applied`](Self::Applied) with the trimmed label.
    /// - Non-empty + invalid → [`Rejected`](Self::Rejected).
    pub fn applied(name: impl AsRef<str>) -> Self {
        let trimmed = name.as_ref().trim();
        if trimmed.is_empty() {
            Self::Cleared
        } else if crate::agent_pty::is_valid_display_name(trimmed) {
            Self::Applied(trimmed.to_string())
        } else {
            Self::Rejected
        }
    }
}

/// PRD #76 M2.12 spawn-time options bundled into one struct so the
/// [`PaneController::create_pane_with_options`] trait method doesn't grow
/// a six-arg signature. `display_name` and `tab_membership` are forwarded
/// to the daemon-side `StartAgent` payload so a reconnect rehydrates the
/// pane with its label and tab home intact.
///
/// Field semantics:
/// - `display_name`: user-supplied label (from the new-pane form, or a
///   role name in an orchestration). Resolved via
///   [`crate::agent_pty::resolve_display_name`] before reaching the daemon.
/// - `tab_membership`: which tab this pane belonged to. `None` means
///   dashboard pane — same default as the legacy
///   `create_pane_with_display_name` path.
/// - `rows` / `cols`: initial PTY dimensions (PRD #76 M2.15). Required —
///   the TUI always knows its viewport, and an `Option` that's never `None`
///   in practice would invite drift. Callers compute the value at the spawn
///   site using the same layout-math helpers the resize-time path calls
///   (`agent_pane_dims_*` in `ui.rs`), so the agent's first frame draws at
///   the eventual size instead of the legacy 24×80 default + immediate
///   resize hiccup. `Default` returns the conservative 24/80 fallback so
///   test fixtures using `..Default::default()` continue to compile.
#[derive(Debug, Clone)]
pub struct AgentSpawnOptions<'a> {
    pub display_name: Option<&'a str>,
    pub tab_membership: Option<TabMembership>,
    pub rows: u16,
    pub cols: u16,
    /// PRD #76 M2.13: which AI agent this spawn command runs (typically
    /// inferred at the call site via [`AgentType::from_command`]).
    /// Forwarded to the daemon via `StartAgentOptions.agent_type` so the
    /// registry's `agent_type` echo on `list_agents` can seed hydrated
    /// placeholder sessions with the correct type. `None` means
    /// "unknown / not an agent" — same default as the legacy path.
    pub agent_type: Option<AgentType>,
    /// PRD #201 native prompt delivery: a seed/prompt to stash daemon-side for
    /// this pane at spawn time, to be pulled NATIVELY by the pane's extension
    /// via `dot-agent-deck get-seed` (→ `pi.sendUserMessage`) rather than typed
    /// into the PTY. Set only for a Pi start-role (orchestrator) pane; `None`
    /// for every other pane, which keeps the unchanged PTY-injection path.
    pub seed: Option<String>,
    /// Issue #1540: this start was submitted from the New agent form, so the
    /// deck may remember its command as the form's next pre-fill. `false` for
    /// every other start — orchestration roles, restores and anything else —
    /// so none of them ever becomes the deck's last command.
    pub remember_command: bool,
    /// Issue #1496: the authoring kind of a New agent form start whose seed
    /// the TUI delivers itself (a `schedule` or `dispatcher` card), so the daemon records it on the agent. Read only
    /// with `remember_command`, the form start it belongs to; `None` for every
    /// other start.
    pub authoring_kind: Option<crate::authoring_seeds::AuthoringKind>,
    /// PRD #1790 review R7: the TUI's daemon-empty restore replays this pane
    /// from the saved workspace, so the daemon refuses it when its automatic
    /// restore already brought the same agent back. `false` for every other
    /// start.
    pub from_snapshot: bool,
    /// PRD #2662 M2: where a New agent form start runs. `Some(Substrate)` is
    /// sent only to a daemon that advertises Substrate agents, and only with
    /// `remember_command` (the form start it belongs to); `None` is local.
    pub runs_in: Option<crate::daemon_protocol::RunsIn>,
}

impl Default for AgentSpawnOptions<'_> {
    fn default() -> Self {
        Self {
            display_name: None,
            tab_membership: None,
            // Conservative VT100 fallback — production callers in
            // `src/ui.rs` always set both explicitly via the layout
            // helpers; defaults exist only for test fixtures.
            rows: 24,
            cols: 80,
            agent_type: None,
            seed: None,
            remember_command: false,
            authoring_kind: None,
            from_snapshot: false,
            runs_in: None,
        }
    }
}

/// PRD #82: the answer to [`PaneController::daemon_rearm_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonRearmFile {
    /// The question is out and has not been answered yet.
    Asking,
    /// The daemon does not re-arm this coordinator: an older daemon, no file
    /// recorded for it, or no answer in time.
    NotDaemon,
    /// The daemon re-arms this coordinator from this file.
    File(std::path::PathBuf),
}

/// PRD #1666 part 2 (G-fix6): a pane id as the UI holds it, together with the
/// daemon process ([`Incarnation`]) of the response that produced it — the
/// event stream that painted the card, or the listing or attach that named it.
///
/// A pane id is not an agent identity: a restarted daemon, the same build
/// included, can hold an unrelated agent under the same pane id. So every
/// controller call that turns a held pane id into a daemon request takes this
/// pair, and the request reaches the process the id came from or nothing. A
/// controller that attached the pane itself binds to the process it attached
/// on, which is the same process for a card it learned from that daemon; an
/// [`Incarnation::UNNAMED`] stamp — a card learned from no named process —
/// sends nothing on a gated controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundPane {
    pub pane_id: String,
    pub incarnation: Incarnation,
}

impl BoundPane {
    pub fn new(pane_id: impl Into<String>, incarnation: Incarnation) -> Self {
        Self {
            pane_id: pane_id.into(),
            incarnation,
        }
    }

    /// A pane id the controller produced itself — a role pane it started or
    /// attached — which no card stamp speaks for. The controller's own record
    /// of the attach binds it; with no record, a gated controller sends
    /// nothing.
    pub fn held_by_controller(pane_id: impl Into<String>) -> Self {
        Self::new(pane_id, Incarnation::UNNAMED)
    }
}

pub trait PaneController: Send + Sync {
    fn focus_pane(&self, pane_id: &str) -> Result<(), PaneError>;

    /// PRD #2662 M3 (review SF2): refuse an orchestration whose roles, placed
    /// `runs_in`, include one the daemon cannot place, before any of them
    /// starts. The daemon-backed controller asks the daemon whether it
    /// advertises [`crate::daemon_protocol::CAP_SUBSTRATE_ROLE_PLACEMENT`]
    /// when a role runs in Substrate. The default refuses nothing: a
    /// controller with no daemon has nothing older to ask.
    fn preflight_role_placement(
        &self,
        _runs_in: &[crate::daemon_protocol::RunsIn],
    ) -> Result<(), PaneError> {
        Ok(())
    }
    /// PRD #83: the id of the pane that currently holds process-wide
    /// focus, if any. Tab-switch focus capture (`TabManager`'s
    /// switch-out path) reads this to remember which pane was focused in
    /// the tab being left. The default returns `None` for controllers
    /// without a real focus registry (local-PTY mocks /
    /// render-only fixtures); the stream-backed `EmbeddedPaneController`
    /// overrides it to report its registry's focused pane, and test
    /// mocks that exercise the capture path override it to echo the last
    /// `focus_pane` call.
    fn focused_pane_id(&self) -> Option<String> {
        None
    }
    /// Attach a daemon-side pane to this controller on demand, returning
    /// whether the pane is wired afterwards.
    ///
    /// A card can be backed by a LIVE daemon agent and still have no local
    /// pane — a `SessionStart` surfaced over the broadcast that never went
    /// through startup hydration. `focus_pane` reports those as
    /// `CommandFailed`, which the focus call sites otherwise read as "stale
    /// card, delete it". They call this first and retry, so the delete path is
    /// reached only by genuinely dead cards.
    ///
    /// Exists as a trait method rather than a
    /// `downcast_ref::<EmbeddedPaneController>()` at each call site so the
    /// behaviour is reachable from a mock: a downcast silently no-ops for every
    /// controller except the concrete production one, which made the retry
    /// impossible to cover in a fast-tier test. The default returns `false`
    /// ("nothing to attach"), preserving the old behaviour for render-only
    /// fixtures and local-PTY mocks.
    ///
    /// PRD #1666 part 2 (G-fix6): `card` carries the daemon process the card
    /// was learned from; the agent is looked up and attached on that process
    /// only, so a restarted daemon's agent under the same pane id is never
    /// adopted.
    fn try_hydrate_pane(&self, _card: &BoundPane) -> bool {
        false
    }
    /// PRD #76 M2.15 fixup pass 2 G1 — legacy single-call entry point.
    /// The default impl routes through `create_pane_with_options` with
    /// `AgentSpawnOptions::default()`, which opens the PTY at the
    /// conservative 24×80 fallback. **Production callers must NOT use
    /// this method**: every production spawn now goes through
    /// `create_pane_with_options` with real dims computed via the
    /// `*_pane_dims` SSOT helpers in `ui.rs` (`dashboard_pane_dims`,
    /// `orchestration_role_pane_dims`). After the M2.15 fixup pass 2,
    /// the legacy `EmbeddedPaneController::create_pane` override was
    /// deleted so no production controller can hit the 24×80 fallback —
    /// only test mocks (which intentionally override `create_pane` to
    /// avoid wiring the full `create_pane_with_options` shape) and test
    /// fixtures that call `.create_pane(...)` directly still route
    /// through this method.
    ///
    /// **Recursion note:** both `create_pane` and `create_pane_with_options`
    /// have default impls that call into each other. Every concrete
    /// `PaneController` impl must override at least one to break the
    /// cycle: `EmbeddedPaneController` overrides `create_pane_with_options`;
    /// test mocks override `create_pane`. A new impl that overrides
    /// neither will infinitely recurse at runtime on the first
    /// `create_pane*` call.
    fn create_pane(&self, command: Option<&str>, cwd: Option<&str>) -> Result<String, PaneError> {
        self.create_pane_with_options(command, cwd, AgentSpawnOptions::default())
            .map(|(id, _)| id)
    }
    /// Create a pane and apply a display name in one step. The default impl
    /// composes `create_pane` + `rename_pane`, which is fine for local-PTY
    /// backends. The stream-backed `EmbeddedPaneController` overrides this
    /// so the name reaches the daemon via `StartAgent.display_name` —
    /// otherwise a disconnect or crash between `create_pane` and
    /// `rename_pane` would persist the command-based fallback name on the
    /// daemon and lose the user's chosen Name on the next reconnect
    /// (PRD #76 M2.11 reviewer P2).
    ///
    /// Returns `(pane_id, resolved_display_name)` so the caller can mirror
    /// the EXACT label the controller (and the daemon, for stream panes)
    /// stored. The resolved name is computed via
    /// [`crate::agent_pty::resolve_display_name`] — the single source of
    /// truth shared with the UI maps, preventing the divergence between
    /// `ui.pane_display_names` and `AgentRecord.display_name` that fixup-3
    /// reviewer P2 / auditor LOW called out.
    fn create_pane_with_display_name(
        &self,
        command: Option<&str>,
        cwd: Option<&str>,
        display_name: Option<&str>,
    ) -> Result<(String, String), PaneError> {
        self.create_pane_with_options(
            command,
            cwd,
            AgentSpawnOptions {
                display_name,
                ..Default::default()
            },
        )
    }
    /// PRD #76 M2.12: superset of `create_pane_with_display_name` that
    /// also carries `tab_membership` through to the daemon's `StartAgent`
    /// payload. Mode and orchestration tab callers use this so a reconnect
    /// can rebuild tab structure instead of stranding every hydrated pane
    /// on the dashboard. Dashboard callers pass `tab_membership: None` and
    /// see the legacy behavior.
    ///
    /// The default impl mirrors the create-then-rename pattern of
    /// `create_pane_with_display_name` and ignores `tab_membership` — fine
    /// for local-PTY mocks where there's no daemon to echo the field. The
    /// stream-backed `EmbeddedPaneController` overrides this so the value
    /// reaches the daemon via `StartAgent.tab_membership`.
    fn create_pane_with_options(
        &self,
        command: Option<&str>,
        cwd: Option<&str>,
        opts: AgentSpawnOptions<'_>,
    ) -> Result<(String, String), PaneError> {
        let resolved = crate::agent_pty::resolve_display_name(opts.display_name, command);
        let id = self.create_pane(command, cwd)?;
        // Discard the RenameOutcome here: `resolved` is already the
        // canonical resolved value (computed via the shared resolver),
        // so the controller's outcome adds no new information for the
        // create-then-rename path. The new outcome shape matters at
        // the dashboard rename call site, not here.
        self.rename_pane(&id, &resolved)?;
        Ok((id, resolved))
    }
    /// PRD #110 followup: look up the daemon-side `agent_id` bound to a
    /// pane. Used by brand-new-pane creation sites so the placeholder
    /// session card is born with the correct `agent_id` and survives the
    /// strict-equality reuse guard in [`crate::state::AppState::apply_event`]
    /// when the agent's first `SessionStart` arrives. Returns `None` for
    /// controllers without a daemon-side registry (local-PTY mocks /
    /// pre-spawn lookups); the stream-backed `EmbeddedPaneController`
    /// overrides this to read its `StreamBackend.agent_id`.
    fn pane_agent_id(&self, _pane_id: &str) -> Option<String> {
        None
    }
    /// Issue #929: whether an orchestration with `on_demand` set to
    /// `on_demand` may be opened through this controller —
    /// [`crate::daemon_client::DaemonCapabilities::require_on_demand_orchestration`]
    /// asked of the daemon behind it. `Err` is the sentence the user reads.
    /// The default, for a controller with no daemon behind it, allows only an
    /// ordinary orchestration: nothing here would start an on-demand worker.
    fn require_on_demand_orchestration(&self, on_demand: bool) -> Result<(), String> {
        crate::daemon_client::DaemonCapabilities::absent()
            .require_on_demand_orchestration(on_demand)
            .map_err(|e| match e {
                crate::daemon_client::ClientError::Server(message) => message,
                other => other.to_string(),
            })
    }
    /// PRD #1223: drop this controller's LOCAL attachment to `pane_id` without
    /// telling the daemon anything — for a pane whose agent another client
    /// already stopped. Unlike [`Self::close_pane`] it sends no `stop-agent`
    /// (there is nothing left to stop), and unlike a detach it sends no frame.
    /// Returns whether a local attachment existed. The default holds none.
    fn forget_pane(&self, _pane_id: &str) -> bool {
        false
    }
    fn close_pane(&self, pane_id: &str) -> Result<(), PaneError>;
    /// PRD #1666 part 2 (G-fix6): close the pane behind a dashboard card. Like
    /// [`Self::close_pane`], except that a card with no local pane stops its
    /// agent only on the daemon process the card was learned from. The default
    /// is `close_pane`, for controllers with no daemon behind them.
    fn close_card(&self, card: &BoundPane) -> Result<(), PaneError> {
        self.close_pane(&card.pane_id)
    }
    /// Issue #1958: [`Self::close_pane`], asking the daemon to keep the
    /// dispatched worktree the pane's agent runs in instead of removing it.
    /// A controller that cannot ask refuses with nothing closed — never a
    /// plain close, which could remove the worktree the user asked to keep.
    /// The default has no daemon behind it and refuses; the daemon-backed
    /// `EmbeddedPaneController` overrides it.
    fn close_pane_keeping_worktree(&self, _pane_id: &str) -> Result<(), PaneError> {
        Err(PaneError::Refused(
            "this deck cannot keep a worktree on close; nothing was closed".to_string(),
        ))
    }
    /// Issue #1958: [`Self::close_card`], keeping the dispatched worktree —
    /// see [`Self::close_pane_keeping_worktree`].
    fn close_card_keeping_worktree(&self, card: &BoundPane) -> Result<(), PaneError> {
        self.close_pane_keeping_worktree(&card.pane_id)
    }
    /// [`Self::close_pane`] as `how` says. The default knows no work to
    /// discard, for controllers with no daemon behind them.
    fn close_pane_how(&self, pane_id: &str, how: CloseHow) -> Result<(), PaneError> {
        if how.keep_worktree {
            self.close_pane_keeping_worktree(pane_id)
        } else {
            self.close_pane(pane_id)
        }
    }
    /// [`Self::close_card`] as `how` says, as [`Self::close_pane_how`].
    fn close_card_how(&self, card: &BoundPane, how: CloseHow) -> Result<(), PaneError> {
        if how.keep_worktree {
            self.close_card_keeping_worktree(card)
        } else {
            self.close_card(card)
        }
    }
    /// PRD #1666 part 2 (G-fix7): focus the local pane behind a dashboard
    /// card, only when it is the card's — attached on the daemon process the
    /// card was learned from. The default is [`Self::focus_pane`], for
    /// controllers with no daemon behind them.
    fn focus_card(&self, card: &BoundPane) -> Result<(), PaneError> {
        self.focus_pane(&card.pane_id)
    }
    /// Issue #2454: the user opened `card`'s pane (Enter or its number on the
    /// dashboard), which the daemon counts as dealing with the reason the
    /// agent's card report raised. `agent_id` is the generation the card
    /// showed, when the card knows it, so the daemon does nothing if another
    /// agent took the pane meanwhile. Fire and forget; the default does
    /// nothing, for controllers with no daemon behind them.
    fn note_card_opened(&self, _card: &BoundPane, _agent_id: Option<&str>) {}
    /// PRD #1666 part 2 (G-fix7c): whether the local pane under `card`'s pane
    /// id is the card's, so a focus on that pane may select the card: attached
    /// on the daemon process the card was learned from. The default is `true`,
    /// for controllers with no daemon behind them, where a pane id names one
    /// pane.
    fn local_pane_is_cards(&self, _card: &BoundPane) -> bool {
        true
    }
    /// PRD #1666 part 2 (G-fix7): the daemon process this controller attached
    /// `pane_id` on, for a card it draws for a pane it started or attached
    /// itself. `None` when it holds no such pane or learned no process — the
    /// default, for controllers with no daemon behind them.
    fn pane_incarnation(&self, _pane_id: &str) -> Option<crate::daemon_client::Incarnation> {
        None
    }
    /// PRD #1666 part 2 (G-fix7c): the local panes whose agent a deck restart
    /// took — the reattach found another daemon process answering — each with
    /// the process it was attached on, for the render loop to drop with the
    /// restart's notice. The default holds none.
    fn panes_lost_to_restart(&self) -> Vec<(String, Option<crate::daemon_client::Incarnation>)> {
        Vec::new()
    }
    fn list_panes(&self) -> Result<Vec<PaneInfo>, PaneError>;
    fn resize_pane(
        &self,
        pane_id: &str,
        direction: PaneDirection,
        amount: u16,
    ) -> Result<(), PaneError>;
    /// Rename a pane. Returns a [`RenameOutcome`] describing what the
    /// controller actually did so callers (the dashboard rename
    /// handler in particular) can mirror the controller-resolved
    /// label into their UI display-name maps instead of inserting
    /// the raw user input verbatim. See [`RenameOutcome`] for the
    /// three states.
    fn rename_pane(&self, pane_id: &str, name: &str) -> Result<RenameOutcome, PaneError>;
    fn write_to_pane(&self, pane_id: &str, text: &str) -> Result<(), PaneError>;
    /// Issue #1445: tell the daemon that the orchestrator in `pane_id` has just
    /// been re-armed from `context_path`, so the context file it records for
    /// that orchestration — the one a TUI attaching later is handed, and the
    /// ones it deletes when the orchestration ends — follows the re-arm.
    ///
    /// Fire-and-forget, for a caller on the TUI's render thread: nothing the
    /// tab holds depends on the answer, since the tab already points at the
    /// file it published. The default does nothing — correct for controllers
    /// with no daemon behind them. The daemon-backed `EmbeddedPaneController`
    /// overrides it to send the report on its runtime.
    fn report_orchestrator_context(&self, _pane_id: &str, _context_path: &std::path::Path) {}
    /// PRD #82: the context file the daemon running the agent in `pane_id`
    /// would re-arm that coordinator from after a compaction or `/clear`: the
    /// one it records for the orchestration now, which moves to a new file on
    /// each re-arm. [`DaemonRearmFile::NotDaemon`] when that daemon does not
    /// re-arm coordinators itself
    /// ([`crate::daemon_protocol::CAP_REARM_ORCHESTRATOR`]), records no file
    /// for this one, or did not answer in time.
    ///
    /// Never blocks: the caller is the render thread. The first call starts the
    /// question and answers [`DaemonRearmFile::Asking`]; a later call collects
    /// the answer once, and the call after that asks afresh. A caller asks once
    /// per compaction or `/clear`, and waits while the answer is `Asking`. The
    /// default answers `NotDaemon`, so a controller with no daemon behind it
    /// keeps the TUI's own re-arm.
    fn daemon_rearm_file(&self, _pane_id: &str) -> DaemonRearmFile {
        DaemonRearmFile::NotDaemon
    }
    /// PRD #1666 S5: post a deck-generated message — a seed, an orchestrator's
    /// role context, the configuration request — to `pane`'s inbox, bound to
    /// the agent the pane holds now. Answers the message id. The default has no
    /// inbox behind it and refuses; the daemon-backed `EmbeddedPaneController`
    /// overrides it.
    ///
    /// PRD #1666 part 2 (G-fix6): posted only on the daemon process `pane` was
    /// learned from ([`BoundPane`]).
    fn post_message(
        &self,
        _pane: &BoundPane,
        _subject: &str,
        _body: &str,
        _origin: crate::inbox_hub::PostOrigin,
    ) -> Result<String, PaneError> {
        Err(PaneError::NotAvailable)
    }
    /// PRD #2119: ask the daemon to post the configuration-generation request
    /// to `pane`'s inbox — the daemon composes it for the pane's own working
    /// directory — bound to `expected_agent_id` when the caller knows which
    /// agent it asked about (the card's, captured when the confirmation
    /// opened), else to the agent the pane holds now, and only on the
    /// daemon process `pane` was learned from ([`BoundPane`]), as
    /// [`Self::post_message`] is. Answers the message id, or
    /// [`GatedQuery::Unsupported`] when the daemon does not generate configs
    /// (an older daemon), in which case nothing was sent and the caller says
    /// the daemon needs upgrading. The default has no daemon behind it and
    /// refuses; the daemon-backed `EmbeddedPaneController` overrides it.
    ///
    /// [`GatedQuery::Unsupported`]: crate::daemon_client::GatedQuery::Unsupported
    fn generate_config(
        &self,
        _pane: &BoundPane,
        _expected_agent_id: Option<&str>,
    ) -> Result<crate::daemon_client::GatedQuery<String>, PaneError> {
        Err(PaneError::NotAvailable)
    }
    /// PRD #1885: the attached daemon's trust state of orchestration
    /// `orchestration` of the project config in `dir` — whether its commands
    /// and prompts are approved as they now read, the text to show, and the
    /// digest an approval carries back. [`GatedQuery::Unsupported`] when the
    /// daemon does not serve trust requests (an older daemon), which is also
    /// the default for a controller with no daemon behind it; the caller then
    /// decides without the daemon (`trust_prompt::decide`), never by assuming
    /// approval.
    ///
    /// [`GatedQuery::Unsupported`]: crate::daemon_client::GatedQuery::Unsupported
    fn project_trust_state(
        &self,
        _dir: &str,
        _orchestration: &str,
    ) -> Result<crate::daemon_client::GatedQuery<crate::project_trust::ProjectTrustView>, String>
    {
        Ok(crate::daemon_client::GatedQuery::Unsupported)
    }
    /// PRD #1885: approve `orchestration` of the project config in `dir` on the
    /// user's answer to the trust prompt, carrying the `digest` of the text the
    /// prompt showed. The daemon approves only while the config still hashes to
    /// it; otherwise the error names
    /// [`crate::daemon_protocol::PROJECT_ERR_TRUST_TEXT_CHANGED`] and nothing is
    /// recorded. Answers the new state. The default approves nothing.
    fn approve_project_trust(
        &self,
        _dir: &str,
        _orchestration: &str,
        _digest: &str,
    ) -> Result<crate::daemon_client::GatedQuery<crate::project_trust::ProjectTrustView>, String>
    {
        Ok(crate::daemon_client::GatedQuery::Unsupported)
    }
    /// Issue #2330: the user declined the attached daemon's in-deck approval
    /// request `id`, shown with text `digest`. [`GatedQuery::Unsupported`] when the daemon raises no
    /// requests, which is also the default for a controller with no daemon
    /// behind it.
    ///
    /// [`GatedQuery::Unsupported`]: crate::daemon_client::GatedQuery::Unsupported
    fn deny_trust_request(
        &self,
        _id: u64,
        _digest: &str,
    ) -> Result<crate::daemon_client::GatedQuery<crate::daemon_protocol::TrustRequestList>, String>
    {
        Ok(crate::daemon_client::GatedQuery::Unsupported)
    }
    /// PRD #1886 part B: the person answered the attached daemon's "Let
    /// agents stop the deck?" question `request_id`. Answers the stored
    /// answer. [`GatedQuery::Unsupported`] when the daemon does not ask it,
    /// which is also the default for a controller with no daemon behind it.
    ///
    /// [`GatedQuery::Unsupported`]: crate::daemon_client::GatedQuery::Unsupported
    fn answer_agent_permission(
        &self,
        _request_id: &str,
        _allow: bool,
    ) -> Result<
        crate::daemon_client::GatedQuery<crate::agent_permissions::AgentPermissionAnswer>,
        String,
    > {
        Ok(crate::daemon_client::GatedQuery::Unsupported)
    }
    fn name(&self) -> &str;
    fn is_available(&self) -> bool;
    fn as_any(&self) -> &dyn Any;
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    // M2.11 fixup 6 — pin the typed `RenameOutcome::applied` constructor
    // semantics. These tests are what makes the constructor a meaningful
    // type-level guarantee: callers (production controller + mocks) can
    // route raw user input through one function and trust the three
    // documented outcomes, instead of repeating the trim + validation
    // dance and risking divergence (PRD #76 M2.11 fixup-5 auditor LOW).

    /// Scenario: Stop anyway's consent names agent `a` on daemon process `proc-1`. It covers `a` on `proc-1` only: not `a` on another process (a restarted daemon reusing the id), not another agent on `proc-1`, and not `a` on an attachment that names no process; a consent learned where no process was named covers `a` only where none is named either (PRD #2662 M5b, review RQ2-3).
    #[spec("substrate/work/003")]
    #[test]
    fn work_003_a_discard_consent_covers_its_agent_on_its_process_only() {
        use crate::daemon_client::Incarnation;
        let process = |id: &str| Incarnation::from(Some(id.to_string()));
        let consent = DiscardConsent::new("a", Some(&process("proc-1")));
        assert!(consent.is("a", Some(&process("proc-1"))));
        assert!(
            !consent.is("a", Some(&process("proc-2"))),
            "another process"
        );
        assert!(!consent.is("b", Some(&process("proc-1"))), "another agent");
        assert!(
            !consent.is("a", None),
            "an attachment that names no process"
        );
        assert!(
            !consent.is("a", Some(&Incarnation::UNNAMED)),
            "an unnamed attachment"
        );
        let unnamed = DiscardConsent::new("a", None);
        assert!(unnamed.is("a", None));
        assert!(unnamed.is("a", Some(&Incarnation::UNNAMED)));
        assert!(
            !unnamed.is("a", Some(&process("proc-1"))),
            "a named attachment"
        );
    }

    #[test]
    fn rename_outcome_applied_returns_applied_for_valid_input() {
        assert_eq!(
            RenameOutcome::applied("foo"),
            RenameOutcome::Applied("foo".to_string())
        );
    }

    #[test]
    fn rename_outcome_applied_trims_surrounding_whitespace() {
        // Matches the production controller's trim semantics so the
        // dashboard map can't end up storing a padded label.
        assert_eq!(
            RenameOutcome::applied("  foo  "),
            RenameOutcome::Applied("foo".to_string())
        );
        assert_eq!(
            RenameOutcome::applied("\tbar\n"),
            RenameOutcome::Applied("bar".to_string())
        );
    }

    #[test]
    fn rename_outcome_applied_rejects_control_bytes() {
        // ANSI ESC after trim — the canonical "garbage that would slip
        // into the dashboard title" case. Must NOT become Applied.
        assert_eq!(RenameOutcome::applied("\x1b[31m"), RenameOutcome::Rejected);
        assert_eq!(
            RenameOutcome::applied("  \x1b[31mevil  "),
            RenameOutcome::Rejected
        );
    }

    #[test]
    fn rename_outcome_applied_rejects_bidi_override() {
        // Issue #833. This is the half the control-byte test above cannot
        // reach: `U+202E` is general category `Cf`, not `Cc`, and encodes as
        // three UTF-8 bytes each above 0x20, so the gate's byte test saw
        // nothing wrong with it and the dispatch loop mirrored the name
        // straight into `ui.display_names` — the map `render_card_grid`
        // PREFERS over the session's own name. On the card it reverses the
        // text that follows it.
        assert_eq!(
            RenameOutcome::applied("worker\u{202e}reganam"),
            RenameOutcome::Rejected
        );
        // Swept rather than spot-checked: one live override is all a spoof
        // needs, so a range typo in `is_bidi_format_char` must not leave one
        // reachable through a rename.
        for c in ['\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}']
            .into_iter()
            .chain(['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'])
            .chain(['\u{200e}', '\u{200f}', '\u{061c}'])
        {
            assert_eq!(
                RenameOutcome::applied(format!("safe{c}name")),
                RenameOutcome::Rejected,
                "U+{:04X} must be refused by the rename gate",
                c as u32
            );
        }
    }

    #[test]
    fn rename_outcome_applied_treats_empty_as_cleared() {
        assert_eq!(RenameOutcome::applied(""), RenameOutcome::Cleared);
    }

    #[test]
    fn rename_outcome_applied_treats_whitespace_only_as_cleared() {
        // User's "clear" intent — must map to Cleared so the daemon-side
        // field is cleared rather than stored as a blank label.
        assert_eq!(RenameOutcome::applied("   "), RenameOutcome::Cleared);
        assert_eq!(RenameOutcome::applied("\t \n"), RenameOutcome::Cleared);
    }

    #[test]
    fn rename_outcome_applied_rejects_oversized_label() {
        // Mirror the daemon-side cap (`is_valid_display_name` rejects
        // > DISPLAY_NAME_MAX_LEN = 128 bytes after trim). A 129-byte
        // payload must surface as Rejected so the UI never mirrors a
        // label the daemon would refuse to store — otherwise the
        // dashboard map and `AgentRecord.display_name` would diverge.
        let oversized = "a".repeat(crate::agent_pty::DISPLAY_NAME_MAX_LEN + 1);
        assert_eq!(RenameOutcome::applied(&oversized), RenameOutcome::Rejected);
    }

    #[test]
    fn rename_outcome_applied_accepts_unicode_label() {
        // `is_valid_display_name` filters control bytes, DEL and (issue
        // #833) the bidi formatting codepoints, and nothing else — so
        // legitimate UTF-8 labels — kanji, Cyrillic, accented Latin — must
        // round-trip as Applied with the trimmed bytes preserved. This is the
        // control for the two rejection tests above: without it they would
        // also pass with the gate refusing everything. Pads with surrounding
        // whitespace to exercise the trim step too.
        assert_eq!(
            RenameOutcome::applied("  café-агент-日本語  "),
            RenameOutcome::Applied("café-агент-日本語".to_string())
        );
    }
}
